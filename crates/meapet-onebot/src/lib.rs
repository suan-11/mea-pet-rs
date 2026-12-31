//! Headless OneBot v11 channel & bidirectional Hub (`docs/onebot-architecture.md`).
//!
//! Supports all 4 OneBot v11 transports (`forward_ws`, `reverse_ws`, `http_api`, `http_post`)
//! plus the bidirectional `hub` (WS + HTTP API + HTTP POST event push + quick-operation `reply`),
//! 17-action Hub allowlist, serialized `PendingTurn` queue, and honest `--doctor` diagnostics.
//!
//! Strictly UI-free: zero `winit`, `tauri`, OpenGL, or WebView dependencies.

pub mod protocol;
pub mod transport;
pub mod validation;

use std::collections::{BTreeMap, VecDeque};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::extract::ws::{Message as AxumWsMsg, WebSocket, WebSocketUpgrade};
use axum::extract::{ConnectInfo, OriginalUri, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::{SinkExt, StreamExt};
use meapet_config::OneBotConfig;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use tokio::net::TcpListener;
use tokio::sync::{broadcast, mpsc};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::Message as TungMsg;
use tokio_util::sync::CancellationToken;

pub use protocol::{
    cq_escape_param, cq_escape_text, cq_unescape, is_api_response, normalize_message,
    parse_cq_string, parse_incoming_message, segments_to_plain_text_and_mentions, summarize_event,
    ApiRequest, ApiResponse, ConversationTarget, IncomingMessage, MessageSegment,
};
pub use transport::{
    verify_json_content_type, verify_onebot_auth, verify_onebot_host_header,
    verify_onebot_origin_header, HttpApiSender, SenderRegistry, UpstreamSender, MAX_BODY_BYTES,
};
pub use validation::{
    is_hub_action_allowed, is_loopback_bind, normalize_http_path, resolve_onebot_token,
    validate_onebot_config, HUB_ALLOWED_ACTIONS, HUB_SEND_ACTIONS,
};

/// A queued inbound QQ message waiting for MeaPet's serial conversation loop.
#[derive(Clone, Debug)]
pub struct PendingTurn {
    pub turn_id: String,
    pub target: ConversationTarget,
    pub prompt: String,
    pub source: String,
    pub deadline: Instant,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OneBotStats {
    pub events_in: u64,
    pub turns_enqueued: u64,
    pub turns_dropped: u64,
    pub replies_sent: u64,
    pub replies_failed: u64,
    pub hub_broadcasts: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum OneBotDoctorStatus {
    Disabled,
    Idle,
    InvalidConfig {
        issues: Vec<String>,
    },
    Running {
        reply_mode: String,
        upstream_senders: usize,
        listening_endpoints: Vec<String>,
        stats: OneBotStats,
    },
    Failed {
        reason: String,
    },
}

struct TurnQueueState {
    pending: VecDeque<PendingTurn>,
    active: Option<PendingTurn>,
}

struct ServiceInner {
    config: OneBotConfig,
    senders: SenderRegistry,
    hub_tx: broadcast::Sender<String>,
    queue: Mutex<TurnQueueState>,
    events_in: AtomicU64,
    turns_enqueued: AtomicU64,
    turns_dropped: AtomicU64,
    replies_sent: AtomicU64,
    replies_failed: AtomicU64,
    hub_broadcasts: AtomicU64,
    turn_seq: AtomicU64,
    private_probe_last: Mutex<Option<std::time::Instant>>,
    push_client: reqwest::Client,
    shutdown: CancellationToken,
}

/// Running OneBot v11 service managing configured transports, Hub, and serial turn queue.
pub struct OneBotService {
    inner: Arc<ServiceInner>,
    listening_addrs: Vec<String>,
    tasks: Mutex<Vec<tokio::task::JoinHandle<()>>>,
}

impl OneBotService {
    /// Validates config and starts all enabled OneBot transports & Hub listeners.
    pub async fn start(mut config: OneBotConfig) -> Result<Arc<Self>, String> {
        config.normalize_limits();
        let issues = validate_onebot_config(&config);
        if !issues.is_empty() {
            return Err(issues.join("; "));
        }
        // Resolve all 6 OneBot token fields via $ENV_VAR once at startup (fail-closed)
        if config.forward_ws.enabled {
            config.forward_ws.access_token = resolve_onebot_token(
                "onebot.forward_ws.access_token",
                &config.forward_ws.access_token,
            )?;
        }
        if config.reverse_ws.enabled {
            config.reverse_ws.access_token = resolve_onebot_token(
                "onebot.reverse_ws.access_token",
                &config.reverse_ws.access_token,
            )?;
        }
        if config.http_api.enabled {
            config.http_api.access_token = resolve_onebot_token(
                "onebot.http_api.access_token",
                &config.http_api.access_token,
            )?;
        }
        if config.http_post.enabled {
            config.http_post.access_token = resolve_onebot_token(
                "onebot.http_post.access_token",
                &config.http_post.access_token,
            )?;
        }
        if config.hub.enabled {
            config.hub.access_token =
                resolve_onebot_token("onebot.hub.access_token", &config.hub.access_token)?;
            config.hub.push_token =
                resolve_onebot_token("onebot.hub.push_token", &config.hub.push_token)?;
        }

        let push_client = reqwest::Client::builder()
            .timeout(Duration::from_secs_f64(config.hub.push_timeout_s))
            .build()
            .map_err(|e| format!("failed to build OneBot push client: {e}"))?;

        let (hub_tx, _) = broadcast::channel(128);
        let shutdown = CancellationToken::new();

        let inner = Arc::new(ServiceInner {
            config: config.clone(),
            senders: SenderRegistry::new(),
            hub_tx,
            queue: Mutex::new(TurnQueueState {
                pending: VecDeque::new(),
                active: None,
            }),
            events_in: AtomicU64::new(0),
            turns_enqueued: AtomicU64::new(0),
            turns_dropped: AtomicU64::new(0),
            replies_sent: AtomicU64::new(0),
            replies_failed: AtomicU64::new(0),
            hub_broadcasts: AtomicU64::new(0),
            turn_seq: AtomicU64::new(1),
            private_probe_last: Mutex::new(None),
            push_client,
            shutdown: shutdown.clone(),
        });

        let mut tasks = Vec::new();
        let mut listening_addrs = Vec::new();

        // 1. Outbound HTTP API sender
        if config.http_api.enabled {
            let sender = Arc::new(HttpApiSender::new(
                config.http_api.api_base.clone(),
                config.http_api.access_token.clone(),
                config.http_api.timeout_s,
            )?);
            inner.senders.register(sender);
        }

        // Prepare every listener before spawning tasks. A failed bind must
        // leave no background connection or partially active receiver.
        let mut groups: BTreeMap<(String, u16), Vec<InboundEndpoint>> = BTreeMap::new();
        if config.reverse_ws.enabled {
            groups
                .entry((
                    validation::bind_host(&config.reverse_ws.host),
                    config.reverse_ws.port,
                ))
                .or_default()
                .push(InboundEndpoint::ReverseWs {
                    path: normalize_http_path(&config.reverse_ws.path),
                    token: config.reverse_ws.access_token.clone(),
                });
        }
        if config.http_post.enabled {
            groups
                .entry((
                    validation::bind_host(&config.http_post.host),
                    config.http_post.port,
                ))
                .or_default()
                .push(InboundEndpoint::HttpPost {
                    path: normalize_http_path(&config.http_post.path),
                    token: config.http_post.access_token.clone(),
                });
        }
        if config.hub.enabled {
            groups
                .entry((validation::bind_host(&config.hub.host), config.hub.port))
                .or_default()
                .push(InboundEndpoint::HubWs {
                    path: normalize_http_path(&config.hub.ws_path),
                    token: config.hub.access_token.clone(),
                });
            groups
                .entry((config.hub.host.trim().to_string(), config.hub.port))
                .or_default()
                .push(InboundEndpoint::HubHttp {
                    path: normalize_http_path(&config.hub.http_path),
                    token: config.hub.access_token.clone(),
                });
        }

        let mut servers = Vec::new();
        for ((host, port), endpoints) in groups {
            let bind_str = match host.parse::<std::net::IpAddr>() {
                Ok(ip) => SocketAddr::new(ip, port).to_string(),
                Err(_) => format!("{host}:{port}"),
            };
            let listener = TcpListener::bind(&bind_str)
                .await
                .map_err(|e| format!("OneBot 监听 {bind_str} 失败: {e}"))?;
            let actual: SocketAddr = listener
                .local_addr()
                .map_err(|e| format!("OneBot 读取监听地址失败: {e}"))?;
            let loopback_bind = is_loopback_bind(&host) || actual.ip().is_loopback();
            listening_addrs.push(actual.to_string());

            let mut router = Router::new();
            for ep in endpoints {
                match ep {
                    InboundEndpoint::ReverseWs { path, token } => {
                        let st = EndpointState {
                            inner: Arc::clone(&inner),
                            token,
                            listen_addr: actual,
                            is_loopback: loopback_bind,
                        };
                        router = router.route(&path, get(handle_reverse_ws).with_state(st));
                    }
                    InboundEndpoint::HttpPost { path, token } => {
                        let st = EndpointState {
                            inner: Arc::clone(&inner),
                            token,
                            listen_addr: actual,
                            is_loopback: loopback_bind,
                        };
                        router = router.route(&path, post(handle_http_post).with_state(st));
                    }
                    InboundEndpoint::HubWs { path, token } => {
                        let st = EndpointState {
                            inner: Arc::clone(&inner),
                            token,
                            listen_addr: actual,
                            is_loopback: loopback_bind,
                        };
                        router = router.route(&path, get(handle_hub_ws).with_state(st));
                    }
                    InboundEndpoint::HubHttp { path, token } => {
                        let st = EndpointState {
                            inner: Arc::clone(&inner),
                            token,
                            listen_addr: actual,
                            is_loopback: loopback_bind,
                        };
                        router = router.route(&path, post(handle_hub_http).with_state(st));
                    }
                }
            }

            servers.push((listener, router));
        }

        if config.forward_ws.enabled {
            let inner_fwd = Arc::clone(&inner);
            tasks.push(tokio::spawn(
                async move { run_forward_ws_loop(inner_fwd).await },
            ));
        }
        for (listener, router) in servers {
            let sd = shutdown.clone();
            tasks.push(tokio::spawn(async move {
                let _ = axum::serve(
                    listener,
                    router.into_make_service_with_connect_info::<LocalDestination>(),
                )
                .with_graceful_shutdown(async move {
                    sd.cancelled().await;
                })
                .await;
            }));
        }

        Ok(Arc::new(Self {
            inner,
            listening_addrs,
            tasks: Mutex::new(tasks),
        }))
    }

    /// Default cooldown between explicit panel private-probe tests.
    pub const PRIVATE_TEST_COOLDOWN: Duration = Duration::from_secs(5);

    /// Only the verified native panel can initiate this operation. Enforces an
    /// in-flight guard and a short cooldown that resets on reload or reconnect.
    pub async fn private_test(
        &self,
        recipient: i64,
        in_flight: &std::sync::atomic::AtomicBool,
        compose: impl std::future::Future<Output = Result<String, &'static str>>,
    ) -> &'static str {
        self.private_test_with_cooldown(recipient, in_flight, Self::PRIVATE_TEST_COOLDOWN, compose)
            .await
    }

    pub async fn private_test_with_cooldown(
        &self,
        recipient: i64,
        in_flight: &std::sync::atomic::AtomicBool,
        cooldown: Duration,
        compose: impl std::future::Future<Output = Result<String, &'static str>>,
    ) -> &'static str {
        if !(10_000..=999_999_999_999).contains(&recipient) {
            return "invalid";
        }
        if in_flight.load(Ordering::Acquire) {
            return "already";
        }
        if self
            .inner
            .private_probe_last
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some_and(|at| at.elapsed() < cooldown)
        {
            return "already";
        }
        let to = ConversationTarget::Private { user_id: recipient };
        let pin = match self.owner_connection(Some(&to)) {
            Ok(pin) => pin,
            Err(code) => return code,
        };
        if in_flight.swap(true, Ordering::AcqRel) {
            return "already";
        }
        struct Release<'a>(&'a std::sync::atomic::AtomicBool);
        impl Drop for Release<'_> {
            fn drop(&mut self) {
                self.0.store(false, Ordering::Release);
            }
        }
        let _guard = Release(in_flight);
        let message = match compose.await {
            Ok(body) if !body.trim().is_empty() => body,
            error => {
                // The network action was never attempted. No automatic retry.
                return error.err().unwrap_or("not_composed");
            }
        };
        *self
            .inner
            .private_probe_last
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(std::time::Instant::now());
        self.send_confirmed_text(&pin, &to, &message).await
    }

    // This is not a Hub action. Only the owner's trusted chat controller has
    // access to the opaque connection pin. Never repick a fallback sender.
    fn owner_sender(
        &self,
        target: Option<&ConversationTarget>,
    ) -> Result<Arc<dyn UpstreamSender>, &'static str> {
        let cfg = &self.inner.config;
        if !cfg.enabled || !cfg.reverse_ws.enabled || self.inner.shutdown.is_cancelled() {
            return Err("disconnected");
        }
        if cfg.reverse_ws.access_token.trim().is_empty() {
            return Err("unauthenticated");
        }
        let sender = self.inner.senders.single_reverse()?;
        if sender
            .bot_id()
            .is_some_and(|bot| !cfg.self_ids.is_empty() && !cfg.self_ids.contains(&bot))
        {
            return Err("identity");
        }
        let allow = &cfg.allow;
        match target {
            Some(ConversationTarget::Private { user_id }) => {
                if !allow.private {
                    return Err("private_off");
                }
                if !allow.users.is_empty() && !allow.users.contains(user_id) {
                    return Err("restricted");
                }
                if cfg.self_ids.contains(user_id) || sender.bot_id() == Some(*user_id) {
                    return Err("self");
                }
                if !(10_000..=999_999_999_999i64).contains(user_id) {
                    return Err("invalid");
                }
            }
            Some(ConversationTarget::Group { group_id }) => {
                if !allow.groups {
                    return Err("group_off");
                }
                if !allow.group_ids.is_empty() && !allow.group_ids.contains(group_id) {
                    return Err("restricted");
                }
                if !(10_000..=999_999_999_999i64).contains(group_id) {
                    return Err("invalid");
                }
            }
            None => {}
        }
        Ok(sender)
    }

    pub fn owner_connection(
        &self,
        target: Option<&ConversationTarget>,
    ) -> Result<String, &'static str> {
        self.owner_sender(target).map(|s| s.source_id().to_owned())
    }

    pub async fn send_confirmed_text(
        &self,
        pin: &str,
        target: &ConversationTarget,
        text: &str,
    ) -> &'static str {
        if text.trim().is_empty() || text.len() > 8192 {
            return "invalid";
        }
        match self.owner_sender(Some(target)) {
            Ok(sender) if sender.source_id() == pin => {
                Self::submit_text(sender, target, text).await
            }
            Ok(_) => "changed",
            Err(reason) => reason,
        }
    }

    async fn submit_text(
        sender: Arc<dyn UpstreamSender>,
        target: &ConversationTarget,
        text: &str,
    ) -> &'static str {
        let (action, params) = text_action(target, text);
        let reply = sender.call(action, params).await;
        // Do not return platform data, identifiers, or upstream error messages.
        let message_id = &reply.data["message_id"];
        let valid_id = message_id
            .as_i64()
            .or_else(|| message_id.as_str()?.parse::<i64>().ok())
            .is_some_and(|n| n != 0);
        match (reply.status.as_str(), reply.retcode) {
            ("ok", 0) if valid_id => "accepted",
            ("failed", code) if code != 102 => "rejected",
            _ => "unknown",
        }
    }

    pub fn listening_addrs(&self) -> &[String] {
        &self.listening_addrs
    }

    pub fn stats(&self) -> OneBotStats {
        OneBotStats {
            events_in: self.inner.events_in.load(Ordering::Relaxed),
            turns_enqueued: self.inner.turns_enqueued.load(Ordering::Relaxed),
            turns_dropped: self.inner.turns_dropped.load(Ordering::Relaxed),
            replies_sent: self.inner.replies_sent.load(Ordering::Relaxed),
            replies_failed: self.inner.replies_failed.load(Ordering::Relaxed),
            hub_broadcasts: self.inner.hub_broadcasts.load(Ordering::Relaxed),
        }
    }

    pub fn doctor_status(&self) -> OneBotDoctorStatus {
        if !self.inner.config.enabled {
            return OneBotDoctorStatus::Disabled;
        }
        if !self.inner.config.has_transport() {
            return OneBotDoctorStatus::Idle;
        }
        OneBotDoctorStatus::Running {
            reply_mode: self.inner.config.reply_mode.clone(),
            upstream_senders: self.inner.senders.count(),
            listening_endpoints: self.listening_addrs.clone(),
            stats: self.stats(),
        }
    }

    /// Takes the next queued QQ turn if no OneBot turn is currently active (releases timed-out
    /// active turns automatically so the queue can never deadlock).
    pub fn take_ready_turn(&self) -> Option<PendingTurn> {
        let mut q = self.inner.queue.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        if let Some(ref active) = q.active {
            if now < active.deadline {
                return None;
            }
            q.active = None;
        }
        while let Some(front) = q.pending.pop_front() {
            if now < front.deadline {
                q.active = Some(front.clone());
                return Some(front);
            }
        }
        None
    }

    /// Delivers the finalized plain-text reply back to QQ and frees the serial slot.
    pub async fn complete_turn(&self, turn_id: &str, reply_text: &str) -> bool {
        let active = {
            let mut q = self.inner.queue.lock().unwrap_or_else(|e| e.into_inner());
            if q.active.as_ref().map(|t| t.turn_id.as_str()) == Some(turn_id) {
                q.active.take()
            } else {
                None
            }
        };
        let Some(turn) = active else {
            return false;
        };
        let clean = reply_text.trim();
        if clean.is_empty() {
            return true;
        }
        self.inner
            .send_target_reply(&turn.target, clean, Some(&turn.source))
            .await
    }

    /// Releases the serial slot on failure (optionally sending a neutral fallback reply to QQ).
    pub async fn fail_turn(&self, turn_id: &str, fallback_reply: Option<&str>) {
        let active = {
            let mut q = self.inner.queue.lock().unwrap_or_else(|e| e.into_inner());
            if q.active.as_ref().map(|t| t.turn_id.as_str()) == Some(turn_id) {
                q.active.take()
            } else {
                None
            }
        };
        if let (Some(turn), Some(text)) = (active, fallback_reply.filter(|s| !s.trim().is_empty()))
        {
            let _ = self
                .inner
                .send_target_reply(&turn.target, text.trim(), Some(&turn.source))
                .await;
        }
    }

    /// Gracefully stops forward WS, closes upstream/hub sessions, and stops Axum listeners.
    pub fn shutdown(&self) {
        drop(self.stop_tasks());
    }

    fn stop_tasks(&self) -> Vec<tokio::task::JoinHandle<()>> {
        self.inner.shutdown.cancel();
        let tasks = std::mem::take(&mut *self.tasks.lock().unwrap_or_else(|e| e.into_inner()));
        for h in &tasks {
            h.abort();
        }
        tasks
    }

    /// A config reload can rebind the same port on a different interface.
    pub async fn shutdown_for_reload(&self) {
        for task in self.stop_tasks() {
            let _ = task.await;
        }
    }
}

impl Drop for OneBotService {
    fn drop(&mut self) {
        self.shutdown();
    }
}

enum InboundEndpoint {
    ReverseWs { path: String, token: String },
    HttpPost { path: String, token: String },
    HubWs { path: String, token: String },
    HubHttp { path: String, token: String },
}

#[derive(Clone)]
struct EndpointState {
    inner: Arc<ServiceInner>,
    token: String,
    listen_addr: SocketAddr,
    is_loopback: bool,
}

impl ServiceInner {
    /// Handles an inbound OneBot event: broadcasts to Hub BEFORE pet allowlist filtering!
    async fn handle_inbound_event(self: &Arc<Self>, payload: Value, source: &str) {
        self.events_in.fetch_add(1, Ordering::Relaxed);
        let reply_mode = self.config.reply_mode.as_str();

        // 1. Broadcast to Hub BEFORE _allowed() filtering (`docs/onebot-architecture.md` §6.1)
        if matches!(reply_mode, "hub" | "both")
            && self.config.hub.enabled
            && self.config.hub.publish_events
        {
            if let Ok(raw) = serde_json::to_string(&payload) {
                let _ = self.hub_tx.send(raw.clone());
                self.hub_broadcasts.fetch_add(1, Ordering::Relaxed);

                if !self.config.hub.push_urls.is_empty() {
                    let me = Arc::clone(self);
                    let src = source.to_string();
                    let ev_clone = payload.clone();
                    tokio::spawn(async move {
                        me.push_event_http(&ev_clone, &raw, &src).await;
                    });
                }
            }
        }

        // 2. Pet turn routing (only when reply_mode is "pet" or "both")
        if !matches!(reply_mode, "pet" | "both") {
            return;
        }
        let Some(msg) = parse_incoming_message(&payload, source) else {
            return;
        };
        if !self.is_allowed_for_pet(&msg) {
            return;
        }

        let prompt = match msg.target {
            ConversationTarget::Group { .. } => {
                format!("[QQ群·{}] {}", msg.sender_name, msg.text)
            }
            ConversationTarget::Private { .. } => {
                format!("[QQ私聊·{}] {}", msg.sender_name, msg.text)
            }
        };
        let timeout_s = self.config.queue.turn_timeout_s;
        let seq = self.turn_seq.fetch_add(1, Ordering::Relaxed);
        let turn = PendingTurn {
            turn_id: format!("ob-turn-{seq}"),
            target: msg.target,
            prompt,
            source: msg.source,
            deadline: Instant::now() + Duration::from_secs_f64(timeout_s),
        };

        let mut q = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        let cap = self.config.queue.max_pending;
        if q.pending.len() >= cap {
            self.turns_dropped.fetch_add(1, Ordering::Relaxed);
        } else {
            q.pending.push_back(turn);
            self.turns_enqueued.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn is_allowed_for_pet(&self, msg: &IncomingMessage) -> bool {
        if msg.text.trim().is_empty() {
            return false;
        }
        if msg.self_id != 0 && msg.user_id == msg.self_id {
            return false;
        }
        let allow = &self.config.allow;
        match msg.target {
            ConversationTarget::Private { user_id } => {
                if !allow.private {
                    return false;
                }
                if !allow.users.is_empty() && !allow.users.contains(&user_id) {
                    return false;
                }
                true
            }
            ConversationTarget::Group { group_id } => {
                if !allow.groups {
                    return false;
                }
                if !allow.group_ids.is_empty() && !allow.group_ids.contains(&group_id) {
                    return false;
                }
                if !allow.users.is_empty() && !allow.users.contains(&msg.user_id) {
                    return false;
                }
                if allow.require_at {
                    let mut bot_ids = self.config.self_ids.clone();
                    if msg.self_id != 0 && !bot_ids.contains(&msg.self_id) {
                        bot_ids.push(msg.self_id);
                    }
                    let at_bot = msg.mentioned_ids.iter().any(|id| bot_ids.contains(id));
                    if !at_bot {
                        return false;
                    }
                }
                true
            }
        }
    }

    async fn push_event_http(&self, payload: &Value, raw_json: &str, source: &str) {
        let token = if !self.config.hub.push_token.trim().is_empty() {
            self.config.hub.push_token.trim()
        } else {
            self.config.hub.access_token.trim()
        };
        for url in &self.config.hub.push_urls {
            let trimmed = url.trim();
            if trimmed.is_empty() {
                continue;
            }
            let mut req = self
                .push_client
                .post(trimmed)
                .header("content-type", "application/json")
                .body(raw_json.to_string());
            if !token.is_empty() {
                req = req.header("Authorization", format!("Bearer {token}"));
            }
            if let Ok(mut resp) = req.send().await {
                if resp.status().is_success() && self.config.hub.allow_send {
                    const MAX_QUICK_OP_BYTES: usize = 256 * 1024;
                    let mut buf = Vec::new();
                    let mut overflowed = false;
                    while let Ok(Some(chunk)) = resp.chunk().await {
                        if buf.len().saturating_add(chunk.len()) > MAX_QUICK_OP_BYTES {
                            overflowed = true;
                            break;
                        }
                        buf.extend_from_slice(&chunk);
                    }
                    if !overflowed {
                        if let Ok(quick) = serde_json::from_slice::<Value>(&buf) {
                            if let Some(reply) = quick
                                .get("reply")
                                .and_then(Value::as_str)
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                            {
                                if let Some(msg) = parse_incoming_message(payload, source) {
                                    let _ = self
                                        .send_target_reply(&msg.target, reply, Some(source))
                                        .await;
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    async fn send_target_reply(
        &self,
        target: &ConversationTarget,
        text: &str,
        preferred_source: Option<&str>,
    ) -> bool {
        let (action, params) = text_action(target, text);
        let resp = self.senders.send(action, params, preferred_source).await;
        if resp.retcode == 0 {
            self.replies_sent.fetch_add(1, Ordering::Relaxed);
            true
        } else {
            self.replies_failed.fetch_add(1, Ordering::Relaxed);
            false
        }
    }

    async fn handle_hub_call(
        &self,
        action: &str,
        params: Map<String, Value>,
        echo: Option<String>,
    ) -> ApiResponse {
        if !is_hub_action_allowed(action, self.config.hub.allow_send) {
            return ApiResponse::failed(103, "action not allowed by MeaPet OneBot Hub", echo);
        }
        if self.senders.count() == 0 {
            match action {
                "get_status" => {
                    return ApiResponse::ok(json!({ "online": false, "good": true }), echo);
                }
                "get_version_info" => {
                    return ApiResponse::ok(
                        json!({
                            "app_name": "meapet-onebot-hub",
                            "app_version": env!("CARGO_PKG_VERSION"),
                            "protocol_version": "v11",
                        }),
                        echo,
                    );
                }
                _ => {}
            }
        }
        let mut resp = self.senders.send(action, params, None).await;
        resp.echo = echo;
        resp
    }
}

async fn read_bounded_json_object(body: Body) -> Result<Value, (StatusCode, Json<ApiResponse>)> {
    let bytes = axum::body::to_bytes(body, MAX_BODY_BYTES)
        .await
        .map_err(|_| {
            (
                StatusCode::PAYLOAD_TOO_LARGE,
                Json(ApiResponse::failed(
                    102,
                    "request body exceeds 8 MiB limit",
                    None,
                )),
            )
        })?;
    let val: Value = serde_json::from_slice(&bytes).map_err(|_| {
        (
            StatusCode::BAD_REQUEST,
            Json(ApiResponse::failed(100, "invalid JSON payload", None)),
        )
    })?;
    if !val.is_object() {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(ApiResponse::failed(
                100,
                "JSON root must be an object",
                None,
            )),
        ));
    }
    Ok(val)
}

async fn handle_http_post(
    State(st): State<EndpointState>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Body,
) -> Response {
    if !verify_onebot_host_header(&headers, st.listen_addr, st.is_loopback)
        || !verify_onebot_origin_header(&headers, st.listen_addr, st.is_loopback)
    {
        return (
            StatusCode::FORBIDDEN,
            Json(ApiResponse::failed(104, "forbidden host or origin", None)),
        )
            .into_response();
    }
    if !verify_json_content_type(&headers) {
        return (
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            Json(ApiResponse::failed(
                100,
                "Content-Type must be application/json",
                None,
            )),
        )
            .into_response();
    }
    if !verify_onebot_auth(&st.token, &headers, uri.query()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(ApiResponse::failed(104, "unauthorized", None)),
        )
            .into_response();
    }
    let val = match read_bounded_json_object(body).await {
        Ok(v) => v,
        Err(err) => return err.into_response(),
    };
    st.inner.handle_inbound_event(val, "http_post").await;
    (StatusCode::OK, Json(json!({ "status": "ok" }))).into_response()
}

async fn handle_hub_http(
    State(st): State<EndpointState>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Body,
) -> Response {
    if !verify_onebot_host_header(&headers, st.listen_addr, st.is_loopback)
        || !verify_onebot_origin_header(&headers, st.listen_addr, st.is_loopback)
    {
        return (
            StatusCode::FORBIDDEN,
            Json(ApiResponse::failed(104, "forbidden host or origin", None)),
        )
            .into_response();
    }
    if !verify_json_content_type(&headers) {
        return (
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            Json(ApiResponse::failed(
                100,
                "Content-Type must be application/json",
                None,
            )),
        )
            .into_response();
    }
    if !verify_onebot_auth(&st.token, &headers, uri.query()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(ApiResponse::failed(104, "unauthorized", None)),
        )
            .into_response();
    }
    let val = match read_bounded_json_object(body).await {
        Ok(v) => v,
        Err(err) => return err.into_response(),
    };
    let Some(action) = val
        .get("action")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return (
            StatusCode::BAD_REQUEST,
            Json(ApiResponse::failed(100, "missing action", None)),
        )
            .into_response();
    };
    let params = val
        .get("params")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let echo = val.get("echo").and_then(Value::as_str).map(String::from);
    let resp = st.inner.handle_hub_call(action, params, echo).await;
    (StatusCode::OK, Json(resp)).into_response()
}

// On a wildcard bind check Host/Origin against the socket's actual local
// destination. Never trust an arbitrary domain or client-supplied address.
#[derive(Clone, Copy)]
struct LocalDestination(Option<SocketAddr>);

impl axum::extract::connect_info::Connected<axum::serve::IncomingStream<'_>> for LocalDestination {
    fn connect_info(stream: axum::serve::IncomingStream<'_>) -> Self {
        Self(stream.local_addr().ok())
    }
}

fn reverse_headers_ok(
    headers: &HeaderMap,
    listener: SocketAddr,
    local: Option<SocketAddr>,
) -> bool {
    let destination = if listener.ip().is_unspecified() {
        let Some(addr) = local else { return false };
        if addr.ip().is_unspecified() || addr.port() != listener.port() {
            return false;
        }
        SocketAddr::new(addr.ip().to_canonical(), addr.port())
    } else {
        listener
    };
    let loopback = destination.ip().is_loopback();
    verify_onebot_host_header(headers, destination, loopback)
        && verify_onebot_origin_header(headers, destination, loopback)
}

// Message content stays a literal text segment, including [CQ:...] input.
fn text_action(target: &ConversationTarget, text: &str) -> (&'static str, Map<String, Value>) {
    let (action, key, id) = match *target {
        ConversationTarget::Private { user_id } => ("send_private_msg", "user_id", user_id),
        ConversationTarget::Group { group_id } => ("send_group_msg", "group_id", group_id),
    };
    let mut params = Map::new();
    params.insert(key.into(), json!(id));
    params.insert(
        "message".into(),
        json!([{"type":"text","data":{"text":text}}]),
    );
    (action, params)
}

async fn handle_reverse_ws(
    State(st): State<EndpointState>,
    ConnectInfo(local): ConnectInfo<LocalDestination>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    // Reject cross-origin CSWSH & DNS rebinding BEFORE authentication or WebSocket upgrade!
    if !reverse_headers_ok(&headers, st.listen_addr, local.0) {
        return (
            StatusCode::FORBIDDEN,
            Json(ApiResponse::failed(104, "forbidden host or origin", None)),
        )
            .into_response();
    }
    // Authenticate BEFORE WebSocket upgrade!
    if !verify_onebot_auth(&st.token, &headers, uri.query()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(ApiResponse::failed(104, "unauthorized", None)),
        )
            .into_response();
    }
    let inner = Arc::clone(&st.inner);
    let bot = headers
        .get("x-self-id")
        .and_then(|v| v.to_str().ok()?.parse::<i64>().ok());
    ws.on_upgrade(move |socket| serve_reverse_ws_session(socket, inner, bot))
}

async fn serve_reverse_ws_session(socket: WebSocket, inner: Arc<ServiceInner>, bot: Option<i64>) {
    static CONN_SEQ: AtomicU64 = AtomicU64::new(1);
    let source_id = format!("reverse_ws:{}", CONN_SEQ.fetch_add(1, Ordering::Relaxed));
    let (mut ws_tx, mut ws_rx) = socket.split();
    let (out_tx, mut out_rx) = mpsc::channel::<String>(64);
    let (sender, pending) =
        transport::WsSessionSender::new(source_id.clone(), out_tx, Duration::from_secs(15));
    sender.observe_identity(bot.unwrap_or_default());
    inner.senders.register(sender.clone());
    *inner
        .private_probe_last
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = None;

    let shutdown = inner.shutdown.clone();
    loop {
        tokio::select! {
            _ = shutdown.cancelled() => {
                let _ = ws_tx.send(AxumWsMsg::Close(None)).await;
                break;
            }
            Some(outbound) = out_rx.recv() => {
                if ws_tx.send(AxumWsMsg::Text(outbound)).await.is_err() {
                    break;
                }
            }
            incoming = ws_rx.next() => {
                match incoming {
                    Some(Ok(AxumWsMsg::Text(text))) => {
                        if let Ok(val) = serde_json::from_str::<Value>(&text) {
                            if is_api_response(&val) {
                                transport::WsSessionSender::resolve_response(&pending, &val);
                            } else if val.is_object() {
                                let id = val["self_id"].as_i64().or_else(|| val["self_id"].as_str()?.parse().ok());
                                if !sender.observe_identity(id.unwrap_or_default()) { break; }
                                inner.handle_inbound_event(val, &source_id).await;
                            }
                        }
                    }
                    Some(Ok(AxumWsMsg::Ping(p))) => {
                        let _ = ws_tx.send(AxumWsMsg::Pong(p)).await;
                    }
                    Some(Ok(AxumWsMsg::Close(_))) | None | Some(Err(_)) => break,
                    _ => {}
                }
            }
        }
    }

    inner.senders.unregister(&source_id);
    transport::WsSessionSender::fail_all_pending(&pending);
}

async fn handle_hub_ws(
    State(st): State<EndpointState>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    if !verify_onebot_host_header(&headers, st.listen_addr, st.is_loopback)
        || !verify_onebot_origin_header(&headers, st.listen_addr, st.is_loopback)
    {
        return (
            StatusCode::FORBIDDEN,
            Json(ApiResponse::failed(104, "forbidden host or origin", None)),
        )
            .into_response();
    }
    if !verify_onebot_auth(&st.token, &headers, uri.query()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(ApiResponse::failed(104, "unauthorized", None)),
        )
            .into_response();
    }
    let inner = Arc::clone(&st.inner);
    ws.on_upgrade(move |socket| serve_hub_ws_session(socket, inner))
}

async fn serve_hub_ws_session(socket: WebSocket, inner: Arc<ServiceInner>) {
    let (mut ws_tx, mut ws_rx) = socket.split();
    let mut hub_rx = inner.hub_tx.subscribe();
    let shutdown = inner.shutdown.clone();

    loop {
        tokio::select! {
            _ = shutdown.cancelled() => {
                let _ = ws_tx.send(AxumWsMsg::Close(None)).await;
                break;
            }
            ev = hub_rx.recv() => {
                if let Ok(raw) = ev {
                    if ws_tx.send(AxumWsMsg::Text(raw)).await.is_err() {
                        break;
                    }
                }
            }
            incoming = ws_rx.next() => {
                match incoming {
                    Some(Ok(AxumWsMsg::Text(text))) => {
                        if let Ok(val) = serde_json::from_str::<Value>(&text) {
                            let action = val.get("action").and_then(Value::as_str).unwrap_or("").trim();
                            let params = val.get("params").and_then(Value::as_object).cloned().unwrap_or_default();
                            let echo = val.get("echo").and_then(Value::as_str).map(String::from);
                            let resp = if action.is_empty() {
                                ApiResponse::failed(100, "missing action", echo)
                            } else {
                                inner.handle_hub_call(action, params, echo).await
                            };
                            if let Ok(raw_resp) = serde_json::to_string(&resp) {
                                if ws_tx.send(AxumWsMsg::Text(raw_resp)).await.is_err() {
                                    break;
                                }
                            }
                        }
                    }
                    Some(Ok(AxumWsMsg::Ping(p))) => {
                        let _ = ws_tx.send(AxumWsMsg::Pong(p)).await;
                    }
                    Some(Ok(AxumWsMsg::Close(_))) | None | Some(Err(_)) => break,
                    _ => {}
                }
            }
        }
    }
}

async fn run_forward_ws_loop(inner: Arc<ServiceInner>) {
    let initial = inner.config.forward_ws.reconnect_initial_ms;
    let mut backoff_ms = initial;
    let max_backoff_ms = inner.config.forward_ws.reconnect_max_ms;
    let source_id = "forward_ws".to_string();

    loop {
        if inner.shutdown.is_cancelled() {
            break;
        }
        let Ok(mut req) = inner.config.forward_ws.url.trim().into_client_request() else {
            break;
        };
        let token = inner.config.forward_ws.access_token.trim();
        if !token.is_empty() {
            if let Ok(hv) = format!("Bearer {token}").parse() {
                req.headers_mut().insert("Authorization", hv);
            }
        }

        if let Ok((ws, _)) = tokio_tungstenite::connect_async(req).await {
            backoff_ms = initial;
            let (mut ws_tx, mut ws_rx) = ws.split();
            let (out_tx, mut out_rx) = mpsc::channel::<String>(64);
            let (sender, pending) =
                transport::WsSessionSender::new(source_id.clone(), out_tx, Duration::from_secs(15));
            inner.senders.register(sender);

            loop {
                tokio::select! {
                    _ = inner.shutdown.cancelled() => {
                        let _ = ws_tx.send(TungMsg::Close(None)).await;
                        break;
                    }
                    Some(outbound) = out_rx.recv() => {
                        if ws_tx.send(TungMsg::Text(outbound)).await.is_err() {
                            break;
                        }
                    }
                    incoming = ws_rx.next() => {
                        match incoming {
                            Some(Ok(TungMsg::Text(text))) => {
                                if let Ok(val) = serde_json::from_str::<Value>(&text) {
                                    if is_api_response(&val) {
                                        transport::WsSessionSender::resolve_response(&pending, &val);
                                    } else if val.is_object() {
                                        inner.handle_inbound_event(val, &source_id).await;
                                    }
                                }
                            }
                            Some(Ok(TungMsg::Close(_))) | None | Some(Err(_)) => break,
                            _ => {}
                        }
                    }
                }
            }

            inner.senders.unregister(&source_id);
            transport::WsSessionSender::fail_all_pending(&pending);
        }

        if !inner.config.forward_ws.reconnect || inner.shutdown.is_cancelled() {
            break;
        }
        tokio::select! {
            _ = inner.shutdown.cancelled() => break,
            _ = tokio::time::sleep(Duration::from_millis(backoff_ms)) => {
                backoff_ms = (backoff_ms * 2).min(max_backoff_ms);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cq_unescape_order_and_privacy_summary_contracts() {
        // &amp;#91; MUST decode to "&#91;", NOT "["!
        assert_eq!(cq_unescape("&amp;#91;"), "&#91;");
        assert_eq!(cq_unescape("a&#91;b&#93;c&#44;d&amp;e"), "a[b]c,d&e");

        let segs = normalize_message(
            Some(&json!(
                "[CQ:at,qq=10001] 你好 [CQ:image,url=https://evil.invalid/ssrf.png]"
            )),
            None,
        );
        let (text, mentions, _) = segments_to_plain_text_and_mentions(&segs);
        assert_eq!(mentions, vec![10001]);
        assert_eq!(text, "你好 [图片]");
        assert!(!text.contains("evil.invalid"));

        // Array form must NOT unescape entities
        let arr_segs = normalize_message(
            Some(&json!([{"type": "text", "data": {"text": "keep &#91;literal&#93;"}}])),
            None,
        );
        let (arr_text, _, _) = segments_to_plain_text_and_mentions(&arr_segs);
        assert_eq!(arr_text, "keep &#91;literal&#93;");

        // Privacy summary must NEVER leak message content
        let ev = json!({
            "post_type": "message",
            "message_type": "private",
            "user_id": 42,
            "message_id": 7,
            "raw_message": "绝密私人消息内容"
        });
        let summary = summarize_event(&ev);
        assert_eq!(summary, "message private:42 len=8 id=7");
        assert!(!summary.contains("绝密"));
    }

    #[test]
    fn wildcard_reverse_auth_checks_the_destination_not_a_client_supplied_host() {
        let any = "0.0.0.0:6199".parse().unwrap();
        let target = "192.0.2.20:6199".parse().unwrap();
        let mut headers = HeaderMap::new();
        headers.insert("host", "192.0.2.20:6199".parse().unwrap());
        assert!(reverse_headers_ok(&headers, any, Some(target)));
        assert!(!reverse_headers_ok(&headers, any, None));
        assert!(!reverse_headers_ok(&headers, any, Some(any)));
        headers.insert("origin", "http://wrong.example:6199".parse().unwrap());
        assert!(!reverse_headers_ok(&headers, any, Some(target)));
        headers.insert("origin", "http://192.0.2.20:6199".parse().unwrap());
        assert!(reverse_headers_ok(&headers, any, Some(target)));
        for name in ["other.example:6199", "192.0.2.21:6199", "192.0.2.20:6198"] {
            headers.insert("host", name.parse().unwrap());
            assert!(!reverse_headers_ok(&headers, any, Some(target)));
        }
        headers.remove("origin");
        headers.insert("host", "127.0.0.1:6199".parse().unwrap());
        assert!(reverse_headers_ok(
            &headers,
            any,
            Some("127.0.0.1:6199".parse().unwrap())
        ));
    }

    #[test]
    fn config_validation_catches_non_loopback_and_route_collisions() {
        let mut cfg = OneBotConfig {
            enabled: true,
            ..OneBotConfig::default()
        };
        assert!(validate_onebot_config(&cfg).is_empty());

        cfg.reverse_ws.enabled = true;
        cfg.reverse_ws.host = "0.0.0.0".to_string();
        assert!(validate_onebot_config(&cfg)
            .iter()
            .any(|m| m.contains("allow_insecure_remote")));

        cfg.reverse_ws.host = "127.0.0.1".to_string();
        cfg.http_post.enabled = true;
        cfg.http_post.path = cfg.reverse_ws.path.clone();
        assert!(validate_onebot_config(&cfg)
            .iter()
            .any(|m| m.contains("路由冲突")));

        cfg.http_post.enabled = false;
        cfg.hub.enabled = true;
        cfg.hub.push_urls = vec!["file:///etc/passwd".to_string()];
        assert!(validate_onebot_config(&cfg)
            .iter()
            .any(|m| m.contains("push_urls")));
    }

    #[tokio::test]
    async fn master_switch_without_channels_is_idle() {
        let mut cfg = OneBotConfig {
            enabled: true,
            ..OneBotConfig::default()
        };
        cfg.allow.private = false;
        cfg.allow.groups = false;
        cfg.forward_ws.url = "not a valid ws endpoint".to_string();
        assert!(!cfg.has_transport());
        assert!(validate_onebot_config(&cfg).is_empty());
        let service = OneBotService::start(cfg.clone()).await.unwrap();
        assert_eq!(service.doctor_status(), OneBotDoctorStatus::Idle);
        assert!(service.listening_addrs().is_empty());
        service.shutdown();
        cfg.forward_ws.enabled = true;
        assert!(validate_onebot_config(&cfg)
            .iter()
            .any(|s| s.contains("onebot.forward_ws.url")));
    }

    #[tokio::test]
    async fn onebot_reverse_ws_hub_allowlist_and_pet_reply_loop_e2e() {
        let mut cfg = OneBotConfig {
            enabled: true,
            reply_mode: "both".to_string(),
            self_ids: vec![99999],
            ..OneBotConfig::default()
        };
        cfg.reverse_ws.enabled = true;
        cfg.reverse_ws.port = 0; // ephemeral
        cfg.reverse_ws.access_token = "rev-secret".to_string();
        cfg.hub.enabled = true;
        cfg.hub.port = 0; // shares same (127.0.0.1, 0) group!
        cfg.hub.access_token = "hub-secret".to_string();
        cfg.http_post.enabled = true;
        cfg.http_post.port = 0;
        cfg.http_post.access_token = "post-secret".to_string();

        let service = OneBotService::start(cfg).await.expect("start onebot");
        let addr = service.listening_addrs()[0].clone();

        // 1. Unauthorized HTTP POST rejected with 401
        let http = reqwest::Client::new();
        let unauth = http
            .post(format!("http://{addr}/onebot/v11/http"))
            .json(&json!({"post_type": "meta_event"}))
            .send()
            .await
            .unwrap();
        assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

        // Non-object JSON body rejected with 400
        let non_obj = http
            .post(format!("http://{addr}/onebot/v11/http"))
            .header("Authorization", "Bearer post-secret")
            .json(&json!([1, 2, 3]))
            .send()
            .await
            .unwrap();
        assert_eq!(non_obj.status(), StatusCode::BAD_REQUEST);

        // 2. Connect Hub WS consumer & Reverse WS upstream
        let mut hub_req = format!("ws://{addr}/onebot/v11/hub")
            .into_client_request()
            .unwrap();
        hub_req
            .headers_mut()
            .insert("Authorization", "Bearer hub-secret".parse().unwrap());
        let (hub_ws, _) = tokio_tungstenite::connect_async(hub_req).await.unwrap();
        let (mut hub_tx, mut hub_rx) = hub_ws.split();

        let mut rev_req = format!("ws://{addr}/onebot/v11/ws?access_token=rev-secret")
            .into_client_request()
            .unwrap();
        let _ = &mut rev_req;
        let (rev_ws, _) = tokio_tungstenite::connect_async(rev_req).await.unwrap();
        let (mut rev_tx, mut rev_rx) = rev_ws.split();

        // Wait briefly for reverse WS registration
        tokio::time::sleep(Duration::from_millis(40)).await;

        // 3. Upstream sends a group message WITHOUT @bot -> Hub MUST receive it, Pet MUST filter it out!
        rev_tx
            .send(TungMsg::Text(
                json!({
                    "post_type": "message",
                    "message_type": "group",
                    "self_id": 99999,
                    "group_id": 555,
                    "user_id": 123,
                    "message_id": 1,
                    "message": "普通群聊消息",
                    "sender": { "nickname": "Alice" }
                })
                .to_string(),
            ))
            .await
            .unwrap();

        let hub_ev1 = tokio::time::timeout(Duration::from_secs(2), hub_rx.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(hub_ev1.into_text().unwrap().contains("普通群聊消息"));
        assert!(service.take_ready_turn().is_none());

        // 4. Upstream sends group message WITH @bot -> BOTH Hub and Pet turn queue receive it!
        rev_tx
            .send(TungMsg::Text(
                json!({
                    "post_type": "message",
                    "message_type": "group",
                    "self_id": 99999,
                    "group_id": 555,
                    "user_id": 123,
                    "message_id": 2,
                    "message": "[CQ:at,qq=99999] 梅尔你好",
                    "sender": { "card": "主人" }
                })
                .to_string(),
            ))
            .await
            .unwrap();

        let _ = tokio::time::timeout(Duration::from_secs(2), hub_rx.next())
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(30)).await;
        let turn = service.take_ready_turn().expect("pet turn queued");
        assert!(turn.prompt.contains("梅尔你好"));

        // 5. Pet completes turn -> sends send_group_msg back over reverse WS as structured text segment (NET-01)
        let srv_for_reply = Arc::clone(&service);
        let tid = turn.turn_id.clone();
        let reply_payload = "你好呀，主人！[CQ:image,file=file:///etc/passwd][CQ:at,qq=all]";
        let reply_task =
            tokio::spawn(async move { srv_for_reply.complete_turn(&tid, reply_payload).await });

        let api_call_raw = tokio::time::timeout(Duration::from_secs(2), rev_rx.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap()
            .into_text()
            .unwrap();
        let api_call: Value = serde_json::from_str(&api_call_raw).unwrap();
        assert_eq!(api_call["action"], "send_group_msg");
        assert_eq!(api_call["params"]["group_id"], 555);
        assert_eq!(
            api_call["params"]["message"],
            json!([{ "type": "text", "data": { "text": reply_payload } }])
        );
        let echo = api_call["echo"].as_str().unwrap().to_string();
        rev_tx
            .send(TungMsg::Text(
                json!({"status": "ok", "retcode": 0, "data": {"message_id": 99}, "echo": echo})
                    .to_string(),
            ))
            .await
            .unwrap();
        assert!(reply_task.await.unwrap());

        // 6. Hub admin action (set_group_ban) MUST be rejected with retcode = 103!
        hub_tx
            .send(TungMsg::Text(
                json!({
                    "action": "set_group_ban",
                    "params": {"group_id": 555, "user_id": 123, "duration": 60},
                    "echo": "ban-1"
                })
                .to_string(),
            ))
            .await
            .unwrap();
        let ban_resp_raw = tokio::time::timeout(Duration::from_secs(2), hub_rx.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap()
            .into_text()
            .unwrap();
        let ban_resp: Value = serde_json::from_str(&ban_resp_raw).unwrap();
        assert_eq!(ban_resp["retcode"], 103);
        assert_eq!(ban_resp["echo"], "ban-1");

        service.shutdown();
    }

    #[tokio::test]
    async fn onebot_blocks_cswsh_csrf_empty_remote_token_and_unresolved_env_placeholder() {
        // 1. allow_insecure_remote = true with empty token MUST fail validation (NET-02)
        let mut remote_cfg = OneBotConfig {
            enabled: true,
            ..OneBotConfig::default()
        };
        remote_cfg.hub.enabled = true;
        remote_cfg.hub.host = "0.0.0.0".to_string();
        remote_cfg.hub.allow_insecure_remote = true;
        remote_cfg.hub.access_token = String::new();
        assert!(validate_onebot_config(&remote_cfg)
            .iter()
            .any(|m| m.contains("非空 access_token")));

        // 2. Unresolved $ENV_VAR placeholder MUST fail-closed (NET-03)
        let mut env_cfg = OneBotConfig {
            enabled: true,
            ..OneBotConfig::default()
        };
        env_cfg.http_post.enabled = true;
        env_cfg.http_api.enabled = true;
        env_cfg.http_api.api_base = "http://127.0.0.1:5700".to_string();
        env_cfg.http_post.access_token = "$MEAPET_UNSET_ONEBOT_TOKEN_9999".to_string();
        assert!(validate_onebot_config(&env_cfg)
            .iter()
            .any(|m| m.contains("未设置")));
        assert!(OneBotService::start(env_cfg).await.is_err());

        // 3. Resolved $ENV_VAR works; cross-origin WS (CSWSH) and text/plain POST (CSRF) are blocked
        std::env::set_var("MEAPET_TEST_ONEBOT_TOK", "resolved-secret-42");
        let mut cfg = OneBotConfig {
            enabled: true,
            ..OneBotConfig::default()
        };
        cfg.hub.enabled = true;
        cfg.hub.port = 0;
        cfg.hub.access_token = "$MEAPET_TEST_ONEBOT_TOK".to_string();
        let service = OneBotService::start(cfg)
            .await
            .expect("start with env token");
        let addr = service.listening_addrs()[0].clone();
        let http = reqwest::Client::new();

        // Literal placeholder "$MEAPET_TEST_ONEBOT_TOK" must be rejected with 401
        let lit_resp = http
            .post(format!("http://{addr}/onebot/v11/hub/http"))
            .header("Authorization", "Bearer $MEAPET_TEST_ONEBOT_TOK")
            .json(&json!({"action": "get_status"}))
            .send()
            .await
            .unwrap();
        assert_eq!(lit_resp.status(), StatusCode::UNAUTHORIZED);

        // text/plain CSRF POST must be rejected with 415
        let csrf_resp = http
            .post(format!("http://{addr}/onebot/v11/hub/http"))
            .header("Authorization", "Bearer resolved-secret-42")
            .header("Content-Type", "text/plain")
            .body(r#"{"action":"get_status"}"#)
            .send()
            .await
            .unwrap();
        assert_eq!(csrf_resp.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);

        // Cross-origin POST must be rejected with 403
        let bad_origin_http = http
            .post(format!("http://{addr}/onebot/v11/hub/http"))
            .header("Origin", "https://evil.example")
            .header("Authorization", "Bearer resolved-secret-42")
            .json(&json!({"action": "get_status"}))
            .send()
            .await
            .unwrap();
        assert_eq!(bad_origin_http.status(), StatusCode::FORBIDDEN);

        // Cross-origin WS (CSWSH) must be rejected before upgrade
        let mut cswsh_req = format!("ws://{addr}/onebot/v11/hub")
            .into_client_request()
            .unwrap();
        cswsh_req
            .headers_mut()
            .insert("Origin", "https://evil.example".parse().unwrap());
        cswsh_req.headers_mut().insert(
            "Authorization",
            "Bearer resolved-secret-42".parse().unwrap(),
        );
        assert!(tokio_tungstenite::connect_async(cswsh_req).await.is_err());

        // Legitimate JSON request with resolved env token succeeds
        let ok_resp = http
            .post(format!("http://{addr}/onebot/v11/hub/http"))
            .header("Authorization", "Bearer resolved-secret-42")
            .json(&json!({"action": "get_status"}))
            .send()
            .await
            .unwrap();
        assert_eq!(ok_resp.status(), StatusCode::OK);

        service.shutdown();
    }
}
