//! MeaPet Tauri v2 interactive panel backend.
//!
//! Connects to `meapet-pet-window`'s local IPC server (`meapet-protocol`: Win32 Named Pipe /
//! Unix Domain Socket), exposes typed Tauri commands for chat submission (UTF-8 / Chinese IME),
//! motion & expression control, standby click-through toggle, and latency benchmarking, and
//! listens for unsolicited `ShowPanel` notifications to unminimize/focus the panel window.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use meapet_protocol::{
    endpoint_to_address, sanitize_endpoint, ChatAttachment, IpcClient, IpcError, PanelCommand,
    PetSnapshot, PetToPanel,
};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, State};

const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_millis(800);
const DEFAULT_RPC_TIMEOUT: Duration = Duration::from_millis(2500);
const DEFAULT_SMOKE_PING_COUNT: u32 = 20;
const DEFAULT_SMOKE_CHAT: &str = "你好，Mea！测试中文输入法提交";
const DEFAULT_SMOKE_MOTION: &str = "Idle:0";

/// Parsed CLI configuration for `meapet-panel`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PanelCliConfig {
    pub ipc_endpoint: String,
    pub smoke_test: bool,
    pub smoke_ping_count: u32,
    pub smoke_chat: String,
    pub smoke_motion: String,
    pub exit_after_ms: Option<u64>,
    pub no_console: bool,
}

impl Default for PanelCliConfig {
    fn default() -> Self {
        Self {
            ipc_endpoint: "default".to_string(),
            smoke_test: false,
            smoke_ping_count: DEFAULT_SMOKE_PING_COUNT,
            smoke_chat: DEFAULT_SMOKE_CHAT.to_string(),
            smoke_motion: DEFAULT_SMOKE_MOTION.to_string(),
            exit_after_ms: None,
            no_console: false,
        }
    }
}

/// Prints CLI usage instructions.
pub fn print_usage() {
    eprintln!(
        "meapet-panel — MeaPet Tauri v2 interactive panel (Phase 0 Gate 3)\n\
         \n\
         USAGE:\n\
           meapet-panel [--ipc-endpoint <NAME>] [OPTIONS]\n\
         \n\
         OPTIONS:\n\
           --ipc-endpoint <NAME>      Local IPC endpoint hosted by meapet-pet-window\n\
                                      (or env MEAPET_IPC_ENDPOINT; default: 'default')\n\
           --smoke-test               Headless fast path: connect to IPC, run Ping benchmark,\n\
                                      Chinese UTF-8 SubmitChat & TriggerMotion, print JSON, exit\n\
           --smoke-ping-count <N>     Ping rounds in --smoke-test (default: {DEFAULT_SMOKE_PING_COUNT}, range 1..=1000)\n\
           --smoke-chat <TEXT>        UTF-8 chat payload for --smoke-test\n\
           --smoke-motion <G[:IDX]>   Motion spec for --smoke-test (default: {DEFAULT_SMOKE_MOTION})\n\
           --exit-after-ms <MS>       Auto-close after N milliseconds without loading or saving window bounds\n\
           --no-console               Accepted when launched detached by meapet-pet-window\n\
           -h, --help                 Show this help message"
    );
}

/// Parses CLI arguments and optional `MEAPET_IPC_ENDPOINT` fallback.
///
/// Returns `Ok(None)` when `-h`/`--help` was requested.
pub fn parse_cli_args<I, S>(
    args: I,
    env_endpoint: Option<String>,
) -> Result<Option<PanelCliConfig>, String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut cfg = PanelCliConfig::default();
    if let Some(ep) = env_endpoint.filter(|v| !v.trim().is_empty()) {
        cfg.ipc_endpoint = sanitize_endpoint(&ep);
    }

    let mut iter = args.into_iter();
    while let Some(raw) = iter.next() {
        let arg = raw.as_ref();
        match arg {
            "-h" | "--help" => return Ok(None),
            "--ipc-endpoint" => {
                let val = iter
                    .next()
                    .ok_or_else(|| "--ipc-endpoint requires a value".to_string())?;
                cfg.ipc_endpoint = sanitize_endpoint(val.as_ref());
            }
            "--smoke-test" => {
                cfg.smoke_test = true;
            }
            "--smoke-ping-count" => {
                let val = iter
                    .next()
                    .ok_or_else(|| "--smoke-ping-count requires an integer".to_string())?;
                let parsed = val
                    .as_ref()
                    .parse::<u32>()
                    .map_err(|_| format!("invalid --smoke-ping-count '{}'", val.as_ref()))?;
                if parsed == 0 || parsed > 1000 {
                    return Err("--smoke-ping-count must be between 1 and 1000".to_string());
                }
                cfg.smoke_ping_count = parsed;
            }
            "--smoke-chat" => {
                let val = iter
                    .next()
                    .ok_or_else(|| "--smoke-chat requires a text string".to_string())?;
                cfg.smoke_chat = val.as_ref().to_string();
            }
            "--smoke-motion" => {
                let val = iter
                    .next()
                    .ok_or_else(|| "--smoke-motion requires GROUP[:INDEX]".to_string())?;
                cfg.smoke_motion = val.as_ref().to_string();
            }
            "--exit-after-ms" => {
                let val = iter
                    .next()
                    .ok_or_else(|| "--exit-after-ms requires milliseconds".to_string())?;
                let ms = val
                    .as_ref()
                    .parse::<u64>()
                    .map_err(|_| format!("invalid --exit-after-ms '{}'", val.as_ref()))?;
                cfg.exit_after_ms = Some(ms);
            }
            "--no-console" => {
                cfg.no_console = true;
            }
            other => {
                return Err(format!("unknown argument '{other}' (use --help)"));
            }
        }
    }

    Ok(Some(cfg))
}

/// Parses an optional `"Group"` or `"Group:Index"` motion string.
pub fn parse_motion_spec(spec: &str) -> Result<Option<(String, i32)>, String> {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if let Some((group, idx_str)) = trimmed.split_once(':') {
        let group = group.trim();
        if group.is_empty() {
            return Err("动作分组名不能为空".to_string());
        }
        let idx = idx_str
            .trim()
            .parse::<i32>()
            .map_err(|_| format!("无效的动作索引 '{idx_str}'"))?;
        Ok(Some((group.to_string(), idx)))
    } else {
        Ok(Some((trimmed.to_string(), 0)))
    }
}

/// Connection metadata returned to the panel UI.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ConnectionInfo {
    pub endpoint: String,
    pub address: String,
    pub connected: bool,
    pub last_error: Option<String>,
    pub snapshot: Option<PetSnapshot>,
}

/// Single IPC ping latency result.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PingMetric {
    pub id: u64,
    pub rtt_ms: f64,
    pub sent_unix_nanos: u64,
    pub pet_recv_unix_nanos: u64,
}

/// Aggregated IPC ping latency benchmark statistics.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PingBenchmarkResult {
    pub count: usize,
    pub min_ms: f64,
    pub p50_ms: f64,
    pub p95_ms: f64,
    pub max_ms: f64,
    pub avg_ms: f64,
    pub samples_ms: Vec<f64>,
}

/// Reply payload for state-mutating IPC commands.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AckResult {
    pub ok: bool,
    pub detail: String,
    pub rtt_ms: f64,
    pub state: PetSnapshot,
}

/// Reply payload for `get_pet_state`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StateResult {
    pub rtt_ms: f64,
    pub state: PetSnapshot,
}

/// Frontend notification payload emitted on `meapet://show-panel`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ShowPanelEvent {
    pub reason: String,
    pub timestamp_ms: u64,
}

/// JSON report printed by `meapet-panel --smoke-test`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SmokeTestReport {
    pub ok: bool,
    pub endpoint: String,
    pub address: String,
    pub connect_ms: f64,
    pub ping_benchmark: PingBenchmarkResult,
    pub chat_ack: AckResult,
    pub motion_ack: AckResult,
    pub final_state: PetSnapshot,
    pub chinese_text_preserved: bool,
}

/// Nearest-rank 0-based index for percentile `pct` (`1..=100`) over `len` sorted samples:
/// `ceil(len * pct / 100) - 1`, clamped to `0..len`.
pub fn nearest_rank_index(len: usize, pct: usize) -> usize {
    debug_assert!(len > 0);
    let p = pct.clamp(1, 100);
    len.saturating_mul(p)
        .div_ceil(100)
        .saturating_sub(1)
        .min(len - 1)
}

/// Computes `min / p50 / p95 / max / avg` from millisecond latency samples.
pub fn compute_latency_stats(samples_ms: Vec<f64>) -> PingBenchmarkResult {
    if samples_ms.is_empty() {
        return PingBenchmarkResult {
            count: 0,
            min_ms: 0.0,
            p50_ms: 0.0,
            p95_ms: 0.0,
            max_ms: 0.0,
            avg_ms: 0.0,
            samples_ms,
        };
    }

    let mut sorted = samples_ms.clone();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let n = sorted.len();
    let sum: f64 = sorted.iter().sum();
    let min_ms = sorted[0];
    let max_ms = sorted[n - 1];
    let avg_ms = sum / (n as f64);
    let p50_ms = sorted[nearest_rank_index(n, 50)];
    let p95_ms = sorted[nearest_rank_index(n, 95)];

    PingBenchmarkResult {
        count: n,
        min_ms: round_ms(min_ms),
        p50_ms: round_ms(p50_ms),
        p95_ms: round_ms(p95_ms),
        max_ms: round_ms(max_ms),
        avg_ms: round_ms(avg_ms),
        samples_ms: samples_ms.into_iter().map(round_ms).collect(),
    }
}

fn round_ms(ms: f64) -> f64 {
    (ms * 1000.0).round() / 1000.0
}

fn duration_ms(dur: Duration) -> f64 {
    round_ms(dur.as_secs_f64() * 1000.0)
}

fn unix_millis_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis().min(u64::MAX as u128) as u64)
        .unwrap_or(0)
}

/// Runs the fast CLI `--smoke-test` path through the real `meapet-panel` binary.
pub fn run_smoke_test(cfg: &PanelCliConfig) -> Result<SmokeTestReport, String> {
    let endpoint = sanitize_endpoint(&cfg.ipc_endpoint);
    let address = endpoint_to_address(&endpoint);

    let connect_start = Instant::now();
    let client = IpcClient::connect_with_timeout(&endpoint, Duration::from_millis(2000))
        .map_err(|e| format!("无法连接到 IPC 端点 '{endpoint}' ({address}): {e}"))?;
    let connect_ms = duration_ms(connect_start.elapsed());

    let mut samples = Vec::with_capacity(cfg.smoke_ping_count as usize);
    for _ in 0..cfg.smoke_ping_count {
        let reply = client
            .ping(DEFAULT_RPC_TIMEOUT)
            .map_err(|e| format!("Ping 失败: {e}"))?;
        samples.push(reply.rtt.as_secs_f64() * 1000.0);
    }
    let ping_benchmark = compute_latency_stats(samples);

    let (motion_group, motion_index) = match parse_motion_spec(&cfg.smoke_motion)? {
        Some((g, i)) => (Some(g), Some(i)),
        None => (None, None),
    };

    let chat_ack = execute_ack_command(
        &client,
        PanelCommand::SubmitChat {
            route: None,
            text: cfg.smoke_chat.clone(),
            motion_group: motion_group.clone(),
            motion_index,
            attachments: Vec::new(),
        },
    )?;

    let (trig_group, trig_index) = (
        motion_group.unwrap_or_else(|| "Idle".to_string()),
        motion_index.unwrap_or(0),
    );
    let motion_ack = execute_ack_command(
        &client,
        PanelCommand::TriggerMotion {
            group: trig_group,
            index: trig_index,
        },
    )?;

    let final_state = client
        .get_state(DEFAULT_RPC_TIMEOUT)
        .map_err(|e| format!("GetState 失败: {e}"))?;

    let chinese_text_preserved = final_state.last_chat_text.as_deref() == Some(cfg.smoke_chat.as_str());

    Ok(SmokeTestReport {
        ok: chat_ack.ok && motion_ack.ok && chinese_text_preserved,
        endpoint,
        address,
        connect_ms,
        ping_benchmark,
        chat_ack,
        motion_ack,
        final_state,
        chinese_text_preserved,
    })
}

fn execute_ack_command(client: &IpcClient, cmd: PanelCommand) -> Result<AckResult, String> {
    let start = Instant::now();
    match client
        .send_command_and_wait_reply(cmd, DEFAULT_RPC_TIMEOUT)
        .map_err(format_ipc_error)?
    {
        PetToPanel::CommandAck {
            ok, detail, state, ..
        } => Ok(AckResult {
            ok,
            detail,
            rtt_ms: duration_ms(start.elapsed()),
            state,
        }),
        PetToPanel::StateSnapshot { state, .. } => Ok(AckResult {
            ok: true,
            detail: "状态已更新".to_string(),
            rtt_ms: duration_ms(start.elapsed()),
            state,
        }),
        other => Err(format!("收到非预期的 IPC 响应: {other:?}")),
    }
}

fn format_ipc_error(err: IpcError) -> String {
    match err {
        IpcError::Timeout => "IPC 请求超时，请确认桌宠窗口仍在运行".to_string(),
        IpcError::Disconnected => "与桌宠窗口的 IPC 连接已断开".to_string(),
        other => format!("IPC 通信失败: {other}"),
    }
}

struct IpcInner {
    endpoint: String,
    client: Option<Arc<IpcClient>>,
    last_error: Option<String>,
}

/// Tauri managed state holding the active `meapet-protocol` IPC connection.
pub struct PanelIpcState {
    inner: Mutex<IpcInner>,
}

impl PanelIpcState {
    fn new(endpoint: String) -> Self {
        Self {
            inner: Mutex::new(IpcInner {
                endpoint: sanitize_endpoint(&endpoint),
                client: None,
                last_error: None,
            }),
        }
    }

    fn endpoint(&self) -> String {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .endpoint
            .clone()
    }

    fn current_client(&self) -> Option<Arc<IpcClient>> {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .client
            .as_ref()
            .filter(|c| c.is_connected())
            .cloned()
    }

    fn connect_or_get(
        &self,
        app: &AppHandle,
        new_endpoint: Option<String>,
    ) -> Result<Arc<IpcClient>, String> {
        let target_endpoint = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(ep) = new_endpoint.filter(|v| !v.trim().is_empty()) {
                let clean = sanitize_endpoint(&ep);
                if clean != guard.endpoint {
                    guard.endpoint = clean;
                    guard.client = None;
                }
            }
            if let Some(existing) = guard.client.as_ref().filter(|c| c.is_connected()) {
                return Ok(Arc::clone(existing));
            }
            guard.client = None;
            guard.endpoint.clone()
        };

        match IpcClient::connect_with_timeout(&target_endpoint, DEFAULT_CONNECT_TIMEOUT) {
            Ok(client) => {
                let summons = client.take_show_panel_receiver().ok_or("无法订阅面板消息")?;
                client.send_command_and_wait_reply(PanelCommand::RegisterPanel, DEFAULT_RPC_TIMEOUT)
                    .map_err(|err| format!("注册面板失败（{err}）"))?;
                let app_for_ev = app.clone();
                client.set_runtime_event_handler(move |event_kind, payload| {
                    let _ = app_for_ev.emit(
                        "meapet://runtime-event",
                        serde_json::json!({
                            "event_kind": event_kind,
                            "payload": payload,
                        }),
                    );
                });
                let arc = Arc::new(client);
                let connection = Arc::downgrade(&arc);
                let owned_by_pet = std::env::var("MEAPET_PANEL_OWNER_ENDPOINT")
                    .is_ok_and(|owner| owner == target_endpoint);
                let app = app.clone();
                let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                guard.client = Some(Arc::clone(&arc));
                guard.last_error = None;
                std::thread::spawn(move || {
                    for reason in summons {
                        bring_main_window_to_front(&app, reason);
                    }
                    // Follow the lifetime of the pet that spawned this panel.
                    // A visible standalone panel can still reconnect elsewhere.
                    let state = app.state::<PanelIpcState>();
                    {
                        let mut inner = state.inner.lock().unwrap_or_else(|e| e.into_inner());
                        if !inner.client.as_ref().is_some_and(|c| Arc::as_ptr(c) == connection.as_ptr()) {
                            return; // a newer connection already owns this window
                        }
                        inner.last_error = Some("桌宠已断开连接".to_string());
                    }
                    let _ = app.emit("meapet://ipc-status", state.snapshot_connection_info(None));
                    if let Some(window) = app.get_webview_window("main") {
                        if (owned_by_pet || matches!(window.is_visible(), Ok(false)))
                            && window.close().is_err()
                        {
                            app.exit(0);
                        }
                    }
                });
                Ok(arc)
            }
            Err(err) => {
                let addr = endpoint_to_address(&target_endpoint);
                let msg = format!("无法连接桌宠窗口 ({target_endpoint} · {addr}): {err}");
                let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                guard.last_error = Some(msg.clone());
                Err(msg)
            }
        }
    }

    fn snapshot_connection_info(&self, snapshot: Option<PetSnapshot>) -> ConnectionInfo {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let connected = guard
            .client
            .as_ref()
            .map(|c| c.is_connected())
            .unwrap_or(false);
        ConnectionInfo {
            endpoint: guard.endpoint.clone(),
            address: endpoint_to_address(&guard.endpoint),
            connected,
            last_error: guard.last_error.clone(),
            snapshot,
        }
    }
}

#[tauri::command]
fn take_panel_target() -> Option<String> {
    // A newly launched WebView cannot subscribe until after the initial
    // summon. Consume this launch hint once; later summons arrive over IPC.
    use std::sync::atomic::{AtomicBool, Ordering};
    static TAKEN: AtomicBool = AtomicBool::new(false);
    if TAKEN.swap(true, Ordering::AcqRel) {
        return None;
    }
    std::env::var("MEAPET_PANEL_TARGET").ok()
}

#[tauri::command]
fn hide_panel(app: AppHandle, state: State<'_, PanelIpcState>) -> Result<(), String> {
    let win = app.get_webview_window("main").ok_or("未找到面板窗口")?;
    if state.current_client().is_some_and(|c| c.is_connected()) {
        win.hide().map_err(|e| e.to_string())
    } else {
        // An unattached panel has no pet/tray that could bring it back.
        win.close().map_err(|e| e.to_string())
    }
}

fn bring_main_window_to_front(app: &AppHandle, reason: String) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
    let _ = app.emit(
        "meapet://show-panel",
        ShowPanelEvent {
            reason,
            timestamp_ms: unix_millis_now(),
        },
    );
}

#[tauri::command]
fn get_connection_info(state: State<'_, PanelIpcState>) -> ConnectionInfo {
    let snapshot = state
        .current_client()
        .and_then(|c| c.get_state(Duration::from_millis(600)).ok());
    state.snapshot_connection_info(snapshot)
}

#[tauri::command]
fn reconnect_ipc(
    endpoint: Option<String>,
    app: AppHandle,
    state: State<'_, PanelIpcState>,
) -> ConnectionInfo {
    let snapshot = match state.connect_or_get(&app, endpoint) {
        Ok(client) => client.get_state(DEFAULT_RPC_TIMEOUT).ok(),
        Err(_) => None,
    };
    state.snapshot_connection_info(snapshot)
}

#[tauri::command]
fn ipc_ping(app: AppHandle, state: State<'_, PanelIpcState>) -> Result<PingMetric, String> {
    let client = state.connect_or_get(&app, None)?;
    let reply = client
        .ping(DEFAULT_RPC_TIMEOUT)
        .map_err(format_ipc_error)?;
    Ok(PingMetric {
        id: reply.id,
        rtt_ms: duration_ms(reply.rtt),
        sent_unix_nanos: reply.sent_unix_nanos,
        pet_recv_unix_nanos: reply.pet_recv_unix_nanos,
    })
}

#[tauri::command]
fn ipc_ping_benchmark(
    count: Option<u32>,
    app: AppHandle,
    state: State<'_, PanelIpcState>,
) -> Result<PingBenchmarkResult, String> {
    let rounds = count.unwrap_or(20).clamp(1, 500) as usize;
    let client = state.connect_or_get(&app, None)?;
    let mut samples = Vec::with_capacity(rounds);
    for _ in 0..rounds {
        let reply = client
            .ping(DEFAULT_RPC_TIMEOUT)
            .map_err(format_ipc_error)?;
        samples.push(reply.rtt.as_secs_f64() * 1000.0);
    }
    Ok(compute_latency_stats(samples))
}

#[tauri::command]
fn send_chat(
    text: String,
    route: Option<serde_json::Value>,
    motion: Option<String>,
    attachments: Option<Vec<ChatAttachment>>,
    app: AppHandle,
    state: State<'_, PanelIpcState>,
) -> Result<AckResult, String> {
    let trimmed = text.trim();
    let atts = attachments.unwrap_or_default();
    if trimmed.is_empty() && atts.is_empty() {
        return Err("请输入对话内容或附带文件后再发送".to_string());
    }
    let (motion_group, motion_index) = match motion.as_deref() {
        Some(spec) => match parse_motion_spec(spec)? {
            Some((g, i)) => (Some(g), Some(i)),
            None => (None, None),
        },
        None => (None, None),
    };

    let client = state.connect_or_get(&app, None)?;
    execute_ack_command(
        &client,
        PanelCommand::SubmitChat {
            route,
            text: trimmed.to_string(),
            motion_group,
            motion_index,
            attachments: atts,
        },
    )
}

#[tauri::command]
fn trigger_pet_interaction(
    zone: String,
    app: AppHandle,
    state: State<'_, PanelIpcState>,
) -> Result<serde_json::Value, String> {
    let client = state.connect_or_get(&app, None)?;
    execute_json_command(&client, PanelCommand::TriggerPetInteraction { zone })
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
fn update_pet_display(
    size_factor: Option<f32>,
    live2d_scale: Option<f32>,
    live2d_offset_x: Option<f32>,
    live2d_offset_y: Option<f32>,
    fps: Option<u32>,
    reduced_motion: Option<bool>,
    app: AppHandle,
    state: State<'_, PanelIpcState>,
) -> Result<AckResult, String> {
    let client = state.connect_or_get(&app, None)?;
    execute_ack_command(
        &client,
        PanelCommand::UpdatePetDisplay {
            size_factor,
            live2d_scale,
            live2d_offset_x,
            live2d_offset_y,
            fps,
            reduced_motion,
        },
    )
}

#[tauri::command]
fn voice_toggle(
    action: String,
    app: AppHandle,
    state: State<'_, PanelIpcState>,
) -> Result<serde_json::Value, String> {
    let client = state.connect_or_get(&app, None)?;
    execute_json_command(&client, PanelCommand::VoiceToggle { action })
}

#[tauri::command]
fn trigger_watch_now(
    scope: Option<String>,
    application: Option<String>,
    app: AppHandle,
    state: State<'_, PanelIpcState>,
) -> Result<serde_json::Value, String> {
    let client = state.connect_or_get(&app, None)?;
    execute_json_command(&client, PanelCommand::TriggerWatchNow { scope, application })
}

#[tauri::command]
async fn test_connectivity(
    target: String,
    app: AppHandle,
    state: State<'_, PanelIpcState>,
) -> Result<serde_json::Value, String> {
    let client = state.connect_or_get(&app, None)?;
    tauri::async_runtime::spawn_blocking(move || {
        execute_json_command(&client, PanelCommand::TestConnectivity { target })
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
fn manage_control_token(
    action: String,
    app: AppHandle,
    state: State<'_, PanelIpcState>,
) -> Result<serde_json::Value, String> {
    let client = state.connect_or_get(&app, None)?;
    execute_json_command(&client, PanelCommand::ManageControlToken { action })
}

#[tauri::command]
fn check_updates(
    app: AppHandle,
    state: State<'_, PanelIpcState>,
) -> Result<serde_json::Value, String> {
    let client = state.connect_or_get(&app, None)?;
    execute_json_command(&client, PanelCommand::CheckUpdates)
}

#[tauri::command]
fn list_provider_presets(
    app: AppHandle,
    state: State<'_, PanelIpcState>,
) -> Result<serde_json::Value, String> {
    let client = state.connect_or_get(&app, None)?;
    execute_json_command(&client, PanelCommand::ListProviderPresets)
}

#[tauri::command]
async fn model_route(
    request: serde_json::Value,
    app: AppHandle,
    state: State<'_, PanelIpcState>,
) -> Result<serde_json::Value, String> {
    let client = state.connect_or_get(&app, None)?;
    tauri::async_runtime::spawn_blocking(move || {
        execute_json_command(&client, PanelCommand::ModelRoute { request })
    }).await.map_err(|e| e.to_string())?
}

#[tauri::command]
async fn skill_task(
    request: serde_json::Value,
    app: AppHandle,
    state: State<'_, PanelIpcState>,
) -> Result<serde_json::Value, String> {
    let client = state.connect_or_get(&app, None)?;
    tauri::async_runtime::spawn_blocking(move || {
        execute_json_command(&client, PanelCommand::SkillTask { request })
    }).await.map_err(|e| e.to_string())?
}

#[tauri::command]
async fn manage_plugin(
    action: String,
    plugin_id: String,
    package: String,
    app: AppHandle,
    state: State<'_, PanelIpcState>,
) -> Result<serde_json::Value, String> {
    let client = state.connect_or_get(&app, None)?;
    tauri::async_runtime::spawn_blocking(move || {
        execute_json_command(&client, PanelCommand::ManagePlugin { action, plugin_id, package })
    }).await.map_err(|e| e.to_string())?
}

#[tauri::command]
fn list_input_devices(
    app: AppHandle,
    state: State<'_, PanelIpcState>,
) -> Result<serde_json::Value, String> {
    let client = state.connect_or_get(&app, None)?;
    execute_json_command(&client, PanelCommand::ListInputDevices)
}

#[tauri::command]
fn list_voice_packs(
    app: AppHandle,
    state: State<'_, PanelIpcState>,
) -> Result<serde_json::Value, String> {
    let client = state.connect_or_get(&app, None)?;
    execute_json_command(&client, PanelCommand::ListVoicePacks)
}

#[tauri::command]
fn list_windows(
    app: AppHandle,
    state: State<'_, PanelIpcState>,
) -> Result<serde_json::Value, String> {
    let client = state.connect_or_get(&app, None)?;
    execute_json_command(&client, PanelCommand::ListWindows)
}

#[tauri::command]
fn trigger_motion(
    group: String,
    index: i32,
    app: AppHandle,
    state: State<'_, PanelIpcState>,
) -> Result<AckResult, String> {
    let clean_group = group.trim();
    if clean_group.is_empty() {
        return Err("动作分组名不能为空".to_string());
    }
    let client = state.connect_or_get(&app, None)?;
    execute_ack_command(
        &client,
        PanelCommand::TriggerMotion {
            group: clean_group.to_string(),
            index,
        },
    )
}

#[tauri::command]
fn set_expression(
    name: String,
    app: AppHandle,
    state: State<'_, PanelIpcState>,
) -> Result<AckResult, String> {
    let clean = name.trim();
    if clean.is_empty() {
        return Err("表情名称不能为空".to_string());
    }
    let client = state.connect_or_get(&app, None)?;
    execute_ack_command(
        &client,
        PanelCommand::SetExpression {
            name: clean.to_string(),
        },
    )
}

#[tauri::command]
fn set_standby(
    enabled: bool,
    app: AppHandle,
    state: State<'_, PanelIpcState>,
) -> Result<AckResult, String> {
    let client = state.connect_or_get(&app, None)?;
    execute_ack_command(
        &client,
        PanelCommand::SetStandbyClickThrough { enabled },
    )
}

fn execute_json_command(
    client: &IpcClient,
    cmd: PanelCommand,
) -> Result<serde_json::Value, String> {
    let timeout = match &cmd {
        PanelCommand::TestConnectivity { target } if matches!(target.as_str(), "tts" | "tts_audition") => 615,
        PanelCommand::TestConnectivity { .. } => 65,
        PanelCommand::ManagePlugin { action, .. } if action == "online" => 30,
        PanelCommand::SkillTask { .. } => 25,
        _ => 6,
    };
    match client
        .send_command_and_wait_reply(cmd, Duration::from_secs(timeout))
        .map_err(format_ipc_error)?
    {
        PetToPanel::JsonResponse {
            ok,
            detail,
            payload,
            ..
        } => {
            if ok {
                Ok(serde_json::json!({"ok": true, "detail": detail, "payload": payload}))
            } else {
                Err(detail)
            }
        }
        PetToPanel::CommandAck { ok, detail, state, .. } => {
            if ok {
                Ok(serde_json::json!({"ok": true, "detail": detail, "state": state}))
            } else {
                Err(detail)
            }
        }
        other => Err(format!("收到非预期的 IPC 响应: {other:?}")),
    }
}

#[tauri::command]
fn cancel_turn(app: AppHandle, state: State<'_, PanelIpcState>) -> Result<AckResult, String> {
    let client = state.connect_or_get(&app, None)?;
    execute_ack_command(&client, PanelCommand::CancelTurn)
}

#[tauri::command]
fn set_volume(
    tts_volume_percent: u8,
    app: AppHandle,
    state: State<'_, PanelIpcState>,
) -> Result<AckResult, String> {
    let client = state.connect_or_get(&app, None)?;
    execute_ack_command(&client, PanelCommand::SetVolume { tts_volume_percent })
}

#[tauri::command]
fn get_config(
    app: AppHandle,
    state: State<'_, PanelIpcState>,
) -> Result<serde_json::Value, String> {
    let client = state.connect_or_get(&app, None)?;
    execute_json_command(&client, PanelCommand::GetConfig)
}

#[tauri::command]
fn save_config(
    config_json: String,
    app: AppHandle,
    state: State<'_, PanelIpcState>,
) -> Result<serde_json::Value, String> {
    let client = state.connect_or_get(&app, None)?;
    execute_json_command(&client, PanelCommand::SaveConfig { config_json })
}

#[tauri::command]
fn get_growth(app: AppHandle, state: State<'_, PanelIpcState>) -> Result<serde_json::Value, String> {
    let client = state.connect_or_get(&app, None)?;
    execute_json_command(&client, PanelCommand::GetGrowth)
}

#[tauri::command]
fn care_pet(
    action: String,
    app: AppHandle,
    state: State<'_, PanelIpcState>,
) -> Result<serde_json::Value, String> {
    let client = state.connect_or_get(&app, None)?;
    execute_json_command(&client, PanelCommand::CarePet { action })
}

#[tauri::command]
fn get_live2d_preview(
    app: AppHandle,
    state: State<'_, PanelIpcState>,
) -> Result<serde_json::Value, String> {
    let client = state.connect_or_get(&app, None)?;
    execute_json_command(&client, PanelCommand::GetLive2dPreview)
}

#[tauri::command]
fn get_timeline(
    limit: Option<usize>,
    app: AppHandle,
    state: State<'_, PanelIpcState>,
) -> Result<serde_json::Value, String> {
    let client = state.connect_or_get(&app, None)?;
    execute_json_command(&client, PanelCommand::GetTimeline { limit })
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
fn list_memories(
    page: usize,
    page_size: usize,
    query: Option<String>,
    memory_type: Option<String>,
    scope: Option<String>,
    pinned_only: Option<bool>,
    include_inactive: Option<bool>,
    app: AppHandle,
    state: State<'_, PanelIpcState>,
) -> Result<serde_json::Value, String> {
    let client = state.connect_or_get(&app, None)?;
    execute_json_command(
        &client,
        PanelCommand::ListMemories {
            page,
            page_size,
            query,
            memory_type,
            scope,
            pinned_only: pinned_only.unwrap_or(false),
            include_inactive: include_inactive.unwrap_or(false),
        },
    )
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
fn create_memory(
    content: String,
    importance: i64,
    memory_type: String,
    tags: Vec<String>,
    scope: Option<String>,
    emotion: Option<String>,
    entities: Option<Vec<String>>,
    pinned: Option<bool>,
    locked: Option<bool>,
    app: AppHandle,
    state: State<'_, PanelIpcState>,
) -> Result<serde_json::Value, String> {
    let client = state.connect_or_get(&app, None)?;
    execute_json_command(
        &client,
        PanelCommand::CreateMemory {
            content,
            importance,
            memory_type,
            tags,
            scope,
            emotion,
            entities: entities.unwrap_or_default(),
            pinned: pinned.unwrap_or(false),
            locked: locked.unwrap_or(false),
        },
    )
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
fn update_memory(
    id: i64,
    content: Option<String>,
    importance: Option<i64>,
    memory_type: Option<String>,
    tags: Option<Vec<String>>,
    emotion: Option<String>,
    entities: Option<Vec<String>>,
    pinned: Option<bool>,
    locked: Option<bool>,
    app: AppHandle,
    state: State<'_, PanelIpcState>,
) -> Result<serde_json::Value, String> {
    let client = state.connect_or_get(&app, None)?;
    execute_json_command(
        &client,
        PanelCommand::UpdateMemory {
            id,
            content,
            importance,
            memory_type,
            tags,
            emotion,
            entities,
            pinned,
            locked,
        },
    )
}

#[tauri::command]
fn delete_memory(
    id: i64,
    app: AppHandle,
    state: State<'_, PanelIpcState>,
) -> Result<serde_json::Value, String> {
    let client = state.connect_or_get(&app, None)?;
    execute_json_command(&client, PanelCommand::DeleteMemory { id })
}

#[tauri::command]
fn restore_superseded_memory(
    id: i64,
    app: AppHandle,
    state: State<'_, PanelIpcState>,
) -> Result<serde_json::Value, String> {
    let client = state.connect_or_get(&app, None)?;
    execute_json_command(&client, PanelCommand::RestoreSupersededMemory { id })
}

#[tauri::command]
fn get_memory_overview(
    scope: Option<String>,
    app: AppHandle,
    state: State<'_, PanelIpcState>,
) -> Result<serde_json::Value, String> {
    let client = state.connect_or_get(&app, None)?;
    execute_json_command(&client, PanelCommand::GetMemoryOverview { scope })
}

#[tauri::command]
fn update_core_profile_slot(
    scope: String,
    slot_key: String,
    content: String,
    locked: bool,
    app: AppHandle,
    state: State<'_, PanelIpcState>,
) -> Result<serde_json::Value, String> {
    let client = state.connect_or_get(&app, None)?;
    execute_json_command(
        &client,
        PanelCommand::UpdateCoreProfileSlot {
            scope,
            slot_key,
            content,
            locked,
        },
    )
}

#[tauri::command]
fn list_diaries(
    scope: Option<String>,
    limit: Option<usize>,
    app: AppHandle,
    state: State<'_, PanelIpcState>,
) -> Result<serde_json::Value, String> {
    let client = state.connect_or_get(&app, None)?;
    execute_json_command(&client, PanelCommand::ListDiaries { scope, limit })
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
fn upsert_diary(
    scope: String,
    diary_date: String,
    mood: String,
    title: String,
    content: String,
    highlights: Option<Vec<String>>,
    app: AppHandle,
    state: State<'_, PanelIpcState>,
) -> Result<serde_json::Value, String> {
    let client = state.connect_or_get(&app, None)?;
    execute_json_command(
        &client,
        PanelCommand::UpsertDiary {
            scope,
            diary_date,
            mood,
            title,
            content,
            highlights: highlights.unwrap_or_default(),
        },
    )
}

#[tauri::command]
fn delete_diary(
    id: i64,
    app: AppHandle,
    state: State<'_, PanelIpcState>,
) -> Result<serde_json::Value, String> {
    let client = state.connect_or_get(&app, None)?;
    execute_json_command(&client, PanelCommand::DeleteDiary { id })
}

#[tauri::command]
fn list_lorebook(
    scope: Option<String>,
    app: AppHandle,
    state: State<'_, PanelIpcState>,
) -> Result<serde_json::Value, String> {
    let client = state.connect_or_get(&app, None)?;
    execute_json_command(&client, PanelCommand::ListLorebook { scope })
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
fn upsert_lorebook_entry(
    id: Option<i64>,
    scope: String,
    title: String,
    keywords: Vec<String>,
    content: String,
    priority: i64,
    enabled: bool,
    app: AppHandle,
    state: State<'_, PanelIpcState>,
) -> Result<serde_json::Value, String> {
    let client = state.connect_or_get(&app, None)?;
    execute_json_command(
        &client,
        PanelCommand::UpsertLorebookEntry {
            id,
            scope,
            title,
            keywords,
            content,
            priority,
            enabled,
        },
    )
}

#[tauri::command]
fn delete_lorebook_entry(
    id: i64,
    app: AppHandle,
    state: State<'_, PanelIpcState>,
) -> Result<serde_json::Value, String> {
    let client = state.connect_or_get(&app, None)?;
    execute_json_command(&client, PanelCommand::DeleteLorebookEntry { id })
}

#[tauri::command]
fn list_foresights(
    scope: Option<String>,
    include_closed: Option<bool>,
    app: AppHandle,
    state: State<'_, PanelIpcState>,
) -> Result<serde_json::Value, String> {
    let client = state.connect_or_get(&app, None)?;
    execute_json_command(
        &client,
        PanelCommand::ListForesights {
            scope,
            include_closed: include_closed.unwrap_or(false),
        },
    )
}

#[tauri::command]
fn upsert_foresight(
    id: Option<i64>,
    scope: String,
    content: String,
    due_at: Option<f64>,
    expires_at: Option<f64>,
    app: AppHandle,
    state: State<'_, PanelIpcState>,
) -> Result<serde_json::Value, String> {
    let client = state.connect_or_get(&app, None)?;
    execute_json_command(
        &client,
        PanelCommand::UpsertForesight {
            id,
            scope,
            content,
            due_at,
            expires_at,
        },
    )
}

#[tauri::command]
fn set_foresight_status(
    id: i64,
    status: String,
    app: AppHandle,
    state: State<'_, PanelIpcState>,
) -> Result<serde_json::Value, String> {
    let client = state.connect_or_get(&app, None)?;
    execute_json_command(&client, PanelCommand::SetForesightStatus { id, status })
}

#[tauri::command]
fn delete_foresight(
    id: i64,
    app: AppHandle,
    state: State<'_, PanelIpcState>,
) -> Result<serde_json::Value, String> {
    let client = state.connect_or_get(&app, None)?;
    execute_json_command(&client, PanelCommand::DeleteForesight { id })
}

#[tauri::command]
fn trigger_consolidation_now(
    scope: Option<String>,
    app: AppHandle,
    state: State<'_, PanelIpcState>,
) -> Result<serde_json::Value, String> {
    let client = state.connect_or_get(&app, None)?;
    execute_json_command(&client, PanelCommand::TriggerConsolidationNow { scope })
}

#[tauri::command]
fn export_memory_markdown(
    scope: Option<String>,
    app: AppHandle,
    state: State<'_, PanelIpcState>,
) -> Result<serde_json::Value, String> {
    let client = state.connect_or_get(&app, None)?;
    execute_json_command(&client, PanelCommand::ExportMemoryMarkdown { scope })
}

#[tauri::command]
fn clear_memory(
    app: AppHandle,
    state: State<'_, PanelIpcState>,
) -> Result<serde_json::Value, String> {
    let client = state.connect_or_get(&app, None)?;
    execute_json_command(&client, PanelCommand::ClearMemory)
}

#[tauri::command]
fn run_doctor(
    app: AppHandle,
    state: State<'_, PanelIpcState>,
) -> Result<serde_json::Value, String> {
    let client = state.connect_or_get(&app, None)?;
    execute_json_command(&client, PanelCommand::RunDoctor)
}

#[tauri::command]
fn get_pet_state(app: AppHandle, state: State<'_, PanelIpcState>) -> Result<StateResult, String> {
    let client = state.connect_or_get(&app, None)?;
    let start = Instant::now();
    let pet_state = client
        .get_state(DEFAULT_RPC_TIMEOUT)
        .map_err(format_ipc_error)?;
    Ok(StateResult {
        rtt_ms: duration_ms(start.elapsed()),
        state: pet_state,
    })
}

// Tauri restores client size with set_size, but positions the outer window.
// Saving the decorated size would add the frame and title bar on every restart.
fn normal_window_bounds(win: &tauri::WebviewWindow) -> Option<meapet_config::WizardWindowState> {
    let position = win.outer_position().ok()?;
    let size = win.inner_size().ok()?;
    if !(360..=8192).contains(&size.width) || !(360..=8192).contains(&size.height) {
        return None;
    }
    Some(meapet_config::WizardWindowState {
        x: position.x,
        y: position.y,
        width: size.width,
        height: size.height,
        maximized: false,
    })
}

fn track_window_bounds(win: tauri::WebviewWindow) {
    let path = meapet_config::resolve_default_data_dir()
        .join(meapet_config::WIZARD_WINDOW_STATE_FILENAME);
    let saved = meapet_config::load_wizard_window_state(&path)
        .filter(|b| (360..=8192).contains(&b.width) && (360..=8192).contains(&b.height));
    if let Some(b) = &saved {
        let _ = win.set_size(tauri::PhysicalSize::new(b.width, b.height));
        let _ = win.set_position(tauri::PhysicalPosition::new(b.x, b.y));
        if b.maximized {
            let _ = win.maximize();
        }
    }

    let bounds = Mutex::new(saved.or_else(|| normal_window_bounds(&win)));
    let window = win.clone();
    win.on_window_event(move |event| match event {
        tauri::WindowEvent::Moved(_) | tauri::WindowEvent::Resized(_) => {
            if window.is_minimized().unwrap_or(true) {
                return;
            }
            let mut last = bounds.lock().unwrap_or_else(|e| e.into_inner());
            if window.is_maximized().unwrap_or(false) {
                if let Some(b) = last.as_mut() {
                    b.maximized = true;
                }
            } else if let Some(b) = normal_window_bounds(&window) {
                *last = Some(b);
            }
        }
        tauri::WindowEvent::CloseRequested { .. } | tauri::WindowEvent::Destroyed => {
            let snapshot = bounds.lock().unwrap_or_else(|e| e.into_inner()).take();
            if let Some(b) = snapshot {
                if let Err(err) = meapet_config::save_wizard_window_state(&path, &b) {
                    eprintln!("[meapet-panel] Cannot save window size: {err}");
                }
            }
        }
        _ => {}
    });
}

/// Launches the live Tauri v2 GUI panel window.
pub fn run_gui(cfg: PanelCliConfig) -> Result<(), String> {
    let endpoint = cfg.ipc_endpoint.clone();
    let exit_after_ms = cfg.exit_after_ms;
    let ipc_state = PanelIpcState::new(endpoint);

    tauri::Builder::default()
        .manage(ipc_state)
        .invoke_handler(tauri::generate_handler![
            get_connection_info,
            take_panel_target,
            hide_panel,
            reconnect_ipc,
            ipc_ping,
            ipc_ping_benchmark,
            send_chat,
            cancel_turn,
            trigger_motion,
            set_expression,
            set_standby,
            set_volume,
            trigger_pet_interaction,
            update_pet_display,
            voice_toggle,
            trigger_watch_now,
            test_connectivity,
            check_updates,
            manage_control_token,
            manage_plugin,
            model_route,
            skill_task,
            list_provider_presets,
            list_voice_packs,
            list_input_devices,
            list_windows,
            get_config,
            save_config,
            get_live2d_preview,
            get_timeline,
            get_growth,
            care_pet,
            list_memories,
            create_memory,
            update_memory,
            delete_memory,
            restore_superseded_memory,
            get_memory_overview,
            update_core_profile_slot,
            list_diaries,
            upsert_diary,
            delete_diary,
            list_lorebook,
            upsert_lorebook_entry,
            delete_lorebook_entry,
            list_foresights,
            upsert_foresight,
            set_foresight_status,
            delete_foresight,
            trigger_consolidation_now,
            export_memory_markdown,
            clear_memory,
            run_doctor,
            get_pet_state,
        ])
        .setup(move |app| {
            // Timed diagnostics must not read or overwrite the user's window position.
            if let (None, Some(win)) = (exit_after_ms, app.get_webview_window("main")) {
                track_window_bounds(win);
            }

            let handle = app.handle().clone();
            std::thread::Builder::new()
                .name("meapet-panel-ipc-init".to_string())
                .spawn(move || {
                    let state = handle.state::<PanelIpcState>();
                    let snapshot = match state.connect_or_get(&handle, None) {
                        Ok(client) => client.get_state(DEFAULT_RPC_TIMEOUT).ok(),
                        Err(_) => None,
                    };
                    let info = state.snapshot_connection_info(snapshot);
                    let _ = handle.emit("meapet://ipc-status", info);
                })
                .ok();

            if let Some(ms) = exit_after_ms {
                let exit_handle = app.handle().clone();
                std::thread::Builder::new()
                    .name("meapet-panel-exit-timer".to_string())
                    .spawn(move || {
                        std::thread::sleep(Duration::from_millis(ms));
                        exit_handle.exit(0);
                    })
                    .ok();
            }

            let ep = app.state::<PanelIpcState>().endpoint();
            eprintln!(
                "[meapet-panel] GUI started (endpoint='{ep}', addr='{}')",
                endpoint_to_address(&ep)
            );
            Ok(())
        })
        .run(tauri::generate_context!())
        .map_err(|e| format!("Tauri runtime error: {e}"))
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use meapet_protocol::{make_pong, IpcServer, PanelCommand, PetSnapshot, PetToPanel};

    use super::*;

    #[test]
    fn cli_args_parse_defaults_env_and_smoke_flags() {
        let cfg = parse_cli_args(["--no-console"], Some("meapet-4242".to_string()))
            .expect("parse ok")
            .expect("some cfg");
        assert_eq!(cfg.ipc_endpoint, "meapet-4242");
        assert!(!cfg.smoke_test);
        assert!(cfg.no_console);

        let smoke = parse_cli_args(
            [
                "--ipc-endpoint",
                "custom-ep",
                "--smoke-test",
                "--smoke-ping-count",
                "30",
                "--smoke-chat",
                "你好，Mea！测试中文输入法",
                "--smoke-motion",
                "Angry:0",
                "--exit-after-ms",
                "1500",
            ],
            None,
        )
        .expect("parse smoke")
        .expect("some smoke");
        assert_eq!(smoke.ipc_endpoint, "custom-ep");
        assert!(smoke.smoke_test);
        assert_eq!(smoke.smoke_ping_count, 30);
        assert_eq!(smoke.smoke_chat, "你好，Mea！测试中文输入法");
        assert_eq!(smoke.smoke_motion, "Angry:0");
        assert_eq!(smoke.exit_after_ms, Some(1500));

        assert!(parse_cli_args(["--help"], None).expect("help").is_none());
        assert!(parse_cli_args(["--smoke-ping-count", "0"], None).is_err());
        assert!(parse_cli_args(["--unknown-flag"], None).is_err());
    }

    #[test]
    fn parse_motion_spec_handles_group_and_index() {
        assert_eq!(parse_motion_spec("").unwrap(), None);
        assert_eq!(parse_motion_spec("  ").unwrap(), None);
        assert_eq!(
            parse_motion_spec("Idle:0").unwrap(),
            Some(("Idle".to_string(), 0))
        );
        assert_eq!(
            parse_motion_spec("Angry").unwrap(),
            Some(("Angry".to_string(), 0))
        );
        assert_eq!(
            parse_motion_spec("Tap:2").unwrap(),
            Some(("Tap".to_string(), 2))
        );
        assert!(parse_motion_spec(":0").is_err());
        assert!(parse_motion_spec("Idle:abc").is_err());
    }

    #[test]
    fn latency_stats_computes_percentiles() {
        // Verify nearest-rank indexing across edge and typical sample sizes.
        assert_eq!(nearest_rank_index(1, 50), 0);
        assert_eq!(nearest_rank_index(1, 95), 0);
        assert_eq!(nearest_rank_index(2, 50), 0);
        assert_eq!(nearest_rank_index(2, 95), 1);
        assert_eq!(nearest_rank_index(10, 50), 4);
        assert_eq!(nearest_rank_index(10, 95), 9);
        assert_eq!(nearest_rank_index(20, 50), 9);
        assert_eq!(nearest_rank_index(20, 95), 18);
        assert_eq!(nearest_rank_index(25, 50), 12);
        assert_eq!(nearest_rank_index(25, 95), 23);
        assert_eq!(nearest_rank_index(100, 50), 49);
        assert_eq!(nearest_rank_index(100, 95), 94);

        let stats = compute_latency_stats(vec![0.1, 0.5, 0.2, 0.9, 0.3, 0.4, 0.6, 0.7, 0.8, 1.0]);
        assert_eq!(stats.count, 10);
        assert!((stats.min_ms - 0.1).abs() < 1e-6);
        assert!((stats.max_ms - 1.0).abs() < 1e-6);
        assert!((stats.avg_ms - 0.55).abs() < 1e-3);
        assert!((stats.p50_ms - 0.5).abs() < 1e-6);
        assert!((stats.p95_ms - 1.0).abs() < 1e-6);

        let single = compute_latency_stats(vec![0.42]);
        assert_eq!(single.count, 1);
        assert!((single.p50_ms - 0.42).abs() < 1e-6);
        assert!((single.p95_ms - 0.42).abs() < 1e-6);

        let twenty_five: Vec<f64> = (1..=25).map(|v| v as f64).collect();
        let s25 = compute_latency_stats(twenty_five);
        assert!((s25.p50_ms - 13.0).abs() < 1e-6);
        assert!((s25.p95_ms - 24.0).abs() < 1e-6);
    }

    #[test]
    fn smoke_test_end_to_end_with_local_ipc_server() {
        let ep = format!("panel-test-{}", std::process::id());
        let state = Arc::new(Mutex::new(PetSnapshot {
            render_mode: "png".to_string(),
            window_pos: [100, 120],
            window_size: [420, 560],
            standby_click_through: false,
            last_motion: None,
            last_expression: None,
            last_chat_text: None,
            chat_count: 0,
            ..PetSnapshot::default()
        }));

        let server_state = Arc::clone(&state);
        let server = IpcServer::bind(&ep, move |req| match &req.command {
            PanelCommand::Ping => make_pong(&req),
            PanelCommand::GetState => PetToPanel::StateSnapshot {
                id: req.id,
                state: server_state.lock().unwrap().clone(),
            },
            PanelCommand::SubmitChat {
                text,
                motion_group,
                motion_index,
                ..
            } => {
                let mut guard = server_state.lock().unwrap();
                guard.last_chat_text = Some(text.clone());
                guard.chat_count += 1;
                if let Some(g) = motion_group {
                    guard.last_motion = Some(format!("{g}:{}", motion_index.unwrap_or(0)));
                }
                PetToPanel::CommandAck {
                    id: req.id,
                    ok: true,
                    detail: "已收到中文对话".to_string(),
                    state: guard.clone(),
                }
            }
            PanelCommand::TriggerMotion { group, index } => {
                let mut guard = server_state.lock().unwrap();
                guard.last_motion = Some(format!("{group}:{index}"));
                PetToPanel::CommandAck {
                    id: req.id,
                    ok: true,
                    detail: format!("已触发动作 {group}:{index}"),
                    state: guard.clone(),
                }
            }
            PanelCommand::SetExpression { name } => {
                let mut guard = server_state.lock().unwrap();
                guard.last_expression = Some(name.clone());
                PetToPanel::CommandAck {
                    id: req.id,
                    ok: true,
                    detail: format!("已切换表情 {name}"),
                    state: guard.clone(),
                }
            }
            PanelCommand::SetStandbyClickThrough { enabled } => {
                let mut guard = server_state.lock().unwrap();
                guard.standby_click_through = *enabled;
                PetToPanel::CommandAck {
                    id: req.id,
                    ok: true,
                    detail: "待机穿透状态已更新".to_string(),
                    state: guard.clone(),
                }
            }
            PanelCommand::Shutdown => PetToPanel::CommandAck {
                id: req.id,
                ok: true,
                detail: "shutdown".to_string(),
                state: server_state.lock().unwrap().clone(),
            },
            _ => PetToPanel::JsonResponse {
                id: req.id,
                ok: true,
                detail: "ok".to_string(),
                payload: serde_json::json!({}),
            },
        })
        .expect("bind local test ipc server");

        let cfg = PanelCliConfig {
            ipc_endpoint: ep.clone(),
            smoke_test: true,
            smoke_ping_count: 25,
            smoke_chat: "你好，Mea！测试中文输入法提交".to_string(),
            smoke_motion: "Angry:0".to_string(),
            exit_after_ms: None,
            no_console: false,
        };

        let report = run_smoke_test(&cfg).expect("smoke test succeeds");
        assert!(report.ok);
        assert!(report.chinese_text_preserved);
        assert_eq!(report.ping_benchmark.count, 25);
        assert!(
            report.ping_benchmark.max_ms < 10.0,
            "expected local IPC max latency < 10 ms, got {} ms",
            report.ping_benchmark.max_ms
        );
        assert_eq!(
            report.final_state.last_chat_text.as_deref(),
            Some("你好，Mea！测试中文输入法提交")
        );
        assert_eq!(report.final_state.last_motion.as_deref(), Some("Angry:0"));
        assert_eq!(report.final_state.chat_count, 1);

        drop(server);
    }
}
