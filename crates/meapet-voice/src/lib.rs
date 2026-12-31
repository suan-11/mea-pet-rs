//! Headless full-duplex voice input building blocks for MeaPet (`docs/voice-duplex.zh-CN.md`):
//! - Silero VAD (`sherpa-onnx` dynamic C API + deterministic energy fallback) coupled to [`EchoGate`]
//! - Variant-safe KWS wake-word discovery & EchoGate filter
//! - Global Push-to-Talk hotkey parser, safety gate, and Windows `RegisterHotKey` polling
//! - Honest `cpal` microphone input enumeration & `--doctor --doctor-format json` diagnostics
//!
//! Strictly UI-free: zero `winit`, `tauri`, OpenGL, or WebView dependencies.

pub mod asr;
mod devices;
pub mod dynlib;
pub mod kws;
pub mod pipeline;
pub mod ptt;
pub mod vad;

use std::path::Path;

use cpal::traits::{DeviceTrait, HostTrait};
use meapet_audio::EchoGate;
use meapet_config::VoiceInputConfig;
use serde::{Deserialize, Serialize};

pub use asr::{
    build_asr_backend, clean_asr_transcript, discover_asr_model_files, encode_pcm16_wav,
    probe_asr_status, resample_linear, AsrBackend, AsrDoctorStatus, AsrModelLayout,
    OpenAiCompatibleAsrBackend, SherpaOnnxAsrBackend, MIN_ASR_SAMPLES_16K,
};
pub use devices::input_device_names;
pub use kws::{
    find_kws_model_files, probe_kws_status, KwsDoctorStatus, KwsEchoFilter, KwsEvent,
    KwsModelFiles, LiveKwsListener, SherpaKwsDetector,
};
pub use pipeline::{LiveVoiceSession, VoicePipelineEvent, VoicePipelineProcessor};
pub use ptt::{
    hotkey_is_safe, parse_hotkey, probe_ptt_status, GlobalPushToTalk, ParsedHotkey,
    PttDoctorStatus, PttEvent,
};
pub use vad::{
    build_vad_backend, probe_vad_status, validate_vad_params, EnergyVadBackend,
    SherpaSileroVadBackend, VadBackend, VadDoctorStatus, VadSegmenter, VOICE_VAD_SAMPLE_RATE,
    VOICE_VAD_WINDOW,
};

/// Enumerated microphone input device summary.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputDeviceSummary {
    pub count: usize,
    pub default_device: Option<String>,
}

/// Probes available audio input devices without blocking or opening active streams.
pub fn probe_input_devices() -> InputDeviceSummary {
    let host = cpal::default_host();
    let count = host.input_devices().map(|iter| iter.count()).unwrap_or(0);
    let default_device = host.default_input_device().and_then(|d| d.name().ok());
    InputDeviceSummary {
        count,
        default_device,
    }
}

/// Honest voice full-duplex diagnostics snapshot for `--doctor --doctor-format json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VoiceDoctorReport {
    pub enabled: bool,
    pub mode: String,
    pub echo_gate_tail_ms: u64,
    pub echo_gated_now: bool,
    pub input_devices: InputDeviceSummary,
    pub vad: VadDoctorStatus,
    pub asr: AsrDoctorStatus,
    pub wake_word: KwsDoctorStatus,
    pub ptt: PttDoctorStatus,
}

/// Builds a unified, honest [`VoiceDoctorReport`] from [`VoiceInputConfig`] and live [`EchoGate`].
pub fn probe_voice_doctor(
    cfg: &VoiceInputConfig,
    fallback_sherpa_lib: Option<&Path>,
    echo_gate: Option<&EchoGate>,
) -> VoiceDoctorReport {
    let explicit_lib = if !cfg.sherpa_library_path.trim().is_empty() {
        Some(Path::new(cfg.sherpa_library_path.trim()))
    } else {
        fallback_sherpa_lib
    };
    VoiceDoctorReport {
        enabled: cfg.enabled,
        mode: cfg.mode.clone(),
        echo_gate_tail_ms: cfg.echo_gate_tail_ms,
        echo_gated_now: echo_gate.map(EchoGate::is_gated).unwrap_or(false),
        input_devices: probe_input_devices(),
        vad: probe_vad_status(explicit_lib, &cfg.vad),
        asr: probe_asr_status(explicit_lib, &cfg.asr),
        wake_word: probe_kws_status(explicit_lib, &cfg.wake_word),
        ptt: probe_ptt_status(&cfg.ptt_hotkey),
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::*;

    fn make_tone_samples(freq_hz: f32, amplitude: f32, num_samples: usize) -> Vec<f32> {
        let two_pi_f = std::f32::consts::TAU * freq_hz / (VOICE_VAD_SAMPLE_RATE as f32);
        (0..num_samples)
            .map(|i| ((i as f32) * two_pi_f).sin() * amplitude)
            .collect()
    }

    #[test]
    fn echo_gate_suppresses_self_playback_while_ungated_triggers_vad() {
        // 1. Background low-level noise -> 0 segments
        let noise = make_tone_samples(50.0, 0.005, VOICE_VAD_SAMPLE_RATE as usize);
        let mut vad_noise =
            VadSegmenter::new(Box::new(EnergyVadBackend::new(0.08, 0.1, 0.15, 10.0)), None);
        assert!(vad_noise.feed_samples(&noise).is_empty());
        assert!(vad_noise.flush().is_empty());

        // 2. Loud speech + silence with EchoGate ACTIVE -> MUST produce 0 segments & drop frames
        let gate = EchoGate::new(300);
        gate.begin_playback();
        let mut speech = make_tone_samples(440.0, 0.4, 8000); // 0.5 s speech
        speech.extend(vec![0.0f32; 4800]); // 0.3 s silence

        let mut vad_gated = VadSegmenter::new(
            Box::new(EnergyVadBackend::new(0.08, 0.1, 0.15, 10.0)),
            Some(gate.clone()),
        );
        assert!(vad_gated.feed_samples(&speech).is_empty());
        assert!(vad_gated.flush().is_empty());
        assert_eq!(vad_gated.dropped_frames(), speech.len() as u64);

        // 3. Control arm (EchoGate OFF) -> MUST trigger >= 1 segment (proves VAD works!)
        gate.stop_immediately();
        let segs = vad_gated.feed_samples(&speech);
        assert!(!segs.is_empty(), "ungated speech must segment cleanly");
    }

    #[test]
    fn kws_discovery_groups_by_variant_never_mixing_epochs_and_prefers_int8() {
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("meapet_kws_var_{ts}"));
        fs::create_dir_all(&dir).unwrap();

        fs::write(dir.join("tokens.txt"), "a 1\n").unwrap();
        // Incomplete epoch-99 (missing joiner) + complete epoch-12 (both fp32 and int8)
        fs::write(dir.join("encoder-epoch-99-avg-1.onnx"), b"e99").unwrap();
        fs::write(dir.join("decoder-epoch-99-avg-1.onnx"), b"d99").unwrap();

        fs::write(dir.join("encoder-epoch-12-avg-2.onnx"), b"e12").unwrap();
        fs::write(dir.join("decoder-epoch-12-avg-2.onnx"), b"d12").unwrap();
        fs::write(dir.join("joiner-epoch-12-avg-2.onnx"), b"j12").unwrap();

        fs::write(dir.join("encoder-epoch-12-avg-2.int8.onnx"), b"e12i").unwrap();
        fs::write(dir.join("decoder-epoch-12-avg-2.int8.onnx"), b"d12i").unwrap();
        fs::write(dir.join("joiner-epoch-12-avg-2.int8.onnx"), b"j12i").unwrap();

        let found = find_kws_model_files(&dir).expect("should find complete epoch-12 int8");
        assert_eq!(found.variant, "epoch-12-avg-2");
        assert!(found.is_int8);
        assert!(found
            .encoder
            .to_string_lossy()
            .contains("epoch-12-avg-2.int8"));
        assert!(found
            .decoder
            .to_string_lossy()
            .contains("epoch-12-avg-2.int8"));
        assert!(found
            .joiner
            .to_string_lossy()
            .contains("epoch-12-avg-2.int8"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn ptt_hotkey_parser_validates_modifiers_and_rejects_bare_keys() {
        let p = parse_hotkey("Ctrl+Alt+F9").unwrap();
        assert_eq!(p.modifiers, ptt::MOD_CONTROL | ptt::MOD_ALT);
        assert_eq!(p.virtual_key, 0x78);
        assert!(hotkey_is_safe("Ctrl+Shift+Space"));

        // Bare key without modifiers MUST be rejected as unsafe
        assert!(!hotkey_is_safe("A"));
        assert!(!hotkey_is_safe("Space"));
        assert!(parse_hotkey("Ctrl+A+B").is_err());
        assert!(parse_hotkey("Ctrl+").is_err());
    }
}
