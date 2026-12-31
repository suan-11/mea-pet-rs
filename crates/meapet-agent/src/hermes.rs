//! Native Hermes TUI Gateway WebSocket JSON-RPC 2.0 adapter (`docs/backend-and-control.md` §3.2).
//!
//! Strictly UI-free: zero window, graphics, or WebView dependencies.
//!
//! Wire contract:
//! - Connects to `ws(s)://<host>/api/ws?token=...` (token encoded at connect time only; config URL
//!   forbids query/credentials; non-loopback `ws://` rejected unless `allow_insecure_ws = true`).
//! - Waits for `method = "event"`, `params.type = "gateway.ready"` before entering `Online`.
//! - Manages `session.create` / `session.resume` (persisting `stored_session_id`).
//! - Uploads inline image attachments via `image.attach_bytes` before `prompt.submit`.
//! - Rejects interactive authorization events (`approval/clarify/secret/sudo.request`) safely by
//!   calling `session.interrupt` and returning a safe permission refusal (never auto-approves).
//! - Records pre-submit `session.history` baseline so disconnect recovery uses `session.resume` +
//!   `session.history` reconciliation without blindly re-submitting `prompt.submit`.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use meapet_protocol::ErrorCategory;
use serde_json::{json, Map, Value};
use tokio::sync::{mpsc, oneshot, watch};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{connect_async, connect_async_tls_with_config};
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::{
    build_ws_tls_connector, is_loopback_host, AgentChatSubmit, AgentConnectionState,
    AgentTurnEvent, SafeToolStatus,
};

const INTERACTIVE_REQUEST_EVENTS: &[&str] = &[
    "approval.request",
    "clarify.request",
    "secret.request",
    "sudo.request",
];

const MAX_WS_FRAME_BYTES: usize = 100 * 1024 * 1024;

/// Validated Hermes TUI Gateway configuration.
#[derive(Clone)]
pub struct HermesConfig {
    pub base_url: String,
    pub auth_token: String,
    pub model: String,
    pub session_id: String,
    pub remote_session_id: String,
    pub history_turns: usize,
    pub timeout_seconds: u64,
    pub allow_insecure_ws: bool,
    pub verify_tls: bool,
    pub ca_file: String,
}

impl std::fmt::Debug for HermesConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HermesConfig")
            .field("base_url", &self.base_url)
            .field(
                "auth_token",
                &if self.auth_token.is_empty() {
                    ""
                } else {
                    "***"
                },
            )
            .field("model", &self.model)
            .field("session_id", &self.session_id)
            .field("remote_session_id", &self.remote_session_id)
            .field("history_turns", &self.history_turns)
            .field("timeout_seconds", &self.timeout_seconds)
            .field("allow_insecure_ws", &self.allow_insecure_ws)
            .field("verify_tls", &self.verify_tls)
            .field("ca_file", &self.ca_file)
            .finish()
    }
}

impl HermesConfig {
    /// Validates and normalizes the Hermes WebSocket endpoint.
    pub fn normalized_base_url(&self) -> Result<String, String> {
        let mut parsed = Url::parse(self.base_url.trim())
            .map_err(|_| "Hermes base_url 不是合法的 WebSocket URL。".to_string())?;
        let scheme = parsed.scheme();
        if scheme != "ws" && scheme != "wss" {
            return Err("Hermes 地址必须使用 ws:// 或 wss:// 协议。".to_string());
        }
        if !parsed.username().is_empty()
            || parsed.password().is_some()
            || parsed.query().is_some()
            || parsed.fragment().is_some()
        {
            return Err("Hermes base_url 不得包含凭据、查询参数或锚点。".to_string());
        }
        let host = parsed
            .host_str()
            .ok_or_else(|| "Hermes base_url 缺少主机名。".to_string())?;
        if scheme == "ws" && !is_loopback_host(host) && !self.allow_insecure_ws {
            return Err(
                "非本机回环 Hermes 地址默认必须使用 wss://；如在可信内网使用明文 ws:// 请显式开启 allow_insecure_ws。"
                    .to_string(),
            );
        }
        let trimmed_path = parsed.path().trim_end_matches('/');
        let target_path = if trimmed_path.is_empty() {
            "/api/ws".to_string()
        } else if trimmed_path.ends_with("/api/ws") {
            trimmed_path.to_string()
        } else {
            format!("{trimmed_path}/api/ws")
        };
        parsed.set_path(&target_path);
        Ok(parsed.to_string())
    }

    pub fn validate(&self) -> Result<(), String> {
        let _ = self.normalized_base_url()?;
        if self.auth_token.trim().is_empty() {
            return Err(
                "Hermes 需要配置 WebSocket 访问令牌（例如 $MEA_PET_HERMES_DASHBOARD_SESSION_TOKEN）。"
                    .to_string(),
            );
        }
        Ok(())
    }

    /// Encodes `auth_token` onto `/api/ws?token=...` at connect time only.
    pub fn authenticated_url(&self) -> Result<String, String> {
        let base = self.normalized_base_url()?;
        let mut parsed = Url::parse(&base).map_err(|e| format!("URL parse failed: {e}"))?;
        if !self.auth_token.trim().is_empty() {
            parsed
                .query_pairs_mut()
                .append_pair("token", self.auth_token.trim());
        }
        Ok(parsed.to_string())
    }
}

enum HermesCmd {
    SubmitChat {
        req: AgentChatSubmit,
        events_tx: mpsc::Sender<AgentTurnEvent>,
        ack_tx: oneshot::Sender<Result<(), String>>,
    },
    CancelChat {
        turn_id: String,
    },
}

/// Persistent Hermes TUI Gateway JSON-RPC 2.0 client.
pub struct HermesClient {
    cmd_tx: mpsc::Sender<HermesCmd>,
    state_rx: watch::Receiver<AgentConnectionState>,
    fatal_reason: Arc<Mutex<Option<String>>>,
    remote_session_id: Arc<Mutex<String>>,
    shutdown: CancellationToken,
}

impl HermesClient {
    pub fn start(config: HermesConfig) -> Result<Self, String> {
        config.validate()?;
        let (cmd_tx, cmd_rx) = mpsc::channel(32);
        let (state_tx, state_rx) = watch::channel(AgentConnectionState::Disconnected);
        let fatal_reason = Arc::new(Mutex::new(None));
        let remote_session_id = Arc::new(Mutex::new(config.remote_session_id.trim().to_string()));
        let shutdown = CancellationToken::new();

        let task_fatal = Arc::clone(&fatal_reason);
        let task_remote = Arc::clone(&remote_session_id);
        let task_shutdown = shutdown.clone();
        tokio::spawn(async move {
            run_hermes_actor(
                config,
                cmd_rx,
                state_tx,
                task_fatal,
                task_remote,
                task_shutdown,
            )
            .await;
        });

        Ok(Self {
            cmd_tx,
            state_rx,
            fatal_reason,
            remote_session_id,
            shutdown,
        })
    }

    pub fn state(&self) -> AgentConnectionState {
        *self.state_rx.borrow()
    }

    pub fn fatal_reason(&self) -> Option<String> {
        self.fatal_reason
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn remote_session_id(&self) -> String {
        self.remote_session_id
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub async fn wait_online(&self, timeout: Duration) -> Result<(), String> {
        let mut rx = self.state_rx.clone();
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            match *rx.borrow() {
                AgentConnectionState::Online => return Ok(()),
                AgentConnectionState::Fatal => {
                    return Err(self
                        .fatal_reason()
                        .unwrap_or_else(|| "Hermes Gateway 握手或认证失败。".to_string()));
                }
                _ => {}
            }
            let now = tokio::time::Instant::now();
            if now >= deadline {
                return Err("等待 Hermes Gateway 建连超时。".to_string());
            }
            if tokio::time::timeout(deadline - now, rx.changed())
                .await
                .is_err()
            {
                return Err("等待 Hermes Gateway 建连超时。".to_string());
            }
        }
    }

    pub async fn submit_chat(
        &self,
        req: AgentChatSubmit,
    ) -> Result<mpsc::Receiver<AgentTurnEvent>, String> {
        let (events_tx, events_rx) = mpsc::channel(64);
        let (ack_tx, ack_rx) = oneshot::channel();
        self.cmd_tx
            .send(HermesCmd::SubmitChat {
                req,
                events_tx,
                ack_tx,
            })
            .await
            .map_err(|_| "Hermes 客户端已停止。".to_string())?;
        ack_rx
            .await
            .map_err(|_| "Hermes 客户端已停止。".to_string())??;
        Ok(events_rx)
    }

    pub async fn cancel_chat(&self, turn_id: impl Into<String>) {
        let _ = self
            .cmd_tx
            .send(HermesCmd::CancelChat {
                turn_id: turn_id.into(),
            })
            .await;
    }

    pub fn shutdown(&self) {
        self.shutdown.cancel();
    }
}

impl Drop for HermesClient {
    fn drop(&mut self) {
        self.shutdown.cancel();
    }
}

fn next_rpc_id(method: &str) -> String {
    static SEQ: AtomicU64 = AtomicU64::new(1);
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    format!("{method}:{n}")
}

fn map_rpc_error(code: i64) -> (ErrorCategory, String, bool) {
    match code {
        401 | 4010 | 4011 | 4401 => (
            ErrorCategory::Authentication,
            "Hermes 认证失败，请检查 WebSocket 访问令牌。".to_string(),
            false,
        ),
        403 | 4030 | 4403 => (
            ErrorCategory::Permission,
            "Hermes 拒绝了当前请求。".to_string(),
            false,
        ),
        4090 | 429 | 4290 => (
            ErrorCategory::RateLimit,
            "Hermes 当前繁忙，请稍后再试。".to_string(),
            true,
        ),
        c if c >= 5000 || (-32099..=-32000).contains(&c) => (
            ErrorCategory::BackendUnavailable,
            "Hermes Gateway 暂时不可用。".to_string(),
            true,
        ),
        _ => (
            ErrorCategory::Protocol,
            "Hermes Gateway 返回了无法处理的响应。".to_string(),
            false,
        ),
    }
}

fn last_assistant_text(messages: Option<&Value>) -> String {
    let Some(arr) = messages.and_then(Value::as_array) else {
        return String::new();
    };
    for msg in arr.iter().rev() {
        let Some(obj) = msg.as_object() else {
            continue;
        };
        let role = obj
            .get("role")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_lowercase();
        if role != "assistant" {
            continue;
        }
        let text = match obj.get("content") {
            Some(Value::String(s)) => s.clone(),
            Some(Value::Array(parts)) => parts
                .iter()
                .filter_map(|p| p.as_object())
                .filter(|p| matches!(p.get("type").and_then(Value::as_str), None | Some("text")))
                .filter_map(|p| p.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join(""),
            _ => String::new(),
        };
        if !text.trim().is_empty() {
            return text;
        }
    }
    String::new()
}

fn tool_status_from_event(event_type: &str) -> SafeToolStatus {
    let tail = event_type
        .rsplit('.')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    let (state, text) = match tail.as_str() {
        "complete" | "completed" | "success" | "succeeded" => ("succeeded", "Agent 工具执行完成"),
        "error" | "failed" | "cancelled" | "aborted" => ("failed", "Agent 工具执行失败"),
        _ => ("started", "Agent 正在执行工具"),
    };
    SafeToolStatus {
        state: state.to_string(),
        safe_text: text.to_string(),
        call_index: None,
        elapsed_ms: None,
        tokens: None,
    }
}

type WsStream =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

struct HermesConn {
    ws_tx: futures_util::stream::SplitSink<WsStream, Message>,
    rpc_rx: mpsc::Receiver<Value>,
    event_rx: mpsc::Receiver<Value>,
    reader_task: tokio::task::JoinHandle<()>,
    runtime_session_id: Option<String>,
}

impl HermesConn {
    async fn connect(cfg: &HermesConfig) -> Result<Self, (bool, String)> {
        let auth_url = cfg.authenticated_url().map_err(|e| (true, e))?;
        let tls = build_ws_tls_connector(&cfg.base_url, cfg.verify_tls, &cfg.ca_file)
            .map_err(|e| (true, e))?;
        let connect_res = match tls {
            Some(conn) => connect_async_tls_with_config(&auth_url, None, false, Some(conn)).await,
            None => connect_async(&auth_url).await,
        };
        let (ws, _) = connect_res.map_err(|_| {
            (
                false,
                "无法连接 Hermes WebSocket Gateway；请确认 hermes serve 已启动。".to_string(),
            )
        })?;

        let (ws_tx, mut ws_rx) = ws.split();
        let (rpc_tx, rpc_rx) = mpsc::channel::<Value>(64);
        let (event_tx, event_rx) = mpsc::channel::<Value>(128);
        let (ready_tx, ready_rx) = oneshot::channel::<Result<(), (bool, String)>>();

        let reader_task = tokio::spawn(async move {
            let mut ready_tx = Some(ready_tx);
            while let Some(frame) = ws_rx.next().await {
                match frame {
                    Ok(Message::Text(text)) => {
                        if text.len() > MAX_WS_FRAME_BYTES {
                            break;
                        }
                        let Ok(val) = serde_json::from_str::<Value>(&text) else {
                            continue;
                        };
                        if val.get("id").is_some()
                            && (val.get("result").is_some() || val.get("error").is_some())
                        {
                            let _ = rpc_tx.send(val).await;
                            continue;
                        }
                        if val.get("method").and_then(Value::as_str) == Some("event") {
                            if let Some(params) = val.get("params") {
                                if params.get("type").and_then(Value::as_str)
                                    == Some("gateway.ready")
                                {
                                    if let Some(tx) = ready_tx.take() {
                                        let _ = tx.send(Ok(()));
                                    }
                                    continue;
                                }
                                let _ = event_tx.send(params.clone()).await;
                            }
                        }
                    }
                    Ok(Message::Close(close_frame)) => {
                        if let Some(tx) = ready_tx.take() {
                            let code = close_frame.map(|c| u16::from(c.code)).unwrap_or(1006);
                            let fatal = matches!(code, 4401 | 4403);
                            let msg = if code == 4401 {
                                "Hermes 认证失败，请检查 WebSocket 访问令牌。".to_string()
                            } else if code == 4403 {
                                "Hermes 拒绝了当前连接。".to_string()
                            } else {
                                "Hermes Gateway 在 gateway.ready 之前关闭了连接。".to_string()
                            };
                            let _ = tx.send(Err((fatal, msg)));
                        }
                        break;
                    }
                    Ok(
                        Message::Ping(_)
                        | Message::Pong(_)
                        | Message::Binary(_)
                        | Message::Frame(_),
                    ) => {}
                    Err(_) => {
                        if let Some(tx) = ready_tx.take() {
                            let _ =
                                tx.send(Err((false, "Hermes WebSocket 读取中断。".to_string())));
                        }
                        break;
                    }
                }
            }
            if let Some(tx) = ready_tx.take() {
                let _ = tx.send(Err((false, "Hermes Gateway 连接已断开。".to_string())));
            }
        });

        let wait_secs = cfg.timeout_seconds.clamp(3, 15);
        match tokio::time::timeout(Duration::from_secs(wait_secs), ready_rx).await {
            Ok(Ok(Ok(()))) => Ok(Self {
                ws_tx,
                rpc_rx,
                event_rx,
                reader_task,
                runtime_session_id: None,
            }),
            Ok(Ok(Err(err))) => {
                reader_task.abort();
                Err(err)
            }
            Ok(Err(_)) | Err(_) => {
                reader_task.abort();
                Err((false, "等待 Hermes gateway.ready 超时。".to_string()))
            }
        }
    }

    async fn rpc(
        &mut self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Map<String, Value>, RpcFailure> {
        let req_id = next_rpc_id(method);
        let frame = json!({
            "jsonrpc": "2.0",
            "id": req_id,
            "method": method,
            "params": params,
        });
        let raw = serde_json::to_string(&frame)
            .map_err(|_| RpcFailure::Disconnected("serialize failed".to_string()))?;
        self.ws_tx
            .send(Message::Text(raw))
            .await
            .map_err(|_| RpcFailure::Disconnected("Hermes 连接已断开。".to_string()))?;

        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let now = tokio::time::Instant::now();
            if now >= deadline {
                return Err(RpcFailure::Timeout);
            }
            match tokio::time::timeout(deadline - now, self.rpc_rx.recv()).await {
                Ok(Some(val)) => {
                    if val.get("id").and_then(Value::as_str) != Some(req_id.as_str()) {
                        continue;
                    }
                    if let Some(err_obj) = val.get("error").and_then(Value::as_object) {
                        let code = err_obj
                            .get("code")
                            .and_then(Value::as_i64)
                            .unwrap_or(-32000);
                        return Err(RpcFailure::RpcError(code));
                    }
                    let res = val
                        .get("result")
                        .and_then(Value::as_object)
                        .cloned()
                        .unwrap_or_default();
                    return Ok(res);
                }
                Ok(None) => {
                    return Err(RpcFailure::Disconnected("Hermes 连接已断开。".to_string()));
                }
                Err(_) => return Err(RpcFailure::Timeout),
            }
        }
    }

    async fn close(mut self) {
        let _ = self.ws_tx.send(Message::Close(None)).await;
        self.reader_task.abort();
    }
}

enum RpcFailure {
    RpcError(i64),
    Disconnected(String),
    Timeout,
}

impl RpcFailure {
    fn to_turn_error(&self) -> (ErrorCategory, String, String, bool) {
        match self {
            RpcFailure::RpcError(code) => {
                let (cat, msg, retryable) = map_rpc_error(*code);
                (cat, format!("HERMES_RPC_{code}"), msg, retryable)
            }
            RpcFailure::Disconnected(msg) => (
                ErrorCategory::Connection,
                "DISCONNECTED".to_string(),
                msg.clone(),
                true,
            ),
            RpcFailure::Timeout => (
                ErrorCategory::Timeout,
                "TIMEOUT".to_string(),
                "Hermes 响应超时，请稍后再试。".to_string(),
                true,
            ),
        }
    }
}

async fn ensure_hermes_session(
    conn: &mut HermesConn,
    cfg: &HermesConfig,
    remote_session_id: &Arc<Mutex<String>>,
    history: &[Value],
    create_if_missing: bool,
) -> Result<(String, Map<String, Value>), RpcFailure> {
    if let Some(ref existing) = conn.runtime_session_id {
        return Ok((existing.clone(), Map::new()));
    }
    let timeout = Duration::from_secs(cfg.timeout_seconds.max(10));
    let stored = remote_session_id
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();

    let result = if !stored.is_empty() {
        match conn
            .rpc(
                "session.resume",
                json!({
                    "session_id": stored,
                    "source": "meapet",
                    "close_on_disconnect": false,
                }),
                timeout,
            )
            .await
        {
            Ok(res) => res,
            Err(RpcFailure::RpcError(4007)) if create_if_missing => {
                *remote_session_id.lock().unwrap_or_else(|e| e.into_inner()) = String::new();
                create_hermes_session(conn, cfg, history, timeout).await?
            }
            Err(e) => return Err(e),
        }
    } else if create_if_missing {
        create_hermes_session(conn, cfg, history, timeout).await?
    } else {
        return Err(RpcFailure::RpcError(4007));
    };

    let runtime = result
        .get("session_id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if runtime.is_empty() {
        return Err(RpcFailure::RpcError(-32603));
    }
    conn.runtime_session_id = Some(runtime.clone());

    if let Some(persisted) = result
        .get("stored_session_id")
        .or_else(|| result.get("session_key"))
        .or_else(|| result.get("resumed"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        *remote_session_id.lock().unwrap_or_else(|e| e.into_inner()) = persisted.to_string();
    }

    Ok((runtime, result))
}

async fn create_hermes_session(
    conn: &mut HermesConn,
    cfg: &HermesConfig,
    history: &[Value],
    timeout: Duration,
) -> Result<Map<String, Value>, RpcFailure> {
    let cap = cfg.history_turns.min(100) * 2;
    let msgs: Vec<Value> = if cap == 0 {
        Vec::new()
    } else {
        history
            .iter()
            .filter(|m| {
                let role = m.get("role").and_then(Value::as_str).unwrap_or("");
                matches!(role, "user" | "assistant")
                    && m.get("content").and_then(Value::as_str).is_some()
            })
            .rev()
            .take(cap)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .cloned()
            .collect()
    };
    let mut params = Map::new();
    params.insert("messages".to_string(), Value::Array(msgs));
    params.insert("source".to_string(), json!("meapet"));
    params.insert("close_on_disconnect".to_string(), json!(false));
    if !cfg.model.trim().is_empty() {
        params.insert("model".to_string(), json!(cfg.model.trim()));
    }
    conn.rpc("session.create", Value::Object(params), timeout)
        .await
}

async fn recover_hermes_after_drop(
    cfg: &HermesConfig,
    remote_session_id: &Arc<Mutex<String>>,
    previous_assistant: &str,
) -> Option<(
    HermesConn,
    Result<Option<String>, (ErrorCategory, String, bool)>,
)> {
    let delays_ms = [0u64, 250, 750, 1500];
    let timeout = Duration::from_secs(cfg.timeout_seconds.max(10));
    for delay in delays_ms {
        if delay > 0 {
            tokio::time::sleep(Duration::from_millis(delay)).await;
        }
        let Ok(mut conn) = HermesConn::connect(cfg).await else {
            continue;
        };
        let Ok((runtime, resume)) =
            ensure_hermes_session(&mut conn, cfg, remote_session_id, &[], false).await
        else {
            conn.close().await;
            continue;
        };

        if let Some(inflight) = resume.get("inflight").and_then(Value::as_object) {
            let istatus = inflight
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_ascii_lowercase();
            let ierr = inflight.get("error").and_then(Value::as_str).unwrap_or("");
            if !ierr.is_empty() || matches!(istatus.as_str(), "error" | "failed") {
                let recoverable = inflight
                    .get("recoverable")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                return Some((
                    conn,
                    Err((
                        ErrorCategory::BackendUnavailable,
                        "Hermes 本轮执行失败；服务端保留了错误状态。".to_string(),
                        recoverable,
                    )),
                ));
            }
            if inflight
                .get("streaming")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                return Some((conn, Ok(None)));
            }
        }

        let status = resume
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_lowercase();
        let running = resume
            .get("running")
            .and_then(Value::as_bool)
            .unwrap_or(false)
            || status == "streaming"
            || resume
                .get("auto_continue")
                .map(|v| v.is_object())
                .unwrap_or(false);
        if running {
            return Some((conn, Ok(None)));
        }

        if let Ok(hist) = conn
            .rpc("session.history", json!({ "session_id": runtime }), timeout)
            .await
        {
            let recovered = last_assistant_text(hist.get("messages"));
            if !recovered.is_empty() && recovered.trim() != previous_assistant.trim() {
                return Some((conn, Ok(Some(recovered))));
            }
        }
        conn.close().await;
        return None;
    }
    None
}

async fn run_hermes_actor(
    cfg: HermesConfig,
    mut cmd_rx: mpsc::Receiver<HermesCmd>,
    state_tx: watch::Sender<AgentConnectionState>,
    fatal_reason: Arc<Mutex<Option<String>>>,
    remote_session_id: Arc<Mutex<String>>,
    shutdown: CancellationToken,
) {
    let mut conn: Option<HermesConn> = None;
    let mut backoff_ms = 250u64;

    // Initial connection attempt
    let _ = state_tx.send(AgentConnectionState::Handshaking);
    match HermesConn::connect(&cfg).await {
        Ok(c) => {
            conn = Some(c);
            let _ = state_tx.send(AgentConnectionState::Online);
        }
        Err((true, reason)) => {
            *fatal_reason.lock().unwrap_or_else(|e| e.into_inner()) = Some(reason);
            let _ = state_tx.send(AgentConnectionState::Fatal);
            return;
        }
        Err((false, _)) => {
            let _ = state_tx.send(AgentConnectionState::Disconnected);
        }
    }

    loop {
        if conn.is_none() {
            tokio::select! {
                _ = shutdown.cancelled() => break,
                _ = tokio::time::sleep(Duration::from_millis(backoff_ms)) => {
                    let _ = state_tx.send(AgentConnectionState::Handshaking);
                    match HermesConn::connect(&cfg).await {
                        Ok(c) => {
                            conn = Some(c);
                            backoff_ms = 250;
                            let _ = state_tx.send(AgentConnectionState::Online);
                        }
                        Err((true, reason)) => {
                            *fatal_reason.lock().unwrap_or_else(|e| e.into_inner()) = Some(reason);
                            let _ = state_tx.send(AgentConnectionState::Fatal);
                            return;
                        }
                        Err((false, _)) => {
                            let _ = state_tx.send(AgentConnectionState::Disconnected);
                            backoff_ms = (backoff_ms * 2).min(5_000);
                        }
                    }
                }
                maybe_cmd = cmd_rx.recv() => {
                    let Some(cmd) = maybe_cmd else { break; };
                    if let HermesCmd::SubmitChat { ack_tx, .. } = cmd {
                        let _ = ack_tx.send(Err("Hermes Gateway 当前未连接。".to_string()));
                    }
                }
            }
            continue;
        }

        let cmd = tokio::select! {
            _ = shutdown.cancelled() => break,
            maybe = cmd_rx.recv() => match maybe {
                Some(c) => c,
                None => break,
            }
        };

        match cmd {
            HermesCmd::CancelChat { .. } => {
                // No active turn outside SubmitChat handling
            }
            HermesCmd::SubmitChat {
                req,
                events_tx,
                ack_tx,
            } => {
                let _ = ack_tx.send(Ok(()));
                let active_conn = conn.take().expect("conn is Some");
                let keep_conn = execute_hermes_turn(
                    &cfg,
                    active_conn,
                    &remote_session_id,
                    req,
                    &events_tx,
                    &mut cmd_rx,
                    &shutdown,
                )
                .await;
                if let Some(c) = keep_conn {
                    conn = Some(c);
                    let _ = state_tx.send(AgentConnectionState::Online);
                } else {
                    let _ = state_tx.send(AgentConnectionState::Disconnected);
                }
            }
        }
    }

    if let Some(c) = conn {
        c.close().await;
    }
    let _ = state_tx.send(AgentConnectionState::Disconnected);
}

/// Executes one Hermes turn on `conn`; returns `Some(conn)` if a healthy connection remains.
async fn execute_hermes_turn(
    cfg: &HermesConfig,
    mut active_conn: HermesConn,
    remote_session_id: &Arc<Mutex<String>>,
    req: AgentChatSubmit,
    events_tx: &mpsc::Sender<AgentTurnEvent>,
    cmd_rx: &mut mpsc::Receiver<HermesCmd>,
    shutdown: &CancellationToken,
) -> Option<HermesConn> {
    let timeout = Duration::from_secs(cfg.timeout_seconds.max(10));
    let mut seq = 0u64;

    let (runtime_sid, session_res) =
        match ensure_hermes_session(&mut active_conn, cfg, remote_session_id, &req.history, true)
            .await
        {
            Ok(pair) => pair,
            Err(err) => {
                let is_disc = matches!(err, RpcFailure::Disconnected(_));
                let (category, code, safe_message, retryable) = err.to_turn_error();
                let _ = events_tx
                    .send(AgentTurnEvent::Error {
                        category,
                        code,
                        safe_message,
                        retryable,
                    })
                    .await;
                return if is_disc {
                    active_conn.close().await;
                    None
                } else {
                    Some(active_conn)
                };
            }
        };

    // Capture remote assistant baseline before prompt.submit so disconnect recovery never double-submits
    let baseline = active_conn
        .rpc(
            "session.history",
            json!({ "session_id": runtime_sid }),
            timeout,
        )
        .await
        .ok()
        .and_then(|m| {
            let t = last_assistant_text(m.get("messages"));
            (!t.is_empty()).then_some(t)
        })
        .unwrap_or_else(|| last_assistant_text(session_res.get("messages")));

    // Upload inline image attachments via image.attach_bytes
    for att in &req.attachments {
        if att.get("type").and_then(Value::as_str) == Some("image") {
            let data = att.get("data").and_then(Value::as_str).unwrap_or("");
            let filename = att
                .get("file_name")
                .and_then(Value::as_str)
                .unwrap_or("capture.png");
            if !data.is_empty() {
                if let Err(err) = active_conn
                    .rpc(
                        "image.attach_bytes",
                        json!({
                            "session_id": runtime_sid,
                            "content_base64": data,
                            "filename": filename,
                        }),
                        timeout,
                    )
                    .await
                {
                    let is_disc = matches!(err, RpcFailure::Disconnected(_));
                    let (category, code, safe_message, retryable) = err.to_turn_error();
                    let _ = events_tx
                        .send(AgentTurnEvent::Error {
                            category,
                            code,
                            safe_message,
                            retryable,
                        })
                        .await;
                    return if is_disc {
                        active_conn.close().await;
                        None
                    } else {
                        Some(active_conn)
                    };
                }
            }
        }
    }

    // Submit prompt (no external idempotency key in Hermes; recover via session.resume + history if dropped)
    let mut current_runtime_sid = runtime_sid;

    match active_conn
        .rpc(
            "prompt.submit",
            json!({
                "session_id": current_runtime_sid,
                "text": req.content,
            }),
            timeout,
        )
        .await
    {
        Ok(_) => {}
        Err(RpcFailure::Disconnected(_)) => {
            active_conn.close().await;
            match recover_hermes_after_drop(cfg, remote_session_id, &baseline).await {
                Some((recovered_conn, Ok(Some(final_text)))) => {
                    let _ = events_tx
                        .send(AgentTurnEvent::Final {
                            text: Some(final_text),
                        })
                        .await;
                    return Some(recovered_conn);
                }
                Some((recovered_conn, Ok(None))) => {
                    current_runtime_sid = recovered_conn
                        .runtime_session_id
                        .clone()
                        .unwrap_or_default();
                    active_conn = recovered_conn;
                }
                Some((recovered_conn, Err((cat, msg, retryable)))) => {
                    let _ = events_tx
                        .send(AgentTurnEvent::Error {
                            category: cat,
                            code: "HERMES_INFLIGHT_ERROR".to_string(),
                            safe_message: msg,
                            retryable,
                        })
                        .await;
                    return Some(recovered_conn);
                }
                None => {
                    let _ = events_tx
                        .send(AgentTurnEvent::Error {
                            category: ErrorCategory::Connection,
                            code: "NO_AUTO_RESUBMIT".to_string(),
                            safe_message: "Hermes 连接中断；为避免重复执行工具，本轮未自动重发。"
                                .to_string(),
                            retryable: true,
                        })
                        .await;
                    return None;
                }
            }
        }
        Err(err) => {
            let (category, code, safe_message, retryable) = err.to_turn_error();
            let _ = events_tx
                .send(AgentTurnEvent::Error {
                    category,
                    code,
                    safe_message,
                    retryable,
                })
                .await;
            return Some(active_conn);
        }
    }

    let deadline = tokio::time::Instant::now() + timeout;
    let mut raw_output = String::new();

    loop {
        let now = tokio::time::Instant::now();
        if now >= deadline {
            let _ = events_tx
                .send(AgentTurnEvent::Error {
                    category: ErrorCategory::Timeout,
                    code: "TIMEOUT".to_string(),
                    safe_message: "Hermes 响应超时，请稍后再试。".to_string(),
                    retryable: true,
                })
                .await;
            return Some(active_conn);
        }

        tokio::select! {
            _ = shutdown.cancelled() => {
                active_conn.close().await;
                return None;
            }
            maybe_cmd = cmd_rx.recv() => {
                match maybe_cmd {
                    Some(HermesCmd::CancelChat { turn_id }) if turn_id == req.turn_id => {
                        let _ = active_conn
                            .rpc(
                                "session.interrupt",
                                json!({ "session_id": current_runtime_sid }),
                                Duration::from_secs(2),
                            )
                            .await;
                        let _ = events_tx.send(AgentTurnEvent::Cancelled).await;
                        return Some(active_conn);
                    }
                    Some(HermesCmd::SubmitChat { ack_tx, .. }) => {
                        let _ = ack_tx.send(Err("Hermes 当前已有进行中的回合。".to_string()));
                    }
                    _ => {}
                }
            }
            ev_res = tokio::time::timeout(deadline - now, active_conn.event_rx.recv()) => {
                match ev_res {
                    Ok(Some(params)) => {
                        let ev_sid = params.get("session_id").and_then(Value::as_str).unwrap_or("");
                        if !ev_sid.is_empty() && ev_sid != current_runtime_sid {
                            continue;
                        }
                        let event_type = params.get("type").and_then(Value::as_str).unwrap_or("");
                        let payload = params.get("payload").and_then(Value::as_object);

                        if INTERACTIVE_REQUEST_EVENTS.contains(&event_type) {
                            let _ = active_conn
                                .rpc(
                                    "session.interrupt",
                                    json!({ "session_id": current_runtime_sid }),
                                    Duration::from_secs(2),
                                )
                                .await;
                            let _ = events_tx
                                .send(AgentTurnEvent::Error {
                                    category: ErrorCategory::Permission,
                                    code: "INTERACTION_REQUIRED".to_string(),
                                    safe_message: "Hermes 正在等待交互式授权或补充信息；MeaPet 不会自动同意敏感操作。".to_string(),
                                    retryable: false,
                                })
                                .await;
                            return Some(active_conn);
                        }

                        if event_type.starts_with("tool.") {
                            let _ = events_tx
                                .send(AgentTurnEvent::ToolStatus(tool_status_from_event(event_type)))
                                .await;
                            continue;
                        }

                        if event_type == "message.delta" {
                            if let Some(delta) = payload
                                .and_then(|p| p.get("text"))
                                .and_then(Value::as_str)
                                .filter(|s| !s.is_empty())
                            {
                                seq += 1;
                                raw_output.push_str(delta);
                                let _ = events_tx
                                    .send(AgentTurnEvent::Delta {
                                        seq,
                                        text: delta.to_string(),
                                        replace: false,
                                    })
                                    .await;
                            }
                            continue;
                        }

                        if event_type == "message.complete" {
                            let status = payload
                                .and_then(|p| p.get("status"))
                                .and_then(Value::as_str)
                                .unwrap_or("complete")
                                .to_ascii_lowercase();
                            if matches!(status.as_str(), "error" | "failed") {
                                let _ = events_tx
                                    .send(AgentTurnEvent::Error {
                                        category: ErrorCategory::BackendUnavailable,
                                        code: "HERMES_TURN_FAILED".to_string(),
                                        safe_message: "Hermes 未能完成本轮回复。".to_string(),
                                        retryable: true,
                                    })
                                    .await;
                            } else if matches!(status.as_str(), "interrupted" | "cancelled" | "aborted") {
                                let _ = events_tx.send(AgentTurnEvent::Cancelled).await;
                            } else {
                                let final_text = payload
                                    .and_then(|p| p.get("text").or_else(|| p.get("content")))
                                    .and_then(Value::as_str)
                                    .filter(|s| !s.is_empty())
                                    .map(String::from);
                                let text = if raw_output.is_empty() {
                                    final_text
                                } else {
                                    final_text.filter(|full| full.len() > raw_output.len())
                                };
                                let _ = events_tx.send(AgentTurnEvent::Final { text }).await;
                            }
                            return Some(active_conn);
                        }

                        if event_type == "error" {
                            let _ = events_tx
                                .send(AgentTurnEvent::Error {
                                    category: ErrorCategory::BackendUnavailable,
                                    code: "HERMES_EVENT_ERROR".to_string(),
                                    safe_message: "Hermes Gateway 暂时不可用。".to_string(),
                                    retryable: true,
                                })
                                .await;
                            return Some(active_conn);
                        }
                    }
                    Ok(None) => {
                        // Connection dropped mid-turn: recover via session.resume + session.history
                        active_conn.close().await;
                        match recover_hermes_after_drop(cfg, remote_session_id, &baseline).await {
                            Some((recovered_conn, Ok(Some(final_text)))) => {
                                let _ = events_tx
                                    .send(AgentTurnEvent::Final {
                                        text: Some(final_text),
                                    })
                                    .await;
                                return Some(recovered_conn);
                            }
                            Some((recovered_conn, Ok(None))) => {
                                current_runtime_sid = recovered_conn
                                    .runtime_session_id
                                    .clone()
                                    .unwrap_or_default();
                                active_conn = recovered_conn;
                                continue;
                            }
                            Some((recovered_conn, Err((cat, msg, retryable)))) => {
                                let _ = events_tx
                                    .send(AgentTurnEvent::Error {
                                        category: cat,
                                        code: "HERMES_INFLIGHT_ERROR".to_string(),
                                        safe_message: msg,
                                        retryable,
                                    })
                                    .await;
                                return Some(recovered_conn);
                            }
                            None => {
                                let _ = events_tx
                                    .send(AgentTurnEvent::Error {
                                        category: ErrorCategory::Connection,
                                        code: "NO_AUTO_RESUBMIT".to_string(),
                                        safe_message: "Hermes 连接中断；为避免重复执行工具，本轮未自动重发。".to_string(),
                                        retryable: true,
                                    })
                                    .await;
                                return None;
                            }
                        }
                    }
                    Err(_) => {
                        let _ = events_tx
                            .send(AgentTurnEvent::Error {
                                category: ErrorCategory::Timeout,
                                code: "TIMEOUT".to_string(),
                                safe_message: "Hermes 响应超时，请稍后再试。".to_string(),
                                retryable: true,
                            })
                            .await;
                        return Some(active_conn);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use tokio::net::TcpListener;
    use tokio_tungstenite::accept_async;

    use super::*;

    #[test]
    fn hermes_config_normalizes_path_and_rejects_query_or_remote_ws() {
        let mut cfg = HermesConfig {
            base_url: "ws://127.0.0.1:9119".to_string(),
            auth_token: "secret-tok".to_string(),
            model: String::new(),
            session_id: "s1".to_string(),
            remote_session_id: String::new(),
            history_turns: 5,
            timeout_seconds: 30,
            allow_insecure_ws: false,
            verify_tls: true,
            ca_file: String::new(),
        };
        assert_eq!(
            cfg.normalized_base_url().unwrap(),
            "ws://127.0.0.1:9119/api/ws"
        );
        assert_eq!(
            cfg.authenticated_url().unwrap(),
            "ws://127.0.0.1:9119/api/ws?token=secret-tok"
        );

        cfg.base_url = "ws://127.0.0.1:9119/api/ws?token=leak".to_string();
        assert!(cfg.validate().is_err());

        cfg.base_url = "ws://192.0.2.50:9119/api/ws".to_string();
        assert!(cfg.validate().is_err());
        cfg.allow_insecure_ws = true;
        assert!(cfg.validate().is_ok());
    }

    #[tokio::test]
    async fn hermes_e2e_handshake_streaming_image_attach_and_interactive_refusal() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let interrupted = Arc::new(AtomicUsize::new(0));
        let interrupted_srv = Arc::clone(&interrupted);
        let attached_images = Arc::new(AtomicUsize::new(0));
        let attached_srv = Arc::clone(&attached_images);

        tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let ws = accept_async(stream).await.unwrap();
            let (mut tx, mut rx) = ws.split();

            // 1. Send gateway.ready
            tx.send(Message::Text(
                json!({
                    "jsonrpc": "2.0",
                    "method": "event",
                    "params": { "type": "gateway.ready" }
                })
                .to_string(),
            ))
            .await
            .unwrap();

            let mut prompt_count = 0usize;
            while let Some(Ok(Message::Text(raw))) = rx.next().await {
                let req: Value = serde_json::from_str(&raw).unwrap();
                let id = req["id"].as_str().unwrap().to_string();
                let method = req["method"].as_str().unwrap();
                match method {
                    "session.create" => {
                        tx.send(Message::Text(
                            json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": {
                                    "session_id": "rt-1",
                                    "stored_session_id": "stored-hermes-001"
                                }
                            })
                            .to_string(),
                        ))
                        .await
                        .unwrap();
                    }
                    "session.history" => {
                        tx.send(Message::Text(
                            json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": { "messages": [] }
                            })
                            .to_string(),
                        ))
                        .await
                        .unwrap();
                    }
                    "image.attach_bytes" => {
                        attached_srv.fetch_add(1, Ordering::SeqCst);
                        tx.send(Message::Text(
                            json!({ "jsonrpc": "2.0", "id": id, "result": { "ok": true } })
                                .to_string(),
                        ))
                        .await
                        .unwrap();
                    }
                    "prompt.submit" => {
                        prompt_count += 1;
                        tx.send(Message::Text(
                            json!({ "jsonrpc": "2.0", "id": id, "result": { "accepted": true } })
                                .to_string(),
                        ))
                        .await
                        .unwrap();

                        if prompt_count == 1 {
                            tx.send(Message::Text(
                                json!({
                                    "jsonrpc": "2.0",
                                    "method": "event",
                                    "params": {
                                        "session_id": "rt-1",
                                        "type": "tool.started",
                                        "payload": {}
                                    }
                                })
                                .to_string(),
                            ))
                            .await
                            .unwrap();
                            tx.send(Message::Text(
                                json!({
                                    "jsonrpc": "2.0",
                                    "method": "event",
                                    "params": {
                                        "session_id": "rt-1",
                                        "type": "message.delta",
                                        "payload": {
                                            "text": "<MEAPET_SEGMENT><DISPLAY>Hermes 联调成功！</DISPLAY><META>{\"voice_text\":\"Hermes 联调成功！\",\"voice_language\":\"zh-CN\",\"mood\":\"happy\",\"tts_style\":\"\"}</META></MEAPET_SEGMENT><MEAPET_DONE />"
                                        }
                                    }
                                })
                                .to_string(),
                            ))
                            .await
                            .unwrap();
                            tx.send(Message::Text(
                                json!({
                                    "jsonrpc": "2.0",
                                    "method": "event",
                                    "params": {
                                        "session_id": "rt-1",
                                        "type": "message.complete",
                                        "payload": { "status": "complete" }
                                    }
                                })
                                .to_string(),
                            ))
                            .await
                            .unwrap();
                        } else {
                            // Second turn triggers interactive approval.request -> must interrupt & refuse!
                            tx.send(Message::Text(
                                json!({
                                    "jsonrpc": "2.0",
                                    "method": "event",
                                    "params": {
                                        "session_id": "rt-1",
                                        "type": "approval.request",
                                        "payload": { "command": "rm -rf /" }
                                    }
                                })
                                .to_string(),
                            ))
                            .await
                            .unwrap();
                        }
                    }
                    "session.interrupt" => {
                        interrupted_srv.fetch_add(1, Ordering::SeqCst);
                        tx.send(Message::Text(
                            json!({ "jsonrpc": "2.0", "id": id, "result": { "interrupted": true } })
                                .to_string(),
                        ))
                        .await
                        .unwrap();
                    }
                    _ => {}
                }
            }
        });

        let client = HermesClient::start(HermesConfig {
            base_url: format!("ws://{addr}"),
            auth_token: "hermes-secret-token".to_string(),
            model: String::new(),
            session_id: "sess-1".to_string(),
            remote_session_id: String::new(),
            history_turns: 5,
            timeout_seconds: 15,
            allow_insecure_ws: false,
            verify_tls: true,
            ca_file: String::new(),
        })
        .expect("start hermes");

        client.wait_online(Duration::from_secs(5)).await.unwrap();

        // Turn 1: streaming + image attach
        let mut rx = client
            .submit_chat(AgentChatSubmit {
                turn_id: "t1".to_string(),
                content: "你好 Hermes".to_string(),
                user_text: "你好 Hermes".to_string(),
                history: Vec::new(),
                frontend_context: json!({}),
                attachments: vec![json!({
                    "type": "image",
                    "media_type": "image/png",
                    "file_name": "screen.png",
                    "data": "iVBORw0KGgo="
                })],
            })
            .await
            .unwrap();

        let mut saw_tool = false;
        let mut saw_delta = false;
        let mut saw_final = false;
        while let Some(ev) = rx.recv().await {
            match ev {
                AgentTurnEvent::ToolStatus(s) if s.state == "started" => saw_tool = true,
                AgentTurnEvent::Delta { text, .. } if text.contains("Hermes 联调成功") => {
                    saw_delta = true
                }
                AgentTurnEvent::Final { .. } => {
                    saw_final = true;
                    break;
                }
                other => panic!("unexpected event: {other:?}"),
            }
        }
        assert!(saw_tool && saw_delta && saw_final);
        assert_eq!(attached_images.load(Ordering::SeqCst), 1);
        assert_eq!(client.remote_session_id(), "stored-hermes-001");

        // Turn 2: interactive approval.request must auto-interrupt & return safe permission error
        let mut rx2 = client
            .submit_chat(AgentChatSubmit {
                turn_id: "t2".to_string(),
                content: "危险操作".to_string(),
                user_text: "危险操作".to_string(),
                history: Vec::new(),
                frontend_context: json!({}),
                attachments: Vec::new(),
            })
            .await
            .unwrap();

        let ev2 = rx2.recv().await.expect("error event");
        match ev2 {
            AgentTurnEvent::Error {
                category,
                code,
                retryable,
                ..
            } => {
                assert_eq!(category, ErrorCategory::Permission);
                assert_eq!(code, "INTERACTION_REQUIRED");
                assert!(!retryable);
            }
            other => panic!("expected permission error, got {other:?}"),
        }
        assert_eq!(interrupted.load(Ordering::SeqCst), 1);
        client.shutdown();
    }

    #[tokio::test]
    async fn hermes_disconnect_recovers_via_resume_and_history_without_double_submit() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let submit_count = Arc::new(AtomicUsize::new(0));
        let submit_srv = Arc::clone(&submit_count);

        tokio::spawn(async move {
            // Connection 1: accept prompt.submit then immediately drop TCP before message.complete
            let (s1, _) = listener.accept().await.unwrap();
            let ws1 = accept_async(s1).await.unwrap();
            let (mut tx1, mut rx1) = ws1.split();
            tx1.send(Message::Text(
                json!({"jsonrpc":"2.0","method":"event","params":{"type":"gateway.ready"}})
                    .to_string(),
            ))
            .await
            .unwrap();

            while let Some(Ok(Message::Text(raw))) = rx1.next().await {
                let req: Value = serde_json::from_str(&raw).unwrap();
                let id = req["id"].as_str().unwrap().to_string();
                match req["method"].as_str().unwrap() {
                    "session.create" => {
                        tx1.send(Message::Text(
                            json!({"jsonrpc":"2.0","id":id,"result":{"session_id":"rt-a","stored_session_id":"stored-rec"}})
                                .to_string(),
                        ))
                        .await
                        .unwrap();
                    }
                    "session.history" => {
                        tx1.send(Message::Text(
                            json!({"jsonrpc":"2.0","id":id,"result":{"messages":[{"role":"assistant","content":"旧消息"}]}})
                                .to_string(),
                        ))
                        .await
                        .unwrap();
                    }
                    "prompt.submit" => {
                        submit_srv.fetch_add(1, Ordering::SeqCst);
                        tx1.send(Message::Text(
                            json!({"jsonrpc":"2.0","id":id,"result":{"accepted":true}}).to_string(),
                        ))
                        .await
                        .unwrap();
                        // Drop socket abruptly!
                        break;
                    }
                    _ => {}
                }
            }
            drop(tx1);
            drop(rx1);

            // Connection 2: resume + history returns the completed reply
            let (s2, _) = listener.accept().await.unwrap();
            let ws2 = accept_async(s2).await.unwrap();
            let (mut tx2, mut rx2) = ws2.split();
            tx2.send(Message::Text(
                json!({"jsonrpc":"2.0","method":"event","params":{"type":"gateway.ready"}})
                    .to_string(),
            ))
            .await
            .unwrap();
            while let Some(Ok(Message::Text(raw))) = rx2.next().await {
                let req: Value = serde_json::from_str(&raw).unwrap();
                let id = req["id"].as_str().unwrap().to_string();
                match req["method"].as_str().unwrap() {
                    "session.resume" => {
                        tx2.send(Message::Text(
                            json!({"jsonrpc":"2.0","id":id,"result":{"session_id":"rt-b","stored_session_id":"stored-rec","running":false}})
                                .to_string(),
                        ))
                        .await
                        .unwrap();
                    }
                    "session.history" => {
                        tx2.send(Message::Text(
                            json!({"jsonrpc":"2.0","id":id,"result":{"messages":[
                                {"role":"assistant","content":"旧消息"},
                                {"role":"assistant","content":"断线恢复后的最终答复"}
                            ]}})
                            .to_string(),
                        ))
                        .await
                        .unwrap();
                    }
                    "prompt.submit" => {
                        submit_srv.fetch_add(1, Ordering::SeqCst);
                    }
                    _ => {}
                }
            }
        });

        let client = HermesClient::start(HermesConfig {
            base_url: format!("ws://{addr}"),
            auth_token: "tok".to_string(),
            model: String::new(),
            session_id: "s-rec".to_string(),
            remote_session_id: String::new(),
            history_turns: 5,
            timeout_seconds: 15,
            allow_insecure_ws: false,
            verify_tls: true,
            ca_file: String::new(),
        })
        .unwrap();
        client.wait_online(Duration::from_secs(5)).await.unwrap();

        let mut rx = client
            .submit_chat(AgentChatSubmit {
                turn_id: "t-rec".to_string(),
                content: "帮我查一下".to_string(),
                user_text: "帮我查一下".to_string(),
                history: Vec::new(),
                frontend_context: json!({}),
                attachments: Vec::new(),
            })
            .await
            .unwrap();

        let ev = rx.recv().await.expect("recovered final");
        assert_eq!(
            ev,
            AgentTurnEvent::Final {
                text: Some("断线恢复后的最终答复".to_string())
            }
        );
        // Critical safety invariant: prompt.submit was NEVER sent twice!
        assert_eq!(submit_count.load(Ordering::SeqCst), 1);
        client.shutdown();
    }
}
