//! Explicit local-only generation. No provider settings, stored keys, tools,
//! redirects, proxy, user-supplied URL, implicit retries or fallback.
use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalWorkflowServer {
    Ollama,
    Strata,
}

impl LocalWorkflowServer {
    pub fn endpoint(self) -> &'static str {
        match self {
            Self::Ollama => "127.0.0.1:11434",
            Self::Strata => "127.0.0.1:8085",
        }
    }
    pub fn validate_model(self, model: &str) -> Result<(), String> {
        if model.len() > 96
            || model.is_empty()
            || model.to_ascii_lowercase().contains("cloud")
            || !model.starts_with(|c: char| c.is_ascii_alphanumeric())
            || !model
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.:".contains(&b))
        {
            return Err("需要明确指定已加载的本机模型名称".into());
        }
        Ok(())
    }

    pub async fn propose(self, model: &str, prompt: &str) -> Result<String, String> {
        self.propose_with_load(model, prompt, true).await
    }

    pub async fn propose_with_load(
        self,
        model: &str,
        prompt: &str,
        allow_load: bool,
    ) -> Result<String, String> {
        self.propose_with_budget(model, prompt, allow_load, Duration::from_secs(60))
            .await
    }

    pub async fn propose_with_budget(
        self,
        model: &str,
        prompt: &str,
        allow_load: bool,
        budget: Duration,
    ) -> Result<String, String> {
        self.validate_model(model)?;
        let protocol = match self {
            Self::Ollama => DirectProtocol::OllamaChat,
            Self::Strata => DirectProtocol::OpenaiChat,
        };
        let mut config =
            DirectClientConfig::new(protocol, &format!("http://{}", self.endpoint()), "")
                .map_err(|_| "本机模型配置错误")?;
        config.timeout_seconds = budget.as_secs().clamp(1, 86400);
        self.generate(&config, model, prompt, allow_load).await
    }

    async fn generate(
        self,
        config: &DirectClientConfig,
        model: &str,
        prompt: &str,
        allow_load: bool,
    ) -> Result<String, String> {
        let http = reqwest::Client::builder()
            .no_proxy()
            .http1_only()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(3))
            .timeout(Duration::from_secs(config.timeout_seconds.max(1)))
            .build()
            .map_err(|_| "本机模型客户端初始化失败")?;
        let mut request =
            CanonicalChatRequest::new(model, vec![CanonicalMessage::text("user", prompt)]);
        request.stream = false;
        request.temperature = 0.0;
        request.max_tokens = if prompt.len() > 1200 { 1024 } else { 512 };
        let mut cold = false;
        match self {
            Self::Ollama => {
                // Check at submission as well as at selection. An unloaded model
                // can only be woken if the specific review permitted that.
                let active = bounded(http.get(config.endpoint("/api/ps")), 512 * 1024).await?;
                cold = super::readiness::running_ollama(&active, model)?.is_none();
                if cold && !allow_load {
                    return Err("Ollama 模型已卸载，本次未授权加载，未发送请求".into());
                }
                let info = bounded(
                    http.post(config.endpoint("/api/show"))
                        .json(&json!({"model":model})),
                    1024 * 1024,
                )
                .await?;
                if !downloaded_model(&info) {
                    return Err("无法确认该模型已下载到本机，未提交推理请求".into());
                }
            }
            Self::Strata => {
                let info = bounded(http.get(config.endpoint("/v1/models")), 256 * 1024).await?;
                if !loaded_strata(&info, model) {
                    return Err("Strata 未加载所选模型，未提交推理请求。请核对模型 ID。".into());
                }
                request.response_format = Some(json!({"type":"json_object"}));
            }
        }
        let (url, _, mut body) =
            build_request_spec(config, &request).map_err(|_| "无法构造生成请求")?;
        match self {
            Self::Ollama => {
                body["format"] = json!("json");
                if cold {
                    body["keep_alive"] = json!(0);
                } else if let Some(o) = body.as_object_mut() {
                    // Preserve the service's policy for a model already in use.
                    o.remove("keep_alive");
                }
            }
            Self::Strata => {
                if let Some(o) = body.as_object_mut() {
                    o.remove("stream_options");
                }
                body["chat_template_kwargs"] = json!({"enable_thinking":false});
            }
        }
        let reply = bounded(http.post(url).json(&body), 256 * 1024).await?;
        let complete = match self {
            Self::Ollama => {
                reply["model"] == model
                    && reply["done"] == true
                    && reply["done_reason"] == "stop"
                    && reply["message"]["tool_calls"].is_null()
                    && reply["message"]["function_call"].is_null()
            }
            Self::Strata => {
                let c = &reply["choices"][0];
                reply["model"] == model
                    && reply["choices"].as_array().is_some_and(|v| v.len() == 1)
                    && c["finish_reason"] == "stop"
                    && c["message"]["role"] == "assistant"
                    && c["message"]["tool_calls"].is_null()
                    && c["message"]["function_call"].is_null()
                    && c["message"]["content"].is_string()
            }
        };
        if !complete || !reply["error"].is_null() {
            return Err("生成回执不完整、模型不符或包含工具请求，未继续执行".into());
        }
        extract_non_streaming_text(config.protocol, &reply)
            .map_err(|_| "本地生成结果格式错误".into())
    }
}

pub(super) fn loaded_strata(info: &Value, model: &str) -> bool {
    info["data"].as_array().is_some_and(|entries| {
        entries.len() == 1
            && entries[0]["owned_by"] == "strata"
            && entries[0]["id"] == model
            && entries[0]["status"]["value"] == "loaded"
    })
}

pub(super) fn downloaded_model(info: &Value) -> bool {
    info["details"]["format"] == "gguf"
        && info["remote_host"].is_null()
        && info["remote_model"].is_null()
        && info["model_info"]["general.parameter_count"]
            .as_u64()
            .is_some_and(|v| v > 0)
        && info["capabilities"]
            .as_array()
            .is_some_and(|items| items.iter().any(|v| v == "completion"))
}

pub(super) async fn bounded(
    request: reqwest::RequestBuilder,
    limit: usize,
) -> Result<Value, String> {
    bounded_json(request, limit)
        .await
        .map_err(|error| match error {
            MetadataError::Http(code) => format!("本地模型返回 HTTP {code}，未重试"),
            MetadataError::TooLarge => "本地响应超过限制".into(),
            MetadataError::Format => "本地响应不是 JSON".into(),
            MetadataError::Incomplete => "回执不完整，未重试".into(),
            MetadataError::Timeout | MetadataError::Transport(_) => {
                super::DirectClient::METADATA_OFFLINE.into()
            }
        })
}

pub(super) enum MetadataError {
    Http(u16),
    Transport(&'static str),
    Timeout,
    Incomplete,
    TooLarge,
    Format,
}

// Only fixed codes can cross IPC. Inspect the typed cause, never record the
// request, error chain, hostname, headers, service response or certificate.
fn transport_error(e: reqwest::Error) -> MetadataError {
    use std::error::Error;
    if e.is_timeout() {
        return MetadataError::Timeout;
    }
    if e.is_builder() {
        return MetadataError::Transport("request_build");
    }
    if e.is_body() || e.is_decode() {
        return MetadataError::Incomplete;
    }
    if !e.is_connect() {
        return MetadataError::Transport("no_response");
    }
    let mut source = e.source();
    while let Some(cause) = source {
        if let Some(tls) = cause.downcast_ref::<rustls::Error>() {
            return MetadataError::Transport(match tls {
                rustls::Error::InvalidCertificate(_) => "certificate",
                _ => "tls",
            });
        }
        if let Some(io) = cause.downcast_ref::<std::io::Error>() {
            if io.kind() == std::io::ErrorKind::ConnectionRefused {
                return MetadataError::Transport("refused");
            }
            if io.kind() == std::io::ErrorKind::UnexpectedEof
                && io.to_string() == "tls handshake eof"
            {
                return MetadataError::Transport("tls");
            }
            // hyper-rustls wraps Tokio's io::Error inside a second io::Error.
            // source() may skip both wrappers, including the actual TLS cause.
            if let Some(inner) = io.get_ref() {
                source = Some(inner);
                continue;
            }
        }
        // hyper-util 0.1 exposes its DNS stage via a private ConnectError
        // with a literal Display value. Never match fragments of a URL.
        if cause.to_string() == "dns error" {
            return MetadataError::Transport("dns");
        }
        source = cause.source();
    }
    MetadataError::Transport("connect")
}

// Preserve status without passing an upstream error body, URL or headers to the UI.
pub(super) async fn bounded_json(
    request: reqwest::RequestBuilder,
    limit: usize,
) -> Result<Value, MetadataError> {
    let mut response = request.send().await.map_err(transport_error)?;
    if !response.status().is_success() {
        return Err(MetadataError::Http(response.status().as_u16()));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|e| {
        if e.is_timeout() {
            MetadataError::Timeout
        } else {
            MetadataError::Incomplete
        }
    })? {
        if bytes.len() + chunk.len() > limit {
            return Err(MetadataError::TooLarge);
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes))
        .map_err(|_| MetadataError::Format)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn unknown_cost_and_cloud_are_not_eligible() {
        let mut info = json!({"details":{"format":"gguf"},"model_info":{"general.parameter_count":20},"capabilities":["completion"]});
        assert!(downloaded_model(&info));
        info["remote_host"] = json!("https://example.invalid");
        assert!(!downloaded_model(&info));
        assert!(!downloaded_model(&json!({})));
        for name in ["model:cloud", "user/remote", "", "model\nflag"] {
            for server in [LocalWorkflowServer::Ollama, LocalWorkflowServer::Strata] {
                assert!(server.propose(name, "demo").await.is_err());
            }
        }
    }

    #[tokio::test]
    async fn ollama_rechecks_permission_and_does_not_evict_a_warm_model() {
        use axum::{
            routing::{get, post},
            Json, Router,
        };
        use std::sync::{Arc, Mutex};
        let calls = Arc::new(Mutex::new(Vec::<Value>::new()));
        let log = calls.clone();
        let app = Router::new()
            .route(
                "/api/ps",
                get(|| async { Json(json!({"models":[{"name":"warm"}]})) }),
            )
            .route(
                "/api/show",
                post(|| async {
                    Json(json!({
                        "details":{"format":"gguf"},"model_info":{"general.parameter_count":12},
                        "capabilities":["completion"]
                    }))
                }),
            )
            .route(
                "/api/chat",
                post(move |Json(body): Json<Value>| async move {
                    let model = body["model"].clone();
                    log.lock().unwrap().push(body);
                    Json(json!({"model":if model=="wrong"{json!("other")}else{model},
                    "done":true,"done_reason":"stop","message":{"content":"{}"}}))
                }),
            );
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let cfg = DirectClientConfig::new(
            DirectProtocol::OllamaChat,
            &format!("http://{}", socket.local_addr().unwrap()),
            "",
        )
        .unwrap();
        let task = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
        let route = LocalWorkflowServer::Ollama;
        assert!(route
            .generate(&cfg, "cold", "synthetic", false)
            .await
            .is_err());
        assert!(calls.lock().unwrap().is_empty());
        route
            .generate(&cfg, "warm", "synthetic", false)
            .await
            .unwrap();
        route
            .generate(&cfg, "cold", "synthetic", true)
            .await
            .unwrap();
        assert!(route
            .generate(&cfg, "wrong", "synthetic", true)
            .await
            .is_err());
        let calls = calls.lock().unwrap();
        assert_eq!(calls.len(), 3);
        assert!(calls[0].get("keep_alive").is_none());
        assert_eq!(calls[1]["keep_alive"], 0);
        task.abort();
    }

    #[tokio::test]
    async fn strata_checks_identity_before_sending_and_rejects_tools() {
        use axum::{
            routing::{get, post},
            Json, Router,
        };
        use std::sync::{
            atomic::{AtomicUsize, Ordering},
            Arc,
        };
        let count = Arc::new(AtomicUsize::new(0));
        let n = count.clone();
        let app=Router::new().route("/v1/models",get(||async{
            Json(json!({"data":[{"id":"demo","owned_by":"strata","status":{"value":"loaded"}}]}))
        })).route("/v1/chat/completions",post(move|headers:axum::http::HeaderMap,Json(req):Json<Value>|async move{
            assert!(!headers.contains_key("authorization"));
            assert_eq!(req["model"],"demo");
            assert_eq!(req["stream"],false);
            assert_eq!(req["messages"][0]["content"],"synthetic");
            assert_eq!(req["response_format"]["type"],"json_object");
            assert!(req["tools"].is_null());
            n.fetch_add(1,Ordering::SeqCst);
            Json(json!({"model":"demo","choices":[{"finish_reason":"stop","message":{
                "content":"{}","role":"assistant","tool_calls":[{"function":"untrusted"}]}}]}))
        }));
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let cfg = DirectClientConfig::new(
            DirectProtocol::OpenaiChat,
            &format!("http://{}", socket.local_addr().unwrap()),
            "",
        )
        .unwrap();
        let test = tokio::spawn(async move {
            axum::serve(socket, app).await.unwrap();
        });
        let route = LocalWorkflowServer::Strata;
        assert!(route
            .generate(&cfg, "unknown", "synthetic", false)
            .await
            .is_err());
        assert_eq!(count.load(Ordering::SeqCst), 0);
        assert!(route
            .generate(&cfg, "demo", "synthetic", false)
            .await
            .unwrap_err()
            .contains("工具请求"));
        assert_eq!(count.load(Ordering::SeqCst), 1);
        test.abort();
    }
}
