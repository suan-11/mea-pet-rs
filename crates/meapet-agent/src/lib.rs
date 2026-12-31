//! Headless Agent Link v1 bidirectional WebSocket client (`docs/agent-link-v1.md`).
//!
//! Strictly UI-free: zero window, graphics, or WebView dependencies.

pub mod acp;
pub mod chat_tools;
pub mod cli;
mod cli_process;
mod discovery;
pub mod envelope;
pub mod harness;
pub mod hermes;
pub mod openclaw;
pub mod task_service;

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::net::IpAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use meapet_protocol::{CapabilityRegistry, ErrorCategory, ToolErrorCode};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use tokio::sync::{mpsc, oneshot, watch};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{connect_async, connect_async_tls_with_config, Connector};
use tokio_util::sync::CancellationToken;
use url::Url;

pub use envelope::{AgentEnvelope, SafeToolStatus, AGENT_LINK_VERSION, OUT_OF_TURN_STATUS_CAP};
pub use hermes::{HermesClient, HermesConfig};
pub use openclaw::{
    build_device_auth_payload_v3, OpenClawClient, OpenClawConfig, OpenClawDeviceIdentity,
};

/// Unified Agent backend handle supporting Agent Link v1, Hermes TUI Gateway, and OpenClaw v4.
#[derive(Clone)]
pub enum AgentBackend {
    AgentLink(Arc<AgentLinkClient>),
    Hermes(Arc<HermesClient>),
    OpenClaw(Arc<OpenClawClient>),
}

impl AgentBackend {
    pub fn kind(&self) -> &'static str {
        match self {
            AgentBackend::AgentLink(_) => "agent_link",
            AgentBackend::Hermes(_) => "hermes",
            AgentBackend::OpenClaw(_) => "openclaw",
        }
    }

    pub fn state(&self) -> AgentConnectionState {
        match self {
            AgentBackend::AgentLink(c) => c.state(),
            AgentBackend::Hermes(c) => c.state(),
            AgentBackend::OpenClaw(c) => c.state(),
        }
    }

    pub fn fatal_reason(&self) -> Option<String> {
        match self {
            AgentBackend::AgentLink(c) => c.fatal_reason(),
            AgentBackend::Hermes(c) => c.fatal_reason(),
            AgentBackend::OpenClaw(c) => c.fatal_reason(),
        }
    }

    pub async fn wait_online(&self, timeout: Duration) -> Result<(), String> {
        match self {
            AgentBackend::AgentLink(c) => c.wait_online(timeout).await,
            AgentBackend::Hermes(c) => c.wait_online(timeout).await,
            AgentBackend::OpenClaw(c) => c.wait_online(timeout).await,
        }
    }

    pub async fn submit_chat(
        &self,
        req: AgentChatSubmit,
    ) -> Result<mpsc::Receiver<AgentTurnEvent>, String> {
        match self {
            AgentBackend::AgentLink(c) => c.submit_chat(req).await,
            AgentBackend::Hermes(c) => c.submit_chat(req).await,
            AgentBackend::OpenClaw(c) => c.submit_chat(req).await,
        }
    }

    pub async fn cancel_chat(&self, turn_id: &str) {
        match self {
            AgentBackend::AgentLink(c) => c.cancel_chat(turn_id).await,
            AgentBackend::Hermes(c) => c.cancel_chat(turn_id).await,
            AgentBackend::OpenClaw(c) => c.cancel_chat(turn_id).await,
        }
    }

    pub fn remote_session_id(&self) -> Option<String> {
        match self {
            AgentBackend::Hermes(c) => {
                let s = c.remote_session_id();
                (!s.is_empty()).then_some(s)
            }
            _ => None,
        }
    }

    pub fn shutdown(&self) {
        match self {
            AgentBackend::AgentLink(c) => c.shutdown(),
            AgentBackend::Hermes(c) => c.shutdown(),
            AgentBackend::OpenClaw(c) => c.shutdown(),
        }
    }
}

const RECONNECT_INITIAL_MS: u64 = 250;
const RECONNECT_MAX_MS: u64 = 5_000;
const TOOL_CACHE_CAP: usize = 256;

/// Connection lifecycle state per `docs/agent-link-v1.md` §3.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum AgentConnectionState {
    Disconnected,
    Handshaking,
    Syncing,
    Online,
    Fatal,
}

/// Validated Agent Link v1 client configuration.
#[derive(Clone)]
pub struct AgentLinkConfig {
    pub base_url: String,
    pub auth_token: String,
    pub device_id: String,
    pub session_id: String,
    pub client_version: String,
    pub allow_insecure_ws: bool,
    pub verify_tls: bool,
    pub ca_file: String,
    pub timeout_seconds: u64,
    pub extensions: Map<String, Value>,
}

impl std::fmt::Debug for AgentLinkConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AgentLinkConfig")
            .field("base_url", &self.base_url)
            .field(
                "auth_token",
                &if self.auth_token.is_empty() {
                    ""
                } else {
                    "***"
                },
            )
            .field("device_id", &self.device_id)
            .field("session_id", &self.session_id)
            .field("client_version", &self.client_version)
            .field("allow_insecure_ws", &self.allow_insecure_ws)
            .field("verify_tls", &self.verify_tls)
            .field("ca_file", &self.ca_file)
            .field("timeout_seconds", &self.timeout_seconds)
            .finish()
    }
}

impl AgentLinkConfig {
    /// Validates the WebSocket URL and security policy:
    /// - Must be `ws://` or `wss://`
    /// - Non-loopback `ws://` is rejected unless `allow_insecure_ws = true`
    /// - Extensions must have namespaced keys and fit within 64 KiB
    pub fn validate(&self) -> Result<(), String> {
        let parsed = Url::parse(self.base_url.trim())
            .map_err(|_| "Agent Link base_url 不是合法的 URL。".to_string())?;
        let scheme = parsed.scheme();
        if scheme != "ws" && scheme != "wss" {
            return Err("Agent Link 地址必须使用 ws:// 或 wss:// 协议。".to_string());
        }
        let host = parsed
            .host_str()
            .ok_or_else(|| "Agent Link base_url 缺少主机名。".to_string())?;
        if scheme == "ws" && !is_loopback_host(host) && !self.allow_insecure_ws {
            return Err(
                "非本机回环地址默认必须使用 wss://；如在可信内网使用明文 ws:// 请显式开启 allow_insecure_ws。"
                    .to_string(),
            );
        }
        envelope::validate_extensions(&self.extensions)?;
        Ok(())
    }
}

pub fn is_loopback_host(host: &str) -> bool {
    let trimmed = host.trim().trim_start_matches('[').trim_end_matches(']');
    if trimmed.eq_ignore_ascii_case("localhost") {
        return true;
    }
    trimmed
        .parse::<IpAddr>()
        .map(|ip| ip.is_loopback())
        .unwrap_or(false)
}

/// Payload for submitting a chat turn over Agent Link v1 (`chat.submit`).
#[derive(Clone, Debug)]
pub struct AgentChatSubmit {
    pub turn_id: String,
    pub content: String,
    pub user_text: String,
    pub history: Vec<Value>,
    pub frontend_context: Value,
    pub attachments: Vec<Value>,
}

/// Events emitted for a single active chat turn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AgentTurnEvent {
    Accepted {
        safe_text: String,
    },
    Delta {
        seq: u64,
        text: String,
        replace: bool,
    },
    ToolStatus(SafeToolStatus),
    Final {
        text: Option<String>,
    },
    Error {
        category: ErrorCategory,
        code: String,
        safe_message: String,
        retryable: bool,
    },
    Cancelled,
}

#[derive(Clone, Debug)]
struct CachedToolTerminal {
    is_error: bool,
    payload: Map<String, Value>,
}

enum ClientCommand {
    SubmitChat {
        req: AgentChatSubmit,
        events_tx: mpsc::Sender<AgentTurnEvent>,
        ack_tx: oneshot::Sender<Result<(), String>>,
    },
    CancelChat {
        turn_id: String,
    },
    PushToolsSnapshot,
}

/// Active Agent Link v1 bidirectional WebSocket client with automatic reconnect & turn replay.
pub struct AgentLinkClient {
    cmd_tx: mpsc::Sender<ClientCommand>,
    state_rx: watch::Receiver<AgentConnectionState>,
    fatal_reason: Arc<Mutex<Option<String>>>,
    out_of_turn_statuses: Arc<Mutex<VecDeque<SafeToolStatus>>>,
    shutdown: CancellationToken,
}

impl AgentLinkClient {
    /// Starts the persistent Agent Link v1 connection task.
    pub fn start(
        config: AgentLinkConfig,
        registry: Arc<CapabilityRegistry>,
    ) -> Result<Self, String> {
        config.validate()?;
        let (cmd_tx, cmd_rx) = mpsc::channel(64);
        let (state_tx, state_rx) = watch::channel(AgentConnectionState::Disconnected);
        let fatal_reason = Arc::new(Mutex::new(None));
        let out_of_turn_statuses =
            Arc::new(Mutex::new(VecDeque::with_capacity(OUT_OF_TURN_STATUS_CAP)));
        let shutdown = CancellationToken::new();

        let task_fatal = Arc::clone(&fatal_reason);
        let task_oot = Arc::clone(&out_of_turn_statuses);
        let task_shutdown = shutdown.clone();
        tokio::spawn(async move {
            run_agent_link_loop(
                config,
                registry,
                cmd_rx,
                state_tx,
                task_fatal,
                task_oot,
                task_shutdown,
            )
            .await;
        });

        Ok(Self {
            cmd_tx,
            state_rx,
            fatal_reason,
            out_of_turn_statuses,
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

    /// Waits up to `timeout` until connection enters `Online` or `Fatal`.
    pub async fn wait_online(&self, timeout: Duration) -> Result<(), String> {
        let mut rx = self.state_rx.clone();
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            match *rx.borrow() {
                AgentConnectionState::Online => return Ok(()),
                AgentConnectionState::Fatal => {
                    return Err(self
                        .fatal_reason()
                        .unwrap_or_else(|| "Agent Link 握手失败。".to_string()));
                }
                _ => {}
            }
            let now = tokio::time::Instant::now();
            if now >= deadline {
                return Err("等待 Agent Link 建连超时。".to_string());
            }
            if tokio::time::timeout(deadline - now, rx.changed())
                .await
                .is_err()
            {
                return Err("等待 Agent Link 建连超时。".to_string());
            }
        }
    }

    /// Submits a chat turn and returns a receiver for streaming [`AgentTurnEvent`]s.
    pub async fn submit_chat(
        &self,
        req: AgentChatSubmit,
    ) -> Result<mpsc::Receiver<AgentTurnEvent>, String> {
        let (events_tx, events_rx) = mpsc::channel(64);
        let (ack_tx, ack_rx) = oneshot::channel();
        self.cmd_tx
            .send(ClientCommand::SubmitChat {
                req,
                events_tx,
                ack_tx,
            })
            .await
            .map_err(|_| "Agent Link 客户端已停止。".to_string())?;
        ack_rx
            .await
            .map_err(|_| "Agent Link 客户端已停止。".to_string())??;
        Ok(events_rx)
    }

    /// Requests cancellation of an active chat turn (`chat.cancel`).
    pub async fn cancel_chat(&self, turn_id: impl Into<String>) {
        let _ = self
            .cmd_tx
            .send(ClientCommand::CancelChat {
                turn_id: turn_id.into(),
            })
            .await;
    }

    /// Re-publishes the latest `tools.snapshot` from `CapabilityRegistry`.
    pub async fn push_tools_snapshot(&self) {
        let _ = self.cmd_tx.send(ClientCommand::PushToolsSnapshot).await;
    }

    /// Returns a snapshot of the bounded (max 16) out-of-turn `chat.tool_status` queue.
    pub fn out_of_turn_statuses(&self) -> Vec<SafeToolStatus> {
        self.out_of_turn_statuses
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .cloned()
            .collect()
    }

    pub fn shutdown(&self) {
        self.shutdown.cancel();
    }
}

impl Drop for AgentLinkClient {
    fn drop(&mut self) {
        self.shutdown.cancel();
    }
}

struct ActiveTurn {
    submit: AgentChatSubmit,
    events_tx: mpsc::Sender<AgentTurnEvent>,
    last_seq: Option<u64>,
}

struct ToolIdempotencyCache {
    in_flight: HashSet<String>,
    order: VecDeque<String>,
    completed: HashMap<String, CachedToolTerminal>,
}

impl ToolIdempotencyCache {
    fn new() -> Self {
        Self {
            in_flight: HashSet::new(),
            order: VecDeque::new(),
            completed: HashMap::new(),
        }
    }

    fn record_terminal(&mut self, id: String, terminal: CachedToolTerminal) {
        self.in_flight.remove(&id);
        if !self.completed.contains_key(&id) {
            self.order.push_back(id.clone());
            while self.order.len() > TOOL_CACHE_CAP {
                if let Some(oldest) = self.order.pop_front() {
                    self.completed.remove(&oldest);
                }
            }
        }
        self.completed.insert(id, terminal);
    }
}

fn next_msg_id(prefix: &str) -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{prefix}-{n}")
}

pub(crate) fn build_ws_tls_connector(
    base_url: &str,
    verify_tls: bool,
    ca_file: &str,
) -> Result<Option<Connector>, String> {
    let url = Url::parse(base_url.trim()).map_err(|err| format!("Agent URL: {err}"))?;
    if url.scheme() != "wss" {
        return Ok(None);
    }
    // Never turn off certificate checks, including for imported legacy settings.
    if ca_file.trim().is_empty() {
        return if verify_tls {
            Ok(None)
        } else {
            Err("请启用 Agent WSS 证书校验，或填写受信任的 CA 证书路径。".into())
        };
    }
    let mut roots = rustls::RootCertStore::empty();
    let pem = fs::read(ca_file.trim()).map_err(|e| format!("failed to read Agent CA file: {e}"))?;
    let mut cursor = std::io::Cursor::new(pem);
    for cert in rustls_pemfile::certs(&mut cursor) {
        let der = cert.map_err(|e| format!("invalid CA cert PEM: {e}"))?;
        roots
            .add(der)
            .map_err(|e| format!("failed to add CA cert: {e}"))?;
    }
    if roots.is_empty() {
        return Err("Agent CA 文件中没有 PEM 证书。".into());
    }
    let tls_cfg = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .map_err(|e| format!("TLS protocol config error: {e}"))?
    .with_root_certificates(roots)
    .with_no_client_auth();
    Ok(Some(Connector::Rustls(Arc::new(tls_cfg))))
}

fn build_tls_connector(cfg: &AgentLinkConfig) -> Result<Option<Connector>, String> {
    build_ws_tls_connector(&cfg.base_url, cfg.verify_tls, &cfg.ca_file)
}

fn build_hello_envelope(cfg: &AgentLinkConfig, hello_id: &str) -> AgentEnvelope {
    let payload = json!({
        "client": {
            "id": "meapet",
            "name": "MeaPet",
            "version": cfg.client_version,
        },
        "device": {
            "id": cfg.device_id,
        },
        "auth": {
            "scheme": "bearer",
            "token": cfg.auth_token,
        },
        "resume": {
            "session_id": cfg.session_id,
        },
        "capabilities": {
            "chat": {
                "submit": true,
                "streaming": true,
                "cancel": true,
            },
            "tools": {
                "dynamic": true,
                "call": true,
                "cancel": true,
                "list_changed": true,
            },
            "assets": {
                "inline": true,
                "max_inline_bytes": 5_242_880,
                "media_types": ["image/jpeg", "image/png", "image/webp"],
            }
        },
        "required_extensions": []
    })
    .as_object()
    .unwrap()
    .clone();

    AgentEnvelope::new(
        "control.hello",
        hello_id,
        &cfg.session_id,
        "",
        payload,
        cfg.extensions.clone(),
    )
}

fn build_tools_snapshot_envelope(
    cfg: &AgentLinkConfig,
    registry: &CapabilityRegistry,
) -> AgentEnvelope {
    let (revision, tools) = registry.agent_link_snapshot();
    let payload = json!({
        "revision": revision,
        "tools": tools,
    })
    .as_object()
    .unwrap()
    .clone();
    AgentEnvelope::new(
        "tools.snapshot",
        next_msg_id("tools"),
        &cfg.session_id,
        "",
        payload,
        Map::new(),
    )
}

fn build_chat_submit_envelope(cfg: &AgentLinkConfig, submit: &AgentChatSubmit) -> AgentEnvelope {
    let payload = json!({
        "content": submit.content,
        "user_text": submit.user_text,
        "history": submit.history,
        "frontend_context": submit.frontend_context,
        "attachments": submit.attachments,
        "response_format": "meapet-segments-v1",
        "idempotent": true,
    })
    .as_object()
    .unwrap()
    .clone();
    AgentEnvelope::new(
        "chat.submit",
        &submit.turn_id,
        &cfg.session_id,
        "",
        payload,
        cfg.extensions.clone(),
    )
}

fn validate_control_ready(
    env: &AgentEnvelope,
    expected_hello_id: &str,
    expected_session_id: &str,
) -> Result<(), String> {
    env.validate()?;
    if env.msg_type == "control.error" {
        let msg = env
            .payload
            .get("safe_message")
            .and_then(Value::as_str)
            .unwrap_or("Agent 拒绝了连接握手。");
        return Err(msg.to_string());
    }
    if env.msg_type != "control.ready" {
        return Err(format!("握手期望 control.ready，收到 '{}'", env.msg_type));
    }
    if env.reply_to != expected_hello_id {
        return Err("control.ready 的 reply_to 与 control.hello.id 不匹配。".to_string());
    }
    if env.payload.get("authenticated").and_then(Value::as_bool) != Some(true) {
        return Err("Agent 认证未通过（authenticated != true）。".to_string());
    }
    let server_ver = env
        .payload
        .get("version")
        .and_then(Value::as_str)
        .unwrap_or(&env.version);
    if envelope::parse_major_version(server_ver) != Some(1) {
        return Err("Agent 协议主版本不兼容（要求 v1）。".to_string());
    }
    if env.session_id != expected_session_id {
        return Err("control.ready 返回的 session_id 与客户端不一致。".to_string());
    }
    let chat_submit = env
        .payload
        .get("capabilities")
        .and_then(|c| c.get("chat"))
        .and_then(|c| c.get("submit"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let tools_dynamic = env
        .payload
        .get("capabilities")
        .and_then(|c| c.get("tools"))
        .and_then(|t| t.get("dynamic"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let tools_call = env
        .payload
        .get("capabilities")
        .and_then(|c| c.get("tools"))
        .and_then(|t| t.get("call"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if !chat_submit || !tools_dynamic || !tools_call {
        return Err("Agent 未声明必需的 chat.submit 与动态 tools.call 能力。".to_string());
    }
    if env.has_unsupported_required_extensions() {
        return Err("Agent 要求 MeaPet v1 不支持的必需扩展。".to_string());
    }
    Ok(())
}

fn parse_error_category(raw: &str) -> ErrorCategory {
    match raw.trim().to_ascii_lowercase().as_str() {
        "authentication" => ErrorCategory::Authentication,
        "permission" => ErrorCategory::Permission,
        "rate_limit" => ErrorCategory::RateLimit,
        "backend_unavailable" => ErrorCategory::BackendUnavailable,
        "connection" => ErrorCategory::Connection,
        "timeout" => ErrorCategory::Timeout,
        "protocol" => ErrorCategory::Protocol,
        "cancelled" => ErrorCategory::Cancelled,
        _ => ErrorCategory::InternalError,
    }
}

async fn run_agent_link_loop(
    cfg: AgentLinkConfig,
    registry: Arc<CapabilityRegistry>,
    mut cmd_rx: mpsc::Receiver<ClientCommand>,
    state_tx: watch::Sender<AgentConnectionState>,
    fatal_reason: Arc<Mutex<Option<String>>>,
    out_of_turn_statuses: Arc<Mutex<VecDeque<SafeToolStatus>>>,
    shutdown: CancellationToken,
) {
    let mut backoff_ms = RECONNECT_INITIAL_MS;
    let mut active_turns: HashMap<String, ActiveTurn> = HashMap::new();
    let mut tool_cache = ToolIdempotencyCache::new();

    loop {
        if shutdown.is_cancelled() {
            break;
        }
        let _ = state_tx.send(AgentConnectionState::Disconnected);

        let connector = match build_tls_connector(&cfg) {
            Ok(c) => c,
            Err(reason) => {
                *fatal_reason.lock().unwrap_or_else(|e| e.into_inner()) = Some(reason);
                let _ = state_tx.send(AgentConnectionState::Fatal);
                return;
            }
        };

        let connect_fut = async {
            if let Some(conn) = connector {
                connect_async_tls_with_config(&cfg.base_url, None, false, Some(conn)).await
            } else {
                connect_async(&cfg.base_url).await
            }
        };

        let ws_stream = tokio::select! {
            _ = shutdown.cancelled() => break,
            res = tokio::time::timeout(Duration::from_secs(10), connect_fut) => {
                match res {
                    Ok(Ok((stream, _))) => stream,
                    _ => {
                        tokio::select! {
                            _ = shutdown.cancelled() => break,
                            _ = tokio::time::sleep(Duration::from_millis(backoff_ms)) => {}
                        }
                        backoff_ms = (backoff_ms * 2).min(RECONNECT_MAX_MS);
                        continue;
                    }
                }
            }
        };

        let (mut ws_sink, mut ws_source) = ws_stream.split();

        // --- HANDSHAKING ---
        let _ = state_tx.send(AgentConnectionState::Handshaking);
        let hello_id = next_msg_id("hello");
        let hello = build_hello_envelope(&cfg, &hello_id);
        let hello_text = match serde_json::to_string(&hello) {
            Ok(s) => s,
            Err(_) => continue,
        };
        if ws_sink.send(Message::Text(hello_text)).await.is_err() {
            continue;
        }

        let ready_frame = tokio::select! {
            _ = shutdown.cancelled() => break,
            msg = tokio::time::timeout(Duration::from_secs(10), ws_source.next()) => msg,
        };

        let ready_env = match ready_frame {
            Ok(Some(Ok(Message::Text(txt)))) => match serde_json::from_str::<AgentEnvelope>(&txt) {
                Ok(env) => env,
                Err(_) => {
                    *fatal_reason.lock().unwrap_or_else(|e| e.into_inner()) =
                        Some("Agent 握手返回了非法 JSON 信封。".to_string());
                    let _ = state_tx.send(AgentConnectionState::Fatal);
                    return;
                }
            },
            _ => {
                tokio::select! {
                    _ = shutdown.cancelled() => break,
                    _ = tokio::time::sleep(Duration::from_millis(backoff_ms)) => {}
                }
                backoff_ms = (backoff_ms * 2).min(RECONNECT_MAX_MS);
                continue;
            }
        };

        if let Err(reason) = validate_control_ready(&ready_env, &hello_id, &cfg.session_id) {
            *fatal_reason.lock().unwrap_or_else(|e| e.into_inner()) = Some(reason);
            let _ = state_tx.send(AgentConnectionState::Fatal);
            return;
        }

        // --- SYNCING ---
        let _ = state_tx.send(AgentConnectionState::Syncing);
        let snap = build_tools_snapshot_envelope(&cfg, &registry);
        if let Ok(txt) = serde_json::to_string(&snap) {
            if ws_sink.send(Message::Text(txt)).await.is_err() {
                continue;
            }
        }

        // Replay any uncompleted chat turns with identical `chat.submit.id` for idempotency!
        let mut replay_failed = false;
        for turn in active_turns.values() {
            let submit_env = build_chat_submit_envelope(&cfg, &turn.submit);
            if let Ok(txt) = serde_json::to_string(&submit_env) {
                if ws_sink.send(Message::Text(txt)).await.is_err() {
                    replay_failed = true;
                    break;
                }
            }
        }
        if replay_failed {
            continue;
        }

        // --- ONLINE ---
        backoff_ms = RECONNECT_INITIAL_MS;
        let _ = state_tx.send(AgentConnectionState::Online);

        let (out_tx, mut out_rx) = mpsc::channel::<AgentEnvelope>(128);

        loop {
            tokio::select! {
                _ = shutdown.cancelled() => {
                    let _ = ws_sink.close().await;
                    return;
                }
                Some(env_to_send) = out_rx.recv() => {
                    if let Ok(txt) = serde_json::to_string(&env_to_send) {
                        if ws_sink.send(Message::Text(txt)).await.is_err() {
                            break;
                        }
                    }
                }
                Some(cmd) = cmd_rx.recv() => {
                    match cmd {
                        ClientCommand::SubmitChat { req, events_tx, ack_tx } => {
                            let submit_env = build_chat_submit_envelope(&cfg, &req);
                            match serde_json::to_string(&submit_env) {
                                Ok(txt) => {
                                    if ws_sink.send(Message::Text(txt)).await.is_ok() {
                                        active_turns.insert(
                                            req.turn_id.clone(),
                                            ActiveTurn {
                                                submit: req,
                                                events_tx,
                                                last_seq: None,
                                            },
                                        );
                                        let _ = ack_tx.send(Ok(()));
                                    } else {
                                        let _ = ack_tx.send(Err("发送 chat.submit 时连接中断。".to_string()));
                                        break;
                                    }
                                }
                                Err(e) => {
                                    let _ = ack_tx.send(Err(format!("序列化 chat.submit 失败: {e}")));
                                }
                            }
                        }
                        ClientCommand::CancelChat { turn_id } => {
                            let cancel_env = AgentEnvelope::new(
                                "chat.cancel",
                                next_msg_id("cancel"),
                                &cfg.session_id,
                                &turn_id,
                                json!({"request_id": turn_id}).as_object().unwrap().clone(),
                                Map::new(),
                            );
                            if let Ok(txt) = serde_json::to_string(&cancel_env) {
                                if ws_sink.send(Message::Text(txt)).await.is_err() {
                                    break;
                                }
                            }
                        }
                        ClientCommand::PushToolsSnapshot => {
                            let snap = build_tools_snapshot_envelope(&cfg, &registry);
                            if let Ok(txt) = serde_json::to_string(&snap) {
                                if ws_sink.send(Message::Text(txt)).await.is_err() {
                                    break;
                                }
                            }
                        }
                    }
                }
                ws_msg = ws_source.next() => {
                    match ws_msg {
                        Some(Ok(Message::Text(txt))) => {
                            let Ok(env) = serde_json::from_str::<AgentEnvelope>(&txt) else {
                                continue;
                            };
                            if env.validate().is_err() {
                                continue;
                            }
                            handle_incoming_envelope(
                                &cfg,
                                &registry,
                                env,
                                &mut active_turns,
                                &mut tool_cache,
                                &out_of_turn_statuses,
                                &out_tx,
                            ).await;
                        }
                        Some(Ok(Message::Ping(data))) => {
                            if ws_sink.send(Message::Pong(data)).await.is_err() {
                                break;
                            }
                        }
                        Some(Ok(Message::Pong(_))) => {}
                        Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                        _ => {}
                    }
                }
            }
        }

        // Network drop -> backoff reconnect
        tokio::select! {
            _ = shutdown.cancelled() => break,
            _ = tokio::time::sleep(Duration::from_millis(backoff_ms)) => {}
        }
        backoff_ms = (backoff_ms * 2).min(RECONNECT_MAX_MS);
    }
}

async fn handle_incoming_envelope(
    cfg: &AgentLinkConfig,
    registry: &Arc<CapabilityRegistry>,
    env: AgentEnvelope,
    active_turns: &mut HashMap<String, ActiveTurn>,
    tool_cache: &mut ToolIdempotencyCache,
    out_of_turn_statuses: &Arc<Mutex<VecDeque<SafeToolStatus>>>,
    out_tx: &mpsc::Sender<AgentEnvelope>,
) {
    match env.msg_type.as_str() {
        "control.ping" => {
            let pong = AgentEnvelope::new(
                "control.pong",
                next_msg_id("pong"),
                &cfg.session_id,
                &env.id,
                Map::new(),
                Map::new(),
            );
            let _ = out_tx.send(pong).await;
        }
        "tools.refresh" => {
            let snap = build_tools_snapshot_envelope(cfg, registry);
            let _ = out_tx.send(snap).await;
        }
        "tool.call" => {
            handle_tool_call(cfg, registry, env, tool_cache, out_tx).await;
        }
        "tool.cancel" => {
            // Best-effort cancellation acknowledged via idempotency cache cleanup if still pending
            let target_id = env
                .payload
                .get("request_id")
                .and_then(Value::as_str)
                .unwrap_or(&env.reply_to)
                .to_string();
            if tool_cache.in_flight.remove(&target_id) {
                let err_payload = json!({
                    "status": "failed",
                    "code": ToolErrorCode::Cancelled.as_str(),
                    "safe_message": "工具调用已取消。",
                    "retryable": false,
                })
                .as_object()
                .unwrap()
                .clone();
                tool_cache.record_terminal(
                    target_id.clone(),
                    CachedToolTerminal {
                        is_error: true,
                        payload: err_payload.clone(),
                    },
                );
                let _ = out_tx
                    .send(AgentEnvelope::new(
                        "tool.error",
                        next_msg_id("tool-err"),
                        &cfg.session_id,
                        &target_id,
                        err_payload,
                        Map::new(),
                    ))
                    .await;
            }
        }
        "chat.tool_status" => {
            let Some(status) = SafeToolStatus::from_payload(&env.payload) else {
                return;
            };
            if let Some(turn) = active_turns.get(&env.reply_to) {
                let _ = turn
                    .events_tx
                    .send(AgentTurnEvent::ToolStatus(status))
                    .await;
            } else {
                let mut q = out_of_turn_statuses
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                if q.len() >= OUT_OF_TURN_STATUS_CAP {
                    q.pop_front();
                }
                q.push_back(status);
            }
        }
        "chat.accepted" | "chat.delta" | "chat.final" | "chat.error" | "chat.cancelled" => {
            handle_chat_message(cfg, env, active_turns, out_tx).await;
        }
        _ => {
            if env.is_payload_required() {
                let err_payload = json!({
                    "category": "protocol",
                    "code": "UNSUPPORTED_MESSAGE",
                    "safe_message": format!("不支持的必需消息类型 '{}'", env.msg_type),
                    "retryable": false,
                })
                .as_object()
                .unwrap()
                .clone();
                let _ = out_tx
                    .send(AgentEnvelope::new(
                        "control.error",
                        next_msg_id("ctrl-err"),
                        &cfg.session_id,
                        &env.id,
                        err_payload,
                        Map::new(),
                    ))
                    .await;
            }
        }
    }
}

async fn handle_chat_message(
    cfg: &AgentLinkConfig,
    env: AgentEnvelope,
    active_turns: &mut HashMap<String, ActiveTurn>,
    out_tx: &mpsc::Sender<AgentEnvelope>,
) {
    let reply_to = env.reply_to.clone();
    if !active_turns.contains_key(&reply_to) {
        if env.is_payload_required() {
            let err_payload = json!({
                "category": "protocol",
                "code": "NO_ACTIVE_TURN",
                "safe_message": "当前没有对应的活跃对话回合。",
                "retryable": false,
            })
            .as_object()
            .unwrap()
            .clone();
            let _ = out_tx
                .send(AgentEnvelope::new(
                    "control.error",
                    next_msg_id("ctrl-err"),
                    &cfg.session_id,
                    &env.id,
                    err_payload,
                    Map::new(),
                ))
                .await;
        }
        return;
    }

    match env.msg_type.as_str() {
        "chat.accepted" => {
            let safe_text = env
                .payload
                .get("safe_text")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("Agent 已接手，正在处理。")
                .to_string();
            if let Some(turn) = active_turns.get(&reply_to) {
                let _ = turn
                    .events_tx
                    .send(AgentTurnEvent::Accepted { safe_text })
                    .await;
            }
        }
        "chat.delta" => {
            let seq = env.payload.get("seq").and_then(Value::as_u64).unwrap_or(0);
            let text = env
                .payload
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let replace = env
                .payload
                .get("replace")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if let Some(turn) = active_turns.get_mut(&reply_to) {
                if let Some(prev) = turn.last_seq {
                    if seq <= prev {
                        return; // Drop duplicate or out-of-order seq per spec §7.2
                    }
                }
                turn.last_seq = Some(seq);
                let _ = turn
                    .events_tx
                    .send(AgentTurnEvent::Delta { seq, text, replace })
                    .await;
            }
        }
        "chat.final" => {
            let text = env
                .payload
                .get("text")
                .and_then(Value::as_str)
                .map(str::to_string);
            if let Some(turn) = active_turns.remove(&reply_to) {
                let _ = turn.events_tx.send(AgentTurnEvent::Final { text }).await;
            }
        }
        "chat.error" => {
            let category = parse_error_category(
                env.payload
                    .get("category")
                    .and_then(Value::as_str)
                    .unwrap_or("internal_error"),
            );
            let code = env
                .payload
                .get("code")
                .and_then(Value::as_str)
                .unwrap_or("AGENT_ERROR")
                .to_string();
            let safe_message = env
                .payload
                .get("safe_message")
                .and_then(Value::as_str)
                .unwrap_or("Agent 暂时无法生成回复。")
                .to_string();
            let retryable = env
                .payload
                .get("retryable")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if let Some(turn) = active_turns.remove(&reply_to) {
                let _ = turn
                    .events_tx
                    .send(AgentTurnEvent::Error {
                        category,
                        code,
                        safe_message,
                        retryable,
                    })
                    .await;
            }
        }
        "chat.cancelled" => {
            if let Some(turn) = active_turns.remove(&reply_to) {
                let _ = turn.events_tx.send(AgentTurnEvent::Cancelled).await;
            }
        }
        _ => {}
    }
}

async fn handle_tool_call(
    cfg: &AgentLinkConfig,
    registry: &Arc<CapabilityRegistry>,
    env: AgentEnvelope,
    tool_cache: &mut ToolIdempotencyCache,
    out_tx: &mpsc::Sender<AgentEnvelope>,
) {
    let call_id = env.id.clone();

    // Already completed -> replay cached terminal frame without re-executing!
    if let Some(cached) = tool_cache.completed.get(&call_id) {
        let msg_type = if cached.is_error {
            "tool.error"
        } else {
            "tool.result"
        };
        let _ = out_tx
            .send(AgentEnvelope::new(
                msg_type,
                next_msg_id("tool-replay"),
                &cfg.session_id,
                &call_id,
                cached.payload.clone(),
                Map::new(),
            ))
            .await;
        return;
    }

    // Already executing -> send tool.accepted with duplicate=true
    if tool_cache.in_flight.contains(&call_id) {
        let _ = out_tx
            .send(AgentEnvelope::new(
                "tool.accepted",
                next_msg_id("accepted"),
                &cfg.session_id,
                &call_id,
                json!({"status": "accepted", "duplicate": true})
                    .as_object()
                    .unwrap()
                    .clone(),
                Map::new(),
            ))
            .await;
        return;
    }

    tool_cache.in_flight.insert(call_id.clone());
    let _ = out_tx
        .send(AgentEnvelope::new(
            "tool.accepted",
            next_msg_id("accepted"),
            &cfg.session_id,
            &call_id,
            json!({"status": "accepted", "duplicate": false})
                .as_object()
                .unwrap()
                .clone(),
            Map::new(),
        ))
        .await;

    let name = env
        .payload
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let args = env
        .payload
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));

    let reg = Arc::clone(registry);
    let cid_for_exec = call_id.clone();
    let exec_result =
        tokio::task::spawn_blocking(move || reg.invoke(&name, cid_for_exec, args)).await;

    let terminal = match exec_result {
        Ok(Ok(val)) => {
            let payload = json!({
                "status": "succeeded",
                "result": val,
            })
            .as_object()
            .unwrap()
            .clone();
            CachedToolTerminal {
                is_error: false,
                payload,
            }
        }
        Ok(Err(tool_err)) => {
            let payload = json!({
                "status": "failed",
                "code": tool_err.code.as_str(),
                "safe_message": tool_err.safe_message,
                "retryable": tool_err.retryable,
            })
            .as_object()
            .unwrap()
            .clone();
            CachedToolTerminal {
                is_error: true,
                payload,
            }
        }
        Err(_) => {
            let payload = json!({
                "status": "failed",
                "code": ToolErrorCode::ExecutionFailed.as_str(),
                "safe_message": "本机工具执行异常。",
                "retryable": false,
            })
            .as_object()
            .unwrap()
            .clone();
            CachedToolTerminal {
                is_error: true,
                payload,
            }
        }
    };

    let msg_type = if terminal.is_error {
        "tool.error"
    } else {
        "tool.result"
    };
    let payload_to_send = terminal.payload.clone();
    tool_cache.record_terminal(call_id.clone(), terminal);

    let _ = out_tx
        .send(AgentEnvelope::new(
            msg_type,
            next_msg_id("tool-res"),
            &cfg.session_id,
            &call_id,
            payload_to_send,
            Map::new(),
        ))
        .await;
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use meapet_protocol::builtin_tool_definitions;
    use tokio::net::TcpListener;
    use tokio_tungstenite::accept_async;

    use super::*;

    fn test_config(url: String, token: &str) -> AgentLinkConfig {
        AgentLinkConfig {
            base_url: url,
            auth_token: token.to_string(),
            device_id: "meapet-dev-test".to_string(),
            session_id: "meapet-sess-test".to_string(),
            client_version: "0.1.0".to_string(),
            allow_insecure_ws: false,
            verify_tls: true,
            ca_file: String::new(),
            timeout_seconds: 30,
            extensions: Map::new(),
        }
    }

    #[test]
    fn agent_tls_rejects_untrusted_legacy_options_without_breaking_local_ws() {
        assert!(build_ws_tls_connector("ws://127.0.0.1", false, "")
            .unwrap()
            .is_none());
        assert!(build_ws_tls_connector("wss://127.0.0.1", true, "")
            .unwrap()
            .is_none());
        assert!(build_ws_tls_connector("WSS://127.0.0.1", false, "").is_err());
    }

    #[tokio::test]
    async fn agent_tls_authenticates_a_local_websocket_with_a_private_ca() {
        use rcgen::{BasicConstraints, CertificateParams, DnType, IsCa, KeyPair};
        use rustls::pki_types::PrivatePkcs8KeyDer;
        use std::io::Write;

        let mut authority = CertificateParams::default();
        authority.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        authority
            .distinguished_name
            .push(DnType::CommonName, "MeaPet isolated test CA");
        let issuer = KeyPair::generate().unwrap();
        let ca = authority.self_signed(&issuer).unwrap();
        let key = KeyPair::generate().unwrap();
        let leaf = CertificateParams::new(vec!["127.0.0.1".to_string()])
            .unwrap()
            .signed_by(&key, &ca, &issuer)
            .unwrap();
        let server = rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![leaf.der().clone()],
            PrivatePkcs8KeyDer::from(key.serialize_der()).into(),
        )
        .unwrap();
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(server));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("wss://{}/agent-link", listener.local_addr().unwrap());
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let tmp =
            std::env::temp_dir().join(format!("mea-wss-ca-{}-{nonce}.pem", std::process::id()));
        let mut file = fs::File::create_new(&tmp).unwrap();
        let path = tmp.to_str().unwrap();
        assert!(build_ws_tls_connector(&url, true, path).is_err());
        file.write_all(ca.pem().as_bytes()).unwrap();
        drop(file);
        let connector = build_ws_tls_connector(&url, true, path);
        fs::remove_file(tmp).unwrap();
        let connector = connector.unwrap().unwrap();
        let serve = async {
            let (tcp, _) = listener.accept().await.unwrap();
            let tls = acceptor.accept(tcp).await.unwrap();
            let mut ws = accept_async(tls).await.unwrap();
            ws.send(Message::Text("local ok".into())).await.unwrap();
        };
        let receive = async {
            let (mut socket, _) = connect_async_tls_with_config(&url, None, false, Some(connector))
                .await
                .unwrap();
            assert_eq!(
                socket.next().await.unwrap().unwrap().into_text().unwrap(),
                "local ok"
            );
        };
        tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(serve, receive)
        })
        .await
        .unwrap();
    }

    #[test]
    fn rejects_non_loopback_plaintext_ws_unless_explicitly_allowed() {
        let mut cfg = test_config("ws://192.0.2.10:8766/agent-link".to_string(), "tok");
        assert!(cfg.validate().is_err());
        cfg.allow_insecure_ws = true;
        assert!(cfg.validate().is_ok());

        let wss = test_config("wss://192.0.2.10:8766/agent-link".to_string(), "tok");
        assert!(wss.validate().is_ok());

        let local = test_config("ws://127.0.0.1:8766/agent-link".to_string(), "tok");
        assert!(local.validate().is_ok());
    }

    #[tokio::test]
    async fn full_agent_link_v1_handshake_tools_idempotency_and_streaming_chat() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let say_exec_count = Arc::new(AtomicUsize::new(0));
        let say_exec_count_c = Arc::clone(&say_exec_count);

        let registry = Arc::new(CapabilityRegistry::new());
        for def in builtin_tool_definitions() {
            let counter = Arc::clone(&say_exec_count_c);
            let name = def.name.clone();
            registry
                .register(
                    def,
                    Arc::new(move |_inv| {
                        if name == "meapet_say" {
                            counter.fetch_add(1, Ordering::SeqCst);
                        }
                        Ok(json!({"status": "queued"}))
                    }),
                )
                .unwrap();
        }

        // Mock Agent Link v1 WebSocket server
        let server_task = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = accept_async(stream).await.unwrap();

            // 1. Expect control.hello
            let hello_txt = match ws.next().await.unwrap().unwrap() {
                Message::Text(t) => t,
                other => panic!("expected text hello, got {other:?}"),
            };
            let hello: AgentEnvelope = serde_json::from_str(&hello_txt).unwrap();
            assert_eq!(hello.msg_type, "control.hello");
            assert_eq!(hello.payload["auth"]["token"], "valid-secret");

            // Send control.ready
            let ready = AgentEnvelope::new(
                "control.ready",
                "ready-1",
                &hello.session_id,
                &hello.id,
                json!({
                    "version": "1.0",
                    "authenticated": true,
                    "agent_name": "MockAgent",
                    "server_version": "1.0.0",
                    "capabilities": {
                        "chat": {"submit": true, "streaming": true, "cancel": true},
                        "tools": {"dynamic": true, "call": true, "cancel": true}
                    },
                    "required_extensions": []
                })
                .as_object()
                .unwrap()
                .clone(),
                Map::new(),
            );
            ws.send(Message::Text(serde_json::to_string(&ready).unwrap()))
                .await
                .unwrap();

            // 2. Expect tools.snapshot with 4 tools and no request_id
            let snap_txt = match ws.next().await.unwrap().unwrap() {
                Message::Text(t) => t,
                other => panic!("expected tools.snapshot, got {other:?}"),
            };
            let snap: AgentEnvelope = serde_json::from_str(&snap_txt).unwrap();
            assert_eq!(snap.msg_type, "tools.snapshot");
            assert_eq!(snap.payload["tools"].as_array().unwrap().len(), 4);

            // Track chat.submit if it arrives concurrently with proactive tool.call / control.ping
            let mut deferred_submit: Option<AgentEnvelope> = None;

            // 3. Send proactive tool.call `meapet_say` twice with SAME id to verify idempotency
            let call = AgentEnvelope::new(
                "tool.call",
                "proactive-001",
                &hello.session_id,
                "",
                json!({
                    "name": "meapet_say",
                    "arguments": {
                        "segments": [{
                            "display_text": "该休息啦",
                            "voice_text": "该休息啦",
                            "voice_language": "zh-CN",
                            "mood": "happy",
                            "tts_style": ""
                        }]
                    }
                })
                .as_object()
                .unwrap()
                .clone(),
                Map::new(),
            );
            ws.send(Message::Text(serde_json::to_string(&call).unwrap()))
                .await
                .unwrap();

            let acc = loop {
                let env: AgentEnvelope =
                    serde_json::from_str(&ws.next().await.unwrap().unwrap().into_text().unwrap())
                        .unwrap();
                if env.msg_type == "chat.submit" {
                    deferred_submit = Some(env);
                    continue;
                }
                break env;
            };
            assert_eq!(acc.msg_type, "tool.accepted");
            assert_eq!(acc.reply_to, "proactive-001");

            let res1 = loop {
                let env: AgentEnvelope =
                    serde_json::from_str(&ws.next().await.unwrap().unwrap().into_text().unwrap())
                        .unwrap();
                if env.msg_type == "chat.submit" {
                    deferred_submit = Some(env);
                    continue;
                }
                break env;
            };
            assert_eq!(res1.msg_type, "tool.result");
            assert_eq!(res1.reply_to, "proactive-001");

            // Replay exact same tool.call.id -> must return cached tool.result without re-running handler
            ws.send(Message::Text(serde_json::to_string(&call).unwrap()))
                .await
                .unwrap();
            let res2 = loop {
                let env: AgentEnvelope =
                    serde_json::from_str(&ws.next().await.unwrap().unwrap().into_text().unwrap())
                        .unwrap();
                if env.msg_type == "chat.submit" {
                    deferred_submit = Some(env);
                    continue;
                }
                break env;
            };
            assert_eq!(res2.msg_type, "tool.result");
            assert_eq!(res2.reply_to, "proactive-001");

            // 4. Send control.ping -> expect control.pong
            let ping = AgentEnvelope::new(
                "control.ping",
                "ping-9",
                &hello.session_id,
                "",
                Map::new(),
                Map::new(),
            );
            ws.send(Message::Text(serde_json::to_string(&ping).unwrap()))
                .await
                .unwrap();
            let pong = loop {
                let env: AgentEnvelope =
                    serde_json::from_str(&ws.next().await.unwrap().unwrap().into_text().unwrap())
                        .unwrap();
                if env.msg_type == "chat.submit" {
                    deferred_submit = Some(env);
                    continue;
                }
                break env;
            };
            assert_eq!(pong.msg_type, "control.pong");
            assert_eq!(pong.reply_to, "ping-9");

            // 5. Handle chat.submit (whether it arrived concurrently or now) and stream accepted + tool_status + deltas + final
            let submit = match deferred_submit.take() {
                Some(env) => env,
                None => {
                    serde_json::from_str(&ws.next().await.unwrap().unwrap().into_text().unwrap())
                        .unwrap()
                }
            };
            assert_eq!(submit.msg_type, "chat.submit");
            let turn_id = submit.id.clone();

            for frame in [
                AgentEnvelope::new(
                    "chat.accepted",
                    "ca-1",
                    &hello.session_id,
                    &turn_id,
                    Map::new(),
                    Map::new(),
                ),
                AgentEnvelope::new(
                    "chat.tool_status",
                    "ts-1",
                    &hello.session_id,
                    &turn_id,
                    json!({"state": "started", "safe_text": "正在检索记忆。", "call_index": 1})
                        .as_object()
                        .unwrap()
                        .clone(),
                    Map::new(),
                ),
                AgentEnvelope::new(
                    "chat.delta",
                    "d-1",
                    &hello.session_id,
                    &turn_id,
                    json!({"seq": 1, "text": "<MEAPET_SEGMENT><DISPLAY>你好！</DISPLAY>", "replace": false})
                        .as_object()
                        .unwrap()
                        .clone(),
                    Map::new(),
                ),
                // Duplicate seq=1 must be dropped by client
                AgentEnvelope::new(
                    "chat.delta",
                    "d-dup",
                    &hello.session_id,
                    &turn_id,
                    json!({"seq": 1, "text": "DUPLICATE", "replace": false})
                        .as_object()
                        .unwrap()
                        .clone(),
                    Map::new(),
                ),
                AgentEnvelope::new(
                    "chat.delta",
                    "d-2",
                    &hello.session_id,
                    &turn_id,
                    json!({"seq": 2, "text": "<META>{\"voice_text\":\"你好！\",\"voice_language\":\"zh-CN\",\"mood\":\"happy\",\"tts_style\":\"\"}</META></MEAPET_SEGMENT><MEAPET_DONE />", "replace": false})
                        .as_object()
                        .unwrap()
                        .clone(),
                    Map::new(),
                ),
                AgentEnvelope::new(
                    "chat.final",
                    "f-1",
                    &hello.session_id,
                    &turn_id,
                    Map::new(),
                    Map::new(),
                ),
            ] {
                ws.send(Message::Text(serde_json::to_string(&frame).unwrap()))
                    .await
                    .unwrap();
            }
        });

        let client = AgentLinkClient::start(
            test_config(format!("ws://{addr}/agent-link"), "valid-secret"),
            registry,
        )
        .unwrap();
        client.wait_online(Duration::from_secs(5)).await.unwrap();

        let mut rx = client
            .submit_chat(AgentChatSubmit {
                turn_id: "turn-001".to_string(),
                content: "你好".to_string(),
                user_text: "你好".to_string(),
                history: vec![],
                frontend_context: json!({}),
                attachments: vec![],
            })
            .await
            .unwrap();

        let mut received_text = String::new();
        let mut saw_accepted = false;
        let mut saw_status = false;
        let mut saw_final = false;
        while let Some(ev) = rx.recv().await {
            match ev {
                AgentTurnEvent::Accepted { .. } => saw_accepted = true,
                AgentTurnEvent::ToolStatus(s) => {
                    assert_eq!(s.call_index, Some(1));
                    saw_status = true;
                }
                AgentTurnEvent::Delta { text, .. } => received_text.push_str(&text),
                AgentTurnEvent::Final { .. } => {
                    saw_final = true;
                    break;
                }
                other => panic!("unexpected event: {other:?}"),
            }
        }

        server_task.await.unwrap();
        assert!(saw_accepted && saw_status && saw_final);
        assert!(!received_text.contains("DUPLICATE"));
        assert!(received_text.contains("<MEAPET_DONE />"));
        // Proves proactive tool.call executed EXACTLY ONCE despite duplicate replay
        assert_eq!(say_exec_count.load(Ordering::SeqCst), 1);

        client.shutdown();
    }
}
