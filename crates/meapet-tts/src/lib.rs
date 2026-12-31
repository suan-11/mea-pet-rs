//! Headless TTS backends and policy router for MeaPet:
//! - [`sherpa`]: Dynamic C-ABI bindings to `sherpa-onnx-c-api` (v2.0.x) for lightweight offline ONNX TTS.
//! - [`gsv`]: Local GPT-SoVITS ONNX inference with a native Rust worker.
//! - [`mimo`]: MiMo cloud TTS HTTP client with mood style prompts and optional voice clone.
//! - [`router`]: Unified TTS policy router & honest `--doctor` aggregator.
//!
//! Strictly UI-free: zero `winit`, `tauri`, graphics, or WebView dependencies.

pub mod gsv;
pub mod mimo;
pub mod router;
pub mod sherpa;
pub mod translation;
mod vits;
pub mod voice_packs;

use serde::{Deserialize, Serialize};

pub use gsv::{
    gsv_language_label, probe_gsv, resolve_reference_audio, GptSovitsBackend, GsvAudioOutput,
    GsvConfig, GsvReferenceAudio, GsvStatus, GSV_INFER_SEED,
};
pub use mimo::{MimoStatus, MimoSynthResult, MimoTtsClient, MimoTtsConfig};
pub use router::{
    non_empty_path, RoutedAudio, TtsDoctorReport, TtsEngineKind, TtsRouter, TtsRouterConfig,
};
pub use translation::{
    voice_text_language_relation, LanguageRelation, TranslationRouterConfig, TranslationService,
};
pub use voice_packs::{inspect_voice_pack_dir, scan_voice_packs, VoicePackInfo};

/// Synthesized mono/multi-channel floating-point audio output ready for `meapet-audio`.
#[derive(Clone, Debug)]
pub struct SynthesizedAudio {
    pub samples: Vec<f32>,
    pub sample_rate: u32,
    pub channels: u16,
    pub duration_ms: u64,
    pub synthesis_ms: u64,
}

impl SynthesizedAudio {
    /// Encodes the floating-point samples into an in-memory 16-bit PCM RIFF/WAVE buffer.
    pub fn to_wav_bytes(&self) -> Vec<u8> {
        encode_pcm_f32_to_wav(&self.samples, self.sample_rate, self.channels)
    }
}

/// Summary metadata for a synthesized utterance (for JSON reports / logs).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SynthesisMetrics {
    pub sample_rate: u32,
    pub num_samples: usize,
    pub duration_ms: u64,
    pub synthesis_ms: u64,
    pub rtf: f64,
}

/// Encodes interleaved `f32` samples (`-1.0..=1.0`) to 16-bit PCM RIFF/WAVE bytes.
pub fn encode_pcm_f32_to_wav(samples: &[f32], sample_rate: u32, channels: u16) -> Vec<u8> {
    let ch = channels.max(1);
    let sr = sample_rate.max(8_000);
    let data_bytes = (samples.len() * 2) as u32;
    let riff_size = 36u32.saturating_add(data_bytes);
    let byte_rate = sr.saturating_mul(u32::from(ch)).saturating_mul(2);
    let block_align = ch.saturating_mul(2);

    let mut out = Vec::with_capacity(44 + data_bytes as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&ch.to_le_bytes());
    out.extend_from_slice(&sr.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&block_align.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_bytes.to_le_bytes());

    for &s in samples {
        let clamped = if s.is_finite() {
            s.clamp(-1.0, 1.0)
        } else {
            0.0
        };
        let q = (clamped * i16::MAX as f32).round() as i16;
        out.extend_from_slice(&q.to_le_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encode_pcm_f32_to_wav_roundtrips_with_meapet_audio_duration_parser() {
        let samples = vec![0.0f32; 22_050]; // 1.0s at 22050 Hz mono
        let wav = encode_pcm_f32_to_wav(&samples, 22_050, 1);
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(meapet_audio::parse_wav_duration_ms(&wav).unwrap(), 1000);
    }
}
