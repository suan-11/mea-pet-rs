//! Native OpenClaw Gateway WebSocket v4 adapter & Ed25519 device identity
//! (`docs/backend-and-control.md` §3.3).
//!
//! Strictly UI-free: zero window, graphics, or WebView dependencies.
//!
//! Wire contract:
//! - Persistent Ed25519 keypair (`device_id = sha256(raw_pubkey).hex()`, JSON v1, `0o600` on Unix).
//! - Challenge-response v4 handshake: receive `connect.challenge` (`nonce`), sign `v3` payload,
//!   send `connect` (`minProtocol: 4`, `maxProtocol: 4`, `client.id: "gateway-client"`,
//!   `mode: "backend"`, `role: "operator"`, `scopes: ["operator.read", "operator.write"]`),
//!   verify `hello-ok` + enforce `policy.maxPayload` locally.
//! - `chat.send` with `idempotencyKey = turn_id` + optional inline image attachments.
//! - Streams `chat` (`delta`/`final`/`error`/`aborted`) & `session.tool`/`session.operation`.
//! - `chat.abort` with `sessionKey` and known `runId`.
//! - Disconnect recovery: re-handshake + idempotent `chat.send` + `chat.history` reconciliation.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use aws_lc_rs::rand::{SecureRandom, SystemRandom};
use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use futures_util::{SinkExt, StreamExt};
use meapet_protocol::ErrorCategory;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use tokio::sync::{mpsc, oneshot, watch};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{connect_async, connect_async_tls_with_config};
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::{
    build_ws_tls_connector, is_loopback_host, AgentChatSubmit, AgentConnectionState,
    AgentTurnEvent, SafeToolStatus,
};

const PROTOCOL_VERSION: u64 = 4;
const PRECONNECT_MAX_BYTES: usize = 64 * 1024;
const DEFAULT_MAX_PAYLOAD_BYTES: usize = 25 * 1024 * 1024;
const MAX_WS_MESSAGE_BYTES: usize = 100 * 1024 * 1024;
const CLIENT_ID: &str = "gateway-client";
const CLIENT_MODE: &str = "backend";
const SCOPES: &[&str] = &["operator.read", "operator.write"];
const IDENTITY_VERSION: u64 = 1;
const MAX_IDENTITY_BYTES: u64 = 4096;

/// Persistent Ed25519 device identity for OpenClaw Gateway v4 challenge signing.
#[derive(Clone)]
pub struct OpenClawDeviceIdentity {
    seed: [u8; 32],
    public_key_bytes: [u8; 32],
}

impl std::fmt::Debug for OpenClawDeviceIdentity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpenClawDeviceIdentity")
            .field("device_id", &self.device_id())
            .finish()
    }
}

impl OpenClawDeviceIdentity {
    pub fn from_seed(seed: [u8; 32]) -> Result<Self, String> {
        let kp = Ed25519KeyPair::from_seed_unchecked(&seed)
            .map_err(|_| "OpenClaw Ed25519 private key is invalid".to_string())?;
        let pub_slice = kp.public_key().as_ref();
        let public_key_bytes: [u8; 32] = pub_slice
            .try_into()
            .map_err(|_| "unexpected Ed25519 public key length".to_string())?;
        Ok(Self {
            seed,
            public_key_bytes,
        })
    }

    pub fn generate() -> Result<Self, String> {
        let rng = SystemRandom::new();
        let mut seed = [0u8; 32];
        rng.fill(&mut seed)
            .map_err(|_| "failed to generate cryptographic random Ed25519 seed".to_string())?;
        Self::from_seed(seed)
    }

    pub fn load(path: &Path) -> Result<Self, String> {
        let meta =
            fs::metadata(path).map_err(|_| "OpenClaw identity file cannot be read".to_string())?;
        if meta.len() == 0 || meta.len() > MAX_IDENTITY_BYTES {
            return Err("OpenClaw identity file has an invalid size".to_string());
        }
        let raw = fs::read_to_string(path)
            .map_err(|_| "OpenClaw identity file cannot be read".to_string())?;
        let val: Value = serde_json::from_str(&raw)
            .map_err(|_| "OpenClaw identity file is not valid JSON".to_string())?;
        if val.get("version").and_then(Value::as_u64) != Some(IDENTITY_VERSION) {
            return Err("OpenClaw identity file version is unsupported".to_string());
        }
        let priv_b64 = val
            .get("privateKey")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let decoded = URL_SAFE_NO_PAD
            .decode(priv_b64)
            .map_err(|_| "OpenClaw identity key is not valid base64url".to_string())?;
        let seed: [u8; 32] = decoded
            .try_into()
            .map_err(|_| "OpenClaw Ed25519 private key must be 32 bytes".to_string())?;
        let identity = Self::from_seed(seed)?;
        if let Some(recorded) = val
            .get("deviceId")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
        {
            if recorded != identity.device_id() {
                return Err("OpenClaw identity device id does not match its key".to_string());
            }
        }
        Ok(identity)
    }

    pub fn load_or_create(path: &Path) -> Result<Self, String> {
        if path.exists() {
            return Self::load(path);
        }
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("failed to create identity dir: {e}"))?;
            }
        }
        let identity = Self::generate()?;
        let payload = serde_json::to_string(&json!({
            "version": IDENTITY_VERSION,
            "deviceId": identity.device_id(),
            "privateKey": URL_SAFE_NO_PAD.encode(identity.seed),
        }))
        .map_err(|e| format!("serialize identity failed: {e}"))?;

        #[cfg(unix)]
        {
            use std::io::Write;
            use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
            let mut file = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(path)
                .map_err(|e| format!("failed to create OpenClaw identity file: {e}"))?;
            file.write_all(payload.as_bytes())
                .and_then(|_| file.sync_all())
                .map_err(|e| format!("failed to write OpenClaw identity file: {e}"))?;
            let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
        }
        #[cfg(not(unix))]
        {
            fs::write(path, payload.as_bytes())
                .map_err(|e| format!("failed to write OpenClaw identity file: {e}"))?;
        }
        Ok(identity)
    }

    /// Lowercase hex SHA-256 digest of the raw 32-byte Ed25519 public key.
    pub fn device_id(&self) -> String {
        let digest = Sha256::digest(self.public_key_bytes);
        let mut out = String::with_capacity(64);
        for b in digest {
            out.push_str(&format!("{b:02x}"));
        }
        out
    }

    /// Base64url (no padding) encoding of the raw 32-byte Ed25519 public key.
    pub fn public_key_b64url(&self) -> String {
        URL_SAFE_NO_PAD.encode(self.public_key_bytes)
    }

    pub fn raw_public_key(&self) -> &[u8; 32] {
        &self.public_key_bytes
    }

    /// Signs UTF-8 `payload` and returns the base64url (no padding) 64-byte signature.
    pub fn sign_b64url(&self, payload: &str) -> Result<String, String> {
        let kp = Ed25519KeyPair::from_seed_unchecked(&self.seed)
            .map_err(|_| "invalid Ed25519 seed".to_string())?;
        let sig = kp.sign(payload.as_bytes());
        Ok(URL_SAFE_NO_PAD.encode(sig.as_ref()))
    }
}

/// Constructs the exact OpenClaw Gateway v3 device authentication signature payload.
#[allow(clippy::too_many_arguments)]
pub fn build_device_auth_payload_v3(
    device_id: &str,
    client_id: &str,
    client_mode: &str,
    role: &str,
    scopes: &[&str],
    signed_at_ms: u64,
    token: &str,
    nonce: &str,
    platform: &str,
    device_family: &str,
) -> String {
    [
        "v3".to_string(),
        device_id.to_string(),
        client_id.to_string(),
        client_mode.to_string(),
        role.to_string(),
        scopes.join(","),
        signed_at_ms.to_string(),
        token.to_string(),
        nonce.to_string(),
        platform.trim().to_ascii_lowercase(),
        device_family.trim().to_ascii_lowercase(),
    ]
    .join("|")
}

/// Validated OpenClaw Gateway v4 configuration.
#[derive(Clone)]
pub struct OpenClawConfig {
    pub base_url: String,
    pub auth_token: String,
    pub session_key: String,
    pub session_id: String,
    pub identity_path: String,
    pub client_version: String,
    pub timeout_seconds: u64,
    pub allow_insecure_ws: bool,
    pub verify_tls: bool,
    pub ca_file: String,
}

impl std::fmt::Debug for OpenClawConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpenClawConfig")
            .field("base_url", &self.base_url)
            .field(
                "auth_token",
                &if self.auth_token.is_empty() {
                    ""
                } else {
                    "***"
                },
            )
            .field(
                "session_key",
                &if self.session_key.is_empty() {
                    ""
                } else {
                    "***"
                },
            )
            .field("session_id", &self.session_id)
            .field("identity_path", &self.identity_path)
            .field("client_version", &self.client_version)
            .field("timeout_seconds", &self.timeout_seconds)
            .field("allow_insecure_ws", &self.allow_insecure_ws)
            .field("verify_tls", &self.verify_tls)
            .field("ca_file", &self.ca_file)
            .finish()
    }
}

impl OpenClawConfig {
    pub fn validate(&self) -> Result<(), String> {
        let parsed = Url::parse(self.base_url.trim())
            .map_err(|_| "OpenClaw base_url 不是合法的 WebSocket URL。".to_string())?;
        let scheme = parsed.scheme();
        if scheme != "ws" && scheme != "wss" {
            return Err("OpenClaw 地址必须使用 ws:// 或 wss:// 协议。".to_string());
        }
        let host = parsed
            .host_str()
            .ok_or_else(|| "OpenClaw base_url 缺少主机名。".to_string())?;
        if scheme == "ws" && !is_loopback_host(host) && !self.allow_insecure_ws {
            return Err(
                "非本机回环 OpenClaw 地址默认必须使用 wss://；如在可信内网使用明文 ws:// 请显式开启 allow_insecure_ws。"
                    .to_string(),
            );
        }
        if self.auth_token.trim().is_empty() {
            return Err("OpenClaw 配置不完整，请填写访问令牌。".to_string());
        }
        if self.session_key.trim().is_empty() {
            return Err("OpenClaw session_key 不能为空。".to_string());
        }
        Ok(())
    }

    fn load_identity(&self) -> Result<OpenClawDeviceIdentity, String> {
        let trimmed = self.identity_path.trim();
        if trimmed.is_empty() {
            // Never write persistent private keys into a predictable world-writable temp dir.
            OpenClawDeviceIdentity::generate()
        } else {
            OpenClawDeviceIdentity::load_or_create(&PathBuf::from(trimmed))
        }
    }
}

enum OpenClawCmd {
    SubmitChat {
        req: AgentChatSubmit,
        events_tx: mpsc::Sender<AgentTurnEvent>,
        ack_tx: oneshot::Sender<Result<(), String>>,
    },
    CancelChat {
        turn_id: String,
    },
}

/// Persistent OpenClaw Gateway WebSocket v4 client.
pub struct OpenClawClient {
    cmd_tx: mpsc::Sender<OpenClawCmd>,
    state_rx: watch::Receiver<AgentConnectionState>,
    fatal_reason: Arc<Mutex<Option<String>>>,
    shutdown: CancellationToken,
}

impl OpenClawClient {
    pub fn start(config: OpenClawConfig) -> Result<Self, String> {
        config.validate()?;
        let identity = config.load_identity()?;
        let (cmd_tx, cmd_rx) = mpsc::channel(32);
        let (state_tx, state_rx) = watch::channel(AgentConnectionState::Disconnected);
        let fatal_reason = Arc::new(Mutex::new(None));
        let shutdown = CancellationToken::new();

        let task_fatal = Arc::clone(&fatal_reason);
        let task_shutdown = shutdown.clone();
        tokio::spawn(async move {
            run_openclaw_actor(
                config,
                identity,
                cmd_rx,
                state_tx,
                task_fatal,
                task_shutdown,
            )
            .await;
        });

        Ok(Self {
            cmd_tx,
            state_rx,
            fatal_reason,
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

    pub async fn wait_online(&self, timeout: Duration) -> Result<(), String> {
        let mut rx = self.state_rx.clone();
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            match *rx.borrow() {
                AgentConnectionState::Online => return Ok(()),
                AgentConnectionState::Fatal => {
                    return Err(self
                        .fatal_reason()
                        .unwrap_or_else(|| "OpenClaw Gateway 握手或认证失败。".to_string()));
                }
                _ => {}
            }
            let now = tokio::time::Instant::now();
            if now >= deadline {
                return Err("等待 OpenClaw Gateway 建连超时。".to_string());
            }
            if tokio::time::timeout(deadline - now, rx.changed())
                .await
                .is_err()
            {
                return Err("等待 OpenClaw Gateway 建连超时。".to_string());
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
            .send(OpenClawCmd::SubmitChat {
                req,
                events_tx,
                ack_tx,
            })
            .await
            .map_err(|_| "OpenClaw 客户端已停止。".to_string())?;
        ack_rx
            .await
            .map_err(|_| "OpenClaw 客户端已停止。".to_string())??;
        Ok(events_rx)
    }

    pub async fn cancel_chat(&self, turn_id: impl Into<String>) {
        let _ = self
            .cmd_tx
            .send(OpenClawCmd::CancelChat {
                turn_id: turn_id.into(),
            })
            .await;
    }

    pub fn shutdown(&self) {
        self.shutdown.cancel();
    }
}

impl Drop for OpenClawClient {
    fn drop(&mut self) {
        self.shutdown.cancel();
    }
}

fn unix_ms_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis().min(u64::MAX as u128) as u64)
        .unwrap_or(0)
}

fn next_req_id(prefix: &str) -> String {
    static SEQ: AtomicU64 = AtomicU64::new(1);
    format!("{prefix}:{}", SEQ.fetch_add(1, Ordering::Relaxed))
}

fn map_gateway_error(error: Option<&Value>) -> (ErrorCategory, String, String, bool, bool) {
    let code = error
        .and_then(|e| e.get("code"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_uppercase();
    let retryable = error
        .and_then(|e| e.get("retryable"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if code.contains("PAIR") || matches!(code.as_str(), "DEVICE_REQUIRED" | "DEVICE_NOT_PAIRED") {
        return (
            ErrorCategory::Permission,
            code,
            "OpenClaw 需要先批准此设备配对。".to_string(),
            false,
            true,
        );
    }
    if matches!(
        code.as_str(),
        "UNAUTHORIZED" | "AUTHENTICATION_FAILED" | "INVALID_TOKEN"
    ) {
        return (
            ErrorCategory::Authentication,
            code,
            "OpenClaw 认证失败，请检查访问令牌。".to_string(),
            false,
            true,
        );
    }
    if matches!(
        code.as_str(),
        "FORBIDDEN" | "PERMISSION_DENIED" | "INSUFFICIENT_SCOPE"
    ) {
        return (
            ErrorCategory::Permission,
            code,
            "OpenClaw 拒绝了当前请求。".to_string(),
            false,
            true,
        );
    }
    if matches!(
        code.as_str(),
        "RATE_LIMITED" | "RATE_LIMIT" | "TOO_MANY_REQUESTS"
    ) {
        return (
            ErrorCategory::RateLimit,
            code,
            "OpenClaw 请求过于频繁，请稍后再试。".to_string(),
            true,
            false,
        );
    }
    if matches!(
        code.as_str(),
        "UNAVAILABLE" | "SERVICE_UNAVAILABLE" | "STARTING"
    ) {
        return (
            ErrorCategory::BackendUnavailable,
            code,
            "OpenClaw Gateway 暂时不可用。".to_string(),
            true,
            false,
        );
    }
    (
        ErrorCategory::Protocol,
        if code.is_empty() {
            "OPENCLAW_ERROR".to_string()
        } else {
            code
        },
        "OpenClaw Gateway 返回了无法处理的响应。".to_string(),
        retryable,
        false,
    )
}

fn map_chat_error(payload: &Map<String, Value>) -> (ErrorCategory, String, bool) {
    let kind = payload
        .get("errorKind")
        .and_then(Value::as_str)
        .unwrap_or("unknown")
        .trim()
        .to_ascii_lowercase();
    match kind.as_str() {
        "rate_limit" => (
            ErrorCategory::RateLimit,
            "OpenClaw 请求过于频繁，请稍后再试。".to_string(),
            true,
        ),
        "timeout" => (
            ErrorCategory::Timeout,
            "OpenClaw 响应超时，请稍后再试。".to_string(),
            true,
        ),
        "context_length" => (
            ErrorCategory::Protocol,
            "OpenClaw 当前会话内容过长。".to_string(),
            false,
        ),
        "refusal" => (
            ErrorCategory::Permission,
            "OpenClaw 拒绝了当前请求。".to_string(),
            false,
        ),
        _ => (
            ErrorCategory::BackendUnavailable,
            "OpenClaw 未能完成本轮回复。".to_string(),
            true,
        ),
    }
}

fn extract_message_text(message: Option<&Value>) -> String {
    match message {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Object(obj)) => match obj.get("content") {
            Some(Value::String(s)) => s.clone(),
            Some(Value::Array(parts)) => parts
                .iter()
                .filter_map(|p| p.as_object())
                .filter_map(|p| p.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join(""),
            _ => String::new(),
        },
        _ => String::new(),
    }
}

fn last_assistant_from_history(messages: Option<&Value>) -> String {
    let Some(arr) = messages.and_then(Value::as_array) else {
        return String::new();
    };
    for msg in arr.iter().rev() {
        let Some(obj) = msg.as_object() else {
            continue;
        };
        if obj
            .get("role")
            .and_then(Value::as_str)
            .unwrap_or("")
            .eq_ignore_ascii_case("assistant")
        {
            let text = extract_message_text(Some(msg));
            if !text.trim().is_empty() {
                return text;
            }
        }
    }
    String::new()
}

type WsStream =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

struct OpenClawConn {
    ws_tx: futures_util::stream::SplitSink<WsStream, Message>,
    ws_rx: futures_util::stream::SplitStream<WsStream>,
    max_payload_bytes: usize,
    supports_chat_abort: bool,
    supports_chat_history: bool,
}

impl OpenClawConn {
    async fn connect(
        cfg: &OpenClawConfig,
        identity: &OpenClawDeviceIdentity,
    ) -> Result<Self, (bool, String)> {
        let tls = build_ws_tls_connector(&cfg.base_url, cfg.verify_tls, &cfg.ca_file)
            .map_err(|e| (true, e))?;
        let connect_res = match tls {
            Some(conn) => {
                connect_async_tls_with_config(cfg.base_url.trim(), None, false, Some(conn)).await
            }
            None => connect_async(cfg.base_url.trim()).await,
        };
        let (ws, _) =
            connect_res.map_err(|_| (false, "无法连接 OpenClaw Gateway。".to_string()))?;
        let (mut ws_tx, mut ws_rx) = ws.split();

        let timeout = Duration::from_secs(cfg.timeout_seconds.clamp(3, 15));
        let deadline = tokio::time::Instant::now() + timeout;

        // 1. Expect connect.challenge
        let challenge = recv_json_bounded(&mut ws_rx, deadline, PRECONNECT_MAX_BYTES)
            .await
            .map_err(|e| (false, e))?;
        if challenge.get("type").and_then(Value::as_str) != Some("event")
            || challenge.get("event").and_then(Value::as_str) != Some("connect.challenge")
        {
            return Err((true, "OpenClaw 未发送连接挑战。".to_string()));
        }
        let nonce = challenge
            .get("payload")
            .and_then(|p| p.get("nonce"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty() && s.len() <= 512 && !s.contains(['\r', '\n', '\0']))
            .ok_or_else(|| (true, "OpenClaw 连接挑战无效。".to_string()))?;

        // 2. Build & sign connect request
        let signed_at = unix_ms_now();
        let platform = std::env::consts::OS.to_ascii_lowercase();
        let device_family = "desktop";
        let sig_payload = build_device_auth_payload_v3(
            &identity.device_id(),
            CLIENT_ID,
            CLIENT_MODE,
            "operator",
            SCOPES,
            signed_at,
            cfg.auth_token.trim(),
            nonce,
            &platform,
            device_family,
        );
        let signature = identity.sign_b64url(&sig_payload).map_err(|e| (true, e))?;

        let connect_frame = json!({
            "type": "req",
            "id": "connect",
            "method": "connect",
            "params": {
                "minProtocol": PROTOCOL_VERSION,
                "maxProtocol": PROTOCOL_VERSION,
                "client": {
                    "id": CLIENT_ID,
                    "displayName": "MeaPet",
                    "version": cfg.client_version,
                    "platform": platform,
                    "deviceFamily": device_family,
                    "mode": CLIENT_MODE,
                },
                "caps": ["tool-events"],
                "commands": [],
                "permissions": {},
                "role": "operator",
                "scopes": SCOPES,
                "auth": { "token": cfg.auth_token.trim() },
                "locale": "zh-CN",
                "userAgent": format!("MeaPet/{}", cfg.client_version),
                "device": {
                    "id": identity.device_id(),
                    "publicKey": identity.public_key_b64url(),
                    "signature": signature,
                    "signedAt": signed_at,
                    "nonce": nonce,
                },
            }
        });
        let raw_connect =
            serde_json::to_string(&connect_frame).map_err(|e| (true, e.to_string()))?;
        if raw_connect.len() > PRECONNECT_MAX_BYTES {
            return Err((true, "OpenClaw 连接凭据超过握手载荷上限。".to_string()));
        }
        ws_tx
            .send(Message::Text(raw_connect))
            .await
            .map_err(|_| (false, "发送 OpenClaw 握手帧失败。".to_string()))?;

        // 3. Expect connect response (`hello-ok`)
        for _ in 0..32 {
            let frame = recv_json_bounded(&mut ws_rx, deadline, PRECONNECT_MAX_BYTES)
                .await
                .map_err(|e| (false, e))?;
            if frame.get("type").and_then(Value::as_str) != Some("res")
                || frame.get("id").and_then(Value::as_str) != Some("connect")
            {
                continue;
            }
            if !frame.get("ok").and_then(Value::as_bool).unwrap_or(false) {
                let (_, _, msg, _, fatal) = map_gateway_error(frame.get("error"));
                return Err((fatal, msg));
            }
            let hello = frame
                .get("payload")
                .and_then(Value::as_object)
                .ok_or_else(|| (true, "OpenClaw 握手响应无效。".to_string()))?;
            if hello.get("type").and_then(Value::as_str) != Some("hello-ok") {
                return Err((true, "OpenClaw 握手响应无效。".to_string()));
            }
            if hello.get("protocol").and_then(Value::as_u64) != Some(PROTOCOL_VERSION) {
                return Err((true, "OpenClaw 协议版本不兼容。".to_string()));
            }
            let methods: Vec<String> = hello
                .get("features")
                .and_then(|f| f.get("methods"))
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(String::from)
                        .collect()
                })
                .unwrap_or_default();
            if !methods.iter().any(|m| m == "chat.send") {
                return Err((true, "OpenClaw Gateway 未提供 chat.send。".to_string()));
            }
            let max_payload = hello
                .get("policy")
                .and_then(|p| p.get("maxPayload"))
                .and_then(Value::as_u64)
                .filter(|&v| v > 0)
                .map(|v| (v as usize).min(MAX_WS_MESSAGE_BYTES))
                .unwrap_or(DEFAULT_MAX_PAYLOAD_BYTES);

            return Ok(Self {
                ws_tx,
                ws_rx,
                max_payload_bytes: max_payload,
                supports_chat_abort: methods.iter().any(|m| m == "chat.abort"),
                supports_chat_history: methods.iter().any(|m| m == "chat.history"),
            });
        }
        Err((true, "OpenClaw 未完成连接握手。".to_string()))
    }

    async fn send_frame(&mut self, frame: &Value) -> Result<(), (ErrorCategory, String, bool)> {
        let raw = serde_json::to_string(frame).map_err(|_| {
            (
                ErrorCategory::Protocol,
                "OpenClaw 帧序列化失败。".to_string(),
                false,
            )
        })?;
        if raw.len() > self.max_payload_bytes {
            return Err((
                ErrorCategory::Protocol,
                "发送内容超过 OpenClaw Gateway 的载荷上限。".to_string(),
                false,
            ));
        }
        self.ws_tx.send(Message::Text(raw)).await.map_err(|_| {
            (
                ErrorCategory::Connection,
                "OpenClaw Gateway 连接已断开。".to_string(),
                true,
            )
        })
    }

    async fn close(mut self) {
        let _ = self.ws_tx.send(Message::Close(None)).await;
    }
}

async fn recv_json_bounded(
    ws_rx: &mut futures_util::stream::SplitStream<WsStream>,
    deadline: tokio::time::Instant,
    max_bytes: usize,
) -> Result<Value, String> {
    loop {
        let now = tokio::time::Instant::now();
        if now >= deadline {
            return Err("OpenClaw 响应超时。".to_string());
        }
        match tokio::time::timeout(deadline - now, ws_rx.next()).await {
            Ok(Some(Ok(Message::Text(text)))) => {
                if text.len() > max_bytes {
                    return Err("OpenClaw 帧大小超出安全上限。".to_string());
                }
                return serde_json::from_str(&text)
                    .map_err(|_| "OpenClaw 返回了非法 JSON 帧。".to_string());
            }
            Ok(Some(Ok(Message::Ping(_) | Message::Pong(_)))) => continue,
            Ok(Some(Ok(Message::Close(_)))) | Ok(None) => {
                return Err("OpenClaw Gateway 连接已关闭。".to_string());
            }
            Ok(Some(Ok(_))) => continue,
            Ok(Some(Err(_))) => return Err("OpenClaw WebSocket 读取失败。".to_string()),
            Err(_) => return Err("OpenClaw 响应超时。".to_string()),
        }
    }
}

fn build_chat_send_frame(cfg: &OpenClawConfig, req: &AgentChatSubmit, req_id: &str) -> Value {
    let mut params = Map::new();
    params.insert("sessionKey".to_string(), json!(cfg.session_key));
    params.insert("message".to_string(), json!(req.content));
    params.insert("deliver".to_string(), json!(false));
    params.insert(
        "timeoutMs".to_string(),
        json!(cfg.timeout_seconds.saturating_mul(1000)),
    );
    params.insert("idempotencyKey".to_string(), json!(req.turn_id));
    if !cfg.session_id.trim().is_empty() {
        params.insert("sessionId".to_string(), json!(cfg.session_id.trim()));
    }
    let img_atts: Vec<Value> = req
        .attachments
        .iter()
        .filter(|a| a.get("type").and_then(Value::as_str) == Some("image"))
        .map(|a| {
            json!({
                "type": "image",
                "mimeType": a.get("media_type").and_then(Value::as_str).unwrap_or("image/png"),
                "fileName": a.get("file_name").and_then(Value::as_str).unwrap_or("capture.png"),
                "content": a.get("data").and_then(Value::as_str).unwrap_or(""),
            })
        })
        .collect();
    if !img_atts.is_empty() {
        params.insert("attachments".to_string(), Value::Array(img_atts));
    }
    json!({
        "type": "req",
        "id": req_id,
        "method": "chat.send",
        "params": params,
    })
}

async fn run_openclaw_actor(
    cfg: OpenClawConfig,
    identity: OpenClawDeviceIdentity,
    mut cmd_rx: mpsc::Receiver<OpenClawCmd>,
    state_tx: watch::Sender<AgentConnectionState>,
    fatal_reason: Arc<Mutex<Option<String>>>,
    shutdown: CancellationToken,
) {
    let mut conn: Option<OpenClawConn> = None;
    let mut backoff_ms = 250u64;

    let _ = state_tx.send(AgentConnectionState::Handshaking);
    match OpenClawConn::connect(&cfg, &identity).await {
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
                    match OpenClawConn::connect(&cfg, &identity).await {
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
                    if let OpenClawCmd::SubmitChat { ack_tx, .. } = cmd {
                        let _ = ack_tx.send(Err("OpenClaw Gateway 当前未连接。".to_string()));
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
            OpenClawCmd::CancelChat { .. } => {}
            OpenClawCmd::SubmitChat {
                req,
                events_tx,
                ack_tx,
            } => {
                let _ = ack_tx.send(Ok(()));
                let active_conn = conn.take().expect("conn is Some");
                let keep = execute_openclaw_turn(
                    &cfg,
                    &identity,
                    active_conn,
                    req,
                    &events_tx,
                    &mut cmd_rx,
                    &shutdown,
                )
                .await;
                if let Some(c) = keep {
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

async fn execute_openclaw_turn(
    cfg: &OpenClawConfig,
    identity: &OpenClawDeviceIdentity,
    mut conn: OpenClawConn,
    req: AgentChatSubmit,
    events_tx: &mpsc::Sender<AgentTurnEvent>,
    cmd_rx: &mut mpsc::Receiver<OpenClawCmd>,
    shutdown: &CancellationToken,
) -> Option<OpenClawConn> {
    let req_id = next_req_id("chat.send");
    let frame = build_chat_send_frame(cfg, &req, &req_id);
    if let Err((category, safe_message, retryable)) = conn.send_frame(&frame).await {
        let is_conn = category == ErrorCategory::Connection;
        let _ = events_tx
            .send(AgentTurnEvent::Error {
                category,
                code: "CHAT_SEND_FAILED".to_string(),
                safe_message,
                retryable,
            })
            .await;
        return if is_conn { None } else { Some(conn) };
    }

    let timeout = Duration::from_secs(cfg.timeout_seconds.max(10));
    let deadline = tokio::time::Instant::now() + timeout;
    let mut run_id = String::new();
    let mut last_seq: i64 = -1;
    let mut received_delta = false;
    let mut reconnected_attempts = 0u8;

    loop {
        let now = tokio::time::Instant::now();
        if now >= deadline {
            let _ = events_tx
                .send(AgentTurnEvent::Error {
                    category: ErrorCategory::Timeout,
                    code: "TIMEOUT".to_string(),
                    safe_message: "OpenClaw 响应超时，请稍后再试。".to_string(),
                    retryable: true,
                })
                .await;
            return Some(conn);
        }

        tokio::select! {
            _ = shutdown.cancelled() => {
                conn.close().await;
                return None;
            }
            maybe_cmd = cmd_rx.recv() => {
                match maybe_cmd {
                    Some(OpenClawCmd::CancelChat { turn_id }) if turn_id == req.turn_id => {
                        if conn.supports_chat_abort {
                            let mut params = Map::new();
                            params.insert("sessionKey".to_string(), json!(cfg.session_key));
                            if !run_id.is_empty() {
                                params.insert("runId".to_string(), json!(run_id));
                            }
                            let abort_frame = json!({
                                "type": "req",
                                "id": format!("abort:{}", req.turn_id),
                                "method": "chat.abort",
                                "params": params,
                            });
                            let _ = conn.send_frame(&abort_frame).await;
                        }
                        let _ = events_tx.send(AgentTurnEvent::Cancelled).await;
                        return Some(conn);
                    }
                    Some(OpenClawCmd::SubmitChat { ack_tx, .. }) => {
                        let _ = ack_tx.send(Err("OpenClaw 当前已有进行中的回合。".to_string()));
                    }
                    _ => {}
                }
            }
            frame_res = tokio::time::timeout(deadline - now, conn.ws_rx.next()) => {
                match frame_res {
                    Ok(Some(Ok(Message::Text(text)))) => {
                        if text.len() > MAX_WS_MESSAGE_BYTES {
                            continue;
                        }
                        let Ok(val) = serde_json::from_str::<Value>(&text) else {
                            continue;
                        };
                        match val.get("type").and_then(Value::as_str).unwrap_or("") {
                            "res" if val.get("id").and_then(Value::as_str) == Some(req_id.as_str()) => {
                                if !val.get("ok").and_then(Value::as_bool).unwrap_or(false) {
                                    let (category, code, safe_message, retryable, _) =
                                        map_gateway_error(val.get("error"));
                                    let _ = events_tx
                                        .send(AgentTurnEvent::Error {
                                            category,
                                            code,
                                            safe_message,
                                            retryable,
                                        })
                                        .await;
                                    return Some(conn);
                                }
                                if let Some(payload) = val.get("payload").and_then(Value::as_object) {
                                    if let Some(rid) = payload.get("runId").and_then(Value::as_str) {
                                        if !rid.is_empty() {
                                            run_id = rid.to_string();
                                        }
                                    }
                                    let st = payload
                                        .get("status")
                                        .and_then(Value::as_str)
                                        .unwrap_or("")
                                        .to_ascii_lowercase();
                                    if matches!(
                                        st.as_str(),
                                        "accepted" | "started" | "streaming" | "in_flight" | "in-flight" | "running"
                                    ) {
                                        let _ = events_tx
                                            .send(AgentTurnEvent::Accepted {
                                                safe_text: "OpenClaw 已接手，正在处理。".to_string(),
                                            })
                                            .await;
                                    } else if matches!(st.as_str(), "completed" | "complete" | "ok" | "done") {
                                        let msg_text = extract_message_text(payload.get("message"));
                                        if !msg_text.is_empty() {
                                            let _ = events_tx
                                                .send(AgentTurnEvent::Final {
                                                    text: if received_delta { None } else { Some(msg_text) },
                                                })
                                                .await;
                                            return Some(conn);
                                        }
                                    }
                                }
                            }
                            "event" => {
                                let ev_name = val.get("event").and_then(Value::as_str).unwrap_or("");
                                let Some(payload) = val.get("payload").and_then(Value::as_object) else {
                                    continue;
                                };
                                let ev_sk = payload.get("sessionKey").and_then(Value::as_str).unwrap_or("");
                                if !ev_sk.is_empty() && ev_sk != cfg.session_key {
                                    continue;
                                }
                                let ev_rid = payload.get("runId").and_then(Value::as_str).unwrap_or("");
                                if !ev_rid.is_empty() {
                                    if run_id.is_empty() {
                                        run_id = ev_rid.to_string();
                                    } else if ev_rid != run_id {
                                        continue;
                                    }
                                }

                                if matches!(ev_name, "session.tool" | "session.operation") {
                                    let raw_st = payload
                                        .get("state")
                                        .or_else(|| payload.get("status"))
                                        .and_then(Value::as_str)
                                        .unwrap_or("running")
                                        .to_ascii_lowercase();
                                    let (state, safe_text) = match raw_st.as_str() {
                                        "completed" | "complete" | "succeeded" | "success" | "done" => {
                                            ("succeeded", "Agent 工具执行完成")
                                        }
                                        "failed" | "error" | "cancelled" | "aborted" => {
                                            ("failed", "Agent 工具执行失败")
                                        }
                                        _ => ("started", "Agent 正在执行工具"),
                                    };
                                    let _ = events_tx
                                        .send(AgentTurnEvent::ToolStatus(SafeToolStatus {
                                            state: state.to_string(),
                                            safe_text: safe_text.to_string(),
                                            call_index: None,
                                            elapsed_ms: None,
                                            tokens: None,
                                        }))
                                        .await;
                                    continue;
                                }

                                if ev_name == "chat" {
                                    let chat_state = payload
                                        .get("state")
                                        .and_then(Value::as_str)
                                        .unwrap_or("")
                                        .to_ascii_lowercase();
                                    let seq = payload.get("seq").and_then(Value::as_i64).unwrap_or(last_seq + 1);
                                    match chat_state.as_str() {
                                        "delta" => {
                                            if seq <= last_seq {
                                                continue;
                                            }
                                            last_seq = seq;
                                            let text = extract_message_text(payload.get("message"));
                                            if !text.is_empty() {
                                                received_delta = true;
                                                let _ = events_tx
                                                    .send(AgentTurnEvent::Delta {
                                                        seq: seq.max(0) as u64,
                                                        text,
                                                        replace: true,
                                                    })
                                                    .await;
                                            }
                                        }
                                        "final" => {
                                            let text = extract_message_text(payload.get("message"));
                                            let _ = events_tx
                                                .send(AgentTurnEvent::Final {
                                                    text: if received_delta || text.is_empty() {
                                                        None
                                                    } else {
                                                        Some(text)
                                                    },
                                                })
                                                .await;
                                            return Some(conn);
                                        }
                                        "error" => {
                                            let (category, safe_message, retryable) =
                                                map_chat_error(payload);
                                            let _ = events_tx
                                                .send(AgentTurnEvent::Error {
                                                    category,
                                                    code: "OPENCLAW_CHAT_ERROR".to_string(),
                                                    safe_message,
                                                    retryable,
                                                })
                                                .await;
                                            return Some(conn);
                                        }
                                        "aborted" => {
                                            let _ = events_tx.send(AgentTurnEvent::Cancelled).await;
                                            return Some(conn);
                                        }
                                        _ => {}
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                    Ok(Some(Ok(Message::Ping(_) | Message::Pong(_)))) => {}
                    Ok(Some(Ok(Message::Close(_)))) | Ok(None) | Ok(Some(Err(_))) => {
                        // Reconnect with same idempotencyKey (`req.turn_id`) and reconcile history
                        conn.close().await;
                        reconnected_attempts += 1;
                        if reconnected_attempts > 3 {
                            let _ = events_tx
                                .send(AgentTurnEvent::Error {
                                    category: ErrorCategory::Connection,
                                    code: "RECONNECT_EXHAUSTED".to_string(),
                                    safe_message: "OpenClaw 连接多次中断，请稍后再试。".to_string(),
                                    retryable: true,
                                })
                                .await;
                            return None;
                        }
                        tokio::time::sleep(Duration::from_millis(250 * u64::from(reconnected_attempts))).await;
                        match OpenClawConn::connect(cfg, identity).await {
                            Ok(mut new_conn) => {
                                // Try chat.history reconciliation first if supported
                                if new_conn.supports_chat_history {
                                    let hist_id = next_req_id("chat.history");
                                    let hist_req = json!({
                                        "type": "req",
                                        "id": hist_id,
                                        "method": "chat.history",
                                        "params": { "sessionKey": cfg.session_key, "limit": 20 }
                                    });
                                    if new_conn.send_frame(&hist_req).await.is_ok() {
                                        let h_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
                                        if let Ok(resp) = recv_json_bounded(&mut new_conn.ws_rx, h_deadline, MAX_WS_MESSAGE_BYTES).await {
                                            if resp.get("id").and_then(Value::as_str) == Some(hist_id.as_str())
                                                && resp.get("ok").and_then(Value::as_bool).unwrap_or(false)
                                            {
                                                let recovered = last_assistant_from_history(
                                                    resp.get("payload").and_then(|p| p.get("messages")),
                                                );
                                                if !recovered.is_empty() {
                                                    let _ = events_tx
                                                        .send(AgentTurnEvent::Final {
                                                            text: Some(recovered),
                                                        })
                                                        .await;
                                                    return Some(new_conn);
                                                }
                                            }
                                        }
                                    }
                                }
                                // Otherwise re-send idempotent chat.send with identical idempotencyKey
                                if new_conn.send_frame(&frame).await.is_err() {
                                    new_conn.close().await;
                                    return None;
                                }
                                conn = new_conn;
                            }
                            Err(_) => {
                                let _ = events_tx
                                    .send(AgentTurnEvent::Error {
                                        category: ErrorCategory::Connection,
                                        code: "DISCONNECTED".to_string(),
                                        safe_message: "OpenClaw Gateway 重连失败。".to_string(),
                                        retryable: true,
                                    })
                                    .await;
                                return None;
                            }
                        }
                    }
                    Ok(Some(Ok(_))) => {}
                    Err(_) => {
                        let _ = events_tx
                            .send(AgentTurnEvent::Error {
                                category: ErrorCategory::Timeout,
                                code: "TIMEOUT".to_string(),
                                safe_message: "OpenClaw 响应超时，请稍后再试。".to_string(),
                                retryable: true,
                            })
                            .await;
                        return Some(conn);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use aws_lc_rs::signature::{UnparsedPublicKey, ED25519};
    use tokio::net::TcpListener;
    use tokio_tungstenite::accept_async;

    use super::*;

    #[test]
    fn ed25519_identity_persists_signs_and_verifies_v3_challenge() {
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!("meapet_oc_id_{ts}.json"));

        let id1 = OpenClawDeviceIdentity::load_or_create(&path).expect("create identity");
        assert_eq!(id1.device_id().len(), 64);

        let id2 = OpenClawDeviceIdentity::load_or_create(&path).expect("reload identity");
        assert_eq!(id1.device_id(), id2.device_id());
        assert_eq!(id1.public_key_b64url(), id2.public_key_b64url());

        let payload = build_device_auth_payload_v3(
            &id1.device_id(),
            CLIENT_ID,
            CLIENT_MODE,
            "operator",
            SCOPES,
            1_700_000_000_000,
            "tok-123",
            "nonce-xyz",
            "Windows",
            "Desktop",
        );
        assert!(payload.starts_with("v3|"));
        assert!(payload.ends_with("|windows|desktop"));

        let sig_b64 = id1.sign_b64url(&payload).expect("sign");
        let sig_bytes = URL_SAFE_NO_PAD.decode(&sig_b64).unwrap();
        let verifier = UnparsedPublicKey::new(&ED25519, id2.raw_public_key());
        verifier
            .verify(payload.as_bytes(), &sig_bytes)
            .expect("Ed25519 signature must verify");

        let _ = fs::remove_file(&path);
    }

    #[tokio::test]
    async fn openclaw_v4_handshake_verifies_ed25519_streams_chat_and_enforces_max_payload() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let ws = accept_async(stream).await.unwrap();
            let (mut tx, mut rx) = ws.split();

            // 1. Send connect.challenge
            tx.send(Message::Text(
                json!({
                    "type": "event",
                    "event": "connect.challenge",
                    "payload": { "nonce": "nonce-test-999" }
                })
                .to_string(),
            ))
            .await
            .unwrap();

            // 2. Receive connect & cryptographically verify Ed25519 signature!
            let raw_conn = match rx.next().await.unwrap().unwrap() {
                Message::Text(s) => s,
                other => panic!("unexpected: {other:?}"),
            };
            let conn_req: Value = serde_json::from_str(&raw_conn).unwrap();
            assert_eq!(conn_req["method"], "connect");
            assert_eq!(conn_req["params"]["minProtocol"], 4);
            assert_eq!(conn_req["params"]["client"]["id"], "gateway-client");
            let dev = &conn_req["params"]["device"];
            let pub_bytes = URL_SAFE_NO_PAD
                .decode(dev["publicKey"].as_str().unwrap())
                .unwrap();
            let sig_bytes = URL_SAFE_NO_PAD
                .decode(dev["signature"].as_str().unwrap())
                .unwrap();
            let expected_payload = build_device_auth_payload_v3(
                dev["id"].as_str().unwrap(),
                "gateway-client",
                "backend",
                "operator",
                &["operator.read", "operator.write"],
                dev["signedAt"].as_u64().unwrap(),
                "oc-secret-token",
                "nonce-test-999",
                conn_req["params"]["client"]["platform"].as_str().unwrap(),
                "desktop",
            );
            UnparsedPublicKey::new(&ED25519, &pub_bytes)
                .verify(expected_payload.as_bytes(), &sig_bytes)
                .expect("server verifies client Ed25519 challenge signature");

            // 3. Reply hello-ok with small maxPayload (2048 bytes) to test local enforcement
            tx.send(Message::Text(
                json!({
                    "type": "res",
                    "id": "connect",
                    "ok": true,
                    "payload": {
                        "type": "hello-ok",
                        "protocol": 4,
                        "server": { "version": "4.1.0" },
                        "features": { "methods": ["chat.send", "chat.abort", "chat.history"] },
                        "policy": { "maxPayload": 2048 }
                    }
                })
                .to_string(),
            ))
            .await
            .unwrap();

            // 4. Handle chat.send
            if let Some(Ok(Message::Text(raw_chat))) = rx.next().await {
                let req: Value = serde_json::from_str(&raw_chat).unwrap();
                assert_eq!(req["method"], "chat.send");
                assert_eq!(req["params"]["idempotencyKey"], "oc-turn-1");
                let req_id = req["id"].as_str().unwrap().to_string();

                tx.send(Message::Text(
                    json!({
                        "type": "res",
                        "id": req_id,
                        "ok": true,
                        "payload": { "runId": "run-77", "status": "accepted" }
                    })
                    .to_string(),
                ))
                .await
                .unwrap();

                tx.send(Message::Text(
                    json!({
                        "type": "event",
                        "event": "chat",
                        "payload": {
                            "sessionKey": "sk-1",
                            "runId": "run-77",
                            "seq": 1,
                            "state": "delta",
                            "message": { "content": "<MEAPET_SEGMENT><DISPLAY>OpenClaw v4 签名联调通过！</DISPLAY>" }
                        }
                    })
                    .to_string(),
                ))
                .await
                .unwrap();

                tx.send(Message::Text(
                    json!({
                        "type": "event",
                        "event": "chat",
                        "payload": {
                            "sessionKey": "sk-1",
                            "runId": "run-77",
                            "seq": 2,
                            "state": "final",
                            "message": { "content": "<MEAPET_SEGMENT><DISPLAY>OpenClaw v4 签名联调通过！</DISPLAY><META>{\"voice_text\":\"OpenClaw v4 签名联调通过！\",\"voice_language\":\"zh-CN\",\"mood\":\"happy\",\"tts_style\":\"\"}</META></MEAPET_SEGMENT><MEAPET_DONE />" }
                        }
                    })
                    .to_string(),
                ))
                .await
                .unwrap();
            }
        });

        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let id_path = std::env::temp_dir().join(format!("meapet_oc_test_{ts}.json"));

        let client = OpenClawClient::start(OpenClawConfig {
            base_url: format!("ws://{addr}"),
            auth_token: "oc-secret-token".to_string(),
            session_key: "sk-1".to_string(),
            session_id: "sess-oc".to_string(),
            identity_path: id_path.display().to_string(),
            client_version: "0.1.0".to_string(),
            timeout_seconds: 15,
            allow_insecure_ws: false,
            verify_tls: true,
            ca_file: String::new(),
        })
        .expect("start openclaw");

        client.wait_online(Duration::from_secs(5)).await.unwrap();

        // 1. Normal chat turn
        let mut rx = client
            .submit_chat(AgentChatSubmit {
                turn_id: "oc-turn-1".to_string(),
                content: "测试 OpenClaw".to_string(),
                user_text: "测试 OpenClaw".to_string(),
                history: Vec::new(),
                frontend_context: json!({}),
                attachments: Vec::new(),
            })
            .await
            .unwrap();

        let mut saw_accepted = false;
        let mut saw_delta = false;
        let mut saw_final = false;
        while let Some(ev) = rx.recv().await {
            match ev {
                AgentTurnEvent::Accepted { .. } => saw_accepted = true,
                AgentTurnEvent::Delta { text, .. } if text.contains("OpenClaw v4") => {
                    saw_delta = true
                }
                AgentTurnEvent::Final { .. } => {
                    saw_final = true;
                    break;
                }
                other => panic!("unexpected event: {other:?}"),
            }
        }
        assert!(saw_accepted && saw_delta && saw_final);

        // 2. Oversized message must be rejected locally against policy.maxPayload (2048 bytes)
        let mut rx_big = client
            .submit_chat(AgentChatSubmit {
                turn_id: "oc-turn-big".to_string(),
                content: "A".repeat(4096),
                user_text: "big".to_string(),
                history: Vec::new(),
                frontend_context: json!({}),
                attachments: Vec::new(),
            })
            .await
            .unwrap();
        let big_ev = rx_big.recv().await.expect("payload error");
        assert!(matches!(
            big_ev,
            AgentTurnEvent::Error {
                category: ErrorCategory::Protocol,
                ..
            }
        ));

        client.shutdown();
        let _ = fs::remove_file(&id_path);
    }
}
