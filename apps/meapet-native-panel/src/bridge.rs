//! IPC for the native panel. The transport verifies our executable on the host.
//! Never accept an authentication flag, command or chat text from launch args.
use meapet_protocol::{
    sanitize_endpoint, IpcClient, IpcError, PanelCommand, PetToPanel, ProtocolError,
};
use serde_json::{json, Value};
use std::{
    cell::{Cell, OnceCell},
    env,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, Sender, SyncSender, TrySendError},
        Arc, OnceLock,
    },
    thread,
    time::Duration,
};

pub enum Message {
    Reply(String, String, Result<Value, String>),
    Push(String, Value),
    Show(String),
    Close,
    Disconnected(String),
}

// Keep payloads in the channel. One empty native wake is sufficient for a
// burst of deltas, including when the window is hidden. No polling thread.
#[derive(Default)]
struct Wake {
    post: OnceLock<Box<dyn Fn() -> bool + Send + Sync>>,
    pending: AtomicBool,
}

#[derive(Clone)]
struct Events {
    tx: Sender<Message>,
    wake: Arc<Wake>,
}
impl Events {
    fn send(&self, msg: Message) -> Result<(), mpsc::SendError<Message>> {
        self.tx.send(msg)?;
        self.notify();
        Ok(())
    }
    fn notify(&self) {
        if let Some(post) = self.wake.post.get() {
            if !self.wake.pending.swap(true, Ordering::AcqRel) && !post() {
                self.wake.pending.store(false, Ordering::Release);
            }
        }
    }
}

const DISCONNECTED: &str = "与桌宠的连接已断开，请从桌宠重新打开面板。";
const BUSY: &str = "面板请求较多，这次操作未发送，请稍后重试。";
const START_FAILED: &str = "无法连接桌宠，请从正在运行的桌宠打开面板。";
const CONNECT: Duration = Duration::from_secs(3);

struct Job {
    page: String,
    tag: String,
    cmd: PanelCommand,
}

pub struct Bridge {
    client: Arc<IpcClient>,
    target: String,
    owned: bool,
    disconnected: Cell<bool>,
    stopped: Arc<AtomicBool>,
    tx: Events,
    rx: Receiver<Message>,
    fast: SyncSender<Job>,
    slow: SyncSender<Job>,
    dialogue: OnceCell<Result<SyncSender<Job>, String>>,
}

fn launch_endpoint(
    args: impl Iterator<Item = String>,
    fallback: Option<String>,
) -> Result<String, String> {
    let mut endpoint = fallback.unwrap_or_default();
    let mut args = args;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--ipc-endpoint" => {
                endpoint = args
                    .next()
                    .filter(|s| !s.trim().is_empty() && !s.starts_with("--"))
                    .ok_or(START_FAILED)?
            }
            // A non-interactive probe must never register as a real panel.
            "--smoke-test" => return Err("此入口只支持交互面板。".into()),
            _ => {
                if let Some(value) = arg.strip_prefix("--ipc-endpoint=") {
                    if value.trim().is_empty() {
                        return Err(START_FAILED.into());
                    }
                    endpoint = value.into();
                }
            }
        }
    }
    Ok(sanitize_endpoint(&endpoint))
}

impl Bridge {
    pub fn connect() -> Result<Self, String> {
        let endpoint = launch_endpoint(
            env::args_os()
                .skip(1)
                .map(|v| v.to_string_lossy().into_owned()),
            env::var("MEAPET_IPC_ENDPOINT").ok(),
        )?;
        let owned = env::var("MEAPET_PANEL_OWNER_ENDPOINT").is_ok_and(|owner| owner == endpoint);
        let target = env::var("MEAPET_PANEL_TARGET").unwrap_or_default();
        Self::open(&endpoint, target, owned)
    }

    fn open(endpoint: &str, target: String, owned: bool) -> Result<Self, String> {
        let (tx, rx) = mpsc::channel();
        let tx = Events {
            tx,
            wake: Arc::default(),
        };
        let client = Arc::new(register(endpoint, Some(&tx))?);
        let stopped = Arc::new(AtomicBool::new(false));
        let fast = worker(client.clone(), tx.clone(), stopped.clone(), false)?;
        let slow = worker(client.clone(), tx.clone(), stopped.clone(), true)?;
        Ok(Self {
            client,
            target,
            owned,
            disconnected: Cell::new(false),
            stopped,
            tx,
            rx,
            fast,
            slow,
            dialogue: OnceCell::new(),
        })
    }

    pub fn initial_target(&self) -> String {
        self.target.clone()
    }
    pub fn is_connected(&self) -> bool {
        self.client.is_connected()
    }

    pub fn request(&self, page: &str, tag: &str, cmd: PanelCommand) {
        // A model may take a few seconds. Neither wait behind a memory job
        // nor hold up cancel, status and disable on the interactive pipe.
        let queue = if dialogue_turn(&cmd) {
            match self.dialogue.get_or_init(|| {
                worker(
                    self.client.clone(),
                    self.tx.clone(),
                    self.stopped.clone(),
                    true,
                )
            }) {
                Ok(queue) => queue,
                Err(error) => {
                    let _ =
                        self.tx
                            .send(Message::Reply(page.into(), tag.into(), Err(error.clone())));
                    return;
                }
            }
        } else if background(&cmd) {
            &self.slow
        } else {
            &self.fast
        };
        let job = Job {
            page: page.into(),
            tag: tag.into(),
            cmd,
        };
        let (job, error) = if self.is_connected() {
            match queue.try_send(job) {
                Ok(()) => return,
                Err(TrySendError::Full(job)) => (job, BUSY),
                Err(TrySendError::Disconnected(job)) => (job, DISCONNECTED),
            }
        } else {
            (job, DISCONNECTED)
        };
        let _ = self
            .tx
            .send(Message::Reply(job.page, job.tag, Err(error.into())));
    }

    pub fn on_ready(&self, post: impl Fn() -> bool + Send + Sync + 'static) {
        let _ = self.tx.wake.post.set(Box::new(post));
    }

    pub fn begin_drain(&self) {
        // Clear before reading so a concurrent producer always wakes the next pass.
        self.tx.wake.pending.store(false, Ordering::Release);
    }

    pub fn continue_drain(&self) {
        self.tx.notify();
    }

    pub fn poll(&self) -> Option<Message> {
        if let Ok(msg) = self.rx.try_recv() {
            return Some(msg);
        }
        if !self.is_connected() && !self.disconnected.replace(true) {
            return Some(if self.owned {
                Message::Close
            } else {
                Message::Disconnected(DISCONNECTED.into())
            });
        }
        None
    }
}

impl Drop for Bridge {
    fn drop(&mut self) {
        // Don't wait on a server-side task in a Win32 close handler. Do not
        // dispatch any queued mutations after the window has been destroyed.
        self.stopped.store(true, Ordering::Release);
    }
}

fn register(endpoint: &str, events: Option<&Events>) -> Result<IpcClient, String> {
    let client = IpcClient::connect_with_timeout(endpoint, CONNECT).map_err(|_| START_FAILED)?;
    // The protocol offers both a callback and a receiver for each summon.
    // Use just the callback and do not retain an unread queue of duplicates.
    drop(client.take_show_panel_receiver());
    if let Some(tx) = events {
        let show = tx.clone();
        client.set_show_panel_handler(move |reason| {
            let _ = show.send(Message::Show(reason));
        });
        let push = tx.clone();
        client.set_runtime_event_handler(move |kind, payload| {
            let _ = push.send(Message::Push(kind, payload));
        });
    }
    // Register on every command connection. Only the IPC server may set
    // verified_panel for SubmitChat, ModelRoute, SkillTask and configuration.
    match client.send_command_and_wait_reply(PanelCommand::RegisterPanel, CONNECT) {
        Ok(PetToPanel::Pong { .. }) => Ok(client),
        _ => Err("桌宠未能注册此面板，请重新打开。".into()),
    }
}

fn dialogue_turn(cmd: &PanelCommand) -> bool {
    matches!(cmd, PanelCommand::SkillTask{request} if matches!(request["action"].as_str(),Some("match_chat"|"onebot_confirm")))
}

fn background(cmd: &PanelCommand) -> bool {
    match cmd {
        PanelCommand::TriggerConsolidationNow { .. }
        | PanelCommand::TestOnebotPrivate { .. }
        | PanelCommand::RunDoctor
        | PanelCommand::CheckUpdates
        | PanelCommand::InstallVoicePack { .. }
        | PanelCommand::ClearMemory
        | PanelCommand::TestConnectivity { .. }
        | PanelCommand::ManageControlToken { .. }
        | PanelCommand::TriggerWatchNow { .. }
        | PanelCommand::ExportMemoryMarkdown { .. } => true,
        PanelCommand::ManagePlugin { action, .. } => matches!(action.as_str(), "online" | "update"),
        PanelCommand::ModelRoute { request } => matches!(
            request["action"].as_str(),
            Some("context_window" | "list_local_models" | "provider_catalog")
        ),
        PanelCommand::SkillTask { request } => match request["action"].as_str() {
            Some("mcp_set_enabled") => request["enabled"] == true,
            Some(
                "mcp_add" | "mcp_refresh" | "mcp_prepare" | "mcp_confirm" | "mcp_test"
                | "mcp_discover" | "onebot_confirm",
            ) => true,
            _ => false,
        },
        _ => false,
    }
}

fn timeout(cmd: &PanelCommand) -> Duration {
    Duration::from_secs(match cmd {
        PanelCommand::TriggerConsolidationNow { .. } => {
            2 * meapet_config::MODEL_REPLY_MAX_SECONDS + 60
        }
        PanelCommand::TestConnectivity { target }
            if matches!(target.as_str(), "tts" | "tts_audition") =>
        {
            615
        }
        PanelCommand::InstallVoicePack { .. } => 600,
        PanelCommand::ManageControlToken { .. } | PanelCommand::TriggerWatchNow { .. } => 180,
        // The host enforces the configured reply limit. Allow separate time
        // for the OneBot receipt and IPC without imposing a second short cap.
        PanelCommand::TestOnebotPrivate { .. } => meapet_config::MODEL_REPLY_MAX_SECONDS + 60,
        // A preflight can select a tool, then compose one message or
        // follow-up. The per-model budget applies separately to each.
        _ if dialogue_turn(cmd) => 2 * meapet_config::MODEL_REPLY_MAX_SECONDS + 60,
        PanelCommand::SkillTask { .. } | PanelCommand::ManagePlugin { .. } => 65,
        _ if background(cmd) => 65,
        _ => 15,
    })
}

// The server runs requests sequentially per pipe. Long settings jobs and
// conversational turns each open a separate pipe on first use.
// Pushes are consumed exclusively by the primary connection.
fn worker(
    primary: Arc<IpcClient>,
    out: Events,
    stopped: Arc<AtomicBool>,
    slow: bool,
) -> Result<SyncSender<Job>, String> {
    let (tx, jobs) = mpsc::sync_channel::<Job>(if slow { 8 } else { 24 });
    let name = if slow {
        "panel-ipc-background"
    } else {
        "panel-ipc"
    };
    thread::Builder::new()
        .name(name.into())
        .spawn(move || {
            let mut secondary: Option<IpcClient> = None;
            for job in jobs {
                if stopped.load(Ordering::Acquire) {
                    break;
                }
                let result = (|| {
                    if !primary.is_connected() {
                        return Err(DISCONNECTED.into());
                    }
                    let client = if slow {
                        if !secondary.as_ref().is_some_and(IpcClient::is_connected) {
                            secondary = Some(register(primary.endpoint(), None)?);
                        }
                        secondary.as_ref().ok_or(DISCONNECTED)?
                    } else {
                        &primary
                    };
                    if stopped.load(Ordering::Acquire) || !primary.is_connected() {
                        return Err(DISCONNECTED.into());
                    }
                    let limit = timeout(&job.cmd);
                    let settings_save = job.page == "settings"
                        && matches!(job.cmd, PanelCommand::SaveConfig { .. });
                    // A timeout can occur after dispatch. Never replay a mutation.
                    let reply = client
                        .send_command_and_wait_reply(job.cmd, limit)
                        .map_err(transport_error)?;
                    if settings_save {
                        return decode_settings_save(reply);
                    }
                    decode(reply)
                })();
                if out.send(Message::Reply(job.page, job.tag, result)).is_err() {
                    break;
                }
            }
        })
        .map_err(|_| "无法启动面板通信线程。")?;
    Ok(tx)
}

fn transport_error(error: IpcError) -> String {
    match error {
        IpcError::Timeout => "等待桌宠回复超时，操作可能仍在进行，请先检查结果。",
        IpcError::Disconnected | IpcError::Io(_) => DISCONNECTED,
        IpcError::Protocol(ProtocolError::FrameTooLarge { .. }) => {
            "内容过大，未发送。请减少附件或文字。"
        }
        _ => "无法读取桌宠回复，请检查版本是否一致。",
    }
    .into()
}

fn safe_error(detail: String) -> String {
    let text = detail.trim();
    let lower = text.to_ascii_lowercase();
    if text.is_empty()
        || text.chars().count() > 260
        || text.chars().any(char::is_control)
        || text.contains(['{', '}', '\\', '/'])
        || [
            "bearer ",
            "api_key",
            "password",
            "sk-",
            "token=",
            "apikey",
            "authorization:",
        ]
        .iter()
        .any(|k| lower.contains(k))
    {
        return "操作未完成，请检查相关设置。".into();
    }
    text.into()
}

// V4 validation messages can contain URLs, variables or local paths. Convert
// known failures to fixed identifiers before the generic redactor drops them.
fn decode_settings_save(reply: PetToPanel) -> Result<Value, String> {
    if let PetToPanel::JsonResponse {
        ok: true, detail, ..
    } = &reply
    {
        if matches!(
            detail.as_str(),
            "onebot_listening" | "onebot_busy" | "onebot_interface" | "onebot_not_listening"
        ) {
            let notice = detail.clone();
            let config = decode(reply)?;
            return Ok(json!({"saved_settings":config, "reverse_status":notice}));
        }
    }
    if let PetToPanel::JsonResponse {
        ok: false, detail, ..
    }
    | PetToPanel::CommandAck {
        ok: false, detail, ..
    } = &reply
    {
        if let Some(keys) = crate::settings::save_error::classify(detail) {
            return Err(keys);
        }
    }
    decode(reply)
}

fn decode(reply: PetToPanel) -> Result<Value, String> {
    match reply {
        PetToPanel::JsonResponse {
            ok: false, detail, ..
        }
        | PetToPanel::CommandAck {
            ok: false, detail, ..
        } => Err(safe_error(detail)),
        PetToPanel::JsonResponse { payload, .. } => Ok(payload),
        PetToPanel::CommandAck { state, detail, .. } => Ok(json!({"detail":detail,"state":state})),
        other => serde_json::to_value(other).map_err(|_| "无法读取桌宠回复。".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wake_coalesces_messages_without_dropping_or_reordering_them() {
        let (tx, rx) = mpsc::channel();
        let out = Events {
            tx,
            wake: Arc::default(),
        };
        let (signal, signals) = mpsc::channel();
        assert!(out
            .wake
            .post
            .set(Box::new(move || signal.send(()).is_ok()))
            .is_ok());
        for i in 0..257 {
            out.send(Message::Show(i.to_string())).unwrap();
        }
        assert_eq!(signals.try_iter().count(), 1);
        out.wake.pending.store(false, Ordering::Release);
        out.send(Message::Show("257".into())).unwrap();
        assert_eq!(signals.try_iter().count(), 1);
        for i in 0..258 {
            assert!(matches!(rx.try_recv(), Ok(Message::Show(s)) if s == i.to_string()));
        }
    }
    use meapet_protocol::{make_pong, IpcServer};

    #[test]
    fn model_reply_wait_has_no_earlier_ipc_deadline_and_cancel_stays_fast() {
        for action in ["match_chat", "onebot_confirm", "onebot_stop_reply"] {
            let cmd = PanelCommand::SkillTask {
                request: json!({"action":action}),
            };
            if action == "onebot_stop_reply" {
                assert!(!background(&cmd) && !dialogue_turn(&cmd));
            } else {
                assert!(dialogue_turn(&cmd));
                assert!(timeout(&cmd).as_secs() > meapet_config::MODEL_REPLY_MAX_SECONDS);
            }
        }
    }

    #[test]
    fn onebot_save_decodes_paths_and_credentials_as_static_fields_only() {
        let failed = |detail: &str| PetToPanel::JsonResponse {
            id: 1,
            ok: false,
            detail: detail.into(),
            payload: Value::Null,
        };
        let raw = "onebot.forward_ws.url 必须是合法的 ws:// 或 wss:// 地址。。onebot.reverse_ws.access_token 引用的环境变量 '${SYNTHETIC_PRIVATE}' 未设置。";
        assert_eq!(
            decode_settings_save(failed(raw)).unwrap_err(),
            "onebot.forward_ws.url\nonebot.reverse_ws.access_token"
        );
        assert_eq!(
            decode(failed(raw)).unwrap_err(),
            "操作未完成，请检查相关设置。"
        );
        assert_eq!(
            decode_settings_save(failed(
                "failed to atomically replace config 'C:\\synthetic\\onebot.json': denied"
            ))
            .unwrap_err(),
            "failed to atomically replace config"
        );
        assert_eq!(
            decode_settings_save(failed(
                "onebot.hub.push_urls 包含非法的 http(s) 地址: https://private.test/?token=fake"
            ))
            .unwrap_err(),
            "onebot.hub.push_urls"
        );
    }

    #[test]
    fn mcp_discovery_cannot_queue_ahead_of_cancellation_or_disable() {
        for (action, enabled, expected) in [
            ("mcp_add", true, true),
            ("mcp_refresh", true, true),
            ("mcp_set_enabled", true, true),
            ("mcp_set_enabled", false, false),
            ("mcp_list", true, false),
            ("mcp_cancel", true, false),
            ("mcp_status", true, false),
            ("match_chat", true, false),
        ] {
            let cmd = PanelCommand::SkillTask {
                request: json!({"action":action,"enabled":enabled}),
            };
            assert_eq!(background(&cmd), expected, "{action} enabled={enabled}");
            assert_eq!(dialogue_turn(&cmd), action == "match_chat");
        }
    }

    #[test]
    fn launch_and_reply_shapes() {
        let args = ["--no-console", "--ipc-endpoint", "isolated"]
            .into_iter()
            .map(String::from);
        assert_eq!(
            launch_endpoint(args, Some("older".into())).unwrap(),
            "isolated"
        );
        assert!(launch_endpoint(["--smoke-test".into()].into_iter(), None).is_err());
        let ack = PetToPanel::CommandAck {
            id: 1,
            ok: true,
            state: Default::default(),
            detail: "accepted".into(),
        };
        let payload = decode(ack).unwrap();
        assert_eq!(payload["detail"], "accepted");
        assert!(payload["state"].is_object());
        let err = PetToPanel::JsonResponse {
            id: 1,
            ok: false,
            detail: "用途已关闭".into(),
            payload: json!({"unused":true}),
        };
        assert_eq!(decode(err).unwrap_err(), "用途已关闭");
        assert!(!safe_error(r"C:\private\path".into()).contains("private"));
    }

    #[test]
    fn registered_pair_delivers_once_and_keeps_chat_live_during_consolidation() {
        let name = format!(
            "native-test-{}-{}",
            std::process::id(),
            meapet_protocol::unix_nanos_now()
        );
        let (started, waiting) = mpsc::channel();
        let (resume, gate) = mpsc::channel();
        let gate = std::sync::Mutex::new(gate);
        let host = IpcServer::bind(&name, move |req| {
            if matches!(req.command, PanelCommand::Ping) {
                return make_pong(&req);
            }
            if matches!(req.command, PanelCommand::TriggerConsolidationNow { .. }) {
                let _ = started.send(());
                let _ = gate.lock().unwrap().recv_timeout(Duration::from_secs(8));
            }
            PetToPanel::JsonResponse {
                id: req.id,
                ok: true,
                detail: "ok".into(),
                payload: json!({"value":42}),
            }
        })
        .unwrap();
        let bridge = Bridge::open(&name, "open_timeline".into(), true).unwrap();
        assert_eq!(bridge.initial_target(), "open_timeline");
        bridge.request(
            "memory",
            "long",
            PanelCommand::TriggerConsolidationNow { scope: None },
        );
        waiting.recv_timeout(CONNECT).unwrap();
        host.broadcast_show_panel("open_settings");
        host.broadcast_runtime_event("delta", json!("demo"));
        bridge.request(
            "chat",
            "quick",
            PanelCommand::GetTimeline { limit: Some(1) },
        );
        let next = || bridge.rx.recv_timeout(CONNECT).unwrap();
        assert!(matches!(next(), Message::Show(reason) if reason=="open_settings"));
        assert!(matches!(next(), Message::Push(kind, value) if kind=="delta" && value=="demo"));
        assert!(
            matches!(next(), Message::Reply(page,tag,Ok(data)) if page=="chat" && tag=="quick" && data["value"]==42)
        );
        bridge.request(
            "chat",
            "match",
            PanelCommand::SkillTask {
                request: json!({"action":"match_chat","text":"模拟输入"}),
            },
        );
        // Only the packaged panel can issue privileged commands. The privileged
        // command must return promptly but must not reach the host handler.
        assert!(
            matches!(next(), Message::Reply(page,tag,Err(e)) if page=="chat" && tag=="match" && e=="此操作需要本机控制面板确认。")
        );
        // Exercise the same lane with a permitted request while the other
        // secondary connection is still waiting on the memory operation.
        bridge
            .dialogue
            .get()
            .unwrap()
            .as_ref()
            .unwrap()
            .send(Job {
                page: "chat".into(),
                tag: "independent".into(),
                cmd: PanelCommand::GetTimeline { limit: Some(1) },
            })
            .unwrap();
        assert!(
            matches!(next(), Message::Reply(page,tag,Ok(data)) if page=="chat" && tag=="independent" && data["value"]==42)
        );
        resume.send(()).unwrap();
        assert!(matches!(next(), Message::Reply(page,tag,Ok(_)) if page=="memory" && tag=="long"));
        host.shutdown();
        let until = std::time::Instant::now() + CONNECT;
        while bridge.is_connected() && std::time::Instant::now() < until {
            thread::sleep(Duration::from_millis(5));
        }
        assert!(matches!(bridge.poll(), Some(Message::Close)));
        assert!(bridge.poll().is_none());
    }

    #[test]
    fn install_voice_pack_uses_background_lane_with_bounded_long_timeout() {
        let cmd = PanelCommand::InstallVoicePack {
            preset: "aishell3_onnx".into(),
        };
        assert!(background(&cmd));
        assert!(!dialogue_turn(&cmd));
        assert!(timeout(&cmd) >= Duration::from_secs(600));
    }

    #[test]
    fn clear_memory_uses_background_lane_with_bounded_timeout() {
        let cmd = PanelCommand::ClearMemory;
        assert!(background(&cmd));
        assert!(!dialogue_turn(&cmd));
        assert_eq!(timeout(&cmd), Duration::from_secs(65));
    }
}
