//! Non-LLM cross-language machine translation for TTS routing (Phase 3C).
//!
//! Enforces `docs/design-system/pages/wizard.md`:
//! - Verifies `voice_language` and `voice_text` script alignment against target TTS language.
//! - Supports independent `prefer_model_target_lang` and `translate_when_unsupported` gates.
//! - Rotates across non-LLM providers with a hard cap of at most 3 attempts per segment
//!   and a 15-second timeout per request; never acts as an LLM/TTS error fallback.

use std::sync::Mutex;
use std::time::Duration;

use meapet_protocol::canonical_tts_language;
use serde::{Deserialize, Serialize};
use url::Url;

/// Hard per-request timeout matching legacy `_TRANSLATE_TIMEOUT_SECONDS`.
pub const TRANSLATE_TIMEOUT_SECS: u64 = 15;

/// Script-level language alignment relation between `voice_text` and a target TTS language.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LanguageRelation {
    Match,
    Mismatch,
    Neutral,
}

/// Checks whether `text` matches `target_language` (`"zh"`, `"ja"`, `"en"`) at the script level.
pub fn voice_text_language_relation(text: &str, target_language: &str) -> LanguageRelation {
    let target = canonical_tts_language(target_language);
    if target.is_empty() {
        return LanguageRelation::Neutral;
    }

    let mut kana = 0usize;
    let mut han = 0usize;
    let mut latin = 0usize;
    for ch in text.chars() {
        let cp = ch as u32;
        if (0x3040..=0x30FF).contains(&cp) || (0x31F0..=0x31FF).contains(&cp) {
            kana += 1;
        } else if (0x4E00..=0x9FFF).contains(&cp) || (0x3400..=0x4DBF).contains(&cp) {
            han += 1;
        } else if ch.is_ascii_alphabetic() {
            latin += 1;
        }
    }
    let total = kana + han + latin;
    if total == 0 {
        return LanguageRelation::Neutral;
    }

    match target.as_str() {
        "ja" | "jp" => {
            if kana > 0 {
                LanguageRelation::Match
            } else if han > 0 || latin > 0 {
                // Pure Chinese hanzi or pure English without any hiragana/katakana
                LanguageRelation::Mismatch
            } else {
                LanguageRelation::Neutral
            }
        }
        "zh" | "zh-cn" => {
            if kana > 0 {
                LanguageRelation::Mismatch
            } else if han > 0 {
                LanguageRelation::Match
            } else if latin > 0 {
                LanguageRelation::Mismatch
            } else {
                LanguageRelation::Neutral
            }
        }
        "en" => {
            if latin > 0 && kana == 0 && han == 0 {
                LanguageRelation::Match
            } else if han > 0 || kana > 0 {
                LanguageRelation::Mismatch
            } else {
                LanguageRelation::Neutral
            }
        }
        _ => LanguageRelation::Neutral,
    }
}

/// Configuration for [`TranslationService`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranslationRouterConfig {
    pub prefer_model_target_lang: bool,
    pub translate_when_unsupported: bool,
    pub max_attempts: usize,
    pub providers: Vec<String>,
    pub custom_endpoint: String,
}

impl Default for TranslationRouterConfig {
    fn default() -> Self {
        Self {
            prefer_model_target_lang: false,
            translate_when_unsupported: false,
            max_attempts: 3,
            providers: vec!["mymemory".to_string(), "libretranslate".to_string()],
            custom_endpoint: String::new(),
        }
    }
}

/// Non-LLM machine translation router with provider rotation and a hard 3-request cap.
pub struct TranslationService {
    providers: Vec<String>,
    max_attempts: usize,
    custom_endpoint: String,
    state: Mutex<RotationState>,
    client: reqwest::Client,
}

#[derive(Default)]
struct RotationState {
    last_successful: Option<String>,
    next_index: usize,
}

impl TranslationService {
    pub fn new(cfg: &TranslationRouterConfig) -> Self {
        let mut providers: Vec<String> = cfg
            .providers
            .iter()
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .collect();
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(TRANSLATE_TIMEOUT_SECS))
            .build()
            .unwrap_or_else(|_| {
                providers.clear();
                reqwest::Client::new()
            });
        Self {
            providers,
            max_attempts: cfg.max_attempts.clamp(1, 3),
            custom_endpoint: cfg.custom_endpoint.trim().to_string(),
            state: Mutex::new(RotationState::default()),
            client,
        }
    }

    pub fn last_successful_provider(&self) -> Option<String> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .last_successful
            .clone()
    }

    fn attempt_order(&self) -> Vec<(usize, String)> {
        if self.providers.is_empty() {
            return Vec::new();
        }
        let start = {
            let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(ref prev) = guard.last_successful {
                self.providers
                    .iter()
                    .position(|p| p == prev)
                    .unwrap_or(guard.next_index % self.providers.len())
            } else {
                guard.next_index % self.providers.len()
            }
        };
        let count = self.max_attempts.min(self.providers.len());
        (0..count)
            .map(|offset| {
                let idx = (start + offset) % self.providers.len();
                (idx, self.providers[idx].clone())
            })
            .collect()
    }

    /// Translates `text` from `source_lang` to `target_lang` using at most `min(max_attempts, 3)` requests.
    /// Returns `None` if all attempts fail or return mismatched script.
    pub async fn translate(
        &self,
        text: &str,
        source_lang: &str,
        target_lang: &str,
    ) -> Option<String> {
        let clean = text.trim();
        let target = canonical_tts_language(target_lang);
        if clean.is_empty() || target.is_empty() || self.providers.is_empty() {
            return None;
        }
        let src = {
            let c = canonical_tts_language(source_lang);
            if c.is_empty() {
                "zh".to_string()
            } else {
                c
            }
        };

        let target_api_code = match target.as_str() {
            "jp" => "ja",
            other => other,
        };
        let src_api_code = match src.as_str() {
            "jp" => "ja",
            other => other,
        };

        for (idx, provider) in self.attempt_order() {
            {
                let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
                guard.next_index = (idx + 1) % self.providers.len();
            }
            let translated = match self
                .call_provider(&provider, clean, src_api_code, target_api_code)
                .await
            {
                Ok(t) => t.trim().to_string(),
                Err(_) => continue,
            };
            if translated.is_empty()
                || voice_text_language_relation(&translated, &target) == LanguageRelation::Mismatch
            {
                continue;
            }
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.last_successful = Some(provider);
            guard.next_index = idx;
            return Some(translated);
        }
        None
    }

    async fn call_provider(
        &self,
        provider: &str,
        text: &str,
        source: &str,
        target: &str,
    ) -> Result<String, String> {
        match provider {
            "custom" | "libretranslate" => {
                let endpoint = if !self.custom_endpoint.is_empty() {
                    self.custom_endpoint.clone()
                } else {
                    "https://libretranslate.com/translate".to_string()
                };
                let parsed =
                    Url::parse(&endpoint).map_err(|_| "invalid translation url".to_string())?;
                if !matches!(parsed.scheme(), "http" | "https") {
                    return Err("translation endpoint must be http(s)".to_string());
                }
                let resp = self
                    .client
                    .post(endpoint)
                    .json(&serde_json::json!({
                        "q": text,
                        "source": source,
                        "target": target,
                        "format": "text"
                    }))
                    .send()
                    .await
                    .map_err(|e| e.to_string())?;
                if !resp.status().is_success() {
                    return Err(format!("HTTP {}", resp.status().as_u16()));
                }
                let val: serde_json::Value = resp.json().await.map_err(|e| e.to_string())?;
                val.get("translatedText")
                    .or_else(|| val.get("text"))
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string)
                    .ok_or_else(|| "missing translatedText".to_string())
            }
            "mymemory" => {
                let mut url = Url::parse("https://api.mymemory.translated.net/get")
                    .map_err(|e| e.to_string())?;
                url.query_pairs_mut()
                    .append_pair("q", text)
                    .append_pair("langpair", &format!("{source}|{target}"));
                let resp = self
                    .client
                    .get(url)
                    .send()
                    .await
                    .map_err(|e| e.to_string())?;
                if !resp.status().is_success() {
                    return Err(format!("HTTP {}", resp.status().as_u16()));
                }
                let val: serde_json::Value = resp.json().await.map_err(|e| e.to_string())?;
                val.pointer("/responseData/translatedText")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string)
                    .ok_or_else(|| "missing translatedText".to_string())
            }
            other => {
                // Support direct http(s) URL in providers list for local mock/private translators
                if other.starts_with("http://") || other.starts_with("https://") {
                    let resp = self
                        .client
                        .post(other)
                        .json(&serde_json::json!({
                            "q": text,
                            "source": source,
                            "target": target,
                        }))
                        .send()
                        .await
                        .map_err(|e| e.to_string())?;
                    if !resp.status().is_success() {
                        return Err(format!("HTTP {}", resp.status().as_u16()));
                    }
                    let val: serde_json::Value = resp.json().await.map_err(|e| e.to_string())?;
                    val.get("translatedText")
                        .or_else(|| val.get("text"))
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_string)
                        .ok_or_else(|| "missing translatedText".to_string())
                } else {
                    Err(format!("unsupported translation provider '{other}'"))
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    use axum::http::StatusCode;
    use axum::routing::post;
    use axum::Router;
    use tokio::net::TcpListener;

    use super::*;

    #[test]
    fn language_relation_distinguishes_zh_ja_en_scripts() {
        assert_eq!(
            voice_text_language_relation("こんにちは！", "ja"),
            LanguageRelation::Match
        );
        assert_eq!(
            voice_text_language_relation("你好世界", "ja"),
            LanguageRelation::Mismatch
        );
        assert_eq!(
            voice_text_language_relation("你好世界", "zh"),
            LanguageRelation::Match
        );
        assert_eq!(
            voice_text_language_relation("Hello world", "en"),
            LanguageRelation::Match
        );
        assert_eq!(
            voice_text_language_relation("12345!!!", "ja"),
            LanguageRelation::Neutral
        );
    }

    #[tokio::test]
    async fn translation_service_rotates_providers_caps_at_3_and_verifies_target_script() {
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_srv = Arc::clone(&calls);
        let app = Router::new()
            .route(
                "/fail",
                post({
                    let c = Arc::clone(&calls_srv);
                    move || async move {
                        c.fetch_add(1, Ordering::SeqCst);
                        (StatusCode::SERVICE_UNAVAILABLE, "down")
                    }
                }),
            )
            .route(
                "/wrong_script",
                post({
                    let c = Arc::clone(&calls_srv);
                    move || async move {
                        c.fetch_add(1, Ordering::SeqCst);
                        (StatusCode::OK, "{\"translatedText\":\"还是中文\"}")
                    }
                }),
            )
            .route(
                "/ok_ja",
                post({
                    let c = Arc::clone(&calls_srv);
                    move || async move {
                        c.fetch_add(1, Ordering::SeqCst);
                        (
                            StatusCode::OK,
                            "{\"translatedText\":\"おはようございます！\"}",
                        )
                    }
                }),
            );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let cfg = TranslationRouterConfig {
            prefer_model_target_lang: true,
            translate_when_unsupported: true,
            max_attempts: 5, // must be clamped to 3!
            providers: vec![
                format!("http://{addr}/fail"),
                format!("http://{addr}/wrong_script"),
                format!("http://{addr}/ok_ja"),
                format!("http://{addr}/fail"),
            ],
            custom_endpoint: String::new(),
        };
        let svc = TranslationService::new(&cfg);
        let translated = svc.translate("早上好！", "zh-CN", "ja").await.unwrap();
        assert_eq!(translated, "おはようございます！");
        assert_eq!(calls.load(Ordering::SeqCst), 3);
        assert_eq!(
            svc.last_successful_provider().as_deref(),
            Some(format!("http://{addr}/ok_ja").as_str())
        );

        // Next call hits the remembered successful provider immediately (1 request)
        let again = svc.translate("你好", "zh-CN", "ja").await.unwrap();
        assert_eq!(again, "おはようございます！");
        assert_eq!(calls.load(Ordering::SeqCst), 4);
    }
}
