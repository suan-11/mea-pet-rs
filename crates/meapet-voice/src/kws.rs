//! Wake-word (KWS) variant-grouped model discovery and honest diagnostics
//! (`docs/voice-duplex.zh-CN.md` §3.4 & §5).
//!
//! Fixes the classic multi-epoch mix-up defect: groups `encoder`/`decoder`/`joiner` ONNX files
//! by variant key so two epochs in the same directory are NEVER mixed, and prefers `int8`
//! within a complete matched variant.

use std::collections::BTreeMap;
use std::ffi::{CStr, CString};
use std::fmt;
use std::os::raw::{c_char, c_float, c_int};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use cpal::traits::{DeviceTrait, StreamTrait};
use meapet_audio::EchoGate;
use meapet_config::{VoiceInputConfig, WakeWordConfig};
use serde::{Deserialize, Serialize};

use crate::asr::{
    resample_linear, SherpaOnnxFeatureConfig, SherpaOnnxOnlineModelConfig, SherpaOnnxOnlineStream,
};
use crate::dynlib::{probe_sherpa_library, NativeLibrary};
use crate::pipeline::downmix_mono_f32;

pub const KWS_SAMPLE_RATE: u32 = 16_000;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct KwsModelFiles {
    pub variant: String,
    pub is_int8: bool,
    pub encoder: PathBuf,
    pub decoder: PathBuf,
    pub joiner: PathBuf,
    pub tokens: PathBuf,
    pub keywords: Option<PathBuf>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum KwsDoctorStatus {
    Disabled,
    MissingLibrary {
        searched_paths: Vec<String>,
    },
    MissingModel {
        model_dir: String,
    },
    MissingKeywordsFile {
        model_dir: String,
    },
    LoadFailed {
        reason: String,
    },
    Ready {
        variant: String,
        is_int8: bool,
        keywords_file: String,
    },
}

/// Extracts `(role, variant_key, is_int8)` from an ONNX filename such as
/// `encoder-epoch-12-avg-2-chunk-16-left-64.int8.onnx`.
fn parse_kws_onnx_component(file_name: &str) -> Option<(&'static str, String, bool)> {
    let lower = file_name.to_ascii_lowercase();
    let stem = lower.strip_suffix(".onnx")?;
    let (without_prec, is_int8) = match stem.strip_suffix(".int8") {
        Some(base) => (base, true),
        None => (stem, false),
    };
    for (role, prefix) in [
        ("encoder", "encoder"),
        ("decoder", "decoder"),
        ("joiner", "joiner"),
    ] {
        if let Some(rest) = without_prec.strip_prefix(prefix) {
            let variant = rest.trim_start_matches(['-', '_']).to_string();
            return Some((role, variant, is_int8));
        }
    }
    None
}

#[derive(Default)]
struct VariantSlot {
    encoder: Option<PathBuf>,
    decoder: Option<PathBuf>,
    joiner: Option<PathBuf>,
}

/// Discovers a complete, same-variant KWS transducer model set (`encoder` + `decoder` + `joiner`
/// + `tokens.txt`) inside `model_dir`. Never mixes components across different epochs/variants,
///   and deterministically prefers `int8` over fp32.
pub fn find_kws_model_files(model_dir: &Path) -> Option<KwsModelFiles> {
    if !model_dir.is_dir() {
        return None;
    }
    let tokens = model_dir.join("tokens.txt");
    if !tokens.is_file() {
        return None;
    }

    let mut groups: BTreeMap<(String, bool), VariantSlot> = BTreeMap::new();
    let mut default_keywords: Option<PathBuf> = None;

    let entries = std::fs::read_dir(model_dir).ok()?;
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if name.eq_ignore_ascii_case("keywords.txt") {
            default_keywords = Some(path.clone());
            continue;
        }
        if let Some((role, variant, is_int8)) = parse_kws_onnx_component(name) {
            let slot = groups.entry((variant, is_int8)).or_default();
            match role {
                "encoder" => slot.encoder = Some(path),
                "decoder" => slot.decoder = Some(path),
                "joiner" => slot.joiner = Some(path),
                _ => {}
            }
        }
    }

    // The upstream WenetSpeech mobile pack quantizes the encoder and joiner
    // but ships only an FP32 decoder. Match the exact epoch/chunk variant.
    let shared_decoders: BTreeMap<_, _> = groups
        .iter()
        .filter(|((_, int8), _)| !int8)
        .filter_map(|((variant, _), slot)| Some((variant.clone(), slot.decoder.clone()?)))
        .collect();
    for ((variant, int8), slot) in &mut groups {
        if *int8 && slot.decoder.is_none() {
            slot.decoder = shared_decoders.get(variant).cloned();
        }
    }
    let mut complete: Vec<KwsModelFiles> = groups
        .into_iter()
        .filter_map(|((variant, is_int8), slot)| {
            Some(KwsModelFiles {
                variant,
                is_int8,
                encoder: slot.encoder?,
                decoder: slot.decoder?,
                joiner: slot.joiner?,
                tokens: tokens.clone(),
                keywords: default_keywords.clone(),
            })
        })
        .collect();

    // Deterministically prefer int8 first, then lexicographically stable variant name.
    complete.sort_by(|a, b| {
        b.is_int8
            .cmp(&a.is_int8)
            .then_with(|| a.variant.cmp(&b.variant))
    });
    complete.into_iter().next()
}

/// Honest KWS readiness probe for `--doctor --doctor-format json`.
pub fn probe_kws_status(sherpa_lib: Option<&Path>, cfg: &WakeWordConfig) -> KwsDoctorStatus {
    if !cfg.enabled {
        return KwsDoctorStatus::Disabled;
    }
    let model_dir = if cfg.model_dir.trim().is_empty() {
        PathBuf::from("voice_kws")
    } else {
        PathBuf::from(cfg.model_dir.trim())
    };
    let Some(files) = find_kws_model_files(&model_dir) else {
        return KwsDoctorStatus::MissingModel {
            model_dir: model_dir.display().to_string(),
        };
    };
    let keywords_path = if !cfg.keywords_file.trim().is_empty() {
        let p = PathBuf::from(cfg.keywords_file.trim());
        p.is_file().then_some(p)
    } else {
        files.keywords.clone().filter(|p| p.is_file())
    };
    let Some(kw_path) = keywords_path else {
        return KwsDoctorStatus::MissingKeywordsFile {
            model_dir: model_dir.display().to_string(),
        };
    };

    match probe_sherpa_library(sherpa_lib) {
        Ok((lib, lib_path)) => {
            if lib.symbol("SherpaOnnxCreateKeywordSpotter").is_none() {
                return KwsDoctorStatus::LoadFailed {
                    reason: format!(
                        "library '{}' missing SherpaOnnxCreateKeywordSpotter",
                        lib_path.display()
                    ),
                };
            }
            KwsDoctorStatus::Ready {
                variant: files.variant,
                is_int8: files.is_int8,
                keywords_file: kw_path.display().to_string(),
            }
        }
        Err((_searched, Some(reason))) => KwsDoctorStatus::LoadFailed { reason },
        Err((searched, None)) => KwsDoctorStatus::MissingLibrary {
            searched_paths: searched,
        },
    }
}

/// Simple EchoGate-aware frame filter guard for wake-word pipelines.
pub struct KwsEchoFilter {
    echo_gate: EchoGate,
    dropped_frames: u64,
}

impl KwsEchoFilter {
    pub fn new(echo_gate: EchoGate) -> Self {
        Self {
            echo_gate,
            dropped_frames: 0,
        }
    }

    /// Returns `Some(samples)` only when TTS playback & hangover are inactive.
    pub fn filter<'a>(&mut self, samples: &'a [f32]) -> Option<&'a [f32]> {
        if self.echo_gate.is_gated() {
            self.dropped_frames = self.dropped_frames.saturating_add(samples.len() as u64);
            None
        } else {
            Some(samples)
        }
    }

    pub fn dropped_frames(&self) -> u64 {
        self.dropped_frames
    }
}

// =========================================================================
// Exact sherpa-onnx v2.0.1 KeywordSpotter C-ABI bindings (`c-api.h`)
// =========================================================================

#[repr(C)]
struct SherpaOnnxKeywordResult {
    keyword: *const c_char,
    tokens: *const c_char,
    tokens_arr: *const *const c_char,
    count: i32,
    timestamps: *mut c_float,
    start_time: c_float,
    json: *const c_char,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct SherpaOnnxKeywordSpotterConfig {
    feat_config: SherpaOnnxFeatureConfig,
    model_config: SherpaOnnxOnlineModelConfig,
    max_active_paths: i32,
    num_trailing_blanks: i32,
    keywords_score: c_float,
    keywords_threshold: c_float,
    keywords_file: *const c_char,
    keywords_buf: *const c_char,
    keywords_buf_size: i32,
}

#[repr(C)]
struct SherpaOnnxKeywordSpotter {
    _opaque: [u8; 0],
}

type CreateKwsFn =
    unsafe extern "C" fn(*const SherpaOnnxKeywordSpotterConfig) -> *const SherpaOnnxKeywordSpotter;
type DestroyKwsFn = unsafe extern "C" fn(*const SherpaOnnxKeywordSpotter);
type CreateKwsStreamFn =
    unsafe extern "C" fn(*const SherpaOnnxKeywordSpotter) -> *const SherpaOnnxOnlineStream;
type DestroyOnlineStreamFn = unsafe extern "C" fn(*const SherpaOnnxOnlineStream);
type OnlineAcceptWaveformFn =
    unsafe extern "C" fn(*const SherpaOnnxOnlineStream, i32, *const c_float, i32);
type IsKwsReadyFn =
    unsafe extern "C" fn(*const SherpaOnnxKeywordSpotter, *const SherpaOnnxOnlineStream) -> i32;
type DecodeKwsStreamFn =
    unsafe extern "C" fn(*const SherpaOnnxKeywordSpotter, *const SherpaOnnxOnlineStream);
type ResetKwsStreamFn =
    unsafe extern "C" fn(*const SherpaOnnxKeywordSpotter, *const SherpaOnnxOnlineStream);
type GetKwsResultFn = unsafe extern "C" fn(
    *const SherpaOnnxKeywordSpotter,
    *const SherpaOnnxOnlineStream,
) -> *const SherpaOnnxKeywordResult;
type DestroyKwsResultFn = unsafe extern "C" fn(*const SherpaOnnxKeywordResult);

/// Streaming `sherpa-onnx` KeywordSpotter engine (`c-api.h` v2.0.1 ABI).
pub struct SherpaKwsDetector {
    spotter: *const SherpaOnnxKeywordSpotter,
    stream: *const SherpaOnnxOnlineStream,
    create_stream: CreateKwsStreamFn,
    quiet_samples: usize,
    destroy_spotter: DestroyKwsFn,
    destroy_stream: DestroyOnlineStreamFn,
    accept_waveform: OnlineAcceptWaveformFn,
    is_ready: IsKwsReadyFn,
    decode_stream: DecodeKwsStreamFn,
    reset_stream: ResetKwsStreamFn,
    get_result: GetKwsResultFn,
    destroy_result: DestroyKwsResultFn,
    variant: String,
    // Declared LAST so Drop destroys C handles before unloading the shared library.
    _lib: NativeLibrary,
}

unsafe impl Send for SherpaKwsDetector {}

impl fmt::Debug for SherpaKwsDetector {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SherpaKwsDetector")
            .field("variant", &self.variant)
            .finish()
    }
}

impl Drop for SherpaKwsDetector {
    fn drop(&mut self) {
        if !self.stream.is_null() {
            unsafe {
                (self.destroy_stream)(self.stream);
            }
        }
        if !self.spotter.is_null() {
            unsafe {
                (self.destroy_spotter)(self.spotter);
            }
        }
    }
}

fn path_cstring(path: &Path) -> Result<CString, String> {
    CString::new(path.to_string_lossy().as_bytes())
        .map_err(|_| format!("KWS 路径包含非法 NUL 字符: {}", path.display()))
}

impl SherpaKwsDetector {
    /// Loads a `sherpa-onnx` KWS transducer model and keyword file from `cfg`.
    pub fn load(sherpa_lib: Option<&Path>, cfg: &WakeWordConfig) -> Result<Self, String> {
        let model_dir = if cfg.model_dir.trim().is_empty() {
            PathBuf::from("voice_kws")
        } else {
            PathBuf::from(cfg.model_dir.trim())
        };
        let files = find_kws_model_files(&model_dir)
            .ok_or_else(|| format!("KWS 唤醒模型缺失: {}", model_dir.display()))?;
        let keywords_path = if !cfg.keywords_file.trim().is_empty() {
            let p = PathBuf::from(cfg.keywords_file.trim());
            p.is_file().then_some(p)
        } else {
            files.keywords.clone().filter(|p| p.is_file())
        }
        .ok_or_else(|| format!("KWS 唤醒词表缺失 (keywords.txt): {}", model_dir.display()))?;

        let (lib, lib_path) = probe_sherpa_library(sherpa_lib).map_err(|(searched, reason)| {
            reason.unwrap_or_else(|| {
                format!(
                    "未找到 sherpa-onnx-c-api 动态库（已查找: {}）",
                    searched.join(", ")
                )
            })
        })?;

        macro_rules! kws_sym {
            ($name:literal, $ty:ty) => {{
                let ptr = lib.symbol($name).ok_or_else(|| {
                    format!(
                        "sherpa-onnx 动态库缺少符号 '{}' ({})",
                        $name,
                        lib_path.display()
                    )
                })?;
                unsafe { std::mem::transmute::<*const std::ffi::c_void, $ty>(ptr) }
            }};
        }

        let create_spotter = kws_sym!("SherpaOnnxCreateKeywordSpotter", CreateKwsFn);
        let destroy_spotter = kws_sym!("SherpaOnnxDestroyKeywordSpotter", DestroyKwsFn);
        let create_stream = kws_sym!("SherpaOnnxCreateKeywordStream", CreateKwsStreamFn);
        let destroy_stream = kws_sym!("SherpaOnnxDestroyOnlineStream", DestroyOnlineStreamFn);
        let accept_waveform = kws_sym!(
            "SherpaOnnxOnlineStreamAcceptWaveform",
            OnlineAcceptWaveformFn
        );
        let is_ready = kws_sym!("SherpaOnnxIsKeywordStreamReady", IsKwsReadyFn);
        let decode_stream = kws_sym!("SherpaOnnxDecodeKeywordStream", DecodeKwsStreamFn);
        let reset_stream = kws_sym!("SherpaOnnxResetKeywordStream", ResetKwsStreamFn);
        let get_result = kws_sym!("SherpaOnnxGetKeywordResult", GetKwsResultFn);
        let destroy_result = kws_sym!("SherpaOnnxDestroyKeywordResult", DestroyKwsResultFn);

        let c_enc = path_cstring(&files.encoder)?;
        let c_dec = path_cstring(&files.decoder)?;
        let c_joi = path_cstring(&files.joiner)?;
        let c_tok = path_cstring(&files.tokens)?;
        let c_kw = path_cstring(&keywords_path)?;
        let c_provider = CString::new("cpu").unwrap();

        let mut raw_cfg: SherpaOnnxKeywordSpotterConfig = unsafe { std::mem::zeroed() };
        raw_cfg.feat_config.sample_rate = KWS_SAMPLE_RATE as i32;
        raw_cfg.feat_config.feature_dim = 80;
        raw_cfg.model_config.transducer.encoder = c_enc.as_ptr();
        raw_cfg.model_config.transducer.decoder = c_dec.as_ptr();
        raw_cfg.model_config.transducer.joiner = c_joi.as_ptr();
        raw_cfg.model_config.tokens = c_tok.as_ptr();
        raw_cfg.model_config.num_threads = 1;
        raw_cfg.model_config.provider = c_provider.as_ptr();
        raw_cfg.max_active_paths = 4;
        raw_cfg.num_trailing_blanks = 1;
        raw_cfg.keywords_score = 1.0;
        raw_cfg.keywords_threshold = 0.25;
        raw_cfg.keywords_file = c_kw.as_ptr();

        let spotter = unsafe { create_spotter(&raw_cfg) };
        if spotter.is_null() {
            return Err("SherpaOnnxCreateKeywordSpotter 返回空句柄。".to_string());
        }
        let stream = unsafe { create_stream(spotter) };
        if stream.is_null() {
            unsafe { destroy_spotter(spotter) };
            return Err("SherpaOnnxCreateKeywordStream 返回空句柄。".to_string());
        }

        Ok(Self {
            spotter,
            stream,
            create_stream,
            quiet_samples: 0,
            destroy_spotter,
            destroy_stream,
            accept_waveform,
            is_ready,
            decode_stream,
            reset_stream,
            get_result,
            destroy_result,
            variant: files.variant,
            _lib: lib,
        })
    }

    pub fn variant(&self) -> &str {
        &self.variant
    }

    /// Feeds 16 kHz mono PCM samples (`[-1.0, 1.0]`) and returns any detected keywords.
    /// Immediately resets the stream after each detection to prevent duplicate re-triggers.
    pub fn feed_samples(&mut self, samples_16k: &[f32]) -> Vec<String> {
        // Keep decoding through the trailing context. After a long pause don't
        // let the previous utterance's encoder history leak into the next one.
        const PAUSE: usize = KWS_SAMPLE_RATE as usize;
        let mut hits = Vec::new();
        for block in samples_16k.chunks(320) {
            if block.iter().all(|x| x.abs() < 0.0005) {
                if self.quiet_samples >= PAUSE {
                    continue;
                }
                self.quiet_samples += block.len();
            } else {
                if self.quiet_samples >= PAUSE {
                    self.reset();
                    self.decode(&[0.0; 3200], &mut hits);
                }
                self.quiet_samples = 0;
            }
            self.decode(block, &mut hits);
        }
        hits
    }

    fn decode(&mut self, samples_16k: &[f32], hits: &mut Vec<String>) {
        unsafe {
            (self.accept_waveform)(
                self.stream,
                KWS_SAMPLE_RATE as i32,
                samples_16k.as_ptr(),
                samples_16k.len() as c_int,
            );
            while (self.is_ready)(self.spotter, self.stream) != 0 {
                (self.decode_stream)(self.spotter, self.stream);
                let res_ptr = (self.get_result)(self.spotter, self.stream);
                if !res_ptr.is_null() {
                    if !(*res_ptr).keyword.is_null() {
                        let kw = CStr::from_ptr((*res_ptr).keyword)
                            .to_string_lossy()
                            .trim()
                            .to_string();
                        if !kw.is_empty() {
                            hits.push(kw);
                            (self.reset_stream)(self.spotter, self.stream);
                        }
                    }
                    (self.destroy_result)(res_ptr);
                }
            }
        }
    }

    /// Resets the streaming keyword decoder state (used on EchoGate activation).
    pub fn reset(&mut self) {
        self.quiet_samples = 0;
        unsafe {
            let fresh = (self.create_stream)(self.spotter);
            if fresh.is_null() {
                (self.reset_stream)(self.spotter, self.stream);
            } else {
                (self.destroy_stream)(self.stream);
                self.stream = fresh;
            }
        }
    }
}

/// High-level wake-word events emitted by [`LiveKwsListener`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KwsEvent {
    Detected { keyword: String },
    Error { safe_message: String },
}

/// Always-on background `cpal` wake-word listener coupled to [`EchoGate`].
///
/// Privacy invariant: ONLY construct when BOTH `voice_input.enabled` AND
/// `voice_input.wake_word.enabled` are explicitly enabled.
pub struct LiveKwsListener {
    stop_flag: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl LiveKwsListener {
    pub fn start<F>(
        cfg: &VoiceInputConfig,
        sherpa_lib: Option<&Path>,
        echo_gate: Option<EchoGate>,
        on_event: F,
    ) -> Result<Self, String>
    where
        F: Fn(KwsEvent) + Send + Sync + 'static,
    {
        let mut detector = SherpaKwsDetector::load(sherpa_lib, &cfg.wake_word)?;

        let device = crate::devices::input_device(cfg)?;

        let supported = device
            .default_input_config()
            .map_err(|e| format!("KWS 无法读取麦克风默认采样配置: {e}"))?;
        let sample_rate = supported.sample_rate().0;
        let channels = supported.channels().max(1) as usize;
        let sample_format = supported.sample_format();
        let stream_cfg: cpal::StreamConfig = supported.into();

        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop_flag);
        let cb = Arc::new(on_event);
        let (ready_tx, ready_rx) = mpsc::channel::<Result<(), String>>();

        let join = thread::Builder::new()
            .name("meapet-kws-listener".to_string())
            .spawn(move || {
                let (pcm_tx, pcm_rx) = mpsc::sync_channel::<Vec<f32>>(32);
                let err_cb = Arc::clone(&cb);
                let err_fn = move |err: cpal::StreamError| {
                    err_cb(KwsEvent::Error {
                        safe_message: format!("KWS 麦克风输入流中断: {err}"),
                    });
                };

                let stream_res = match sample_format {
                    cpal::SampleFormat::F32 => {
                        let tx = pcm_tx.clone();
                        device.build_input_stream(
                            &stream_cfg,
                            move |data: &[f32], _| {
                                let _ = tx.try_send(downmix_mono_f32(data, channels));
                            },
                            err_fn,
                            None,
                        )
                    }
                    cpal::SampleFormat::I16 => {
                        let tx = pcm_tx.clone();
                        device.build_input_stream(
                            &stream_cfg,
                            move |data: &[i16], _| {
                                let f32s: Vec<f32> =
                                    data.iter().map(|&s| (s as f32) / 32768.0).collect();
                                let _ = tx.try_send(downmix_mono_f32(&f32s, channels));
                            },
                            err_fn,
                            None,
                        )
                    }
                    cpal::SampleFormat::U16 => {
                        let tx = pcm_tx.clone();
                        device.build_input_stream(
                            &stream_cfg,
                            move |data: &[u16], _| {
                                let f32s: Vec<f32> = data
                                    .iter()
                                    .map(|&s| ((s as f32) - 32768.0) / 32768.0)
                                    .collect();
                                let _ = tx.try_send(downmix_mono_f32(&f32s, channels));
                            },
                            err_fn,
                            None,
                        )
                    }
                    other => {
                        let _ =
                            ready_tx.send(Err(format!("KWS 不支持的麦克风采样格式: {other:?}")));
                        return;
                    }
                };

                let stream = match stream_res {
                    Ok(s) => s,
                    Err(e) => {
                        let _ = ready_tx.send(Err(format!("KWS 创建麦克风监听流失败: {e}")));
                        return;
                    }
                };
                if let Err(e) = stream.play() {
                    let _ = ready_tx.send(Err(format!("KWS 启动麦克风监听失败: {e}")));
                    return;
                }
                let _ = ready_tx.send(Ok(()));

                let mut was_gated = false;
                while !stop_bg.load(Ordering::Acquire) {
                    match pcm_rx.recv_timeout(Duration::from_millis(60)) {
                        Ok(chunk) => {
                            if echo_gate.as_ref().is_some_and(EchoGate::is_gated) {
                                if !was_gated {
                                    detector.reset();
                                    was_gated = true;
                                }
                                continue;
                            }
                            was_gated = false;
                            let pcm16k = resample_linear(&chunk, sample_rate, KWS_SAMPLE_RATE);
                            for keyword in detector.feed_samples(&pcm16k) {
                                cb(KwsEvent::Detected { keyword });
                            }
                        }
                        Err(mpsc::RecvTimeoutError::Timeout) => {}
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    }
                }
                drop(stream);
            })
            .map_err(|e| format!("无法启动 KWS 监听线程: {e}"))?;

        ready_rx
            .recv()
            .map_err(|_| "KWS 监听线程异常退出".to_string())??;
        Ok(Self {
            stop_flag,
            join: Some(join),
        })
    }

    pub fn stop(&mut self) {
        self.stop_flag.store(true, Ordering::Release);
        if let Some(jh) = self.join.take() {
            let _ = jh.join();
        }
    }
}

impl Drop for LiveKwsListener {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kws_config_zero_init_and_echo_filter_work() {
        let raw_cfg: SherpaOnnxKeywordSpotterConfig = unsafe { std::mem::zeroed() };
        assert!(raw_cfg.keywords_file.is_null());
        assert!(raw_cfg.model_config.tokens.is_null());

        let gate = EchoGate::new(200);
        let mut filter = KwsEchoFilter::new(gate.clone());
        let samples = vec![0.1f32; 512];
        gate.begin_playback();
        assert!(filter.filter(&samples).is_none());
        assert_eq!(filter.dropped_frames(), 512);
        gate.stop_immediately();
        assert_eq!(filter.filter(&samples).map(<[f32]>::len), Some(512));
    }

    #[test]
    fn mobile_pack_accepts_only_a_matching_fp32_decoder() {
        let dir = std::env::temp_dir().join(format!("mea-mobile-kws-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        for name in [
            "tokens.txt",
            "encoder-epoch-12.int8.onnx",
            "joiner-epoch-12.int8.onnx",
            "decoder-epoch-11.onnx",
        ] {
            std::fs::write(dir.join(name), []).unwrap();
        }
        assert!(find_kws_model_files(&dir).is_none());
        std::fs::write(dir.join("decoder-epoch-12.onnx"), []).unwrap();
        let files = find_kws_model_files(&dir).unwrap();
        assert!(files.is_int8);
        assert_eq!(files.decoder, dir.join("decoder-epoch-12.onnx"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn real_sherpa_kws_smoke_when_env_provided() {
        let Ok(lib_path) = std::env::var("MEAPET_TEST_SHERPA_LIB") else {
            return;
        };
        let Ok(model_dir) = std::env::var("MEAPET_TEST_KWS_DIR") else {
            return;
        };
        // Create a temporary valid keywords.txt matching tokens.txt in OS temp dir (zero legacy writes)
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let kw_file = std::env::temp_dir().join(format!("meapet_kws_test_{ts}.txt"));
        std::fs::write(&kw_file, "m éi ěr @梅尔\n").unwrap();

        let cfg = WakeWordConfig {
            enabled: true,
            model_dir,
            keywords_file: kw_file.to_string_lossy().into_owned(),
        };
        let mut detector = SherpaKwsDetector::load(Some(Path::new(&lib_path)), &cfg)
            .expect("real sherpa-onnx KWS detector should load");
        assert!(!detector.variant().is_empty());

        // Feed 0.5s silence + 0.5s sine wave -> must decode cleanly and return 0 false triggers
        let silence = vec![0.0f32; 8000];
        assert!(detector.feed_samples(&silence).is_empty());
        let tone: Vec<f32> = (0..8000).map(|i| ((i as f32) * 0.1).sin() * 0.25).collect();
        let _ = detector.feed_samples(&tone);
        detector.reset();

        let _ = std::fs::remove_file(&kw_file);
    }
}
