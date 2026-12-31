//! Canonical Direct LLM request, streaming event, config validation, and safe error types.

use std::collections::BTreeMap;
use std::fmt;

use meapet_protocol::ErrorCategory;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use url::Url;

/// Supported Direct LLM wire protocols (`docs/backend-and-control.md` §2.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DirectProtocol {
    OpenaiChat,
    OpenaiResponses,
    AnthropicMessages,
    OllamaChat,
}

impl DirectProtocol {
    pub fn parse(raw: &str) -> Result<Self, DirectError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "openai_chat" => Ok(DirectProtocol::OpenaiChat),
            "openai_responses" => Ok(DirectProtocol::OpenaiResponses),
            "anthropic_messages" => Ok(DirectProtocol::AnthropicMessages),
            "ollama_chat" => Ok(DirectProtocol::OllamaChat),
            _ => Err(DirectError::new(
                ErrorCategory::Protocol,
                "不支持的直连模型协议类型。",
                false,
            )),
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            DirectProtocol::OpenaiChat => "openai_chat",
            DirectProtocol::OpenaiResponses => "openai_responses",
            DirectProtocol::AnthropicMessages => "anthropic_messages",
            DirectProtocol::OllamaChat => "ollama_chat",
        }
    }
}

/// Safe, sanitized error returned by [`crate::DirectClient`]. Never contains raw secrets or bodies.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirectError {
    pub category: ErrorCategory,
    pub safe_message: String,
    pub retryable: bool,
}

impl DirectError {
    pub fn new(category: ErrorCategory, safe_message: impl Into<String>, retryable: bool) -> Self {
        Self {
            category,
            safe_message: safe_message.into(),
            retryable,
        }
    }
}

impl fmt::Display for DirectError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[{}] {}", self.category, self.safe_message)
    }
}

impl std::error::Error for DirectError {}

/// Validated Direct LLM connection configuration.
#[derive(Clone)]
pub struct DirectClientConfig {
    pub protocol: DirectProtocol,
    pub base_url: String,
    pub api_key: String,
    pub timeout_seconds: u64,
    pub verify_tls: bool,
    pub ca_file: String,
    pub extra_headers: BTreeMap<String, String>,
}

impl fmt::Debug for DirectClientConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DirectClientConfig")
            .field("protocol", &self.protocol)
            .field("base_url", &self.base_url)
            .field("api_key", &if self.api_key.is_empty() { "" } else { "***" })
            .field("timeout_seconds", &self.timeout_seconds)
            .field("verify_tls", &self.verify_tls)
            .field("ca_file", &self.ca_file)
            .field("extra_headers_count", &self.extra_headers.len())
            .finish()
    }
}

impl DirectClientConfig {
    pub fn new(
        protocol: DirectProtocol,
        base_url: &str,
        api_key: impl Into<String>,
    ) -> Result<Self, DirectError> {
        let normalized = validate_base_url(base_url)?;
        Ok(Self {
            protocol,
            base_url: normalized,
            api_key: api_key.into().trim().to_string(),
            timeout_seconds: 60,
            verify_tls: true,
            ca_file: String::new(),
            extra_headers: BTreeMap::new(),
        })
    }

    /// Appends `path` to `base_url` without duplicating `/v1`.
    pub fn endpoint(&self, path: &str) -> String {
        let mut target = format!("/{}", path.trim_start_matches('/'));
        let base = self.base_url.trim_end_matches('/');
        // A pasted endpoint can also be a model list. Only inspect URL path
        // segments, never strip a hostname that happens to match a suffix.
        let has_path = base.split_once("://").is_some_and(|(_, s)| s.contains('/'));
        if self.protocol == DirectProtocol::OllamaChat && target.starts_with("/api/") {
            for suffix in ["/api/chat", "/api/tags", "/api/ps", "/api/show"] {
                if let Some(root) = base.strip_suffix(suffix) {
                    return format!("{root}{target}");
                }
            }
            if has_path && base.ends_with("/api") {
                return format!("{base}{}", &target[4..]);
            }
        }
        // Accept the endpoint copied from a provider's documentation as
        // well as its base URL. Keep any gateway prefix or API version.
        if target.starts_with("/v1/") {
            let suffix = match self.protocol {
                DirectProtocol::OpenaiChat => "/chat/completions",
                DirectProtocol::OpenaiResponses => "/responses",
                DirectProtocol::AnthropicMessages => "/messages",
                DirectProtocol::OllamaChat => return format!("{base}{target}"),
            };
            if let Some(root) = base
                .strip_suffix(suffix)
                .or_else(|| base.strip_suffix("/models"))
                .filter(|root| root.split_once("://").is_some_and(|(_, s)| !s.is_empty()))
            {
                return format!("{root}{}", &target[3..]);
            }
            if has_path
                && base
                    .rsplit('/')
                    .next()
                    .and_then(|s| s.strip_prefix(['v', 'V']))
                    .is_some_and(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()))
            {
                target = target[3..].to_string();
            }
        }
        format!("{base}{target}")
    }
}

/// Validates and normalizes an HTTP(S) base URL: rejects embedded credentials, query, and fragment.
pub fn validate_base_url(raw: &str) -> Result<String, DirectError> {
    let trimmed = raw.trim().trim_end_matches('/');
    let parsed = Url::parse(trimmed).map_err(|_| {
        DirectError::new(
            ErrorCategory::Protocol,
            "模型接口地址不是合法的 http(s) URL。",
            false,
        )
    })?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
        return Err(DirectError::new(
            ErrorCategory::Protocol,
            "模型接口地址必须使用 http 或 https 协议。",
            false,
        ));
    }
    if !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return Err(DirectError::new(
            ErrorCategory::Protocol,
            "模型接口地址不得包含用户名、密码、查询参数或锚点。",
            false,
        ));
    }
    Ok(trimmed.to_string())
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ContentPart {
    Text { text: String },
    Image { media_type: String, data: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum MessageContent {
    Text(String),
    Parts(Vec<ContentPart>),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CanonicalMessage {
    pub role: String,
    pub content: MessageContent,
}

impl CanonicalMessage {
    pub fn text(role: impl Into<String>, text: impl Into<String>) -> Self {
        Self {
            role: role.into(),
            content: MessageContent::Text(text.into()),
        }
    }
}

/// Provider-neutral chat request translated per wire protocol.
#[derive(Clone, Debug)]
pub struct CanonicalChatRequest {
    pub model: String,
    pub messages: Vec<CanonicalMessage>,
    pub temperature: f64,
    pub max_tokens: u32,
    /// Let a compatible server pick its own output cap when it did not
    /// publish one. Never send the user's large ceiling as a minimum.
    pub service_output_limit: bool,
    pub stream: bool,
    pub response_format: Option<Value>,
    pub extra: Map<String, Value>,
}

impl CanonicalChatRequest {
    pub fn new(model: impl Into<String>, messages: Vec<CanonicalMessage>) -> Self {
        Self {
            model: model.into(),
            messages,
            temperature: 0.7,
            max_tokens: 1_000_000,
            service_output_limit: false,
            stream: true,
            response_format: None,
            extra: Map::new(),
        }
    }

    pub fn limit_reply(
        &mut self,
        requested: u32,
        remaining: u32,
        reported: Option<u32>,
        protocol: DirectProtocol,
    ) {
        self.service_output_limit = requested >= 1_000_000
            && reported.is_none()
            && matches!(
                protocol,
                DirectProtocol::OpenaiChat | DirectProtocol::OpenaiResponses
            );
        let upper = reported.unwrap_or(remaining);
        self.max_tokens = requested
            .clamp(1, 1_000_000)
            .min(upper)
            .min(remaining)
            .max(1);
    }
}

/// Unified streaming output events (`docs/backend-and-control.md` §2.2).
/// Note: `ReasoningDelta` is strictly for diagnostics — NEVER enters bubbles, TTS, or timeline text.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum DirectStreamEvent {
    FunctionCall(crate::FunctionCall),
    TextDelta(String),
    ReasoningDelta(String),
    Usage(Map<String, Value>),
    StreamDone { finish_reason: String },
}
