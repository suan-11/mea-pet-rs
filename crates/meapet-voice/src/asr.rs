//! Headless ASR (Automatic Speech Recognition) backends for MeaPet (Phase 3B).
//!
//! Supports:
//! - Offline `sherpa-onnx` ASR model discovery (SenseVoice / Whisper / Zipformer Transducer)
//!   with dynamic C API loading and `SIL` token cleanup.
//! - OpenAI-compatible HTTP `/audio/transcriptions` (Whisper / SenseVoice / FunASR servers)
//!   via pure-Rust multipart WAV upload (zero extra crates, `Debug` masks API keys).
//! - Pure-Rust 16-bit PCM WAV encoder & linear resampler to 16 kHz.

use std::collections::BTreeMap;
use std::ffi::{CStr, CString};
use std::fmt;
use std::fs;
use std::os::raw::{c_char, c_float, c_int};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use meapet_config::VoiceAsrConfig;
use serde::{Deserialize, Serialize};
use url::Url;

use crate::dynlib::{probe_sherpa_library, NativeLibrary};
use crate::vad::VOICE_VAD_SAMPLE_RATE;

/// Minimum speech duration in samples (0.25 s at 16 kHz) below which ASR is skipped.
pub const MIN_ASR_SAMPLES_16K: usize = (VOICE_VAD_SAMPLE_RATE as usize) / 4;

/// Discovered offline sherpa-onnx ASR model layout.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "arch", rename_all = "snake_case")]
pub enum AsrModelLayout {
    SenseVoice {
        model: PathBuf,
        tokens: PathBuf,
        is_int8: bool,
    },
    Whisper {
        encoder: PathBuf,
        decoder: PathBuf,
        tokens: PathBuf,
        is_int8: bool,
    },
    ZipformerTransducer {
        encoder: PathBuf,
        decoder: PathBuf,
        joiner: PathBuf,
        tokens: PathBuf,
        is_int8: bool,
    },
}

/// Honest diagnostics for ASR readiness in `--doctor --doctor-format json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum AsrDoctorStatus {
    Ready { provider: String, detail: String },
    MissingLibrary { searched_paths: Vec<String> },
    MissingModel { path: String },
    MissingEndpoint { reason: String },
    LoadFailed { reason: String },
}

/// Cleans `SIL` tokens and excess whitespace from ASR output.
pub fn clean_asr_transcript(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for token in raw.split_whitespace() {
        if token.eq_ignore_ascii_case("SIL") {
            continue;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(token);
    }
    out.replace("SIL", "").trim().to_string()
}

/// Resamples mono f32 audio linearly from `src_rate` to `dst_rate`.
pub fn resample_linear(samples: &[f32], src_rate: u32, dst_rate: u32) -> Vec<f32> {
    if samples.is_empty() || src_rate == 0 || dst_rate == 0 || src_rate == dst_rate {
        return samples.to_vec();
    }
    let out_len = ((samples.len() as f64) * (dst_rate as f64) / (src_rate as f64))
        .round()
        .max(1.0) as usize;
    if out_len == 1 || samples.len() == 1 {
        return vec![samples[0]; out_len];
    }
    let scale = (samples.len() - 1) as f64 / (out_len - 1) as f64;
    let mut out = Vec::with_capacity(out_len);
    for i in 0..out_len {
        let pos = (i as f64) * scale;
        let idx = (pos.floor() as usize).min(samples.len() - 1);
        let next = (idx + 1).min(samples.len() - 1);
        let frac = (pos - (idx as f64)) as f32;
        out.push(samples[idx] * (1.0 - frac) + samples[next] * frac);
    }
    out
}

/// Encodes mono f32 samples `[-1.0, 1.0]` as a standard 16-bit PCM RIFF/WAVE buffer in memory.
pub fn encode_pcm16_wav(samples: &[f32], sample_rate: u32) -> Vec<u8> {
    let data_bytes = (samples.len() * 2) as u32;
    let riff_size = 36u32.saturating_add(data_bytes);
    let byte_rate = sample_rate.saturating_mul(2);

    let mut buf = Vec::with_capacity(44 + samples.len() * 2);
    buf.extend_from_slice(b"RIFF");
    buf.extend_from_slice(&riff_size.to_le_bytes());
    buf.extend_from_slice(b"WAVE");
    buf.extend_from_slice(b"fmt ");
    buf.extend_from_slice(&16u32.to_le_bytes()); // PCM chunk size
    buf.extend_from_slice(&1u16.to_le_bytes()); // PCM format
    buf.extend_from_slice(&1u16.to_le_bytes()); // mono
    buf.extend_from_slice(&sample_rate.to_le_bytes());
    buf.extend_from_slice(&byte_rate.to_le_bytes());
    buf.extend_from_slice(&2u16.to_le_bytes()); // block align
    buf.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    buf.extend_from_slice(b"data");
    buf.extend_from_slice(&data_bytes.to_le_bytes());
    for &s in samples {
        let clamped = if s.is_finite() {
            s.clamp(-1.0, 1.0)
        } else {
            0.0
        };
        let v = (clamped * 32767.0).round() as i16;
        buf.extend_from_slice(&v.to_le_bytes());
    }
    buf
}

/// Discovers an offline sherpa-onnx ASR model inside `model_dir` (preferring `precision`).
pub fn discover_asr_model_files(
    model_dir: &Path,
    precision: &str,
) -> Result<AsrModelLayout, String> {
    if !model_dir.is_dir() {
        return Err(format!("ASR 模型目录不存在: {}", model_dir.display()));
    }
    let prefer_int8 = !precision.trim().eq_ignore_ascii_case("fp32");
    let entries: Vec<PathBuf> = fs::read_dir(model_dir)
        .map_err(|e| format!("无法读取 ASR 模型目录: {e}"))?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file())
        .collect();

    let find_name = |pred: &dyn Fn(&str) -> bool| -> Option<PathBuf> {
        let mut matches: Vec<PathBuf> = entries
            .iter()
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .map(|n| pred(&n.to_ascii_lowercase()))
                    .unwrap_or(false)
            })
            .cloned()
            .collect();
        matches.sort();
        if prefer_int8 {
            if let Some(i8) = matches.iter().find(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .map(|n| n.to_ascii_lowercase().contains(".int8.onnx"))
                    .unwrap_or(false)
            }) {
                return Some(i8.clone());
            }
        } else if let Some(fp) = matches.iter().find(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .map(|n| !n.to_ascii_lowercase().contains(".int8.onnx"))
                .unwrap_or(false)
        }) {
            return Some(fp.clone());
        }
        matches.into_iter().next()
    };

    let tokens = find_name(&|n| n == "tokens.txt" || n.ends_with("-tokens.txt"))
        .ok_or_else(|| format!("ASR 模型目录缺少 tokens.txt: {}", model_dir.display()))?;

    // 1. SenseVoice (`model.int8.onnx` or `model.onnx`)
    if let Some(model) = find_name(&|n| n == "model.int8.onnx" || n == "model.onnx") {
        let is_int8 = model
            .to_string_lossy()
            .to_ascii_lowercase()
            .contains(".int8.onnx");
        return Ok(AsrModelLayout::SenseVoice {
            model,
            tokens,
            is_int8,
        });
    }

    // 2. Zipformer Transducer (`encoder*.onnx`, `decoder*.onnx`, `joiner*.onnx`),
    // grouped by epoch/variant key so components from different epochs are NEVER mixed,
    // while allowing same-epoch mixed precision (e.g. official int8 encoder/joiner + fp32 decoder).
    if let Some((enc, dec, joi, is_int8)) = find_zipformer_transducer_files(&entries, prefer_int8) {
        return Ok(AsrModelLayout::ZipformerTransducer {
            encoder: enc,
            decoder: dec,
            joiner: joi,
            tokens,
            is_int8,
        });
    }

    // 3. Whisper (`*encoder*.onnx` + `*decoder*.onnx`)
    let w_enc = find_name(&|n| n.contains("encoder") && n.ends_with(".onnx"));
    let w_dec = find_name(&|n| n.contains("decoder") && n.ends_with(".onnx"));
    if let (Some(enc), Some(dec)) = (w_enc, w_dec) {
        let is_int8 = enc
            .to_string_lossy()
            .to_ascii_lowercase()
            .contains(".int8.onnx");
        return Ok(AsrModelLayout::Whisper {
            encoder: enc,
            decoder: dec,
            tokens,
            is_int8,
        });
    }

    Err(format!(
        "在 {} 中未找到有效的 SenseVoice / Whisper / Zipformer ONNX 模型文件",
        model_dir.display()
    ))
}

#[derive(Default)]
struct PrecisionPair {
    int8: Option<PathBuf>,
    fp32: Option<PathBuf>,
}

impl PrecisionPair {
    fn pick(&self, prefer_int8: bool) -> Option<(PathBuf, bool)> {
        if prefer_int8 {
            self.int8
                .clone()
                .map(|p| (p, true))
                .or_else(|| self.fp32.clone().map(|p| (p, false)))
        } else {
            self.fp32
                .clone()
                .map(|p| (p, false))
                .or_else(|| self.int8.clone().map(|p| (p, true)))
        }
    }
}

#[derive(Default)]
struct ZipformerVariantSlot {
    encoder: PrecisionPair,
    decoder: PrecisionPair,
    joiner: PrecisionPair,
}

fn parse_transducer_component(file_name: &str) -> Option<(&'static str, String, bool)> {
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

fn find_zipformer_transducer_files(
    entries: &[PathBuf],
    prefer_int8: bool,
) -> Option<(PathBuf, PathBuf, PathBuf, bool)> {
    let mut groups: BTreeMap<String, ZipformerVariantSlot> = BTreeMap::new();
    for path in entries {
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if let Some((role, variant, is_int8)) = parse_transducer_component(name) {
            let slot = groups.entry(variant).or_default();
            let pair = match role {
                "encoder" => &mut slot.encoder,
                "decoder" => &mut slot.decoder,
                "joiner" => &mut slot.joiner,
                _ => continue,
            };
            if is_int8 {
                pair.int8 = Some(path.clone());
            } else {
                pair.fp32 = Some(path.clone());
            }
        }
    }

    let mut candidates: Vec<(usize, String, PathBuf, PathBuf, PathBuf, bool)> = groups
        .into_iter()
        .filter_map(|(variant, slot)| {
            let (enc, enc_i8) = slot.encoder.pick(prefer_int8)?;
            let (dec, dec_i8) = slot.decoder.pick(prefer_int8)?;
            let (joi, joi_i8) = slot.joiner.pick(prefer_int8)?;
            let matched = usize::from(enc_i8 == prefer_int8)
                + usize::from(dec_i8 == prefer_int8)
                + usize::from(joi_i8 == prefer_int8);
            let is_int8 = enc_i8 || joi_i8;
            Some((matched, variant, enc, dec, joi, is_int8))
        })
        .collect();

    // Prefer the variant that best matches requested precision, then lexicographically stable name.
    candidates.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    candidates
        .into_iter()
        .next()
        .map(|(_, _, enc, dec, joi, is_int8)| (enc, dec, joi, is_int8))
}

/// Honest probe for ASR readiness (`--doctor --doctor-format json`).
pub fn probe_asr_status(sherpa_lib: Option<&Path>, asr_cfg: &VoiceAsrConfig) -> AsrDoctorStatus {
    let provider = asr_cfg.provider.trim().to_ascii_lowercase();
    if provider == "openai_compatible" || provider == "http" || provider == "cloud" {
        let base = asr_cfg.api_base.trim();
        if base.is_empty() {
            return AsrDoctorStatus::MissingEndpoint {
                reason: "未配置语音识别接口地址 (voice_input.asr.api_base)".to_string(),
            };
        }
        match Url::parse(base) {
            Ok(u) if matches!(u.scheme(), "http" | "https") && u.host_str().is_some() => {
                AsrDoctorStatus::Ready {
                    provider: "openai_compatible".to_string(),
                    detail: format!("model={} base={}", asr_cfg.model, base),
                }
            }
            _ => AsrDoctorStatus::LoadFailed {
                reason: "voice_input.asr.api_base 不是合法的 http(s) URL".to_string(),
            },
        }
    } else {
        let dir = asr_cfg.model_dir.trim();
        if dir.is_empty() {
            return AsrDoctorStatus::MissingModel {
                path: "voice_asr/".to_string(),
            };
        }
        let layout = match discover_asr_model_files(Path::new(dir), &asr_cfg.precision) {
            Ok(l) => l,
            Err(_) => {
                return AsrDoctorStatus::MissingModel {
                    path: dir.to_string(),
                };
            }
        };
        match probe_sherpa_library(sherpa_lib) {
            Ok((lib, lib_path)) => {
                let has_offline = lib.symbol("SherpaOnnxCreateOfflineRecognizer").is_some();
                let has_online = lib.symbol("SherpaOnnxCreateOnlineRecognizer").is_some();
                if !has_offline && !has_online {
                    return AsrDoctorStatus::LoadFailed {
                        reason: format!(
                            "library '{}' missing sherpa-onnx recognizer symbols",
                            lib_path.display()
                        ),
                    };
                }
                let arch = match layout {
                    AsrModelLayout::SenseVoice { is_int8, .. } => {
                        format!("sensevoice({})", if is_int8 { "int8" } else { "fp32" })
                    }
                    AsrModelLayout::Whisper { is_int8, .. } => {
                        format!("whisper({})", if is_int8 { "int8" } else { "fp32" })
                    }
                    AsrModelLayout::ZipformerTransducer { is_int8, .. } => {
                        format!("zipformer({})", if is_int8 { "int8" } else { "fp32" })
                    }
                };
                AsrDoctorStatus::Ready {
                    provider: "sherpa_onnx".to_string(),
                    detail: arch,
                }
            }
            Err((searched_paths, Some(reason))) => AsrDoctorStatus::LoadFailed {
                reason: format!("{reason} (searched: {})", searched_paths.join(", ")),
            },
            Err((searched_paths, None)) => AsrDoctorStatus::MissingLibrary { searched_paths },
        }
    }
}

/// Pluggable speech-to-text backend.
pub trait AsrBackend: Send + Sync {
    fn transcribe(&self, samples: &[f32], sample_rate: u32) -> Result<String, String>;

    fn transcribe_vad_segment(&self, pcm16k: &[f32]) -> Result<String, String> {
        self.transcribe(pcm16k, VOICE_VAD_SAMPLE_RATE)
    }
}

/// OpenAI-compatible HTTP `/audio/transcriptions` ASR backend (works with OpenAI Whisper,
/// Groq Whisper, local `faster-whisper-server`, FunASR / SenseVoice OpenAI proxies).
pub struct OpenAiCompatibleAsrBackend {
    endpoint: String,
    api_key: String,
    model: String,
    language: String,
}

impl fmt::Debug for OpenAiCompatibleAsrBackend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OpenAiCompatibleAsrBackend")
            .field("endpoint", &self.endpoint)
            .field("api_key", &if self.api_key.is_empty() { "" } else { "***" })
            .field("model", &self.model)
            .field("language", &self.language)
            .finish()
    }
}

impl OpenAiCompatibleAsrBackend {
    pub fn new(
        api_base: &str,
        api_key: impl Into<String>,
        model: impl Into<String>,
        language: impl Into<String>,
    ) -> Result<Self, String> {
        let trimmed = api_base.trim().trim_end_matches('/');
        let parsed =
            Url::parse(trimmed).map_err(|_| "ASR 接口地址不是合法的 http(s) URL".to_string())?;
        if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
            return Err("ASR 接口地址必须使用 http 或 https 协议".to_string());
        }
        let endpoint = if trimmed.ends_with("/audio/transcriptions") {
            trimmed.to_string()
        } else if trimmed.ends_with("/v1") {
            format!("{trimmed}/audio/transcriptions")
        } else {
            format!("{trimmed}/v1/audio/transcriptions")
        };
        let model_str = model.into();
        Ok(Self {
            endpoint,
            api_key: api_key.into().trim().to_string(),
            model: if model_str.trim().is_empty() {
                "whisper-1".to_string()
            } else {
                model_str.trim().to_string()
            },
            language: normalize_asr_language_hint(&language.into(), false),
        })
    }
}

impl AsrBackend for OpenAiCompatibleAsrBackend {
    fn transcribe(&self, samples: &[f32], sample_rate: u32) -> Result<String, String> {
        let pcm16k = resample_linear(samples, sample_rate, VOICE_VAD_SAMPLE_RATE);
        if pcm16k.len() < MIN_ASR_SAMPLES_16K {
            return Ok(String::new());
        }
        let wav_bytes = encode_pcm16_wav(&pcm16k, VOICE_VAD_SAMPLE_RATE);

        let boundary = "----MeaPetAsrBoundary7MA4YWxkTrZu0gW";
        let mut body = Vec::with_capacity(wav_bytes.len() + 512);
        // model field
        body.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"model\"\r\n\r\n{}\r\n",
                self.model
            )
            .as_bytes(),
        );
        if !self.language.is_empty() {
            body.extend_from_slice(
                format!(
                    "--{boundary}\r\nContent-Disposition: form-data; name=\"language\"\r\n\r\n{}\r\n",
                    self.language
                )
                .as_bytes(),
            );
        }
        // audio file part
        body.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"speech.wav\"\r\nContent-Type: audio/wav\r\n\r\n"
            )
            .as_bytes(),
        );
        body.extend_from_slice(&wav_bytes);
        body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());

        let client = reqwest::blocking::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(|e| format!("无法创建 ASR HTTP 客户端: {e}"))?;
        let mut req = client
            .post(&self.endpoint)
            .header(
                "Content-Type",
                format!("multipart/form-data; boundary={boundary}"),
            )
            .body(body);
        if !self.api_key.is_empty() {
            req = req.bearer_auth(&self.api_key);
        }
        let resp = req.send().map_err(|e| format!("ASR 网络请求失败: {e}"))?;
        let status = resp.status();
        let text = resp.text().unwrap_or_default();
        if !status.is_success() {
            return Err(format!("ASR 服务返回 HTTP {}", status.as_u16()));
        }
        if let Ok(json) = serde_json::from_str::<serde_json::Value>(&text) {
            if let Some(t) = json.get("text").and_then(serde_json::Value::as_str) {
                return Ok(clean_asr_transcript(t));
            }
        }
        Ok(clean_asr_transcript(&text))
    }
}

// =========================================================================
// Exact sherpa-onnx v2.0.1 C-ABI bindings (`sherpa-onnx/c-api/c-api.h`)
// =========================================================================

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct SherpaOnnxFeatureConfig {
    pub(crate) sample_rate: i32,
    pub(crate) feature_dim: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct SherpaOnnxOnlineCtcFstDecoderConfig {
    graph: *const c_char,
    max_active: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct SherpaOnnxOfflineCtcFstDecoderConfig {
    graph: *const c_char,
    max_active: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct SherpaOnnxHomophoneReplacerConfig {
    dict_dir: *const c_char,
    lexicon: *const c_char,
    rule_fsts: *const c_char,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct SherpaOnnxOnlineTransducerModelConfig {
    pub(crate) encoder: *const c_char,
    pub(crate) decoder: *const c_char,
    pub(crate) joiner: *const c_char,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct SherpaOnnxOnlineParaformerModelConfig {
    pub(crate) encoder: *const c_char,
    pub(crate) decoder: *const c_char,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct SherpaOnnxOnlineZipformer2CtcModelConfig {
    pub(crate) model: *const c_char,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct SherpaOnnxOnlineNemoCtcModelConfig {
    pub(crate) model: *const c_char,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct SherpaOnnxOnlineToneCtcModelConfig {
    pub(crate) model: *const c_char,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct SherpaOnnxOnlineModelConfig {
    pub(crate) transducer: SherpaOnnxOnlineTransducerModelConfig,
    pub(crate) paraformer: SherpaOnnxOnlineParaformerModelConfig,
    pub(crate) zipformer2_ctc: SherpaOnnxOnlineZipformer2CtcModelConfig,
    pub(crate) tokens: *const c_char,
    pub(crate) num_threads: i32,
    pub(crate) provider: *const c_char,
    pub(crate) debug: i32,
    pub(crate) model_type: *const c_char,
    pub(crate) modeling_unit: *const c_char,
    pub(crate) bpe_vocab: *const c_char,
    pub(crate) tokens_buf: *const c_char,
    pub(crate) tokens_buf_size: i32,
    pub(crate) nemo_ctc: SherpaOnnxOnlineNemoCtcModelConfig,
    pub(crate) t_one_ctc: SherpaOnnxOnlineToneCtcModelConfig,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct SherpaOnnxOnlineRecognizerConfig {
    feat_config: SherpaOnnxFeatureConfig,
    model_config: SherpaOnnxOnlineModelConfig,
    decoding_method: *const c_char,
    max_active_paths: i32,
    enable_endpoint: i32,
    rule1_min_trailing_silence: c_float,
    rule2_min_trailing_silence: c_float,
    rule3_min_utterance_length: c_float,
    hotwords_file: *const c_char,
    hotwords_score: c_float,
    ctc_fst_decoder_config: SherpaOnnxOnlineCtcFstDecoderConfig,
    rule_fsts: *const c_char,
    rule_fars: *const c_char,
    blank_penalty: c_float,
    hotwords_buf: *const c_char,
    hotwords_buf_size: i32,
    hr: SherpaOnnxHomophoneReplacerConfig,
}

#[repr(C)]
struct SherpaOnnxOnlineRecognizerResult {
    text: *const c_char,
    tokens: *const c_char,
    tokens_arr: *const *const c_char,
    timestamps: *mut c_float,
    count: i32,
    json: *const c_char,
}

#[repr(C)]
struct SherpaOnnxOnlineRecognizer {
    _opaque: [u8; 0],
}

#[repr(C)]
pub(crate) struct SherpaOnnxOnlineStream {
    _opaque: [u8; 0],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct SherpaOnnxOfflineTransducerModelConfig {
    encoder: *const c_char,
    decoder: *const c_char,
    joiner: *const c_char,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct SherpaOnnxOfflineParaformerModelConfig {
    model: *const c_char,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct SherpaOnnxOfflineNemoEncDecCtcModelConfig {
    model: *const c_char,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct SherpaOnnxOfflineWhisperModelConfig {
    encoder: *const c_char,
    decoder: *const c_char,
    language: *const c_char,
    task: *const c_char,
    tail_paddings: i32,
    enable_token_timestamps: i32,
    enable_segment_timestamps: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct SherpaOnnxOfflineCanaryModelConfig {
    encoder: *const c_char,
    decoder: *const c_char,
    src_lang: *const c_char,
    tgt_lang: *const c_char,
    use_pnc: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct SherpaOnnxOfflineCohereTranscribeModelConfig {
    encoder: *const c_char,
    decoder: *const c_char,
    language: *const c_char,
    use_punct: i32,
    use_itn: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct SherpaOnnxOfflineFireRedAsrModelConfig {
    encoder: *const c_char,
    decoder: *const c_char,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct SherpaOnnxOfflineFireRedAsrCtcModelConfig {
    model: *const c_char,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct SherpaOnnxOfflineMoonshineModelConfig {
    preprocessor: *const c_char,
    encoder: *const c_char,
    uncached_decoder: *const c_char,
    cached_decoder: *const c_char,
    merged_decoder: *const c_char,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct SherpaOnnxOfflineTdnnModelConfig {
    model: *const c_char,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct SherpaOnnxOfflineLMConfig {
    model: *const c_char,
    scale: c_float,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct SherpaOnnxOfflineSenseVoiceModelConfig {
    model: *const c_char,
    language: *const c_char,
    use_itn: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct SherpaOnnxOfflineDolphinModelConfig {
    model: *const c_char,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct SherpaOnnxOfflineZipformerCtcModelConfig {
    model: *const c_char,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct SherpaOnnxOfflineWenetCtcModelConfig {
    model: *const c_char,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct SherpaOnnxOfflineOmnilingualAsrCtcModelConfig {
    model: *const c_char,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct SherpaOnnxOfflineFunASRNanoModelConfig {
    encoder_adaptor: *const c_char,
    llm: *const c_char,
    embedding: *const c_char,
    tokenizer: *const c_char,
    system_prompt: *const c_char,
    user_prompt: *const c_char,
    max_new_tokens: i32,
    temperature: c_float,
    top_p: c_float,
    seed: i32,
    language: *const c_char,
    itn: i32,
    hotwords: *const c_char,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct SherpaOnnxOfflineQwen3ASRModelConfig {
    conv_frontend: *const c_char,
    encoder: *const c_char,
    decoder: *const c_char,
    tokenizer: *const c_char,
    max_total_len: i32,
    max_new_tokens: i32,
    temperature: c_float,
    top_p: c_float,
    seed: i32,
    hotwords: *const c_char,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct SherpaOnnxOfflineMedAsrCtcModelConfig {
    model: *const c_char,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct SherpaOnnxOfflineModelConfig {
    transducer: SherpaOnnxOfflineTransducerModelConfig,
    paraformer: SherpaOnnxOfflineParaformerModelConfig,
    nemo_ctc: SherpaOnnxOfflineNemoEncDecCtcModelConfig,
    whisper: SherpaOnnxOfflineWhisperModelConfig,
    tdnn: SherpaOnnxOfflineTdnnModelConfig,
    tokens: *const c_char,
    num_threads: i32,
    debug: i32,
    provider: *const c_char,
    model_type: *const c_char,
    modeling_unit: *const c_char,
    bpe_vocab: *const c_char,
    telespeech_ctc: *const c_char,
    sense_voice: SherpaOnnxOfflineSenseVoiceModelConfig,
    moonshine: SherpaOnnxOfflineMoonshineModelConfig,
    fire_red_asr: SherpaOnnxOfflineFireRedAsrModelConfig,
    dolphin: SherpaOnnxOfflineDolphinModelConfig,
    zipformer_ctc: SherpaOnnxOfflineZipformerCtcModelConfig,
    canary: SherpaOnnxOfflineCanaryModelConfig,
    wenet_ctc: SherpaOnnxOfflineWenetCtcModelConfig,
    omnilingual: SherpaOnnxOfflineOmnilingualAsrCtcModelConfig,
    medasr: SherpaOnnxOfflineMedAsrCtcModelConfig,
    funasr_nano: SherpaOnnxOfflineFunASRNanoModelConfig,
    fire_red_asr_ctc: SherpaOnnxOfflineFireRedAsrCtcModelConfig,
    qwen3_asr: SherpaOnnxOfflineQwen3ASRModelConfig,
    cohere_transcribe: SherpaOnnxOfflineCohereTranscribeModelConfig,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct SherpaOnnxOfflineRecognizerConfig {
    feat_config: SherpaOnnxFeatureConfig,
    model_config: SherpaOnnxOfflineModelConfig,
    lm_config: SherpaOnnxOfflineLMConfig,
    decoding_method: *const c_char,
    max_active_paths: i32,
    hotwords_file: *const c_char,
    hotwords_score: c_float,
    rule_fsts: *const c_char,
    rule_fars: *const c_char,
    blank_penalty: c_float,
    hr: SherpaOnnxHomophoneReplacerConfig,
    ctc_fst_decoder_config: SherpaOnnxOfflineCtcFstDecoderConfig,
}

#[repr(C)]
struct SherpaOnnxOfflineRecognizerResult {
    text: *const c_char,
    timestamps: *mut c_float,
    count: i32,
    tokens: *const c_char,
    tokens_arr: *const *const c_char,
    json: *const c_char,
    lang: *const c_char,
    emotion: *const c_char,
    event: *const c_char,
    durations: *mut c_float,
    ys_log_probs: *mut c_float,
    segment_timestamps: *const c_float,
    segment_durations: *const c_float,
    segment_texts: *const c_char,
    segment_texts_arr: *const *const c_char,
    segment_count: i32,
}

#[repr(C)]
struct SherpaOnnxOfflineRecognizer {
    _opaque: [u8; 0],
}

#[repr(C)]
struct SherpaOnnxOfflineStream {
    _opaque: [u8; 0],
}

type CreateOnlineRecFn = unsafe extern "C" fn(
    *const SherpaOnnxOnlineRecognizerConfig,
) -> *const SherpaOnnxOnlineRecognizer;
type DestroyOnlineRecFn = unsafe extern "C" fn(*const SherpaOnnxOnlineRecognizer);
type CreateOnlineStreamFn =
    unsafe extern "C" fn(*const SherpaOnnxOnlineRecognizer) -> *const SherpaOnnxOnlineStream;
type DestroyOnlineStreamFn = unsafe extern "C" fn(*const SherpaOnnxOnlineStream);
type OnlineAcceptWaveformFn =
    unsafe extern "C" fn(*const SherpaOnnxOnlineStream, i32, *const c_float, i32);
type OnlineInputFinishedFn = unsafe extern "C" fn(*const SherpaOnnxOnlineStream);
type OnlineIsReadyFn =
    unsafe extern "C" fn(*const SherpaOnnxOnlineRecognizer, *const SherpaOnnxOnlineStream) -> i32;
type OnlineDecodeStreamFn =
    unsafe extern "C" fn(*const SherpaOnnxOnlineRecognizer, *const SherpaOnnxOnlineStream);
type OnlineGetResultFn = unsafe extern "C" fn(
    *const SherpaOnnxOnlineRecognizer,
    *const SherpaOnnxOnlineStream,
) -> *const SherpaOnnxOnlineRecognizerResult;
type OnlineDestroyResultFn = unsafe extern "C" fn(*const SherpaOnnxOnlineRecognizerResult);

type CreateOfflineRecFn = unsafe extern "C" fn(
    *const SherpaOnnxOfflineRecognizerConfig,
) -> *const SherpaOnnxOfflineRecognizer;
type DestroyOfflineRecFn = unsafe extern "C" fn(*const SherpaOnnxOfflineRecognizer);
type CreateOfflineStreamFn =
    unsafe extern "C" fn(*const SherpaOnnxOfflineRecognizer) -> *const SherpaOnnxOfflineStream;
type DestroyOfflineStreamFn = unsafe extern "C" fn(*const SherpaOnnxOfflineStream);
type OfflineAcceptWaveformFn =
    unsafe extern "C" fn(*const SherpaOnnxOfflineStream, i32, *const c_float, i32);
type OfflineDecodeStreamFn =
    unsafe extern "C" fn(*const SherpaOnnxOfflineRecognizer, *const SherpaOnnxOfflineStream);
type OfflineGetResultFn = unsafe extern "C" fn(
    *const SherpaOnnxOfflineStream,
) -> *const SherpaOnnxOfflineRecognizerResult;
type OfflineDestroyResultFn = unsafe extern "C" fn(*const SherpaOnnxOfflineRecognizerResult);

struct OnlineSherpaEngine {
    handle: *const SherpaOnnxOnlineRecognizer,
    destroy: DestroyOnlineRecFn,
    create_stream: CreateOnlineStreamFn,
    destroy_stream: DestroyOnlineStreamFn,
    accept_waveform: OnlineAcceptWaveformFn,
    input_finished: OnlineInputFinishedFn,
    is_ready: OnlineIsReadyFn,
    decode_stream: OnlineDecodeStreamFn,
    get_result: OnlineGetResultFn,
    destroy_result: OnlineDestroyResultFn,
}

unsafe impl Send for OnlineSherpaEngine {}

impl Drop for OnlineSherpaEngine {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe {
                (self.destroy)(self.handle);
            }
        }
    }
}

impl OnlineSherpaEngine {
    fn transcribe(&self, pcm16k: &[f32]) -> Result<String, String> {
        let stream = unsafe { (self.create_stream)(self.handle) };
        if stream.is_null() {
            return Err("SherpaOnnxCreateOnlineStream 返回空句柄。".to_string());
        }
        // Feed full utterance + input_finished WITHOUT extra trailing silence padding
        // (matching legacy meapet/voice/engine.py: padding silence causes Zipformer repetition).
        unsafe {
            (self.accept_waveform)(
                stream,
                VOICE_VAD_SAMPLE_RATE as i32,
                pcm16k.as_ptr(),
                pcm16k.len() as c_int,
            );
            (self.input_finished)(stream);
            while (self.is_ready)(self.handle, stream) != 0 {
                (self.decode_stream)(self.handle, stream);
            }
            let res_ptr = (self.get_result)(self.handle, stream);
            let text = if !res_ptr.is_null() && !(*res_ptr).text.is_null() {
                CStr::from_ptr((*res_ptr).text)
                    .to_string_lossy()
                    .into_owned()
            } else {
                String::new()
            };
            if !res_ptr.is_null() {
                (self.destroy_result)(res_ptr);
            }
            (self.destroy_stream)(stream);
            Ok(clean_asr_transcript(&text))
        }
    }
}

struct OfflineSherpaEngine {
    handle: *const SherpaOnnxOfflineRecognizer,
    destroy: DestroyOfflineRecFn,
    create_stream: CreateOfflineStreamFn,
    destroy_stream: DestroyOfflineStreamFn,
    accept_waveform: OfflineAcceptWaveformFn,
    decode_stream: OfflineDecodeStreamFn,
    get_result: OfflineGetResultFn,
    destroy_result: OfflineDestroyResultFn,
}

unsafe impl Send for OfflineSherpaEngine {}

impl Drop for OfflineSherpaEngine {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe {
                (self.destroy)(self.handle);
            }
        }
    }
}

impl OfflineSherpaEngine {
    fn transcribe(&self, pcm16k: &[f32]) -> Result<String, String> {
        let stream = unsafe { (self.create_stream)(self.handle) };
        if stream.is_null() {
            return Err("SherpaOnnxCreateOfflineStream 返回空句柄。".to_string());
        }
        unsafe {
            (self.accept_waveform)(
                stream,
                VOICE_VAD_SAMPLE_RATE as i32,
                pcm16k.as_ptr(),
                pcm16k.len() as c_int,
            );
            (self.decode_stream)(self.handle, stream);
            let res_ptr = (self.get_result)(stream);
            let text = if !res_ptr.is_null() && !(*res_ptr).text.is_null() {
                CStr::from_ptr((*res_ptr).text)
                    .to_string_lossy()
                    .into_owned()
            } else {
                String::new()
            };
            if !res_ptr.is_null() {
                (self.destroy_result)(res_ptr);
            }
            (self.destroy_stream)(stream);
            Ok(clean_asr_transcript(&text))
        }
    }
}

enum SherpaAsrInner {
    Online(OnlineSherpaEngine),
    Offline(OfflineSherpaEngine),
}

/// Dynamic `sherpa-onnx` local ASR backend supporting SenseVoice, Whisper, and
/// streaming/offline Zipformer Transducer models (`c-api.h` v2.0.1 ABI).
pub struct SherpaOnnxAsrBackend {
    // Field drop order is top-to-bottom: `engine` MUST drop BEFORE `_lib` unloads the DLL/SO!
    engine: Mutex<SherpaAsrInner>,
    arch_label: String,
    _lib: NativeLibrary,
}

impl fmt::Debug for SherpaOnnxAsrBackend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SherpaOnnxAsrBackend")
            .field("arch", &self.arch_label)
            .finish()
    }
}

fn path_to_cstring(path: &Path) -> Result<CString, String> {
    CString::new(path.to_string_lossy().as_bytes())
        .map_err(|_| format!("模型路径包含非法 NUL 字符: {}", path.display()))
}

fn normalize_asr_language_hint(language: &str, allow_auto: bool) -> String {
    let trimmed = language.trim().to_ascii_lowercase();
    if trimmed.is_empty() || trimmed == "auto" {
        return if allow_auto {
            "auto".to_string()
        } else {
            String::new()
        };
    }
    let short = trimmed
        .split(['-', '_'])
        .next()
        .unwrap_or("")
        .trim()
        .to_string();
    match short.as_str() {
        "zh" | "en" | "ja" | "ko" | "yue" => short,
        _ if allow_auto => "auto".to_string(),
        _ => short,
    }
}

macro_rules! load_sherpa_sym {
    ($lib:expr, $lib_path:expr, $name:literal, $ty:ty) => {{
        let ptr = $lib.symbol($name).ok_or_else(|| {
            format!(
                "sherpa-onnx 动态库缺少符号 '{}' ({})",
                $name,
                $lib_path.display()
            )
        })?;
        unsafe { std::mem::transmute::<*const std::ffi::c_void, $ty>(ptr) }
    }};
}

impl SherpaOnnxAsrBackend {
    /// Loads a local `sherpa-onnx` ASR recognizer from `asr_cfg.model_dir`.
    pub fn load(
        sherpa_lib: Option<&Path>,
        asr_cfg: &VoiceAsrConfig,
        language: &str,
    ) -> Result<Self, String> {
        let dir_str = asr_cfg.model_dir.trim();
        let model_dir = if dir_str.is_empty() {
            PathBuf::from("voice_asr")
        } else {
            PathBuf::from(dir_str)
        };
        let layout = discover_asr_model_files(&model_dir, &asr_cfg.precision)?;
        let (lib, lib_path) = probe_sherpa_library(sherpa_lib).map_err(|(searched, reason)| {
            reason.unwrap_or_else(|| {
                format!(
                    "未找到 sherpa-onnx-c-api 动态库（已查找: {}）",
                    searched.join(", ")
                )
            })
        })?;

        let num_threads = asr_cfg.num_threads.clamp(1, 16);
        let c_provider = CString::new("cpu").unwrap();
        let c_greedy = CString::new("greedy_search").unwrap();

        match layout {
            AsrModelLayout::SenseVoice {
                model,
                tokens,
                is_int8,
            } => {
                let c_model = path_to_cstring(&model)?;
                let c_tokens = path_to_cstring(&tokens)?;
                let c_lang = CString::new(normalize_asr_language_hint(language, true)).unwrap();

                let mut cfg: SherpaOnnxOfflineRecognizerConfig = unsafe { std::mem::zeroed() };
                cfg.feat_config.sample_rate = VOICE_VAD_SAMPLE_RATE as i32;
                cfg.feat_config.feature_dim = 80;
                cfg.model_config.sense_voice.model = c_model.as_ptr();
                cfg.model_config.sense_voice.language = c_lang.as_ptr();
                cfg.model_config.sense_voice.use_itn = 1;
                cfg.model_config.tokens = c_tokens.as_ptr();
                cfg.model_config.num_threads = num_threads;
                cfg.model_config.provider = c_provider.as_ptr();
                cfg.decoding_method = c_greedy.as_ptr();

                let offline = Self::create_offline(&lib, &lib_path, &cfg)?;
                Ok(Self {
                    engine: Mutex::new(SherpaAsrInner::Offline(offline)),
                    arch_label: format!("sensevoice({})", if is_int8 { "int8" } else { "fp32" }),
                    _lib: lib,
                })
            }
            AsrModelLayout::Whisper {
                encoder,
                decoder,
                tokens,
                is_int8,
            } => {
                let c_enc = path_to_cstring(&encoder)?;
                let c_dec = path_to_cstring(&decoder)?;
                let c_tokens = path_to_cstring(&tokens)?;
                let lang_str = normalize_asr_language_hint(language, false);
                let c_lang = CString::new(lang_str).unwrap();
                let c_task = CString::new("transcribe").unwrap();

                let mut cfg: SherpaOnnxOfflineRecognizerConfig = unsafe { std::mem::zeroed() };
                cfg.feat_config.sample_rate = VOICE_VAD_SAMPLE_RATE as i32;
                cfg.feat_config.feature_dim = 80;
                cfg.model_config.whisper.encoder = c_enc.as_ptr();
                cfg.model_config.whisper.decoder = c_dec.as_ptr();
                if !c_lang.as_bytes().is_empty() {
                    cfg.model_config.whisper.language = c_lang.as_ptr();
                }
                cfg.model_config.whisper.task = c_task.as_ptr();
                cfg.model_config.tokens = c_tokens.as_ptr();
                cfg.model_config.num_threads = num_threads;
                cfg.model_config.provider = c_provider.as_ptr();
                cfg.decoding_method = c_greedy.as_ptr();

                let offline = Self::create_offline(&lib, &lib_path, &cfg)?;
                Ok(Self {
                    engine: Mutex::new(SherpaAsrInner::Offline(offline)),
                    arch_label: format!("whisper({})", if is_int8 { "int8" } else { "fp32" }),
                    _lib: lib,
                })
            }
            AsrModelLayout::ZipformerTransducer {
                encoder,
                decoder,
                joiner,
                tokens,
                is_int8,
            } => {
                let c_enc = path_to_cstring(&encoder)?;
                let c_dec = path_to_cstring(&decoder)?;
                let c_joi = path_to_cstring(&joiner)?;
                let c_tokens = path_to_cstring(&tokens)?;

                // 1. Try streaming OnlineRecognizer first (legacy MeaPet default Zipformer model).
                let mut online_cfg: SherpaOnnxOnlineRecognizerConfig =
                    unsafe { std::mem::zeroed() };
                online_cfg.feat_config.sample_rate = VOICE_VAD_SAMPLE_RATE as i32;
                online_cfg.feat_config.feature_dim = 80;
                online_cfg.model_config.transducer.encoder = c_enc.as_ptr();
                online_cfg.model_config.transducer.decoder = c_dec.as_ptr();
                online_cfg.model_config.transducer.joiner = c_joi.as_ptr();
                online_cfg.model_config.tokens = c_tokens.as_ptr();
                online_cfg.model_config.num_threads = num_threads;
                online_cfg.model_config.provider = c_provider.as_ptr();
                online_cfg.decoding_method = c_greedy.as_ptr();

                if let Ok(online) = Self::create_online(&lib, &lib_path, &online_cfg) {
                    return Ok(Self {
                        engine: Mutex::new(SherpaAsrInner::Online(online)),
                        arch_label: format!(
                            "zipformer-online({})",
                            if is_int8 { "int8" } else { "fp32" }
                        ),
                        _lib: lib,
                    });
                }

                // 2. Fallback to non-streaming OfflineRecognizer for offline transducer weights.
                let mut offline_cfg: SherpaOnnxOfflineRecognizerConfig =
                    unsafe { std::mem::zeroed() };
                offline_cfg.feat_config.sample_rate = VOICE_VAD_SAMPLE_RATE as i32;
                offline_cfg.feat_config.feature_dim = 80;
                offline_cfg.model_config.transducer.encoder = c_enc.as_ptr();
                offline_cfg.model_config.transducer.decoder = c_dec.as_ptr();
                offline_cfg.model_config.transducer.joiner = c_joi.as_ptr();
                offline_cfg.model_config.tokens = c_tokens.as_ptr();
                offline_cfg.model_config.num_threads = num_threads;
                offline_cfg.model_config.provider = c_provider.as_ptr();
                offline_cfg.decoding_method = c_greedy.as_ptr();

                let offline = Self::create_offline(&lib, &lib_path, &offline_cfg)?;
                Ok(Self {
                    engine: Mutex::new(SherpaAsrInner::Offline(offline)),
                    arch_label: format!(
                        "zipformer-offline({})",
                        if is_int8 { "int8" } else { "fp32" }
                    ),
                    _lib: lib,
                })
            }
        }
    }

    /// Returns a human-readable identifier of the loaded model architecture.
    pub fn arch_label(&self) -> &str {
        &self.arch_label
    }

    fn create_online(
        lib: &NativeLibrary,
        lib_path: &Path,
        cfg: &SherpaOnnxOnlineRecognizerConfig,
    ) -> Result<OnlineSherpaEngine, String> {
        let create = load_sherpa_sym!(
            lib,
            lib_path,
            "SherpaOnnxCreateOnlineRecognizer",
            CreateOnlineRecFn
        );
        let destroy = load_sherpa_sym!(
            lib,
            lib_path,
            "SherpaOnnxDestroyOnlineRecognizer",
            DestroyOnlineRecFn
        );
        let create_stream = load_sherpa_sym!(
            lib,
            lib_path,
            "SherpaOnnxCreateOnlineStream",
            CreateOnlineStreamFn
        );
        let destroy_stream = load_sherpa_sym!(
            lib,
            lib_path,
            "SherpaOnnxDestroyOnlineStream",
            DestroyOnlineStreamFn
        );
        let accept_waveform = load_sherpa_sym!(
            lib,
            lib_path,
            "SherpaOnnxOnlineStreamAcceptWaveform",
            OnlineAcceptWaveformFn
        );
        let input_finished = load_sherpa_sym!(
            lib,
            lib_path,
            "SherpaOnnxOnlineStreamInputFinished",
            OnlineInputFinishedFn
        );
        let is_ready = load_sherpa_sym!(
            lib,
            lib_path,
            "SherpaOnnxIsOnlineStreamReady",
            OnlineIsReadyFn
        );
        let decode_stream = load_sherpa_sym!(
            lib,
            lib_path,
            "SherpaOnnxDecodeOnlineStream",
            OnlineDecodeStreamFn
        );
        let get_result = load_sherpa_sym!(
            lib,
            lib_path,
            "SherpaOnnxGetOnlineStreamResult",
            OnlineGetResultFn
        );
        let destroy_result = load_sherpa_sym!(
            lib,
            lib_path,
            "SherpaOnnxDestroyOnlineRecognizerResult",
            OnlineDestroyResultFn
        );

        let handle = unsafe { create(cfg) };
        if handle.is_null() {
            return Err("SherpaOnnxCreateOnlineRecognizer 返回空句柄。".to_string());
        }
        Ok(OnlineSherpaEngine {
            handle,
            destroy,
            create_stream,
            destroy_stream,
            accept_waveform,
            input_finished,
            is_ready,
            decode_stream,
            get_result,
            destroy_result,
        })
    }

    fn create_offline(
        lib: &NativeLibrary,
        lib_path: &Path,
        cfg: &SherpaOnnxOfflineRecognizerConfig,
    ) -> Result<OfflineSherpaEngine, String> {
        let create = load_sherpa_sym!(
            lib,
            lib_path,
            "SherpaOnnxCreateOfflineRecognizer",
            CreateOfflineRecFn
        );
        let destroy = load_sherpa_sym!(
            lib,
            lib_path,
            "SherpaOnnxDestroyOfflineRecognizer",
            DestroyOfflineRecFn
        );
        let create_stream = load_sherpa_sym!(
            lib,
            lib_path,
            "SherpaOnnxCreateOfflineStream",
            CreateOfflineStreamFn
        );
        let destroy_stream = load_sherpa_sym!(
            lib,
            lib_path,
            "SherpaOnnxDestroyOfflineStream",
            DestroyOfflineStreamFn
        );
        let accept_waveform = load_sherpa_sym!(
            lib,
            lib_path,
            "SherpaOnnxAcceptWaveformOffline",
            OfflineAcceptWaveformFn
        );
        let decode_stream = load_sherpa_sym!(
            lib,
            lib_path,
            "SherpaOnnxDecodeOfflineStream",
            OfflineDecodeStreamFn
        );
        let get_result = load_sherpa_sym!(
            lib,
            lib_path,
            "SherpaOnnxGetOfflineStreamResult",
            OfflineGetResultFn
        );
        let destroy_result = load_sherpa_sym!(
            lib,
            lib_path,
            "SherpaOnnxDestroyOfflineRecognizerResult",
            OfflineDestroyResultFn
        );

        let handle = unsafe { create(cfg) };
        if handle.is_null() {
            return Err("SherpaOnnxCreateOfflineRecognizer 返回空句柄。".to_string());
        }
        Ok(OfflineSherpaEngine {
            handle,
            destroy,
            create_stream,
            destroy_stream,
            accept_waveform,
            decode_stream,
            get_result,
            destroy_result,
        })
    }
}

impl AsrBackend for SherpaOnnxAsrBackend {
    fn transcribe_vad_segment(&self, pcm16k: &[f32]) -> Result<String, String> {
        if pcm16k.len() < MIN_ASR_SAMPLES_16K {
            return Ok(String::new());
        }
        let guard = self.engine.lock().unwrap_or_else(|e| e.into_inner());
        match &*guard {
            // Silero strips trailing silence. Give the streaming encoder a final
            // window of right context, without padding manual or offline input.
            SherpaAsrInner::Online(eng) => {
                let mut segment = pcm16k.to_vec();
                segment.resize(pcm16k.len() + 5120, 0.0);
                eng.transcribe(&segment)
            }
            SherpaAsrInner::Offline(eng) => eng.transcribe(pcm16k),
        }
    }

    fn transcribe(&self, samples: &[f32], sample_rate: u32) -> Result<String, String> {
        let pcm16k = resample_linear(samples, sample_rate, VOICE_VAD_SAMPLE_RATE);
        if pcm16k.len() < MIN_ASR_SAMPLES_16K {
            return Ok(String::new());
        }
        let guard = self.engine.lock().unwrap_or_else(|e| e.into_inner());
        match &*guard {
            SherpaAsrInner::Online(eng) => eng.transcribe(&pcm16k),
            SherpaAsrInner::Offline(eng) => eng.transcribe(&pcm16k),
        }
    }
}

/// Builds the configured [`AsrBackend`] from [`VoiceAsrConfig`].
pub fn build_asr_backend(
    sherpa_lib: Option<&Path>,
    asr_cfg: &VoiceAsrConfig,
    language: &str,
) -> Result<Box<dyn AsrBackend>, String> {
    let provider = asr_cfg.provider.trim().to_ascii_lowercase();
    if provider == "openai_compatible" || provider == "http" || provider == "cloud" {
        let backend = OpenAiCompatibleAsrBackend::new(
            &asr_cfg.api_base,
            asr_cfg.resolved_api_key(),
            asr_cfg.model.clone(),
            language.to_string(),
        )?;
        return Ok(Box::new(backend));
    }
    let backend = SherpaOnnxAsrBackend::load(sherpa_lib, asr_cfg, language)?;
    Ok(Box::new(backend))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_asr_transcript_strips_sil_tokens_and_encodes_valid_wav() {
        assert_eq!(clean_asr_transcript(" SIL 你好 世界 SIL "), "你好 世界");
        let samples = vec![0.0f32, 0.5, -0.5, 1.0, -1.0];
        let wav = encode_pcm16_wav(&samples, 16_000);
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(wav.len(), 44 + samples.len() * 2);
        assert_eq!(
            meapet_audio::parse_wav_duration_ms(&wav).unwrap(),
            0 // 5 samples at 16 kHz = 0.3ms -> 0ms
        );

        let resampled = resample_linear(&vec![0.25f32; 48_000], 48_000, 16_000);
        assert_eq!(resampled.len(), 16_000);
    }

    #[test]
    fn discovers_sensevoice_and_zipformer_models_respecting_int8_preference() {
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("meapet_asr_disc_{ts}"));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("tokens.txt"), "a 1\n").unwrap();
        fs::write(dir.join("model.onnx"), b"fp32").unwrap();
        fs::write(dir.join("model.int8.onnx"), b"int8").unwrap();

        let layout = discover_asr_model_files(&dir, "int8").unwrap();
        assert!(matches!(
            layout,
            AsrModelLayout::SenseVoice { is_int8: true, .. }
        ));
        let layout_fp = discover_asr_model_files(&dir, "fp32").unwrap();
        assert!(matches!(
            layout_fp,
            AsrModelLayout::SenseVoice { is_int8: false, .. }
        ));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn http_recognition_omits_automatic_language_and_sends_a_short_tag() {
        for (input, expected) in [("auto", ""), ("zh-CN", "zh"), ("ja", "ja")] {
            let backend =
                OpenAiCompatibleAsrBackend::new("http://127.0.0.1", "", "", input).unwrap();
            assert_eq!(backend.language, expected);
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn openai_compatible_asr_transcribes_wav_over_local_http_and_masks_debug_key() {
        use axum::routing::post;
        use axum::Router;
        use tokio::net::TcpListener;

        let app = Router::new().route(
            "/v1/audio/transcriptions",
            post(|body: axum::body::Bytes| async move {
                let text = String::from_utf8_lossy(&body);
                assert!(text.contains("filename=\"speech.wav\""));
                assert!(text.contains("RIFF"));
                "{\"text\":\" SIL 早上好呀梅尔 SIL \"}"
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let backend = OpenAiCompatibleAsrBackend::new(
            &format!("http://{addr}/v1"),
            "sk-secret-asr-key",
            "whisper-1",
            "zh",
        )
        .unwrap();
        let dbg = format!("{backend:?}");
        assert!(!dbg.contains("sk-secret-asr-key"));
        assert!(dbg.contains("***"));

        let tone: Vec<f32> = (0..8000).map(|i| ((i as f32) * 0.1).sin() * 0.3).collect();
        let res = tokio::task::spawn_blocking(move || backend.transcribe(&tone, 16_000))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(res, "早上好呀梅尔");
    }

    #[test]
    fn zipformer_discovery_groups_by_variant_and_allows_mixed_precision() {
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("meapet_asr_zip_{ts}"));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("tokens.txt"), "a 1\n").unwrap();
        // Incomplete epoch-12 (missing joiner) should never mix with epoch-99
        fs::write(dir.join("encoder-epoch-12.int8.onnx"), b"e12").unwrap();
        fs::write(dir.join("decoder-epoch-12.int8.onnx"), b"d12").unwrap();
        // Complete epoch-99 with int8 encoder/joiner + fp32 decoder (official sherpa layout)
        fs::write(dir.join("encoder-epoch-99-avg-1.int8.onnx"), b"e99").unwrap();
        fs::write(dir.join("decoder-epoch-99-avg-1.onnx"), b"d99").unwrap();
        fs::write(dir.join("joiner-epoch-99-avg-1.int8.onnx"), b"j99").unwrap();

        let layout = discover_asr_model_files(&dir, "int8").unwrap();
        match layout {
            AsrModelLayout::ZipformerTransducer {
                encoder,
                decoder,
                joiner,
                is_int8,
                ..
            } => {
                assert!(encoder.to_string_lossy().contains("epoch-99"));
                assert!(decoder.to_string_lossy().contains("epoch-99"));
                assert!(joiner.to_string_lossy().contains("epoch-99"));
                assert!(is_int8);
            }
            other => panic!("expected ZipformerTransducer, got {other:?}"),
        }

        assert_eq!(normalize_asr_language_hint("zh-CN", true), "zh");
        assert_eq!(normalize_asr_language_hint("", true), "auto");
        assert_eq!(normalize_asr_language_hint("", false), "");

        // Zero-init C ABI config sanity check
        let online_cfg: SherpaOnnxOnlineRecognizerConfig = unsafe { std::mem::zeroed() };
        let offline_cfg: SherpaOnnxOfflineRecognizerConfig = unsafe { std::mem::zeroed() };
        assert!(online_cfg.model_config.tokens.is_null());
        assert!(offline_cfg.model_config.tokens.is_null());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn real_sherpa_asr_smoke_when_env_provided() {
        let Ok(lib_path) = std::env::var("MEAPET_TEST_SHERPA_LIB") else {
            return;
        };
        let Ok(model_dir) = std::env::var("MEAPET_TEST_ASR_DIR") else {
            return;
        };
        let cfg = VoiceAsrConfig {
            provider: "sherpa_onnx".to_string(),
            model_dir,
            precision: "int8".to_string(),
            num_threads: 2,
            ..VoiceAsrConfig::default()
        };
        let language = std::env::var("MEAPET_TEST_ASR_LANGUAGE").unwrap_or_else(|_| "zh".into());
        let backend = SherpaOnnxAsrBackend::load(Some(Path::new(&lib_path)), &cfg, &language)
            .expect("real sherpa-onnx ASR backend should load");
        assert!(!backend.arch_label().is_empty());
        // Feed 0.5s silence at 16 kHz: must decode cleanly without crashing
        let silence = vec![0.0f32; 8000];
        let text = backend
            .transcribe(&silence, 16_000)
            .expect("real sherpa-onnx ASR transcribe should succeed");
        assert!(text.len() < 256);
        if let Ok(wav) = std::env::var("MEAPET_TEST_ASR_WAV") {
            let mut reader = hound::WavReader::open(wav).unwrap();
            let spec = reader.spec();
            assert_eq!(spec.channels, 1);
            let samples: Vec<_> = match spec.sample_format {
                hound::SampleFormat::Float => reader.samples::<f32>().map(Result::unwrap).collect(),
                hound::SampleFormat::Int => reader
                    .samples::<i16>()
                    .map(|v| v.unwrap() as f32 / 32768.0)
                    .collect(),
            };
            let text = backend.transcribe(&samples, spec.sample_rate).unwrap();
            eprintln!("Local ASR round trip: {text}");
            assert!(!text.trim().is_empty());
            if let Ok(expected) = std::env::var("MEAPET_TEST_ASR_EXPECT") {
                assert!(text.contains(&expected));
            }
        }
    }
}
