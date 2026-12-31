//! Headless Companion MCP Streamable HTTP server (`docs/backend-and-control.md` §8).
//!
//! Strictly UI-free: zero window, graphics, or WebView dependencies.

pub mod security;

use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex, RwLock};

use axum::body::Bytes;
use axum::extract::{ConnectInfo, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::routing::post;
use axum::{Json, Router};
use hyper_util::rt::{TokioExecutor, TokioIo};
use hyper_util::server::conn::auto::Builder as AutoConnBuilder;
use meapet_protocol::CapabilityRegistry;
use serde_json::{json, Value};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;
use tokio_util::sync::CancellationToken;
use tower::Service;

pub use security::{
    is_valid_host_header, is_valid_origin_header, parse_concrete_ip, verify_bearer_token,
    McpServerConfig, SlidingRateLimiter, ValidatedMcpConfig, DEFAULT_MAX_BODY_BYTES,
    DEFAULT_RATE_LIMIT_PER_MIN, MIN_AUTH_TOKEN_LEN,
};

const IDEMPOTENCY_CACHE_CAP: usize = 256;

struct IdempotencyCache {
    order: VecDeque<String>,
    entries: HashMap<String, Value>,
}

impl IdempotencyCache {
    fn new() -> Self {
        Self {
            order: VecDeque::new(),
            entries: HashMap::new(),
        }
    }

    fn get(&self, key: &str) -> Option<Value> {
        self.entries.get(key).cloned()
    }

    fn insert(&mut self, key: String, val: Value) {
        if !self.entries.contains_key(&key) {
            self.order.push_back(key.clone());
            while self.order.len() > IDEMPOTENCY_CACHE_CAP {
                if let Some(oldest) = self.order.pop_front() {
                    self.entries.remove(&oldest);
                }
            }
        }
        self.entries.insert(key, val);
    }
}

struct McpState {
    listen_ip: IpAddr,
    port: u16,
    allowed_ip: IpAddr,
    auth_token: Arc<RwLock<Vec<u8>>>,
    use_tls: bool,
    max_body_bytes: usize,
    limiter: SlidingRateLimiter,
    registry: Arc<CapabilityRegistry>,
    idempotency: Mutex<IdempotencyCache>,
}

/// Running Companion MCP HTTP/HTTPS(mTLS) server handle.
pub struct CompanionMcpServer {
    local_addr: SocketAddr,
    use_tls: bool,
    auth_token: Arc<RwLock<Vec<u8>>>,
    shutdown: CancellationToken,
    stopped: CancellationToken,
}

impl CompanionMcpServer {
    /// Validates `config`, binds the socket, and starts serving Companion MCP Streamable HTTP.
    pub async fn start(
        config: McpServerConfig,
        registry: Arc<CapabilityRegistry>,
    ) -> Result<Self, String> {
        let validated = config.validate()?;
        let bind_addr = SocketAddr::new(validated.listen_ip, validated.port);
        let listener = TcpListener::bind(bind_addr)
            .await
            .map_err(|e| format!("无法绑定 Companion MCP 端口 {bind_addr}: {e}"))?;
        let local_addr = listener
            .local_addr()
            .map_err(|e| format!("读取本地监听地址失败: {e}"))?;

        let auth_token = Arc::new(RwLock::new(validated.auth_token));
        let state = Arc::new(McpState {
            listen_ip: local_addr.ip(),
            port: local_addr.port(),
            allowed_ip: validated.allowed_ip,
            auth_token: Arc::clone(&auth_token),
            use_tls: validated.use_tls,
            max_body_bytes: validated.max_body_bytes,
            limiter: SlidingRateLimiter::new(validated.rate_limit_per_minute),
            registry,
            idempotency: Mutex::new(IdempotencyCache::new()),
        });

        let router = Router::new()
            .route("/mcp", post(handle_mcp_request))
            .route("/", post(handle_mcp_request))
            .layer(axum::extract::DefaultBodyLimit::max(
                validated.max_body_bytes.saturating_mul(2).max(256 * 1024),
            ))
            .with_state(state);

        let shutdown = CancellationToken::new();
        let task_shutdown = shutdown.clone();
        let stopped = CancellationToken::new();
        let listener_done = stopped.clone();
        let tls_acceptor = validated.tls_config.map(TlsAcceptor::from);

        tokio::spawn(async move {
            loop {
                let accepted = tokio::select! {
                    _ = task_shutdown.cancelled() => break,
                    res = listener.accept() => res,
                };
                let Ok((tcp_stream, peer_addr)) = accepted else {
                    continue;
                };

                let app = router.clone();
                let acceptor = tls_acceptor.clone();
                let stop_connection = task_shutdown.clone();
                tokio::spawn(async move {
                    let svc = hyper::service::service_fn(
                        move |mut req: hyper::Request<hyper::body::Incoming>| {
                            req.extensions_mut().insert(ConnectInfo(peer_addr));
                            let mut app_clone = app.clone();
                            async move {
                                let axum_req = req.map(axum::body::Body::new);
                                app_clone.call(axum_req).await
                            }
                        },
                    );

                    let serve = async {
                        let builder = AutoConnBuilder::new(TokioExecutor::new());
                        if let Some(tls) = acceptor {
                            if let Ok(stream) = tls.accept(tcp_stream).await {
                                let _ = builder.serve_connection(TokioIo::new(stream), svc).await;
                            }
                        } else {
                            let _ = builder
                                .serve_connection(TokioIo::new(tcp_stream), svc)
                                .await;
                        }
                    };
                    // Stop keep-alive connections and pending TLS handshakes
                    // when control is disabled or the listener is replaced.
                    tokio::select! {
                        biased;
                        _ = stop_connection.cancelled() => {}
                        _ = serve => {}
                    }
                });
            }
            drop(listener);
            listener_done.cancel();
        });

        Ok(Self {
            local_addr,
            use_tls: validated.use_tls,
            auth_token,
            shutdown,
            stopped,
        })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    pub fn endpoint_url(&self) -> String {
        let scheme = if self.use_tls { "https" } else { "http" };
        format!("{scheme}://{}/mcp", self.local_addr)
    }

    /// Reuse the validated listener, including its TLS and rate limits.
    /// Every request, including keep-alive, checks the current credential.
    pub fn replace_auth_token(&self, token: &str) -> Result<(), String> {
        let token = token.trim();
        if token.len() < MIN_AUTH_TOKEN_LEN {
            return Err(format!("控制令牌至少需要 {MIN_AUTH_TOKEN_LEN} 字节"));
        }
        let mut active = self.auth_token.write().unwrap_or_else(|e| e.into_inner());
        *active = token.as_bytes().to_vec();
        Ok(())
    }

    pub fn shutdown(&self) {
        self.shutdown.cancel();
    }

    /// Wait for the old socket to be released before rebinding the same
    /// configured address. Cancellation alone does not release a TcpListener.
    pub async fn stop(self) {
        self.shutdown();
        self.stopped.cancelled().await;
    }
}

impl Drop for CompanionMcpServer {
    fn drop(&mut self) {
        self.shutdown.cancel();
    }
}

/// Ordered 6-step security middleware (`docs/backend-and-control.md` §8.2) + MCP JSON-RPC 2.0 handler.
async fn handle_mcp_request(
    State(state): State<Arc<McpState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Bytes,
) -> impl IntoResponse {
    // Gate 1: Source IP must strictly equal `allowed_agent_ip`
    if peer.ip() != state.allowed_ip {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({"error": "forbidden_source_ip"})),
        );
    }

    // Gate 2: Host header must match bound address & port (loopback also allows localhost)
    let host_hdr = headers
        .get(axum::http::header::HOST)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if !is_valid_host_header(host_hdr, state.listen_ip, state.port) {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({"error": "invalid_host_header"})),
        );
    }

    // Gate 3: If Origin header is present, it must match the listening origin
    if let Some(origin_val) = headers.get(axum::http::header::ORIGIN) {
        let origin_str = origin_val.to_str().unwrap_or("");
        if !is_valid_origin_header(origin_str, state.listen_ip, state.port, state.use_tls) {
            return (
                StatusCode::FORBIDDEN,
                Json(json!({"error": "invalid_origin_header"})),
            );
        }
    }

    // Gate 4: Constant-time Bearer token check
    let auth_hdr = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok());
    let authorized = {
        let current = state.auth_token.read().unwrap_or_else(|e| e.into_inner());
        verify_bearer_token(auth_hdr, &current)
    };
    if !authorized {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error": "invalid_bearer_token"})),
        );
    }

    // Gate 5: Per-IP rate limit
    if !state.limiter.allow() {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            Json(json!({"error": "rate_limit_exceeded"})),
        );
    }

    // Gate 6: Bounded request body size
    if body.len() > state.max_body_bytes {
        return (
            StatusCode::PAYLOAD_TOO_LARGE,
            Json(json!({"error": "payload_too_large"})),
        );
    }

    // Dispatch MCP JSON-RPC 2.0
    let req_json: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(_) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": {"code": -32700, "message": "Parse error"}
                })),
            );
        }
    };

    let id = req_json.get("id").cloned().unwrap_or(Value::Null);
    let method = req_json.get("method").and_then(Value::as_str).unwrap_or("");
    let params = req_json.get("params").cloned().unwrap_or_else(|| json!({}));

    let resp = match method {
        "initialize" => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "protocolVersion": "2025-03-26",
                "capabilities": {"tools": {"listChanged": false}},
                "serverInfo": {"name": "meapet-companion-mcp", "version": "0.1.0"}
            }
        }),
        "notifications/initialized" | "ping" => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {}
        }),
        "tools/list" => {
            let tools: Vec<Value> = state
                .registry
                .mcp_tools()
                .into_iter()
                .map(|t| {
                    json!({
                        "name": t.name,
                        "description": t.description,
                        "inputSchema": t.input_schema,
                    })
                })
                .collect();
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {"tools": tools}
            })
        }
        "tools/call" => dispatch_tool_call(&state, id, params).await,
        _ => json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": {"code": -32601, "message": format!("Method not found: {method}")}
        }),
    };

    (StatusCode::OK, Json(resp))
}

async fn dispatch_tool_call(state: &Arc<McpState>, id: Value, params: Value) -> Value {
    let Some(name) = params.get("name").and_then(Value::as_str) else {
        return json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": {"code": -32602, "message": "Missing tool name"}
        });
    };
    let arguments = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));
    let request_id = arguments
        .get("request_id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();

    if !request_id.is_empty() {
        let cache_key = format!("{name}:{request_id}");
        if let Some(cached) = state
            .idempotency
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&cache_key)
        {
            return json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "content": [{"type": "text", "text": cached.to_string()}],
                    "structuredContent": cached,
                    "isError": false
                }
            });
        }
    }

    let reg = Arc::clone(&state.registry);
    let name_owned = name.to_string();
    let req_id_for_exec = request_id.clone();
    let exec =
        tokio::task::spawn_blocking(move || reg.invoke(&name_owned, req_id_for_exec, arguments))
            .await;

    match exec {
        Ok(Ok(val)) => {
            if !request_id.is_empty() {
                let cache_key = format!("{name}:{request_id}");
                state
                    .idempotency
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(cache_key, val.clone());
            }
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "content": [{"type": "text", "text": val.to_string()}],
                    "structuredContent": val,
                    "isError": false
                }
            })
        }
        Ok(Err(tool_err)) => {
            let err_obj = json!({
                "code": tool_err.code.as_str(),
                "safe_message": tool_err.safe_message,
                "retryable": tool_err.retryable,
            });
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "content": [{"type": "text", "text": err_obj.to_string()}],
                    "structuredContent": err_obj,
                    "isError": true
                }
            })
        }
        Err(_) => json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": {"code": -32603, "message": "Internal execution failure"}
        }),
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    use meapet_protocol::builtin_tool_definitions;
    use rcgen::{BasicConstraints, CertificateParams, DnType, IsCa, KeyPair};

    use super::*;

    fn test_registry(counter: Arc<AtomicUsize>) -> Arc<CapabilityRegistry> {
        let reg = Arc::new(CapabilityRegistry::new());
        for def in builtin_tool_definitions() {
            let c = Arc::clone(&counter);
            let name = def.name.clone();
            reg.register(
                def,
                Arc::new(move |_| {
                    if name == "meapet_say" {
                        c.fetch_add(1, Ordering::SeqCst);
                    }
                    Ok(json!({"status": "ok", "tool": name}))
                }),
            )
            .unwrap();
        }
        reg
    }

    #[tokio::test]
    async fn rotation_revokes_the_previous_token_and_listener_can_be_rebound() {
        let first = "first-test-control-token-local-00001";
        let next = "second-test-control-token-local-0002";
        let mut cfg = McpServerConfig {
            auth_token: first.into(),
            port: 0,
            ..Default::default()
        };
        let registry = test_registry(Arc::new(AtomicUsize::new(0)));
        let server = CompanionMcpServer::start(cfg.clone(), registry.clone())
            .await
            .unwrap();
        let url = server.endpoint_url();
        cfg.port = server.local_addr().port();
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let post = |token: &str| {
            client
                .post(&url)
                .bearer_auth(token)
                .json(&json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}))
        };
        assert_eq!(post(first).send().await.unwrap().status(), StatusCode::OK);
        assert!(server.replace_auth_token("too-short").is_err());
        assert_eq!(post(first).send().await.unwrap().status(), StatusCode::OK);
        server.replace_auth_token(next).unwrap();
        assert_eq!(
            post(first).send().await.unwrap().status(),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(post(next).send().await.unwrap().status(), StatusCode::OK);
        server.stop().await;
        assert!(post(next).send().await.is_err());
        let rebound = CompanionMcpServer::start(cfg, registry).await.unwrap();
        assert_eq!(rebound.endpoint_url(), url);
        assert_eq!(
            post(next).send().await.unwrap().status(),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(post(first).send().await.unwrap().status(), StatusCode::OK);
        rebound.stop().await;
    }

    #[tokio::test]
    async fn enforces_all_six_security_gates_and_executes_four_mcp_tools() {
        let counter = Arc::new(AtomicUsize::new(0));
        let token = "meapet-test-secret-token-with-32-plus-chars";
        let cfg = McpServerConfig {
            listen_host: "127.0.0.1".to_string(),
            port: 0,
            allowed_agent_ip: "127.0.0.1".to_string(),
            auth_token: token.to_string(),
            allow_insecure_http: false,
            cert_file: String::new(),
            key_file: String::new(),
            ca_file: String::new(),
            max_body_bytes: 8192,
            rate_limit_per_minute: 20,
        };
        let server = CompanionMcpServer::start(cfg, test_registry(Arc::clone(&counter)))
            .await
            .expect("start mcp server");
        let url = server.endpoint_url();
        let client = reqwest::Client::new();

        // Gate 4: Missing Bearer -> 401
        let r_unauth = client
            .post(&url)
            .json(&json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}))
            .send()
            .await
            .unwrap();
        assert_eq!(r_unauth.status(), StatusCode::UNAUTHORIZED);

        // Gate 3: Bad Origin -> 403
        let r_bad_origin = client
            .post(&url)
            .header("Authorization", format!("Bearer {token}"))
            .header("Origin", "http://evil.example:9999")
            .json(&json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}))
            .send()
            .await
            .unwrap();
        assert_eq!(r_bad_origin.status(), StatusCode::FORBIDDEN);

        // Gate 6: Oversized body -> 413
        let huge_payload = "x".repeat(10_000);
        let r_huge = client
            .post(&url)
            .header("Authorization", format!("Bearer {token}"))
            .body(huge_payload)
            .send()
            .await
            .unwrap();
        assert_eq!(r_huge.status(), StatusCode::PAYLOAD_TOO_LARGE);

        // Valid tools/list returns all 4 tools
        let list_resp: Value = client
            .post(&url)
            .header("Authorization", format!("Bearer {token}"))
            .json(&json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(list_resp["result"]["tools"].as_array().unwrap().len(), 4);

        // Valid tools/call with request_id idempotency (2 calls -> 1 execution)
        let call_body = json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "meapet_say",
                "arguments": {
                    "request_id": "idem-1",
                    "segments": [{
                        "display_text": "你好",
                        "voice_text": "你好",
                        "voice_language": "zh-CN",
                        "mood": "happy",
                        "tts_style": ""
                    }]
                }
            }
        });
        let r1: Value = client
            .post(&url)
            .header("Authorization", format!("Bearer {token}"))
            .json(&call_body)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(r1["result"]["isError"], false);

        let r2: Value = client
            .post(&url)
            .header("Authorization", format!("Bearer {token}"))
            .json(&call_body)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(r2["result"]["isError"], false);
        assert_eq!(counter.load(Ordering::SeqCst), 1);

        server.shutdown();
    }

    #[tokio::test]
    async fn real_mtls_handshake_accepts_signed_client_cert_and_rejects_unauthenticated_client() {
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("meapet_mtls_test_{ts}"));
        fs::create_dir_all(&dir).unwrap();

        // Generate CA
        let mut ca_params = CertificateParams::default();
        ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        ca_params
            .distinguished_name
            .push(DnType::CommonName, "MeaPet Test CA");
        let ca_key = KeyPair::generate().unwrap();
        let ca_cert = ca_params.self_signed(&ca_key).unwrap();

        // Generate Server cert signed by CA for 127.0.0.1
        let server_params = CertificateParams::new(vec!["127.0.0.1".to_string()]).unwrap();
        let server_key = KeyPair::generate().unwrap();
        let server_cert = server_params
            .signed_by(&server_key, &ca_cert, &ca_key)
            .unwrap();

        // Generate Client cert signed by CA
        let client_params = CertificateParams::new(vec!["meapet-agent".to_string()]).unwrap();
        let client_key = KeyPair::generate().unwrap();
        let client_cert = client_params
            .signed_by(&client_key, &ca_cert, &ca_key)
            .unwrap();

        let ca_path = dir.join("ca.pem");
        let srv_cert_path = dir.join("server.pem");
        let srv_key_path = dir.join("server.key");
        fs::write(&ca_path, ca_cert.pem()).unwrap();
        fs::write(&srv_cert_path, server_cert.pem()).unwrap();
        fs::write(&srv_key_path, server_key.serialize_pem()).unwrap();

        let token = "mtls-secret-token-0123456789abcdef0123456789";
        let cfg = McpServerConfig {
            listen_host: "127.0.0.1".to_string(),
            port: 0,
            allowed_agent_ip: "127.0.0.1".to_string(),
            auth_token: token.to_string(),
            allow_insecure_http: false,
            cert_file: srv_cert_path.display().to_string(),
            key_file: srv_key_path.display().to_string(),
            ca_file: ca_path.display().to_string(),
            max_body_bytes: DEFAULT_MAX_BODY_BYTES,
            rate_limit_per_minute: 60,
        };
        let server = CompanionMcpServer::start(cfg, test_registry(Arc::new(AtomicUsize::new(0))))
            .await
            .expect("start mTLS server");
        let url = server.endpoint_url();
        assert!(url.starts_with("https://"));

        let ca_reqwest = reqwest::Certificate::from_pem(ca_cert.pem().as_bytes()).unwrap();

        // Client WITHOUT client cert MUST fail TLS handshake
        let no_cert_client = reqwest::Client::builder()
            .add_root_certificate(ca_reqwest.clone())
            .build()
            .unwrap();
        let fail_res = no_cert_client
            .post(&url)
            .header("Authorization", format!("Bearer {token}"))
            .json(&json!({"jsonrpc": "2.0", "id": 1, "method": "initialize"}))
            .send()
            .await;
        assert!(
            fail_res.is_err(),
            "mTLS must reject clients without a CA-signed cert"
        );

        // Client WITH CA-signed client cert MUST succeed
        let combined_identity = format!("{}\n{}", client_cert.pem(), client_key.serialize_pem());
        let identity = reqwest::Identity::from_pem(combined_identity.as_bytes()).unwrap();
        let mtls_client = reqwest::Client::builder()
            .add_root_certificate(ca_reqwest)
            .identity(identity)
            .build()
            .unwrap();
        let ok_resp: Value = mtls_client
            .post(&url)
            .header("Authorization", format!("Bearer {token}"))
            .json(&json!({"jsonrpc": "2.0", "id": 1, "method": "initialize"}))
            .send()
            .await
            .expect("mTLS request succeeds")
            .json()
            .await
            .unwrap();
        assert_eq!(
            ok_resp["result"]["serverInfo"]["name"],
            "meapet-companion-mcp"
        );

        server.shutdown();
        let _ = fs::remove_dir_all(&dir);
    }
}
