//! Headless async streaming Direct LLM client:
//! - `openai_chat` (`/v1/chat/completions`, SSE)
//! - `openai_responses` (`/v1/responses`, SSE)
//! - `anthropic_messages` (`/v1/messages`, SSE)
//! - `ollama_chat` (`/api/chat`, NDJSON)
//!
//! Strictly UI-free: zero window, graphics, or WebView dependencies.

mod catalog;
pub mod embedding;
pub mod types;

use std::fs;
use std::time::Duration;

use futures_util::StreamExt;
use meapet_protocol::ErrorCategory;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, ACCEPT, AUTHORIZATION, CONTENT_TYPE};
use serde_json::{json, Map, Value};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

pub use catalog::{ModelCatalog, ReportedLimits};
pub use embedding::{EmbeddingClient, EmbeddingClientConfig, EmbeddingProtocol};
pub use types::{
    validate_base_url, CanonicalChatRequest, CanonicalMessage, ContentPart, DirectClientConfig,
    DirectError, DirectProtocol, DirectStreamEvent, MessageContent,
};

const MAX_RETRY_ATTEMPTS: usize = 3;
const RETRY_BASE_DELAY_MS: u64 = 400;
const MAX_SSE_LINE_BYTES: usize = 2 * 1024 * 1024;
const PROTECTED_HEADERS: &[&str] = &[
    "authorization",
    "x-api-key",
    "anthropic-version",
    "content-type",
    "accept",
];

/// Async streaming client for Direct LLM providers.
pub struct DirectClient {
    config: DirectClientConfig,
    http: reqwest::Client,
}

impl DirectClient {
    pub fn new(config: DirectClientConfig) -> Result<Self, DirectError> {
        let redirects = if config.api_key.is_empty() && config.extra_headers.is_empty() {
            reqwest::redirect::Policy::default()
        } else {
            // Redirects can forward provider-specific headers such as x-api-key.
            reqwest::redirect::Policy::none()
        };
        let http = Self::http_client(&config, redirects)?;
        Ok(Self { config, http })
    }

    fn http_client(
        config: &DirectClientConfig,
        redirects: reqwest::redirect::Policy,
    ) -> Result<reqwest::Client, DirectError> {
        let mut builder = reqwest::Client::builder()
            .redirect(redirects)
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(config.timeout_seconds.max(5)))
            .user_agent("MeaPet-Rust/0.1");

        if !config.verify_tls {
            builder = builder.danger_accept_invalid_certs(true);
        }
        if !config.ca_file.is_empty() {
            let pem = fs::read(&config.ca_file).map_err(|_| {
                DirectError::new(
                    ErrorCategory::Protocol,
                    "模型接口 CA 证书文件不存在或无法读取。",
                    false,
                )
            })?;
            let cert = reqwest::Certificate::from_pem(&pem).map_err(|_| {
                DirectError::new(
                    ErrorCategory::Protocol,
                    "模型接口 CA 证书文件格式无效。",
                    false,
                )
            })?;
            builder = builder.add_root_certificate(cert);
        }

        builder.build().map_err(|_| {
            DirectError::new(
                ErrorCategory::InternalError,
                "初始化直连 HTTP 客户端失败。",
                false,
            )
        })
    }

    pub fn config(&self) -> &DirectClientConfig {
        &self.config
    }

    /// Executes a non-streaming (or stream-collected fallback) text completion request,
    /// suitable for background Sleep-time Consolidation JSON extraction across all 4 protocols.
    pub async fn complete_text(
        &self,
        request: &CanonicalChatRequest,
        cancel: CancellationToken,
    ) -> Result<String, DirectError> {
        let mut req = request.clone();
        req.stream = false;
        let (url, mut headers, mut body) = build_request_spec(&self.config, &req)?;
        headers.insert(ACCEPT, HeaderValue::from_static("application/json"));
        if let Value::Object(ref mut map) = body {
            map.remove("stream_options");
        }

        let send_fut = self.http.post(&url).headers(headers).json(&body).send();
        let response = tokio::select! {
            _ = cancel.cancelled() => {
                return Err(DirectError::new(ErrorCategory::Cancelled, "请求已取消。", false));
            }
            res = send_fut => res.map_err(map_reqwest_error)?,
        };

        let status = response.status().as_u16();
        if status >= 400 {
            return Err(map_http_status(status));
        }

        let payload: Value = response.json().await.map_err(|_| {
            DirectError::new(
                ErrorCategory::Protocol,
                "模型非流式响应 JSON 解析失败。",
                false,
            )
        })?;

        extract_non_streaming_text(self.config.protocol, &payload)
    }

    /// Streams canonical events into `tx` until completion, error, or cancellation.
    ///
    /// Automatically retries up to 3 times (`0.4s`, `0.8s` backoff) ONLY if a retryable
    /// network/timeout/429/5xx error happens BEFORE any event has been emitted.
    pub async fn stream_into(
        &self,
        request: &CanonicalChatRequest,
        cancel: CancellationToken,
        tx: &mpsc::Sender<Result<DirectStreamEvent, DirectError>>,
    ) -> Result<(), DirectError> {
        let mut last_err: Option<DirectError> = None;

        for attempt in 1..=MAX_RETRY_ATTEMPTS {
            if cancel.is_cancelled() {
                return Err(DirectError::new(
                    ErrorCategory::Cancelled,
                    "请求已取消。",
                    false,
                ));
            }

            let mut emitted_any = false;
            match self
                .stream_once(request, cancel.clone(), tx, &mut emitted_any)
                .await
            {
                Ok(()) => return Ok(()),
                Err(err) => {
                    let can_retry =
                        err.retryable && !emitted_any && attempt < MAX_RETRY_ATTEMPTS;
                    last_err = Some(err.clone());
                    if !can_retry {
                        return Err(err);
                    }
                    let delay_ms = RETRY_BASE_DELAY_MS * (1u64 << (attempt - 1));
                    tokio::select! {
                        _ = cancel.cancelled() => {
                            return Err(DirectError::new(ErrorCategory::Cancelled, "请求已取消。", false));
                        }
                        _ = tokio::time::sleep(Duration::from_millis(delay_ms)) => {}
                    }
                }
            }
        }

        Err(last_err.unwrap_or_else(|| {
            DirectError::new(
                ErrorCategory::Connection,
                "无法连接模型接口，请检查地址和网络。",
                true,
            )
        }))
    }

    async fn stream_once(
        &self,
        request: &CanonicalChatRequest,
        cancel: CancellationToken,
        tx: &mpsc::Sender<Result<DirectStreamEvent, DirectError>>,
        emitted_any: &mut bool,
    ) -> Result<(), DirectError> {
        let (url, headers, body) = build_request_spec(&self.config, request)?;

        let send_fut = self.http.post(&url).headers(headers).json(&body).send();
        let response = tokio::select! {
            _ = cancel.cancelled() => {
                return Err(DirectError::new(ErrorCategory::Cancelled, "请求已取消。", false));
            }
            res = send_fut => res.map_err(map_reqwest_error)?,
        };

        let status = response.status().as_u16();
        if status >= 400 {
            return Err(map_http_status(status));
        }

        let content_type = response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_ascii_lowercase();

        if self.config.protocol != DirectProtocol::OllamaChat
            && !content_type.contains("text/event-stream")
        {
            return Err(DirectError::new(
                ErrorCategory::Protocol,
                "模型接口未返回预期的 SSE 流。",
                false,
            ));
        }

        let mut byte_stream = response.bytes_stream();
        let mut line_buf = Vec::<u8>::new();
        let mut sse_event = "message".to_string();
        let mut sse_data = Vec::<String>::new();
        let mut saw_done = false;
        let mut lines_read = 0usize;

        while !saw_done {
            let next_chunk = tokio::select! {
                _ = cancel.cancelled() => {
                    return Err(DirectError::new(ErrorCategory::Cancelled, "请求已取消。", false));
                }
                chunk = byte_stream.next() => chunk,
            };

            let Some(chunk_res) = next_chunk else {
                break;
            };
            let chunk = chunk_res.map_err(map_reqwest_error)?;
            line_buf.extend_from_slice(&chunk);
            if line_buf.len() > MAX_SSE_LINE_BYTES {
                return Err(DirectError::new(
                    ErrorCategory::Protocol,
                    "模型流式响应单行数据超过安全上限，已中止。",
                    false,
                ));
            }

            while let Some(nl_pos) = line_buf.iter().position(|&b| b == b'\n') {
                let mut raw_line = line_buf.drain(..=nl_pos).collect::<Vec<u8>>();
                if raw_line.last() == Some(&b'\n') {
                    raw_line.pop();
                }
                if raw_line.last() == Some(&b'\r') {
                    raw_line.pop();
                }
                let line = String::from_utf8_lossy(&raw_line).into_owned();

                if self.config.protocol == DirectProtocol::OllamaChat {
                    if line.trim().is_empty() {
                        continue;
                    }
                    lines_read += 1;
                    let json_str = line.strip_prefix("data:").map(str::trim_start).unwrap_or(&line);
                    let events = parse_ollama_line(json_str)?;
                    for ev in events {
                        let is_done = matches!(ev, DirectStreamEvent::StreamDone { .. });
                        *emitted_any = true;
                        let _ = tx.send(Ok(ev)).await;
                        if is_done {
                            saw_done = true;
                            break;
                        }
                    }
                } else {
                    if line.is_empty() {
                        if !sse_data.is_empty() {
                            let data_joined = sse_data.join("\n");
                            sse_data.clear();
                            let ev_name = std::mem::replace(&mut sse_event, "message".to_string());
                            let events =
                                parse_sse_frame(self.config.protocol, &ev_name, &data_joined)?;
                            for ev in events {
                                let is_done = matches!(ev, DirectStreamEvent::StreamDone { .. });
                                *emitted_any = true;
                                let _ = tx.send(Ok(ev)).await;
                                if is_done {
                                    saw_done = true;
                                    break;
                                }
                            }
                        } else {
                            sse_event = "message".to_string();
                        }
                        continue;
                    }
                    if line.starts_with(':') {
                        continue;
                    }
                    if let Some(rest) = line.strip_prefix("data:") {
                        sse_data.push(rest.trim_start().to_string());
                    } else if let Some(rest) = line.strip_prefix("event:") {
                        let trimmed = rest.trim();
                        sse_event = if trimmed.is_empty() {
                            "message".to_string()
                        } else {
                            trimmed.to_string()
                        };
                    } else if line.starts_with('{') || line.starts_with('[') {
                        sse_data.push(line);
                    }
                }
            }
        }

        // Flush trailing buffered line/frame on clean EOF
        if !saw_done && !line_buf.is_empty() {
            let line = String::from_utf8_lossy(&line_buf).trim().to_string();
            if !line.is_empty() {
                if self.config.protocol == DirectProtocol::OllamaChat {
                    lines_read += 1;
                    let json_str = line.strip_prefix("data:").map(str::trim_start).unwrap_or(&line);
                    for ev in parse_ollama_line(json_str)? {
                        let is_done = matches!(ev, DirectStreamEvent::StreamDone { .. });
                        *emitted_any = true;
                        let _ = tx.send(Ok(ev)).await;
                        if is_done {
                            saw_done = true;
                        }
                    }
                } else if let Some(rest) = line.strip_prefix("data:") {
                    sse_data.push(rest.trim_start().to_string());
                } else if line.starts_with('{') {
                    sse_data.push(line);
                }
            }
        }
        if !saw_done && !sse_data.is_empty() {
            let data_joined = sse_data.join("\n");
            for ev in parse_sse_frame(self.config.protocol, &sse_event, &data_joined)? {
                let is_done = matches!(ev, DirectStreamEvent::StreamDone { .. });
                *emitted_any = true;
                let _ = tx.send(Ok(ev)).await;
                if is_done {
                    saw_done = true;
                }
            }
        }

        if !saw_done {
            match self.config.protocol {
                DirectProtocol::OpenaiChat => {
                    *emitted_any = true;
                    let _ = tx
                        .send(Ok(DirectStreamEvent::StreamDone {
                            finish_reason: "end".to_string(),
                        }))
                        .await;
                }
                DirectProtocol::OllamaChat if lines_read > 0 => {
                    *emitted_any = true;
                    let _ = tx
                        .send(Ok(DirectStreamEvent::StreamDone {
                            finish_reason: String::new(),
                        }))
                        .await;
                }
                _ => {
                    return Err(DirectError::new(
                        ErrorCategory::Protocol,
                        "模型流意外结束，未收到结束标记。",
                        false,
                    ));
                }
            }
        }

        Ok(())
    }
}

fn map_http_status(status: u16) -> DirectError {
    match status {
        401 => DirectError::new(
            ErrorCategory::Authentication,
            "模型接口认证失败，请检查 API Key。",
            false,
        ),
        403 => DirectError::new(
            ErrorCategory::Permission,
            "模型接口拒绝了当前请求。",
            false,
        ),
        429 => DirectError::new(
            ErrorCategory::RateLimit,
            "模型请求过于频繁，请稍后再试。",
            true,
        ),
        500..=599 => DirectError::new(
            ErrorCategory::BackendUnavailable,
            "模型服务暂时不可用。",
            true,
        ),
        _ => DirectError::new(
            ErrorCategory::Protocol,
            "模型接口返回了无法处理的响应。",
            false,
        ),
    }
}

fn map_reqwest_error(err: reqwest::Error) -> DirectError {
    if err.is_timeout() {
        DirectError::new(ErrorCategory::Timeout, "模型响应超时，请稍后再试。", true)
    } else {
        DirectError::new(
            ErrorCategory::Connection,
            "无法连接模型接口，请检查地址和网络。",
            true,
        )
    }
}

fn provider_headers(cfg: &DirectClientConfig) -> Result<HeaderMap, DirectError> {
    let mut headers = HeaderMap::new();
    let anthropic = cfg.protocol == DirectProtocol::AnthropicMessages;
    if anthropic {
        headers.insert("anthropic-version", HeaderValue::from_static("2023-06-01"));
    }
    if !cfg.api_key.is_empty() {
        // Normalize pasted credentials only on the wire, for both discovery and chat.
        let edge = |c: char| c.is_whitespace() || matches!(c, '\u{feff}' | '\u{200b}' | '\u{2060}');
        let mut token = cfg.api_key.trim_matches(edge);
        if !anthropic
            && token
                .get(..7)
                .is_some_and(|s| s.eq_ignore_ascii_case("Bearer "))
        {
            token = token[7..].trim_matches(edge);
        }
        let invalid = || {
            DirectError::new(
                ErrorCategory::Authentication,
                "请检查 API 密钥中是否有换行或无效字符。",
                false,
            )
        };
        if token.is_empty() || !token.is_ascii() || token.chars().any(char::is_control) {
            return Err(invalid());
        }
        let (name, value) = if anthropic {
            (
                HeaderName::from_static("x-api-key"),
                HeaderValue::from_str(token),
            )
        } else {
            (
                AUTHORIZATION,
                HeaderValue::from_str(&format!("Bearer {token}")),
            )
        };
        let mut value = value.map_err(|_| invalid())?;
        value.set_sensitive(true);
        headers.insert(name, value);
    }
    for (k, v) in &cfg.extra_headers {
        let trimmed = k.trim();
        if trimmed.is_empty() || PROTECTED_HEADERS.contains(&trimmed.to_ascii_lowercase().as_str()) {
            continue;
        }
        if let (Ok(name), Ok(val)) = (
            HeaderName::from_bytes(trimmed.as_bytes()),
            HeaderValue::from_str(v),
        ) {
            headers.insert(name, val);
        }
    }
    Ok(headers)
}

fn build_request_spec(
    cfg: &DirectClientConfig,
    req: &CanonicalChatRequest,
) -> Result<(String, HeaderMap, Value), DirectError> {
    let mut headers = provider_headers(cfg)?;
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));

    let (url, mut body) = match cfg.protocol {
        DirectProtocol::OpenaiChat => {
            headers.insert(ACCEPT, HeaderValue::from_static("text/event-stream"));
            let mut b = json!({
                "model": req.model,
                "messages": render_openai_messages(&req.messages),
                "temperature": req.temperature,
                "max_tokens": req.max_tokens,
                "stream": req.stream,
                "stream_options": {"include_usage": true},
            });
            if let Some(ref fmt) = req.response_format {
                b["response_format"] = fmt.clone();
            }
            (cfg.endpoint("/v1/chat/completions"), b)
        }
        DirectProtocol::OpenaiResponses => {
            headers.insert(ACCEPT, HeaderValue::from_static("text/event-stream"));
            let mut b = json!({
                "model": req.model,
                "input": render_responses_input(&req.messages),
                "temperature": req.temperature,
                "max_output_tokens": req.max_tokens,
                "stream": req.stream,
            });
            if let Some(ref fmt) = req.response_format {
                b["text"] = json!({"format": fmt});
            }
            (cfg.endpoint("/v1/responses"), b)
        }
        DirectProtocol::AnthropicMessages => {
            headers.insert(ACCEPT, HeaderValue::from_static("text/event-stream"));
            let (system_text, messages) = render_anthropic_messages(&req.messages);
            let b = json!({
                "model": req.model,
                "system": system_text,
                "messages": messages,
                "temperature": req.temperature,
                "max_tokens": req.max_tokens,
                "stream": req.stream,
            });
            (cfg.endpoint("/v1/messages"), b)
        }
        DirectProtocol::OllamaChat => {
            headers.insert(ACCEPT, HeaderValue::from_static("application/x-ndjson"));
            let mut b = json!({
                "model": req.model,
                "messages": render_ollama_messages(&req.messages),
                "stream": req.stream,
                "keep_alive": "5m",
                "think": false,
                "options": {
                    "temperature": req.temperature,
                    "num_predict": req.max_tokens,
                }
            });
            if let Some(ref fmt) = req.response_format {
                b["format"] = fmt.clone();
            }
            (cfg.endpoint("/api/chat"), b)
        }
    };

    if let Value::Object(ref mut map) = body {
        for (k, v) in &req.extra {
            map.insert(k.clone(), v.clone());
        }
    }

    Ok((url, headers, body))
}

fn render_openai_messages(messages: &[CanonicalMessage]) -> Vec<Value> {
    messages
        .iter()
        .map(|m| match &m.content {
            MessageContent::Text(t) => json!({"role": m.role, "content": t}),
            MessageContent::Parts(parts) => {
                let arr: Vec<Value> = parts
                    .iter()
                    .map(|p| match p {
                        ContentPart::Text { text } => json!({"type": "text", "text": text}),
                        ContentPart::Image { media_type, data } => json!({
                            "type": "image_url",
                            "image_url": {"url": format!("data:{media_type};base64,{data}")}
                        }),
                    })
                    .collect();
                json!({"role": m.role, "content": arr})
            }
        })
        .collect()
}

fn render_responses_input(messages: &[CanonicalMessage]) -> Vec<Value> {
    messages
        .iter()
        .map(|m| match &m.content {
            MessageContent::Text(t) => json!({"role": m.role, "content": t}),
            MessageContent::Parts(parts) => {
                let arr: Vec<Value> = parts
                    .iter()
                    .map(|p| match p {
                        ContentPart::Text { text } => json!({"type": "input_text", "text": text}),
                        ContentPart::Image { media_type, data } => json!({
                            "type": "input_image",
                            "image_url": format!("data:{media_type};base64,{data}")
                        }),
                    })
                    .collect();
                json!({"role": m.role, "content": arr})
            }
        })
        .collect()
}

fn render_anthropic_messages(messages: &[CanonicalMessage]) -> (String, Vec<Value>) {
    let mut system_parts = Vec::new();
    let mut out = Vec::new();
    for m in messages {
        if matches!(m.role.as_str(), "system" | "developer") {
            if let MessageContent::Text(ref t) = m.content {
                if !t.trim().is_empty() {
                    system_parts.push(t.trim().to_string());
                }
            }
            continue;
        }
        match &m.content {
            MessageContent::Text(t) => out.push(json!({"role": m.role, "content": t})),
            MessageContent::Parts(parts) => {
                let arr: Vec<Value> = parts
                    .iter()
                    .map(|p| match p {
                        ContentPart::Text { text } => json!({"type": "text", "text": text}),
                        ContentPart::Image { media_type, data } => json!({
                            "type": "image",
                            "source": {
                                "type": "base64",
                                "media_type": media_type,
                                "data": data
                            }
                        }),
                    })
                    .collect();
                out.push(json!({"role": m.role, "content": arr}));
            }
        }
    }
    (system_parts.join("\n\n"), out)
}

fn render_ollama_messages(messages: &[CanonicalMessage]) -> Vec<Value> {
    messages
        .iter()
        .map(|m| match &m.content {
            MessageContent::Text(t) => json!({"role": m.role, "content": t}),
            MessageContent::Parts(parts) => {
                let mut texts = Vec::new();
                let mut images = Vec::new();
                for p in parts {
                    match p {
                        ContentPart::Text { text } => texts.push(text.as_str()),
                        ContentPart::Image { data, .. } => images.push(data.as_str()),
                    }
                }
                let mut obj = json!({"role": m.role, "content": texts.join("\n")});
                if !images.is_empty() {
                    obj["images"] = json!(images);
                }
                obj
            }
        })
        .collect()
}

fn decode_json_obj(data: &str) -> Result<Map<String, Value>, DirectError> {
    match serde_json::from_str::<Value>(data) {
        Ok(Value::Object(map)) => Ok(map),
        _ => Err(DirectError::new(
            ErrorCategory::Protocol,
            "模型流包含无法解析的数据帧。",
            false,
        )),
    }
}

fn parse_sse_frame(
    protocol: DirectProtocol,
    event_name: &str,
    data: &str,
) -> Result<Vec<DirectStreamEvent>, DirectError> {
    match protocol {
        DirectProtocol::OpenaiChat => parse_openai_chat_frame(data),
        DirectProtocol::OpenaiResponses => parse_openai_responses_frame(event_name, data),
        DirectProtocol::AnthropicMessages => parse_anthropic_frame(event_name, data),
        DirectProtocol::OllamaChat => parse_ollama_line(data),
    }
}

fn parse_openai_chat_frame(data: &str) -> Result<Vec<DirectStreamEvent>, DirectError> {
    if data.trim() == "[DONE]" {
        return Ok(vec![DirectStreamEvent::StreamDone {
            finish_reason: String::new(),
        }]);
    }
    let payload = decode_json_obj(data)?;
    if payload.get("error").is_some_and(|v| !v.is_null()) {
        return Err(DirectError::new(
            ErrorCategory::BackendUnavailable,
            "模型未能完成回复。",
            false,
        ));
    }

    let mut events = Vec::new();
    if let Some(choice) = payload
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|a| a.first())
        .and_then(Value::as_object)
    {
        if let Some(delta) = choice.get("delta").and_then(Value::as_object) {
            let mut reasoning = delta
                .get("reasoning_content")
                .or_else(|| delta.get("reasoning"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let content_val = delta.get("content");
            let mut content = content_val
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string);

            // Handle Ollama/qwen3.5 where `content` is explicitly `""` and text is in `reasoning`.
            // DeepSeek R1 sends `content: null` (or omitted) when streaming thinking tokens.
            if matches!(content_val, Some(Value::String(s)) if s.is_empty()) && reasoning.is_some()
            {
                content = reasoning.take();
            }

            if let Some(r) = reasoning {
                events.push(DirectStreamEvent::ReasoningDelta(r));
            }
            if let Some(c) = content {
                events.push(DirectStreamEvent::TextDelta(c));
            }
        }
        if let Some(reason) = choice.get("finish_reason").and_then(Value::as_str) {
            events.push(DirectStreamEvent::StreamDone {
                finish_reason: reason.to_string(),
            });
        }
    }

    if let Some(usage) = payload.get("usage").and_then(Value::as_object) {
        events.push(DirectStreamEvent::Usage(usage.clone()));
    }
    Ok(events)
}

fn parse_openai_responses_frame(
    event_name: &str,
    data: &str,
) -> Result<Vec<DirectStreamEvent>, DirectError> {
    let payload = decode_json_obj(data)?;
    let event_type = payload
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or(event_name);

    let mut events = Vec::new();
    match event_type {
        "response.output_text.delta" => {
            if let Some(delta) = payload
                .get("delta")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                events.push(DirectStreamEvent::TextDelta(delta.to_string()));
            }
        }
        "response.reasoning_text.delta" => {
            if let Some(delta) = payload
                .get("delta")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                events.push(DirectStreamEvent::ReasoningDelta(delta.to_string()));
            }
        }
        "response.completed" => {
            if let Some(usage) = payload
                .get("response")
                .and_then(Value::as_object)
                .and_then(|r| r.get("usage"))
                .and_then(Value::as_object)
            {
                events.push(DirectStreamEvent::Usage(usage.clone()));
            }
            events.push(DirectStreamEvent::StreamDone {
                finish_reason: "completed".to_string(),
            });
        }
        "error" | "response.failed" | "response.incomplete" => {
            return Err(DirectError::new(
                ErrorCategory::BackendUnavailable,
                "模型未能完成回复。",
                false,
            ));
        }
        _ => {}
    }
    Ok(events)
}

fn parse_anthropic_frame(
    event_name: &str,
    data: &str,
) -> Result<Vec<DirectStreamEvent>, DirectError> {
    let payload = decode_json_obj(data)?;
    let event_type = payload
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or(event_name);

    let mut events = Vec::new();
    match event_type {
        "content_block_delta" => {
            if let Some(delta) = payload.get("delta").and_then(Value::as_object) {
                match delta.get("type").and_then(Value::as_str).unwrap_or("") {
                    "text_delta" => {
                        if let Some(text) = delta
                            .get("text")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                        {
                            events.push(DirectStreamEvent::TextDelta(text.to_string()));
                        }
                    }
                    "thinking_delta" => {
                        if let Some(thinking) = delta
                            .get("thinking")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                        {
                            events.push(DirectStreamEvent::ReasoningDelta(thinking.to_string()));
                        }
                    }
                    _ => {}
                }
            }
        }
        "message_delta" => {
            if let Some(usage) = payload.get("usage").and_then(Value::as_object) {
                events.push(DirectStreamEvent::Usage(usage.clone()));
            }
        }
        "message_stop" => {
            events.push(DirectStreamEvent::StreamDone {
                finish_reason: "stop".to_string(),
            });
        }
        "error" => {
            return Err(DirectError::new(
                ErrorCategory::BackendUnavailable,
                "模型未能完成回复。",
                false,
            ));
        }
        _ => {}
    }
    Ok(events)
}

fn parse_ollama_line(line: &str) -> Result<Vec<DirectStreamEvent>, DirectError> {
    let payload = decode_json_obj(line)?;
    if payload.get("error").is_some_and(|v| !v.is_null()) {
        return Err(DirectError::new(
            ErrorCategory::BackendUnavailable,
            "Ollama 未能完成回复。",
            false,
        ));
    }

    let mut events = Vec::new();
    if let Some(msg) = payload.get("message").and_then(Value::as_object) {
        if let Some(thinking) = msg
            .get("thinking")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            events.push(DirectStreamEvent::ReasoningDelta(thinking.to_string()));
        }
        let content = msg
            .get("content")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                payload
                    .get("response")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
            });
        if let Some(c) = content {
            events.push(DirectStreamEvent::TextDelta(c.to_string()));
        }
    }

    if payload.get("done").and_then(Value::as_bool).unwrap_or(false) {
        let mut usage = Map::new();
        for key in ["prompt_eval_count", "eval_count", "total_duration"] {
            if let Some(v) = payload.get(key) {
                usage.insert(key.to_string(), v.clone());
            }
        }
        if !usage.is_empty() {
            events.push(DirectStreamEvent::Usage(usage));
        }
        let reason = payload
            .get("done_reason")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        events.push(DirectStreamEvent::StreamDone {
            finish_reason: reason,
        });
    }
    Ok(events)
}

fn extract_non_streaming_text(
    protocol: DirectProtocol,
    payload: &Value,
) -> Result<String, DirectError> {
    match protocol {
        DirectProtocol::OpenaiChat => {
            let content = payload
                .get("choices")
                .and_then(Value::as_array)
                .and_then(|arr| arr.first())
                .and_then(|c| c.get("message"))
                .and_then(|m| m.get("content"));
            if let Some(s) = content.and_then(Value::as_str) {
                return Ok(s.to_string());
            }
            if let Some(parts) = content.and_then(Value::as_array) {
                let mut out = String::new();
                for p in parts {
                    if let Some(t) = p.get("text").and_then(Value::as_str) {
                        out.push_str(t);
                    }
                }
                if !out.is_empty() {
                    return Ok(out);
                }
            }
            Err(DirectError::new(
                ErrorCategory::Protocol,
                "OpenAI 响应中缺少文本内容。",
                false,
            ))
        }
        DirectProtocol::OpenaiResponses => {
            if let Some(s) = payload.get("output_text").and_then(Value::as_str) {
                return Ok(s.to_string());
            }
            let mut out = String::new();
            if let Some(items) = payload.get("output").and_then(Value::as_array) {
                for item in items {
                    if let Some(parts) = item.get("content").and_then(Value::as_array) {
                        for p in parts {
                            if let Some(t) = p.get("text").and_then(Value::as_str) {
                                out.push_str(t);
                            }
                        }
                    }
                }
            }
            if !out.is_empty() {
                Ok(out)
            } else {
                Err(DirectError::new(
                    ErrorCategory::Protocol,
                    "OpenAI Responses 响应中缺少文本内容。",
                    false,
                ))
            }
        }
        DirectProtocol::AnthropicMessages => {
            let mut out = String::new();
            if let Some(blocks) = payload.get("content").and_then(Value::as_array) {
                for b in blocks {
                    if b.get("type").and_then(Value::as_str) == Some("text") {
                        if let Some(t) = b.get("text").and_then(Value::as_str) {
                            out.push_str(t);
                        }
                    }
                }
            }
            if !out.is_empty() {
                Ok(out)
            } else {
                Err(DirectError::new(
                    ErrorCategory::Protocol,
                    "Anthropic 响应中缺少文本内容。",
                    false,
                ))
            }
        }
        DirectProtocol::OllamaChat => {
            if let Some(s) = payload
                .get("message")
                .and_then(|m| m.get("content"))
                .and_then(Value::as_str)
            {
                return Ok(s.to_string());
            }
            if let Some(s) = payload.get("response").and_then(Value::as_str) {
                return Ok(s.to_string());
            }
            Err(DirectError::new(
                ErrorCategory::Protocol,
                "Ollama 响应中缺少文本内容。",
                false,
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    use axum::http::{HeaderMap, StatusCode};
    use axum::response::IntoResponse;
    use axum::routing::{get, post};
    use axum::Router;
    use tokio::net::TcpListener;

    use super::*;

    async fn spawn_mock_server(app: Router) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        format!("http://{addr}")
    }

    #[tokio::test]
    async fn catalog_and_chat_use_the_same_gateway_and_credential() {
        let app = Router::new()
            .route(
                "/proxy/v2/models",
                get(|headers: HeaderMap| async move {
                    assert!(headers[AUTHORIZATION] == "Bearer fixture");
                    axum::Json(json!({"data": [{"id":"a"}, {"id":"b"}, {"id":"a"}]}))
                }),
            )
            .route(
                "/proxy/v2/chat/completions",
                post(|headers: HeaderMap| async move {
                    assert!(headers[AUTHORIZATION] == "Bearer fixture");
                    axum::Json(json!({"choices":[{"message":{"content":"reply"}}]}))
                }),
            )
            .route(
                "/api/tags",
                get(|| async {
                    axum::Json(json!({"models":[{"model":"local"}, {"name":"other"}]}))
                }),
            );
        let base = spawn_mock_server(app).await;
        let cfg = DirectClientConfig::new(
            DirectProtocol::OpenaiChat,
            &format!("{base}/proxy/v2/chat/completions/"),
            " \u{feff}bEaReR  fixture\u{200b} ",
        )
        .unwrap();
        assert_eq!(cfg.provider_catalog().await.unwrap(), ["a", "b"]);
        let client = DirectClient::new(cfg).unwrap();
        let req = CanonicalChatRequest::new("a", vec![]);
        assert_eq!(
            client
                .complete_text(&req, CancellationToken::new())
                .await
                .unwrap(),
            "reply"
        );
        let ollama =
            DirectClientConfig::new(DirectProtocol::OllamaChat, &format!("{base}/api/chat"), "")
                .unwrap();
        assert_eq!(ollama.provider_catalog().await.unwrap(), ["local", "other"]);
    }

    #[tokio::test]
    async fn catalog_errors_never_echo_redirects_secrets_or_response_bodies() {
        let app = Router::new()
            .route(
                "/v1/models",
                get(|| async { (StatusCode::UNAUTHORIZED, "private body") }),
            )
            .route(
                "/go/v1/models",
                get(|| async { axum::response::Redirect::temporary("/v1/models") }),
            )
            .route("/empty/v1/models", get(|| async { "[]" }))
            .route("/bad/v1/models", get(|| async { "private body" }));
        let base = spawn_mock_server(app).await;
        for (prefix, expected) in [
            ("", "401"),
            ("/go", "307"),
            ("/bad", "无法识别"),
            ("/absent", "404"),
        ] {
            let cfg = DirectClientConfig::new(
                DirectProtocol::OpenaiChat,
                &format!("{base}{prefix}"),
                "fixture",
            )
            .unwrap();
            let reason = cfg.provider_catalog().await.unwrap_err().safe_message;
            assert!(reason.contains(expected), "{reason}");
            assert!(
                !reason.contains("private")
                    && !reason.contains("fixture")
                    && !reason.contains(&base)
            );
        }
        let mut cfg =
            DirectClientConfig::new(DirectProtocol::OpenaiChat, &format!("{base}/empty"), "")
                .unwrap();
        assert!(cfg.provider_catalog().await.unwrap().is_empty());
        cfg.api_key = "invalid\nheader".into();
        assert_eq!(
            cfg.provider_catalog().await.unwrap_err().category,
            ErrorCategory::Authentication
        );
    }

    #[tokio::test]
    async fn streams_all_four_direct_protocols_end_to_end() {
        let app = Router::new()
            .route(
                "/v1/chat/completions",
                post(|| async {
                    let body = concat!(
                        "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"秘密思考\"}}]}\n\n",
                        "data: {\"choices\":[{\"delta\":{\"content\":\"你好\"}}]}\n\n",
                        "data: {\"choices\":[{\"delta\":{\"content\":\"，世界\"}}]}\n\n",
                        "data: [DONE]\n\n"
                    );
                    (
                        StatusCode::OK,
                        [(CONTENT_TYPE, "text/event-stream")],
                        body,
                    )
                }),
            )
            .route(
                "/v1/responses",
                post(|| async {
                    let body = concat!(
                        "event: response.reasoning_text.delta\ndata: {\"type\":\"response.reasoning_text.delta\",\"delta\":\"想一想\"}\n\n",
                        "event: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"Responses回复\"}\n\n",
                        "event: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{\"usage\":{\"total_tokens\":12}}}\n\n"
                    );
                    (StatusCode::OK, [(CONTENT_TYPE, "text/event-stream")], body)
                }),
            )
            .route(
                "/v1/messages",
                post(|headers: HeaderMap| async move {
                    assert_eq!(
                        headers.get("x-api-key").and_then(|v| v.to_str().ok()),
                        Some("ant-key")
                    );
                    let body = concat!(
                        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"claude想\"}}\n\n",
                        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"Anthropic你好\"}}\n\n",
                        "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n"
                    );
                    (StatusCode::OK, [(CONTENT_TYPE, "text/event-stream")], body)
                }),
            )
            .route(
                "/api/chat",
                post(|| async {
                    let body = concat!(
                        "{\"message\":{\"role\":\"assistant\",\"thinking\":\"本地思考\",\"content\":\"Ollama\"},\"done\":false}\n",
                        "{\"message\":{\"role\":\"assistant\",\"content\":\"回答\"},\"done\":true,\"eval_count\":5}\n"
                    );
                    (StatusCode::OK, [(CONTENT_TYPE, "application/x-ndjson")], body)
                }),
            );

        let base = spawn_mock_server(app).await;

        // 1. OpenAI Chat (also verify /v1 deduplication!)
        let cfg = DirectClientConfig::new(DirectProtocol::OpenaiChat, &format!("{base}/v1"), "sk-1")
            .unwrap();
        let client = DirectClient::new(cfg).unwrap();
        let (tx, mut rx) = mpsc::channel(16);
        let req = CanonicalChatRequest::new("gpt-4o-mini", vec![CanonicalMessage::text("user", "hi")]);
        client.stream_into(&req, CancellationToken::new(), &tx).await.unwrap();
        drop(tx);
        let mut texts = String::new();
        let mut reasonings = String::new();
        while let Some(Ok(ev)) = rx.recv().await {
            match ev {
                DirectStreamEvent::TextDelta(t) => texts.push_str(&t),
                DirectStreamEvent::ReasoningDelta(r) => reasonings.push_str(&r),
                _ => {}
            }
        }
        assert_eq!(texts, "你好，世界");
        assert_eq!(reasonings, "秘密思考");

        // 2. OpenAI Responses
        let cfg2 = DirectClientConfig::new(DirectProtocol::OpenaiResponses, &base, "sk-2").unwrap();
        let client2 = DirectClient::new(cfg2).unwrap();
        let (tx, mut rx) = mpsc::channel(16);
        client2.stream_into(&req, CancellationToken::new(), &tx).await.unwrap();
        drop(tx);
        let mut texts2 = String::new();
        while let Some(Ok(ev)) = rx.recv().await {
            if let DirectStreamEvent::TextDelta(t) = ev {
                texts2.push_str(&t);
            }
        }
        assert_eq!(texts2, "Responses回复");

        // 3. Anthropic Messages
        let cfg3 = DirectClientConfig::new(DirectProtocol::AnthropicMessages, &base, "ant-key").unwrap();
        let client3 = DirectClient::new(cfg3).unwrap();
        let (tx, mut rx) = mpsc::channel(16);
        client3.stream_into(&req, CancellationToken::new(), &tx).await.unwrap();
        drop(tx);
        let mut texts3 = String::new();
        while let Some(Ok(ev)) = rx.recv().await {
            if let DirectStreamEvent::TextDelta(t) = ev {
                texts3.push_str(&t);
            }
        }
        assert_eq!(texts3, "Anthropic你好");

        // 4. Ollama NDJSON
        let cfg4 = DirectClientConfig::new(DirectProtocol::OllamaChat, &base, "").unwrap();
        let client4 = DirectClient::new(cfg4).unwrap();
        let (tx, mut rx) = mpsc::channel(16);
        client4.stream_into(&req, CancellationToken::new(), &tx).await.unwrap();
        drop(tx);
        let mut texts4 = String::new();
        while let Some(Ok(ev)) = rx.recv().await {
            if let DirectStreamEvent::TextDelta(t) = ev {
                texts4.push_str(&t);
            }
        }
        assert_eq!(texts4, "Ollama回答");
    }

    #[tokio::test]
    async fn retries_on_503_before_first_event_and_fails_fast_on_401() {
        let attempts = Arc::new(AtomicUsize::new(0));
        let attempts_c = Arc::clone(&attempts);
        let app = Router::new()
            .route(
                "/v1/chat/completions",
                post(move || {
                    let c = Arc::clone(&attempts_c);
                    async move {
                        let n = c.fetch_add(1, Ordering::SeqCst) + 1;
                        if n < 2 {
                            (StatusCode::SERVICE_UNAVAILABLE, "overloaded").into_response()
                        } else {
                            (
                                StatusCode::OK,
                                [(CONTENT_TYPE, "text/event-stream")],
                                "data: {\"choices\":[{\"delta\":{\"content\":\"重试成功\"}}]}\n\ndata: [DONE]\n\n",
                            )
                                .into_response()
                        }
                    }
                }),
            )
            .route(
                "/auth/v1/chat/completions",
                post(|| async { (StatusCode::UNAUTHORIZED, "bad key") }),
            );

        let base = spawn_mock_server(app).await;
        let req = CanonicalChatRequest::new("m", vec![CanonicalMessage::text("user", "hi")]);

        let cfg = DirectClientConfig::new(DirectProtocol::OpenaiChat, &base, "k").unwrap();
        let client = DirectClient::new(cfg).unwrap();
        let (tx, mut rx) = mpsc::channel(8);
        client.stream_into(&req, CancellationToken::new(), &tx).await.unwrap();
        drop(tx);
        assert_eq!(attempts.load(Ordering::SeqCst), 2);
        let mut got = String::new();
        while let Some(Ok(ev)) = rx.recv().await {
            if let DirectStreamEvent::TextDelta(t) = ev {
                got.push_str(&t);
            }
        }
        assert_eq!(got, "重试成功");

        let auth_cfg =
            DirectClientConfig::new(DirectProtocol::OpenaiChat, &format!("{base}/auth"), "bad")
                .unwrap();
        let auth_client = DirectClient::new(auth_cfg).unwrap();
        let (tx2, _rx2) = mpsc::channel(8);
        let err = auth_client
            .stream_into(&req, CancellationToken::new(), &tx2)
            .await
            .unwrap_err();
        assert_eq!(err.category, ErrorCategory::Authentication);
        assert!(!err.retryable);
    }

    #[test]
    fn rejects_url_with_credentials_or_query() {
        assert!(validate_base_url("https://user:pass@api.example.com/v1").is_err());
        let cfg = DirectClientConfig::new(
            DirectProtocol::OpenaiChat,
            "https://api.example.com/v1",
            "sk-super-secret-value-999",
        )
        .unwrap();
        let dbg = format!("{cfg:?}");
        assert!(!dbg.contains("sk-super-secret-value-999"));
        assert!(dbg.contains("***"));
        assert!(validate_base_url("https://api.example.com/v1?foo=bar").is_err());
        assert!(validate_base_url("ftp://example.com").is_err());
        assert_eq!(
            validate_base_url("https://api.example.com/v1/").unwrap(),
            "https://api.example.com/v1"
        );
    }
}
