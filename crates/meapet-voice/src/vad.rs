//! Silero VAD voice activity segmentation with strict [`meapet_audio::EchoGate`] suppression
//! (`docs/voice-duplex.zh-CN.md` §2 & §3.1).
//!
//! Window invariant: frames are accumulated in exact 512-sample chunks (32 ms at 16 kHz).
//! EchoGate invariant (#4): while `echo_gate.is_gated()` is true, incoming frames are dropped
//! AND the detector state is reset immediately so TTS playback never self-triggers VAD.

use std::ffi::CString;
use std::os::raw::{c_char, c_float, c_int};
use std::path::{Path, PathBuf};
use std::ptr;

use meapet_audio::EchoGate;
use meapet_config::VoiceVadConfig;
use serde::{Deserialize, Serialize};

use crate::dynlib::{probe_sherpa_library, NativeLibrary};

/// Fixed Silero VAD window size at 16 kHz (32 ms).
pub const VOICE_VAD_WINDOW: usize = 512;
pub const VOICE_VAD_SAMPLE_RATE: u32 = 16_000;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum VadDoctorStatus {
    Ready { backend: String, model_path: String },
    MissingLibrary { searched_paths: Vec<String> },
    MissingModel { path: String },
    LoadFailed { reason: String },
}

/// Validates VAD numeric parameters eagerly before initializing any detector.
pub fn validate_vad_params(cfg: &VoiceVadConfig) -> Result<(), String> {
    if !(0.01..=0.99).contains(&cfg.threshold) || !cfg.threshold.is_finite() {
        return Err(format!(
            "VAD threshold '{}' 超出合理范围 (0.01..=0.99)",
            cfg.threshold
        ));
    }
    if !(0.05..=10.0).contains(&cfg.min_silence_duration) || !cfg.min_silence_duration.is_finite() {
        return Err("VAD min_silence_duration 超出合理范围".to_string());
    }
    if !(0.05..=10.0).contains(&cfg.min_speech_duration) || !cfg.min_speech_duration.is_finite() {
        return Err("VAD min_speech_duration 超出合理范围".to_string());
    }
    if !(1.0..=120.0).contains(&cfg.max_speech_duration) || !cfg.max_speech_duration.is_finite() {
        return Err("VAD max_speech_duration 超出合理范围".to_string());
    }
    Ok(())
}

/// Honest probe for Silero VAD readiness (`--doctor --doctor-format json`).
pub fn probe_vad_status(sherpa_lib: Option<&Path>, vad_cfg: &VoiceVadConfig) -> VadDoctorStatus {
    if let Err(reason) = validate_vad_params(vad_cfg) {
        return VadDoctorStatus::LoadFailed { reason };
    }
    let model = vad_cfg.model_path.trim();
    if model.is_empty() || !Path::new(model).is_file() {
        return VadDoctorStatus::MissingModel {
            path: if model.is_empty() {
                "voice_vad/silero_vad.onnx".to_string()
            } else {
                model.to_string()
            },
        };
    }
    match probe_sherpa_library(sherpa_lib) {
        Ok((lib, lib_path)) => {
            if lib
                .symbol("SherpaOnnxCreateVoiceActivityDetector")
                .is_none()
            {
                return VadDoctorStatus::LoadFailed {
                    reason: format!(
                        "library '{}' missing SherpaOnnxCreateVoiceActivityDetector",
                        lib_path.display()
                    ),
                };
            }
            VadDoctorStatus::Ready {
                backend: "sherpa_silero_vad".to_string(),
                model_path: model.to_string(),
            }
        }
        Err((_searched, Some(reason))) => VadDoctorStatus::LoadFailed { reason },
        Err((searched, None)) => VadDoctorStatus::MissingLibrary {
            searched_paths: searched,
        },
    }
}

/// Pluggable frame-level VAD engine (real Silero ONNX C API or pure-Rust energy detector).
pub trait VadBackend: Send {
    fn window_size(&self) -> usize;
    fn accept_window(&mut self, samples: &[f32]);
    fn drain_segments(&mut self) -> Vec<Vec<f32>>;
    fn flush(&mut self) -> Vec<Vec<f32>>;
    fn reset(&mut self);
}

/// Pure-Rust deterministic energy VAD used for offline headless verification & fallback.
pub struct EnergyVadBackend {
    rms_threshold: f32,
    min_speech_windows: usize,
    min_silence_windows: usize,
    max_speech_windows: usize,
    in_speech: bool,
    speech_windows: usize,
    silence_windows: usize,
    current: Vec<f32>,
    ready: Vec<Vec<f32>>,
}

impl EnergyVadBackend {
    pub fn new(
        rms_threshold: f32,
        min_speech_duration_s: f32,
        min_silence_duration_s: f32,
        max_speech_duration_s: f32,
    ) -> Self {
        let win_s = (VOICE_VAD_WINDOW as f32) / (VOICE_VAD_SAMPLE_RATE as f32);
        Self {
            rms_threshold: rms_threshold.clamp(0.005, 0.95),
            min_speech_windows: (min_speech_duration_s / win_s).ceil().max(1.0) as usize,
            min_silence_windows: (min_silence_duration_s / win_s).ceil().max(1.0) as usize,
            max_speech_windows: (max_speech_duration_s / win_s).ceil().max(4.0) as usize,
            in_speech: false,
            speech_windows: 0,
            silence_windows: 0,
            current: Vec::new(),
            ready: Vec::new(),
        }
    }

    fn finalize_if_long_enough(&mut self) {
        if self.in_speech
            && self.speech_windows >= self.min_speech_windows
            && !self.current.is_empty()
        {
            let seg = std::mem::take(&mut self.current);
            self.ready.push(seg);
        } else {
            self.current.clear();
        }
        self.in_speech = false;
        self.speech_windows = 0;
        self.silence_windows = 0;
    }
}

impl VadBackend for EnergyVadBackend {
    fn window_size(&self) -> usize {
        VOICE_VAD_WINDOW
    }

    fn accept_window(&mut self, samples: &[f32]) {
        if samples.is_empty() {
            return;
        }
        let energy: f32 = samples.iter().map(|s| s * s).sum::<f32>() / (samples.len() as f32);
        let rms = energy.sqrt();
        if rms >= self.rms_threshold {
            self.in_speech = true;
            self.speech_windows += 1;
            self.silence_windows = 0;
            self.current.extend_from_slice(samples);
            if self.speech_windows >= self.max_speech_windows {
                self.finalize_if_long_enough();
            }
        } else if self.in_speech {
            self.silence_windows += 1;
            self.current.extend_from_slice(samples);
            if self.silence_windows >= self.min_silence_windows {
                self.finalize_if_long_enough();
            }
        }
    }

    fn drain_segments(&mut self) -> Vec<Vec<f32>> {
        std::mem::take(&mut self.ready)
    }

    fn flush(&mut self) -> Vec<Vec<f32>> {
        self.finalize_if_long_enough();
        std::mem::take(&mut self.ready)
    }

    fn reset(&mut self) {
        self.in_speech = false;
        self.speech_windows = 0;
        self.silence_windows = 0;
        self.current.clear();
        self.ready.clear();
    }
}

// =========================================================================
// Dynamic sherpa-onnx C API Silero VAD bindings (v2.0.x ABI)
// =========================================================================

#[repr(C)]
#[derive(Clone, Copy)]
struct SherpaOnnxSileroVadModelConfig {
    model: *const c_char,
    threshold: c_float,
    min_silence_duration: c_float,
    min_speech_duration: c_float,
    window_size: c_int,
    max_speech_duration: c_float,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct SherpaOnnxTenVadModelConfig {
    model: *const c_char,
    threshold: c_float,
    min_silence_duration: c_float,
    min_speech_duration: c_float,
    window_size: c_int,
    max_speech_duration: c_float,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct SherpaOnnxVadModelConfig {
    silero_vad: SherpaOnnxSileroVadModelConfig,
    sample_rate: c_int,
    num_threads: c_int,
    provider: *const c_char,
    debug: c_int,
    ten_vad: SherpaOnnxTenVadModelConfig,
}

#[repr(C)]
struct SherpaOnnxVoiceActivityDetector {
    _opaque: [u8; 0],
}

#[repr(C)]
struct SherpaOnnxSpeechSegment {
    start: c_int,
    samples: *const c_float,
    n: c_int,
}

type CreateVadFn = unsafe extern "C" fn(
    *const SherpaOnnxVadModelConfig,
    c_float,
) -> *const SherpaOnnxVoiceActivityDetector;
type DestroyVadFn = unsafe extern "C" fn(*const SherpaOnnxVoiceActivityDetector);
type AcceptWaveformFn =
    unsafe extern "C" fn(*const SherpaOnnxVoiceActivityDetector, *const c_float, c_int);
type EmptyFn = unsafe extern "C" fn(*const SherpaOnnxVoiceActivityDetector) -> c_int;
type FrontFn =
    unsafe extern "C" fn(*const SherpaOnnxVoiceActivityDetector) -> *const SherpaOnnxSpeechSegment;
type DestroySegFn = unsafe extern "C" fn(*const SherpaOnnxSpeechSegment);
type PopFn = unsafe extern "C" fn(*const SherpaOnnxVoiceActivityDetector);
type FlushFn = unsafe extern "C" fn(*const SherpaOnnxVoiceActivityDetector);
type ResetFn = unsafe extern "C" fn(*const SherpaOnnxVoiceActivityDetector);

/// Dynamic `sherpa-onnx` Silero VAD backend.
pub struct SherpaSileroVadBackend {
    handle: *const SherpaOnnxVoiceActivityDetector,
    _lib: NativeLibrary,
    destroy: DestroyVadFn,
    accept: AcceptWaveformFn,
    empty: EmptyFn,
    front: FrontFn,
    destroy_seg: DestroySegFn,
    pop: PopFn,
    flush_fn: FlushFn,
    reset_fn: ResetFn,
}

unsafe impl Send for SherpaSileroVadBackend {}

impl SherpaSileroVadBackend {
    pub fn load(
        sherpa_lib: Option<&Path>,
        vad_cfg: &VoiceVadConfig,
        buffer_seconds: f32,
    ) -> Result<Self, String> {
        validate_vad_params(vad_cfg)?;
        let model_path = PathBuf::from(vad_cfg.model_path.trim());
        if !model_path.is_file() {
            return Err(format!("Silero VAD 模型不存在: {}", model_path.display()));
        }
        let (lib, lib_path) = probe_sherpa_library(sherpa_lib).map_err(|(searched, reason)| {
            reason.unwrap_or_else(|| {
                format!(
                    "未找到 sherpa-onnx 动态库 (searched: {})",
                    searched.join(", ")
                )
            })
        })?;

        macro_rules! sym {
            ($name:literal, $ty:ty) => {{
                let ptr = lib.symbol($name).ok_or_else(|| {
                    format!("sherpa-onnx 缺少符号 '{}' ({})", $name, lib_path.display())
                })?;
                unsafe { std::mem::transmute::<*const std::ffi::c_void, $ty>(ptr) }
            }};
        }

        let create = sym!("SherpaOnnxCreateVoiceActivityDetector", CreateVadFn);
        let destroy = sym!("SherpaOnnxDestroyVoiceActivityDetector", DestroyVadFn);
        let accept = sym!(
            "SherpaOnnxVoiceActivityDetectorAcceptWaveform",
            AcceptWaveformFn
        );
        let empty = sym!("SherpaOnnxVoiceActivityDetectorEmpty", EmptyFn);
        let front = sym!("SherpaOnnxVoiceActivityDetectorFront", FrontFn);
        let destroy_seg = sym!("SherpaOnnxDestroySpeechSegment", DestroySegFn);
        let pop = sym!("SherpaOnnxVoiceActivityDetectorPop", PopFn);
        let flush_fn = sym!("SherpaOnnxVoiceActivityDetectorFlush", FlushFn);
        let reset_fn = sym!("SherpaOnnxVoiceActivityDetectorReset", ResetFn);

        let c_model = CString::new(model_path.to_string_lossy().as_bytes())
            .map_err(|_| "model path contains NUL".to_string())?;
        let c_provider = CString::new("cpu").unwrap();

        let raw_cfg = SherpaOnnxVadModelConfig {
            silero_vad: SherpaOnnxSileroVadModelConfig {
                model: c_model.as_ptr(),
                threshold: vad_cfg.threshold,
                min_silence_duration: vad_cfg.min_silence_duration,
                min_speech_duration: vad_cfg.min_speech_duration,
                window_size: VOICE_VAD_WINDOW as c_int,
                max_speech_duration: vad_cfg.max_speech_duration,
            },
            sample_rate: VOICE_VAD_SAMPLE_RATE as c_int,
            num_threads: 1,
            provider: c_provider.as_ptr(),
            debug: 0,
            ten_vad: SherpaOnnxTenVadModelConfig {
                model: ptr::null(),
                threshold: 0.5,
                min_silence_duration: 0.5,
                min_speech_duration: 0.25,
                window_size: 256,
                max_speech_duration: 20.0,
            },
        };

        let handle = unsafe { create(&raw_cfg, buffer_seconds.max(5.0)) };
        if handle.is_null() {
            return Err("SherpaOnnxCreateVoiceActivityDetector 返回空句柄。".to_string());
        }

        Ok(Self {
            handle,
            _lib: lib,
            destroy,
            accept,
            empty,
            front,
            destroy_seg,
            pop,
            flush_fn,
            reset_fn,
        })
    }
}

impl Drop for SherpaSileroVadBackend {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe {
                (self.destroy)(self.handle);
            }
        }
    }
}

impl VadBackend for SherpaSileroVadBackend {
    fn window_size(&self) -> usize {
        VOICE_VAD_WINDOW
    }

    fn accept_window(&mut self, samples: &[f32]) {
        unsafe {
            (self.accept)(self.handle, samples.as_ptr(), samples.len() as c_int);
        }
    }

    fn drain_segments(&mut self) -> Vec<Vec<f32>> {
        let mut out = Vec::new();
        unsafe {
            while (self.empty)(self.handle) == 0 {
                let seg = (self.front)(self.handle);
                if !seg.is_null() {
                    let n = (*seg).n;
                    if n > 0 && !(*seg).samples.is_null() {
                        let slice = std::slice::from_raw_parts((*seg).samples, n as usize);
                        out.push(slice.to_vec());
                    }
                    (self.destroy_seg)(seg);
                }
                (self.pop)(self.handle);
            }
        }
        out
    }

    fn flush(&mut self) -> Vec<Vec<f32>> {
        let mut out = self.drain_segments();
        unsafe {
            (self.flush_fn)(self.handle);
        }
        out.extend(self.drain_segments());
        out
    }

    fn reset(&mut self) {
        unsafe {
            (self.reset_fn)(self.handle);
        }
    }
}

/// EchoGate-coupled VAD segmenter with exact window buffering & drop-and-reset suppression.
pub struct VadSegmenter {
    backend: Box<dyn VadBackend>,
    echo_gate: Option<EchoGate>,
    pending: Vec<f32>,
    dropped_frames: u64,
}

impl VadSegmenter {
    pub fn new(backend: Box<dyn VadBackend>, echo_gate: Option<EchoGate>) -> Self {
        Self {
            backend,
            echo_gate,
            pending: Vec::with_capacity(VOICE_VAD_WINDOW * 2),
            dropped_frames: 0,
        }
    }

    pub fn dropped_frames(&self) -> u64 {
        self.dropped_frames
    }

    /// Feeds 16-bit mono PCM samples (`i16`) and returns any completed speech utterances (`f32`).
    pub fn feed_pcm_i16(&mut self, pcm: &[i16]) -> Vec<Vec<f32>> {
        if pcm.is_empty() {
            return Vec::new();
        }
        let samples: Vec<f32> = pcm.iter().map(|&s| (s as f32) / 32768.0).collect();
        self.feed_samples(&samples)
    }

    /// Feeds normalized `f32` samples (`-1.0..=1.0`).
    ///
    /// When `echo_gate` is gated, drops the entire frame AND resets both pending buffer and
    /// backend state (`docs/voice-duplex.zh-CN.md` §2 invariant #4).
    pub fn feed_samples(&mut self, samples: &[f32]) -> Vec<Vec<f32>> {
        if samples.is_empty() {
            return Vec::new();
        }
        if self.echo_gate.as_ref().is_some_and(EchoGate::is_gated) {
            self.dropped_frames = self.dropped_frames.saturating_add(samples.len() as u64);
            self.reset();
            return Vec::new();
        }

        self.pending.extend_from_slice(samples);
        let win = self.backend.window_size().max(1);
        let mut out = Vec::new();
        while self.pending.len() >= win {
            let chunk: Vec<f32> = self.pending.drain(..win).collect();
            self.backend.accept_window(&chunk);
            out.extend(self.backend.drain_segments());
        }
        out
    }

    /// Flushes any trailing speech in the detector buffer.
    pub fn flush(&mut self) -> Vec<Vec<f32>> {
        let out = self.backend.flush();
        self.pending.clear();
        out
    }

    /// Resets detector state and pending window buffer.
    pub fn reset(&mut self) {
        self.backend.reset();
        self.pending.clear();
    }
}

/// Builds the best available [`VadBackend`], preferring dynamic `sherpa-onnx` Silero VAD
/// when configured and loadable, falling back cleanly to deterministic [`EnergyVadBackend`].
///
/// Returns `(backend, backend_name)` where `backend_name` is `"silero_vad"` or `"energy_vad"`.
pub fn build_vad_backend(
    sherpa_lib: Option<&Path>,
    vad_cfg: &VoiceVadConfig,
) -> (Box<dyn VadBackend>, &'static str) {
    let model = vad_cfg.model_path.trim();
    if !model.is_empty() && Path::new(model).is_file() {
        if let Ok(silero) = SherpaSileroVadBackend::load(sherpa_lib, vad_cfg, 60.0) {
            return (Box::new(silero), "silero_vad");
        }
    }
    let energy = EnergyVadBackend::new(
        (vad_cfg.threshold * 0.16).clamp(0.015, 0.25),
        vad_cfg.min_speech_duration,
        vad_cfg.min_silence_duration,
        vad_cfg.max_speech_duration,
    );
    (Box::new(energy), "energy_vad")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_vad_backend_falls_back_to_energy_when_model_missing() {
        let cfg = VoiceVadConfig::default();
        let (_backend, name) = build_vad_backend(None, &cfg);
        assert_eq!(name, "energy_vad");
    }

    #[test]
    fn real_sherpa_silero_vad_smoke_when_env_provided() {
        let Ok(lib_path) = std::env::var("MEAPET_TEST_SHERPA_LIB") else {
            return;
        };
        let Ok(model_path) = std::env::var("MEAPET_TEST_SILERO_VAD") else {
            return;
        };
        let cfg = VoiceVadConfig {
            model_path,
            threshold: 0.35,
            min_silence_duration: 0.25,
            min_speech_duration: 0.15,
            max_speech_duration: 15.0,
        };
        let (backend, name) = build_vad_backend(Some(Path::new(&lib_path)), &cfg);
        assert_eq!(name, "silero_vad");

        let gate = EchoGate::new(200);
        let mut seg = VadSegmenter::new(backend, Some(gate.clone()));
        let silence = vec![0.0f32; VOICE_VAD_SAMPLE_RATE as usize];
        assert!(seg.feed_samples(&silence).is_empty());

        // EchoGate active must drop frames and never invoke Silero on self-playback
        gate.begin_playback();
        let tone: Vec<f32> = (0..4096)
            .map(|i| ((i as f32) * 0.12).sin() * 0.35)
            .collect();
        assert!(seg.feed_samples(&tone).is_empty());
        assert_eq!(seg.dropped_frames(), 4096);

        gate.stop_immediately();
        let _ = seg.feed_samples(&tone);
        let _ = seg.flush();
    }
}
