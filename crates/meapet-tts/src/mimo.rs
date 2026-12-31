//! Headless MiMo cloud TTS HTTP client matching legacy `meapet/tts/engines/mimo.py`.
//!
//! Sends `POST {api_base}/chat/completions` with `api-key` header and decodes base64 WAV audio,
//! supporting mood style prompts and optional bounded voice-clone reference audio URIs.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use meapet_audio::parse_wav_info;
use meapet_protocol::canonical_tts_language;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use url::Url;

pub const DEFAULT_MIMO_API_BASE: &str = "https://api.xiaomimimo.com/v1";
pub const DEFAULT_MIMO_MODEL: &str = "mimo-v2.5-tts";
pub const DEFAULT_MIMO_CLONE_MODEL: &str = "mimo-v2.5-tts-clone";
pub const MAX_CLONE_VOICE_URI_BYTES: usize = 10_000_000;

/// Configuration for [`MimoTtsClient`].
#[derive(Clone, Debug)]
pub struct MimoTtsConfig {
    pub api_key: String,
    pub api_base: String,
    pub model: String,
    pub voice: String,
    pub style: String,
    pub voice_clone: bool,
    pub clone_ref: String,
    pub clone_dir: Option<PathBuf>,
    pub reference_audios: BTreeMap<String, String>,
    pub timeout_seconds: u64,
}

impl Default for MimoTtsConfig {
    fn default() -> Self {
        Self {
            api_key: String::new(),
            api_base: DEFAULT_MIMO_API_BASE.to_string(),
            model: DEFAULT_MIMO_MODEL.to_string(),
            voice: "冰糖".to_string(),
            style: String::new(),
            voice_clone: false,
            clone_ref: String::new(),
            clone_dir: None,
            reference_audios: BTreeMap::new(),
            timeout_seconds: 60,
        }
    }
}

/// Honest diagnostic status for MiMo cloud TTS (`--doctor --doctor-format json`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum MimoStatus {
    Ready { api_base: String, model: String },
    MissingApiKey,
    InvalidConfig { reason: String },
}

/// Output of a MiMo cloud TTS synthesis call.
#[derive(Clone, Debug)]
pub struct MimoSynthResult {
    pub wav_bytes: Vec<u8>,
    pub sample_rate: u32,
    pub duration_ms: u64,
    pub synthesis_ms: u64,
}

/// Builds the MiMo TTS mood/style prompt matching legacy `mimo.py::_mimo_style_for_mood`.
pub fn style_prompt_for_mood(fixed_style: &str, mood: &str, segment_style: &str) -> String {
    let fixed = fixed_style.trim();
    let generated: String = segment_style
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(400)
        .collect();

    if !fixed.is_empty() && !generated.is_empty() {
        return format!("{fixed}\n本句表演：{generated}");
    }
    if !generated.is_empty() {
        return generated;
    }
    if !fixed.is_empty() {
        return fixed.to_string();
    }

    match mood.trim().to_ascii_lowercase().as_str() {
        "happy" => "明亮、雀跃的少女声线，语速稍快，句尾上扬，带一点撒娇感。",
        "excited" => "兴奋、元气满满的少女声，语速快，像在分享好消息。",
        "angry" => "生气但不失可爱的少女声，语气短促，略带嗔怒。",
        "annoyed" => "不耐烦的少女声，轻声抱怨，略带毒舌。",
        "sad" => "低落、轻柔的少女声，语速偏慢，带着一点委屈。",
        "melancholy" => "淡淡忧伤的少女声，语速慢，气息轻。",
        "shy" => "害羞的少女声，音量偏小，语速稍慢，带点犹豫。",
        "embarrassed" => "不好意思的少女声，轻声、略结巴、带笑意。",
        "teary" => "带着哭腔的少女声，轻声、断断续续。",
        "soft" => "温柔、贴耳的少女声，语速适中，像在哄人。",
        "wistful" => "若有所思的少女声，轻柔缓慢。",
        _ => "自然、亲切的少女声，语速适中，吐字清晰。",
    }
    .to_string()
}

/// Probes MiMo TTS configuration honestly without making network calls or leaking API keys.
pub fn probe_mimo(cfg: &MimoTtsConfig) -> MimoStatus {
    if cfg.api_key.trim().is_empty() {
        return MimoStatus::MissingApiKey;
    }
    let base = cfg.api_base.trim().trim_end_matches('/');
    match Url::parse(base) {
        Ok(u) if matches!(u.scheme(), "http" | "https") && u.host_str().is_some() => {
            MimoStatus::Ready {
                api_base: base.to_string(),
                model: cfg.model.clone(),
            }
        }
        _ => MimoStatus::InvalidConfig {
            reason: "MiMo api_base 不是合法的 http(s) URL".to_string(),
        },
    }
}

/// Async MiMo cloud TTS HTTP client.
pub struct MimoTtsClient {
    config: MimoTtsConfig,
    http: reqwest::Client,
}

impl MimoTtsClient {
    pub fn new(config: MimoTtsConfig) -> Result<Self, String> {
        let timeout_s = if config.voice_clone {
            config.timeout_seconds.max(120)
        } else {
            config.timeout_seconds.max(15)
        };
        let http = reqwest::Client::builder()
            .no_proxy()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(timeout_s))
            .user_agent("MeaPet-Rust/0.1")
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| format!("failed to build MiMo HTTP client: {e}"))?;
        Ok(Self { config, http })
    }

    pub fn probe(&self) -> MimoStatus {
        probe_mimo(&self.config)
    }

    /// Synthesizes `voice_text` into in-memory WAV bytes.
    pub async fn synthesize(
        &self,
        voice_text: &str,
        voice_language: &str,
        mood: &str,
        style: &str,
    ) -> Result<MimoSynthResult, String> {
        let key = self.config.api_key.trim();
        if key.is_empty() {
            return Err("MiMo TTS 缺少 API Key。".to_string());
        }
        let text = voice_text.trim();
        if text.is_empty() {
            return Err("MiMo TTS 朗读文本为空。".to_string());
        }

        let style_prompt = style_prompt_for_mood(&self.config.style, mood, style);
        let url = format!(
            "{}/chat/completions",
            self.config.api_base.trim().trim_end_matches('/')
        );

        let (model_name, voice_field) = if self.config.voice_clone {
            let ref_path = self.pick_clone_ref(voice_language, mood)?;
            let uri = build_clone_voice_uri(&ref_path)?;
            (DEFAULT_MIMO_CLONE_MODEL.to_string(), uri)
        } else {
            (self.config.model.clone(), self.config.voice.clone())
        };

        let payload = json!({
            "model": model_name,
            "messages": [
                {"role": "user", "content": style_prompt},
                {"role": "assistant", "content": text},
            ],
            "audio": {
                "format": "wav",
                "voice": voice_field,
            },
            "stream": false,
        });

        let started = Instant::now();
        let resp = self
            .http
            .post(&url)
            .header("Content-Type", "application/json")
            .header("api-key", key)
            .json(&payload)
            .send()
            .await
            .map_err(|e| format!("MiMo TTS 网络请求失败: {e}"))?;

        let status = resp.status().as_u16();
        if status != 200 {
            return Err(format!("MiMo TTS 返回 HTTP {status}"));
        }

        let body: Value = resp
            .json()
            .await
            .map_err(|_| "MiMo TTS 响应不是合法 JSON".to_string())?;

        let b64 = body
            .pointer("/choices/0/message/audio/data")
            .or_else(|| body.pointer("/choices/0/message/audio_data"))
            .or_else(|| body.pointer("/audio/data"))
            .and_then(Value::as_str)
            .unwrap_or("");
        if b64.is_empty() {
            return Err("MiMo TTS 响应中未包含 audio.data".to_string());
        }

        let wav_bytes = B64
            .decode(b64)
            .map_err(|_| "MiMo TTS audio.data Base64 解码失败".to_string())?;
        let info = parse_wav_info(&wav_bytes)
            .map_err(|e| format!("MiMo TTS 返回的音频不是有效 WAV: {e}"))?;

        Ok(MimoSynthResult {
            wav_bytes,
            sample_rate: info.sample_rate,
            duration_ms: info.duration_ms,
            synthesis_ms: started.elapsed().as_millis() as u64,
        })
    }

    fn pick_clone_ref(&self, voice_language: &str, mood: &str) -> Result<PathBuf, String> {
        let lang = canonical_tts_language(voice_language);
        // A language-specific recording is an explicit choice, even when
        // its filename has no conventional language prefix.
        if let Some(mapped) = self.config.reference_audios.get(&lang) {
            let path = Path::new(mapped.trim());
            if path.is_file() {
                return Ok(path.to_owned());
            }
        }
        let direct = Path::new(self.config.clone_ref.trim());
        if direct.is_file() && clip_language(direct).is_none_or(|code| code == lang) {
            return Ok(direct.to_owned());
        }
        // Scan only the explicitly configured directory, non-recursively.
        // Do not upload generated utterances, symlink targets or bundled clips.
        if let Some(dir) = self.config.clone_dir.as_ref() {
            if let Some(file) = select_clip(dir, &lang, mood) {
                return Ok(file);
            }
        }
        Err(format!("MiMo 未找到语言 '{lang}' 可用的克隆参考录音。"))
    }
}

fn clip_language(path: &Path) -> Option<&'static str> {
    for part in path.components().rev() {
        let name = part.as_os_str().to_string_lossy().to_ascii_lowercase();
        match name.split_once('_').map(|(key, _)| key) {
            Some("jp" | "ja") => return Some("jp"),
            Some("zh" | "cn") => return Some("zh"),
            Some("en") => return Some("en"),
            _ => {}
        }
    }
    None
}

fn select_clip(dir: &Path, language: &str, mood: &str) -> Option<PathBuf> {
    let mood = mood.trim().to_ascii_lowercase();
    fs::read_dir(dir)
        .ok()?
        .filter_map(Result::ok)
        .filter_map(|entry| {
            if !entry.file_type().ok()?.is_file() {
                return None;
            }
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            if name.starts_with("mea_") || !(name.ends_with(".wav") || name.ends_with(".mp3")) {
                return None;
            }
            let size = entry.metadata().ok()?.len();
            if size < 8192 || size.div_ceil(3) * 4 + 23 > MAX_CLONE_VOICE_URI_BYTES as u64 {
                return None;
            }
            let code = clip_language(&path);
            if code.is_some_and(|c| c != language) {
                return None;
            }
            let rank = (
                code.is_some(),
                name.contains("normal"),
                !mood.is_empty() && name.contains(&mood),
                size,
            );
            Some((rank, path))
        })
        .max()
        .map(|(_, path)| path)
}

fn build_clone_voice_uri(ref_path: &Path) -> Result<String, String> {
    let ext = ref_path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let mime = match ext.as_str() {
        "wav" => "audio/wav",
        "mp3" => "audio/mpeg",
        _ => return Err("MiMo voice-clone 仅支持 WAV/MP3 参考音频。".to_string()),
    };
    let meta = fs::metadata(ref_path).map_err(|e| format!("无法读取参考音频元数据: {e}"))?;
    let raw_len = meta.len() as usize;
    let uri_prefix = format!("data:{mime};base64,");
    let estimated_uri_len = uri_prefix.len() + 4 * raw_len.div_ceil(3);
    if estimated_uri_len > MAX_CLONE_VOICE_URI_BYTES {
        return Err(format!(
            "参考音频编码后超过上限 ({estimated_uri_len} > {MAX_CLONE_VOICE_URI_BYTES} bytes)"
        ));
    }
    let bytes = fs::read(ref_path).map_err(|e| format!("读取参考音频失败: {e}"))?;
    let uri = format!("{uri_prefix}{}", B64.encode(&bytes));
    if uri.len() > MAX_CLONE_VOICE_URI_BYTES {
        return Err("参考音频编码后超过 10 MB 上限".to_string());
    }
    Ok(uri)
}

#[cfg(test)]
mod tests {
    use axum::http::{HeaderMap, StatusCode};
    use axum::routing::post;
    use axum::{Json, Router};
    use meapet_audio::generate_sine_wav;
    use tokio::net::TcpListener;

    use super::*;

    #[tokio::test]
    async fn mimo_tts_client_synthesizes_and_validates_wav_end_to_end() {
        let wav = generate_sine_wav(440.0, 500, 24_000, 0.15);
        let b64 = B64.encode(&wav);

        let app = Router::new().route(
            "/v1/chat/completions",
            post(move |headers: HeaderMap, Json(body): Json<Value>| {
                let b64_resp = b64.clone();
                async move {
                    assert_eq!(
                        headers.get("api-key").and_then(|v| v.to_str().ok()),
                        Some("mimo-test-key")
                    );
                    assert_eq!(body["audio"]["format"], "wav");
                    assert_eq!(body["messages"][1]["content"], "你好呀");
                    (
                        StatusCode::OK,
                        Json(json!({
                            "choices": [{
                                "message": {
                                    "audio": { "data": b64_resp }
                                }
                            }]
                        })),
                    )
                }
            }),
        );

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let cfg = MimoTtsConfig {
            api_key: "mimo-test-key".to_string(),
            api_base: format!("http://{addr}/v1"),
            ..MimoTtsConfig::default()
        };
        assert!(matches!(probe_mimo(&cfg), MimoStatus::Ready { .. }));

        let client = MimoTtsClient::new(cfg).unwrap();
        let res = client
            .synthesize("你好呀", "zh-CN", "happy", "轻快")
            .await
            .unwrap();
        assert_eq!(res.sample_rate, 24_000);
        assert_eq!(res.duration_ms, 500);
        assert_eq!(&res.wav_bytes[0..4], b"RIFF");
    }

    #[tokio::test]
    async fn clone_request_uses_one_matching_recording_and_never_forwards_it_on_redirect() {
        use axum::response::Redirect;
        use std::sync::{Arc, Mutex};
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("mea-mimo-test-{}-{stamp}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let tone = generate_sine_wav(310.0, 300, 24000, 0.1);
        let other = generate_sine_wav(220.0, 400, 24000, 0.1);
        for name in [
            "jp_normal.wav",
            "zh_angry.wav",
            "mea_private.wav",
            "no-language.wav",
        ] {
            fs::write(dir.join(name), &other).unwrap();
        }
        let chinese = dir.join("zh_normal.wav");
        fs::write(&chinese, &tone).unwrap();
        fs::write(dir.join("zh_tiny.wav"), b"RIFF").unwrap();

        let seen = Arc::new(Mutex::new(Vec::new()));
        let received = Arc::clone(&seen);
        let b64 = B64.encode(&tone);
        let app = Router::new()
            .route(
                "/v1/chat/completions",
                post(move |Json(body): Json<Value>| {
                    received.lock().unwrap().push(body);
                    let data = b64.clone();
                    async move { Json(json!({"audio":{"data":data}})) }
                }),
            )
            .route(
                "/redirect/chat/completions",
                post(|| async { Redirect::temporary("/v1/chat/completions") }),
            );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let mut config = MimoTtsConfig {
            api_key: "fixture-only".into(),
            api_base: format!("http://{addr}/v1"),
            voice_clone: true,
            clone_ref: dir.join("jp_normal.wav").display().to_string(),
            clone_dir: Some(dir.clone()),
            ..Default::default()
        };
        let client = MimoTtsClient::new(config.clone()).unwrap();
        assert_eq!(client.pick_clone_ref("zh-CN", "angry").unwrap(), chinese);
        assert_eq!(
            client.pick_clone_ref("ja-JP", "happy").unwrap(),
            dir.join("jp_normal.wav")
        );
        let output = client
            .synthesize("好。", "zh-CN", "angry", "")
            .await
            .unwrap();
        assert_eq!(output.wav_bytes, tone);
        config
            .reference_audios
            .insert("zh".into(), dir.join("zh_angry.wav").display().to_string());
        let mapped = MimoTtsClient::new(config.clone()).unwrap();
        assert_eq!(
            mapped.pick_clone_ref("zh", "happy").unwrap(),
            dir.join("zh_angry.wav")
        );
        config.api_base = format!("http://{addr}/redirect");
        let redirected = MimoTtsClient::new(config).unwrap();
        assert!(redirected
            .synthesize("你好", "zh", "happy", "")
            .await
            .is_err());
        server.abort();
        let requests = seen.lock().unwrap();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0]["model"], DEFAULT_MIMO_CLONE_MODEL);
        assert_eq!(
            requests[0]["audio"]["voice"],
            format!("data:audio/wav;base64,{}", B64.encode(&tone))
        );
        fs::remove_file(dir.join("no-language.wav")).unwrap();
        assert!(client.pick_clone_ref("en-US", "happy").is_err());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn probe_distinguishes_missing_api_key_from_invalid_url() {
        assert_eq!(
            probe_mimo(&MimoTtsConfig::default()),
            MimoStatus::MissingApiKey
        );
        let bad = MimoTtsConfig {
            api_key: "k".to_string(),
            api_base: "not-a-url".to_string(),
            ..MimoTtsConfig::default()
        };
        assert!(matches!(probe_mimo(&bad), MimoStatus::InvalidConfig { .. }));
    }
}
