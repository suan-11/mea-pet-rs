//! Local zero-async-bloat IPC transport:
//! - **Windows**: Native Win32 full-duplex overlapped Named Pipe (`\\.\pipe\meapet-ipc-<endpoint>`)
//! - **Unix (Linux/macOS)**: Unix domain socket (`$XDG_RUNTIME_DIR/meapet-ipc-<endpoint>.sock`, fallback `/tmp/...`, `0o600`)
//!
//! Uses bounded NDJSON line framing ([`MAX_IPC_FRAME_BYTES`] = 64 KiB) with request-ID correlation
//! so unsolicited [`PetToPanel::ShowPanel`] notifications never collide with request-reply traffic.

use std::collections::HashMap;
use std::error::Error;
use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::messages::{
    decode_frame, encode_frame, unix_nanos_now, PanelCommand, PanelToPet, PetSnapshot, PetToPanel,
    ProtocolError, MAX_IPC_FRAME_BYTES,
};

/// Errors produced by [`IpcServer`] and [`IpcClient`].
#[derive(Debug)]
pub enum IpcError {
    InvalidEndpoint(String),
    Timeout,
    Disconnected,
    UnexpectedReply(String),
    Protocol(ProtocolError),
    Io(std::io::Error),
}

impl fmt::Display for IpcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            IpcError::InvalidEndpoint(msg) => write!(f, "invalid IPC endpoint: {msg}"),
            IpcError::Timeout => write!(f, "IPC operation timed out"),
            IpcError::Disconnected => write!(f, "IPC peer disconnected"),
            IpcError::UnexpectedReply(msg) => write!(f, "unexpected IPC reply: {msg}"),
            IpcError::Protocol(e) => write!(f, "{e}"),
            IpcError::Io(e) => write!(f, "IPC I/O error: {e}"),
        }
    }
}

impl Error for IpcError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            IpcError::Protocol(e) => Some(e),
            IpcError::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<ProtocolError> for IpcError {
    fn from(e: ProtocolError) -> Self {
        IpcError::Protocol(e)
    }
}

impl From<std::io::Error> for IpcError {
    fn from(e: std::io::Error) -> Self {
        IpcError::Io(e)
    }
}

/// Sanitizes an endpoint name to safe `[A-Za-z0-9_-]` characters (max 64 bytes).
pub fn sanitize_endpoint(endpoint: &str) -> String {
    let trimmed = endpoint.trim();
    if trimmed.is_empty() {
        return "default".to_string();
    }
    let mut out = String::with_capacity(trimmed.len().min(64));
    for ch in trimmed.chars() {
        if out.len() >= 64 {
            break;
        }
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    if out.is_empty() {
        "default".to_string()
    } else {
        out
    }
}

/// Returns the default per-process IPC endpoint name (`meapet-<pid>`).
pub fn default_endpoint_for_pid(pid: u32) -> String {
    format!("meapet-{pid}")
}

/// Maps a logical endpoint name to the platform-specific local IPC address:
/// - Windows: `\\.\pipe\meapet-ipc-<sanitized>`
/// - Unix: `$XDG_RUNTIME_DIR/meapet-ipc-<sanitized>.sock` (fallback `/tmp/...`)
pub fn endpoint_to_address(endpoint: &str) -> String {
    let clean = sanitize_endpoint(endpoint);
    #[cfg(windows)]
    {
        format!(r"\\.\pipe\meapet-ipc-{clean}")
    }
    #[cfg(unix)]
    {
        let base = std::env::var("XDG_RUNTIME_DIR")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .unwrap_or_else(|| format!("/tmp/meapet-ipc-{}", unsafe { libc::geteuid() }));
        let trimmed = base.trim_end_matches('/');
        format!("{trimmed}/meapet-ipc-{clean}.sock")
    }
}

/// Measured round-trip response from [`IpcClient::ping`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PingReply {
    pub id: u64,
    pub sent_unix_nanos: u64,
    pub pet_recv_unix_nanos: u64,
    pub rtt: Duration,
}

/// Bounded line accumulator over raw transport chunk reads.
struct BoundedLineReader {
    buf: Vec<u8>,
}

impl BoundedLineReader {
    fn new() -> Self {
        Self {
            buf: Vec::with_capacity(4096),
        }
    }

    fn read_line<F>(&mut self, mut read_chunk: F) -> Result<Option<Vec<u8>>, IpcError>
    where
        F: FnMut(&mut [u8]) -> Result<usize, IpcError>,
    {
        let max_with_nl = MAX_IPC_FRAME_BYTES + 2;
        let mut scratch = [0u8; 4096];

        loop {
            if let Some(nl_pos) = self.buf.iter().position(|&b| b == b'\n') {
                let take = nl_pos + 1;
                let line: Vec<u8> = self.buf.drain(..take).collect();
                if line.len() > max_with_nl {
                    return Err(IpcError::Protocol(ProtocolError::FrameTooLarge {
                        len: line.len(),
                        max: MAX_IPC_FRAME_BYTES,
                    }));
                }
                return Ok(Some(line));
            }

            if self.buf.len() > max_with_nl {
                self.buf.clear();
                return Err(IpcError::Protocol(ProtocolError::FrameTooLarge {
                    len: max_with_nl + 1,
                    max: MAX_IPC_FRAME_BYTES,
                }));
            }

            let n = read_chunk(&mut scratch)?;
            if n == 0 {
                if self.buf.is_empty() {
                    return Ok(None);
                }
                let rest = std::mem::take(&mut self.buf);
                return Ok(Some(rest));
            }
            self.buf.extend_from_slice(&scratch[..n]);
        }
    }
}

type ShowPanelCallback = Arc<dyn Fn(String) + Send + Sync>;
type RuntimeEventCallback = Arc<dyn Fn(String, serde_json::Value) + Send + Sync>;

struct ClientWriterSlot {
    id: u64,
    is_panel: bool,
    writer: Arc<Mutex<platform::TransportWriter>>,
}

/// Local IPC server hosted by `meapet-pet-window`.
///
/// Accepts multiple sequential or concurrent clients (e.g. persistent Tauri panel +
/// one-shot CLI probes) and supports unsolicited [`Self::broadcast_show_panel`] pushes.
pub struct IpcServer {
    endpoint: String,
    address: String,
    stop: Arc<platform::StopSignal>,
    clients: Arc<Mutex<Vec<ClientWriterSlot>>>,
    worker_joins: Arc<Mutex<Vec<JoinHandle<()>>>>,
    accept_join: Option<JoinHandle<()>>,
}

impl IpcServer {
    /// Binds the local IPC endpoint and spawns the background acceptor thread.
    ///
    /// The underlying pipe/socket is created synchronously before returning so an
    /// immediate [`IpcClient::connect`] succeeds without a startup race.
    pub fn bind<F>(endpoint: &str, handler: F) -> Result<Self, IpcError>
    where
        F: Fn(PanelToPet) -> PetToPanel + Send + Sync + 'static,
    {
        let clean = sanitize_endpoint(endpoint);
        let address = endpoint_to_address(&clean);
        let stop = Arc::new(platform::StopSignal::new()?);
        let listener = platform::TransportListener::bind(&address)?;

        let clients: Arc<Mutex<Vec<ClientWriterSlot>>> = Arc::new(Mutex::new(Vec::new()));
        let worker_joins: Arc<Mutex<Vec<JoinHandle<()>>>> = Arc::new(Mutex::new(Vec::new()));
        let handler = Arc::new(handler);

        let accept_stop = Arc::clone(&stop);
        let accept_clients = Arc::clone(&clients);
        let accept_workers = Arc::clone(&worker_joins);
        let accept_join = thread::Builder::new()
            .name("meapet-ipc-accept".to_string())
            .spawn(move || {
                let mut next_client_id = 1u64;
                while !accept_stop.is_stopped() {
                    match listener.accept(&accept_stop) {
                        Ok(Some((reader, writer))) => {
                            let client_id = next_client_id;
                            next_client_id = next_client_id.wrapping_add(1);
                            let writer_arc = Arc::new(Mutex::new(writer));
                            {
                                let mut guard =
                                    accept_clients.lock().unwrap_or_else(|e| e.into_inner());
                                guard.push(ClientWriterSlot {
                                    id: client_id,
                                    is_panel: false,
                                    writer: Arc::clone(&writer_arc),
                                });
                            }

                            let w_clients = Arc::clone(&accept_clients);
                            let w_handler = Arc::clone(&handler);
                            let w_stop = Arc::clone(&accept_stop);
                            let handle = thread::Builder::new()
                                .name(format!("meapet-ipc-client-{client_id}"))
                                .spawn(move || {
                                    run_server_client_loop(
                                        client_id, reader, writer_arc, w_clients, w_handler, w_stop,
                                    );
                                });
                            if let Ok(jh) = handle {
                                let mut joins =
                                    accept_workers.lock().unwrap_or_else(|e| e.into_inner());
                                joins.retain(|h| !h.is_finished());
                                joins.push(jh);
                            }
                        }
                        Ok(None) => break,
                        Err(_) => {
                            if accept_stop.is_stopped() {
                                break;
                            }
                            thread::sleep(Duration::from_millis(10));
                        }
                    }
                }
            })?;

        Ok(Self {
            endpoint: clean,
            address,
            stop,
            clients,
            worker_joins,
            accept_join: Some(accept_join),
        })
    }

    /// Returns the sanitized logical endpoint name.
    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }

    /// Returns the platform-specific pipe path or Unix socket path.
    pub fn address(&self) -> &str {
        &self.address
    }

    /// Returns the current number of active connected clients.
    pub fn connected_clients(&self) -> usize {
        self.clients.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    /// Sends a [`PetToPanel::ShowPanel`] notification to registered GUI panels only.
    ///
    /// Returns the number of clients that successfully received the notification.
    pub fn broadcast_show_panel(&self, reason: impl Into<String>) -> usize {
        self.broadcast_push(&PetToPanel::ShowPanel {
            reason: reason.into(),
        })
    }

    /// Sends an unsolicited [`PetToPanel::RuntimeEvent`] notification to every connected client.
    ///
    /// Returns the number of clients that successfully received the notification.
    pub fn broadcast_runtime_event(
        &self,
        event_kind: impl Into<String>,
        payload: serde_json::Value,
    ) -> usize {
        self.broadcast_push(&PetToPanel::RuntimeEvent {
            event_kind: event_kind.into(),
            payload,
        })
    }

    fn broadcast_push(&self, msg: &PetToPanel) -> usize {
        let frame = match encode_frame(msg) {
            Ok(bytes) => bytes,
            Err(_) => return 0,
        };

        let snapshot: Vec<(u64, Arc<Mutex<platform::TransportWriter>>)> = {
            let guard = self.clients.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .iter()
                .filter(|slot| slot.is_panel || !matches!(msg, PetToPanel::ShowPanel { .. }))
                .map(|slot| (slot.id, Arc::clone(&slot.writer)))
                .collect()
        };

        let mut delivered = 0usize;
        let mut dead_ids = Vec::new();
        for (id, writer_arc) in snapshot {
            let mut writer = writer_arc.lock().unwrap_or_else(|e| e.into_inner());
            if writer.write_all(&frame, &self.stop).is_ok() {
                delivered += 1;
            } else {
                dead_ids.push(id);
            }
        }

        if !dead_ids.is_empty() {
            let mut guard = self.clients.lock().unwrap_or_else(|e| e.into_inner());
            guard.retain(|slot| !dead_ids.contains(&slot.id));
        }

        delivered
    }

    /// Signals the acceptor and all client worker threads to stop cleanly.
    pub fn shutdown(&self) {
        self.stop.signal();
        let writers: Vec<Arc<Mutex<platform::TransportWriter>>> = {
            let guard = self.clients.lock().unwrap_or_else(|e| e.into_inner());
            guard.iter().map(|slot| Arc::clone(&slot.writer)).collect()
        };
        for w in writers {
            let guard = w.lock().unwrap_or_else(|e| e.into_inner());
            guard.shutdown_peer();
        }
    }
}

impl Drop for IpcServer {
    fn drop(&mut self) {
        self.shutdown();
        if let Some(jh) = self.accept_join.take() {
            let _ = jh.join();
        }
        let joins: Vec<JoinHandle<()>> = {
            let mut guard = self.worker_joins.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut *guard)
        };
        for jh in joins {
            let _ = jh.join();
        }
        self.clients
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }
}

fn run_server_client_loop(
    client_id: u64,
    mut reader: platform::TransportReader,
    writer_arc: Arc<Mutex<platform::TransportWriter>>,
    clients: Arc<Mutex<Vec<ClientWriterSlot>>>,
    handler: Arc<dyn Fn(PanelToPet) -> PetToPanel + Send + Sync>,
    stop: Arc<platform::StopSignal>,
) {
    let mut interactive = false;
    let mut line_reader = BoundedLineReader::new();
    while !stop.is_stopped() {
        let line = match line_reader.read_line(|buf| reader.read_chunk(buf, &stop)) {
            Ok(Some(line)) => line,
            Ok(None) => break,
            Err(_) => break,
        };
        let mut req: PanelToPet = match decode_frame(&line) {
            Ok(msg) => msg,
            Err(_) => continue,
        };
        let privileged = matches!(
            &req.command,
            PanelCommand::SkillTask { .. }
                | PanelCommand::TestOnebotPrivate { .. }
                | PanelCommand::ModelRoute { .. }
                | PanelCommand::SaveConfig { .. }
                | PanelCommand::InstallVoicePack { .. }
                | PanelCommand::ClearMemory
                | PanelCommand::SubmitChat { route: Some(_), .. }
        ) || matches!(&req.command, PanelCommand::ManagePlugin { action, .. }
                if matches!(action.as_str(), "approve_cli" | "install_cli_template"
                    | "bridge_enable" | "bridge_disable"));
        // RegisterPanel is only a UI visibility hint. Neither that message nor a
        // caller-supplied "source" grants access to the task/approval surface.
        // Plugin inventories are public to existing local readers, but only
        // authenticated interactive panels get the owner's bridge state.
        let can_include_owner = matches!(
            &req.command,
            PanelCommand::SubmitChat { .. } | PanelCommand::ManagePlugin { .. }
        );
        let panel = (privileged || (can_include_owner && interactive)) && reader.is_panel_process();
        // The panel's command-line smoke tester uses the same executable, but
        // never registers an interactive connection. It cannot spend grants.
        req.verified_panel = panel && interactive;
        let reply = if privileged && !panel {
            PetToPanel::JsonResponse {
                id: req.id,
                ok: false,
                detail: "此操作需要本机控制面板确认。".into(),
                payload: serde_json::json!({}),
            }
        } else if matches!(req.command, PanelCommand::RegisterPanel) {
            interactive = true;
            // A CLI probe is not a window and must not prevent the first GUI launch.
            let mut guard = clients.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(slot) = guard.iter_mut().find(|slot| slot.id == client_id) {
                slot.is_panel = true;
            }
            make_pong(&req)
        } else {
            handler(req)
        };
        let encoded = match encode_frame(&reply) {
            Ok(bytes) => bytes,
            Err(_) => continue,
        };
        let mut writer = writer_arc.lock().unwrap_or_else(|e| e.into_inner());
        if writer.write_all(&encoded, &stop).is_err() {
            break;
        }
    }

    let mut guard = clients.lock().unwrap_or_else(|e| e.into_inner());
    guard.retain(|slot| slot.id != client_id);
}

/// Full-duplex local IPC client used by `meapet-panel` (and CLI/smoke probes).
///
/// A dedicated reader thread correlates request-reply frames by `id` while forwarding
/// unsolicited [`PetToPanel::ShowPanel`] pushes to an optional handler or channel.
pub struct IpcClient {
    endpoint: String,
    address: String,
    writer: Mutex<platform::TransportWriter>,
    stop: Arc<platform::StopSignal>,
    connected: Arc<AtomicBool>,
    next_id: AtomicU64,
    pending: Arc<Mutex<HashMap<u64, mpsc::Sender<PetToPanel>>>>,
    show_panel_cb: Arc<Mutex<Option<ShowPanelCallback>>>,
    show_panel_rx: Mutex<Option<mpsc::Receiver<String>>>,
    runtime_event_cb: Arc<Mutex<Option<RuntimeEventCallback>>>,
    reader_join: Option<JoinHandle<()>>,
}

impl IpcClient {
    /// Connects to `endpoint` with a default 500 ms retry window.
    pub fn connect(endpoint: &str) -> Result<Self, IpcError> {
        Self::connect_with_timeout(endpoint, Duration::from_millis(500))
    }

    /// Connects to `endpoint`, retrying brief `PIPE_BUSY` / startup races up to `timeout`.
    pub fn connect_with_timeout(endpoint: &str, timeout: Duration) -> Result<Self, IpcError> {
        let clean = sanitize_endpoint(endpoint);
        let address = endpoint_to_address(&clean);
        let started = Instant::now();
        let (reader, writer) = platform::connect_client(&address, timeout)?;

        let stop = Arc::new(platform::StopSignal::new()?);
        let connected = Arc::new(AtomicBool::new(true));
        let pending: Arc<Mutex<HashMap<u64, mpsc::Sender<PetToPanel>>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let show_panel_cb: Arc<Mutex<Option<ShowPanelCallback>>> = Arc::new(Mutex::new(None));
        let (show_tx, show_rx) = mpsc::channel::<String>();
        let runtime_event_cb: Arc<Mutex<Option<RuntimeEventCallback>>> = Arc::new(Mutex::new(None));

        let r_stop = Arc::clone(&stop);
        let r_connected = Arc::clone(&connected);
        let r_pending = Arc::clone(&pending);
        let r_cb = Arc::clone(&show_panel_cb);
        let r_ev_cb = Arc::clone(&runtime_event_cb);

        let reader_join = thread::Builder::new()
            .name("meapet-ipc-client-rx".to_string())
            .spawn(move || {
                run_client_reader_loop(
                    reader,
                    r_stop,
                    r_connected,
                    r_pending,
                    r_cb,
                    show_tx,
                    r_ev_cb,
                );
            })?;

        let client = Self {
            endpoint: clean,
            address,
            writer: Mutex::new(writer),
            stop,
            connected,
            next_id: AtomicU64::new(1),
            pending,
            show_panel_cb,
            show_panel_rx: Mutex::new(Some(show_rx)),
            runtime_event_cb,
            reader_join: Some(reader_join),
        };
        // Opening a named pipe can succeed before the host has started its reader.
        // Confirm that the peer speaks our protocol within the original connect
        // budget before publishing the client to the panel.
        client.ping(
            timeout
                .checked_sub(started.elapsed())
                .ok_or(IpcError::Timeout)?,
        )?;
        Ok(client)
    }

    /// Returns the sanitized logical endpoint name.
    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }

    /// Returns the resolved Named Pipe or Unix socket address.
    pub fn address(&self) -> &str {
        &self.address
    }

    /// Returns `true` while the background reader sees an open connection.
    pub fn is_connected(&self) -> bool {
        self.connected.load(Ordering::Acquire)
    }

    /// Registers a callback invoked immediately on the reader thread when `ShowPanel` arrives.
    pub fn set_show_panel_handler<F>(&self, handler: F)
    where
        F: Fn(String) + Send + Sync + 'static,
    {
        let mut guard = self.show_panel_cb.lock().unwrap_or_else(|e| e.into_inner());
        *guard = Some(Arc::new(handler));
    }

    /// Registers a callback invoked immediately on the reader thread when `RuntimeEvent` arrives.
    pub fn set_runtime_event_handler<F>(&self, handler: F)
    where
        F: Fn(String, serde_json::Value) + Send + Sync + 'static,
    {
        let mut guard = self
            .runtime_event_cb
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        *guard = Some(Arc::new(handler));
    }

    /// Takes the receiver channel for incoming `ShowPanel` reasons (can be called once).
    pub fn take_show_panel_receiver(&self) -> Option<mpsc::Receiver<String>> {
        self.show_panel_rx
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
    }

    /// Sends a command and waits up to `timeout` for the correlated [`PetToPanel`] reply.
    pub fn send_command_and_wait_reply(
        &self,
        command: PanelCommand,
        timeout: Duration,
    ) -> Result<PetToPanel, IpcError> {
        if !self.is_connected() {
            return Err(IpcError::Disconnected);
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let msg = PanelToPet::new(id, command);
        let encoded = encode_frame(&msg)?;

        let (tx, rx) = mpsc::channel();
        {
            let mut guard = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            guard.insert(id, tx);
        }

        let write_res = {
            let mut writer = self.writer.lock().unwrap_or_else(|e| e.into_inner());
            writer.write_all(&encoded, &self.stop)
        };
        if let Err(err) = write_res {
            self.pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&id);
            return Err(err);
        }

        match rx.recv_timeout(timeout) {
            Ok(reply) => Ok(reply),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                self.pending
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&id);
                Err(IpcError::Timeout)
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                self.pending
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&id);
                Err(IpcError::Disconnected)
            }
        }
    }

    /// Convenience helper sending `PanelCommand::Ping` and measuring monotonic round-trip latency.
    pub fn ping(&self, timeout: Duration) -> Result<PingReply, IpcError> {
        let start = Instant::now();
        match self.send_command_and_wait_reply(PanelCommand::Ping, timeout)? {
            PetToPanel::Pong {
                id,
                sent_unix_nanos,
                pet_recv_unix_nanos,
            } => Ok(PingReply {
                id,
                sent_unix_nanos,
                pet_recv_unix_nanos,
                rtt: start.elapsed(),
            }),
            other => Err(IpcError::UnexpectedReply(format!(
                "expected Pong, got {other:?}"
            ))),
        }
    }

    /// Convenience helper sending `PanelCommand::GetState`.
    pub fn get_state(&self, timeout: Duration) -> Result<PetSnapshot, IpcError> {
        match self.send_command_and_wait_reply(PanelCommand::GetState, timeout)? {
            PetToPanel::StateSnapshot { state, .. } | PetToPanel::CommandAck { state, .. } => {
                Ok(state)
            }
            other => Err(IpcError::UnexpectedReply(format!(
                "expected StateSnapshot, got {other:?}"
            ))),
        }
    }
}

impl Drop for IpcClient {
    fn drop(&mut self) {
        self.stop.signal();
        {
            let writer = self.writer.lock().unwrap_or_else(|e| e.into_inner());
            writer.shutdown_peer();
        }
        if let Some(jh) = self.reader_join.take() {
            let _ = jh.join();
        }
        self.pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }
}

fn run_client_reader_loop(
    mut reader: platform::TransportReader,
    stop: Arc<platform::StopSignal>,
    connected: Arc<AtomicBool>,
    pending: Arc<Mutex<HashMap<u64, mpsc::Sender<PetToPanel>>>>,
    show_panel_cb: Arc<Mutex<Option<ShowPanelCallback>>>,
    show_tx: mpsc::Sender<String>,
    runtime_event_cb: Arc<Mutex<Option<RuntimeEventCallback>>>,
) {
    let mut line_reader = BoundedLineReader::new();
    while !stop.is_stopped() {
        let line = match line_reader.read_line(|buf| reader.read_chunk(buf, &stop)) {
            Ok(Some(line)) => line,
            Ok(None) => break,
            Err(_) => break,
        };
        let msg: PetToPanel = match decode_frame(&line) {
            Ok(m) => m,
            Err(_) => continue,
        };
        match msg {
            PetToPanel::ShowPanel { reason } => {
                let cb = show_panel_cb
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
                if let Some(cb) = cb {
                    cb(reason.clone());
                }
                let _ = show_tx.send(reason);
            }
            PetToPanel::RuntimeEvent {
                event_kind,
                payload,
            } => {
                let cb = runtime_event_cb
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
                if let Some(cb) = cb {
                    cb(event_kind, payload);
                }
            }
            reply => {
                if let Some(req_id) = reply.request_id() {
                    let tx = pending
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(&req_id);
                    if let Some(tx) = tx {
                        let _ = tx.send(reply);
                    }
                }
            }
        }
    }

    connected.store(false, Ordering::Release);
    pending.lock().unwrap_or_else(|e| e.into_inner()).clear();
}

/// Helper to build a standard `PetToPanel::Pong` response for a `PanelToPet` ping request.
pub fn make_pong(req: &PanelToPet) -> PetToPanel {
    PetToPanel::Pong {
        id: req.id,
        sent_unix_nanos: req.sent_unix_nanos,
        pet_recv_unix_nanos: unix_nanos_now(),
    }
}

#[cfg(windows)]
mod platform {
    use std::io;
    use std::ptr;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::thread;
    use std::time::{Duration, Instant};

    use windows_sys::Win32::Foundation::{
        CloseHandle, GetLastError, LocalFree, ERROR_BROKEN_PIPE, ERROR_FILE_NOT_FOUND,
        ERROR_INSUFFICIENT_BUFFER, ERROR_IO_PENDING, ERROR_NO_DATA, ERROR_PIPE_BUSY,
        ERROR_PIPE_CONNECTED, ERROR_PIPE_NOT_CONNECTED, GENERIC_READ, GENERIC_WRITE, HANDLE,
        HLOCAL, INVALID_HANDLE_VALUE, WAIT_OBJECT_0, WAIT_TIMEOUT,
    };
    use windows_sys::Win32::Security::Authorization::{
        ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
        SDDL_REVISION_1,
    };
    use windows_sys::Win32::Security::{
        GetTokenInformation, TokenUser, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY,
        TOKEN_USER,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, ReadFile, WriteFile, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED,
        OPEN_EXISTING, PIPE_ACCESS_DUPLEX,
    };
    use windows_sys::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, WaitNamedPipeW,
        PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES,
        PIPE_WAIT,
    };
    use windows_sys::Win32::System::Threading::{
        CreateEventW, GetCurrentProcess, OpenProcessToken, SetEvent, WaitForMultipleObjects,
        INFINITE,
    };
    use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};

    use crate::ipc::IpcError;

    const PIPE_BUF_SIZE: u32 = 64 * 1024;
    const WRITE_TIMEOUT_MS: u32 = 5_000;

    fn encode_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    struct OwnedHandle {
        raw: HANDLE,
        is_server_pipe: bool,
    }

    // SAFETY: Win32 HANDLEs for overlapped named pipes & events are kernel objects safe to
    // pass across threads; concurrent overlapped ReadFile/WriteFile on the same handle is
    // supported by Windows when each call uses a distinct OVERLAPPED + event.
    unsafe impl Send for OwnedHandle {}
    unsafe impl Sync for OwnedHandle {}

    impl Drop for OwnedHandle {
        fn drop(&mut self) {
            if !self.raw.is_null() && self.raw != INVALID_HANDLE_VALUE {
                unsafe {
                    if self.is_server_pipe {
                        DisconnectNamedPipe(self.raw);
                    }
                    CloseHandle(self.raw);
                }
                self.raw = ptr::null_mut();
            }
        }
    }

    struct EventHandle(HANDLE);

    unsafe impl Send for EventHandle {}
    unsafe impl Sync for EventHandle {}

    impl EventHandle {
        fn new_manual_reset() -> Result<Self, IpcError> {
            let h = unsafe { CreateEventW(ptr::null(), 1, 0, ptr::null()) };
            if h.is_null() {
                return Err(IpcError::Io(io::Error::last_os_error()));
            }
            Ok(Self(h))
        }

        fn raw(&self) -> HANDLE {
            self.0
        }

        fn signal(&self) {
            unsafe {
                SetEvent(self.0);
            }
        }
    }

    impl Drop for EventHandle {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    CloseHandle(self.0);
                }
                self.0 = ptr::null_mut();
            }
        }
    }

    pub(super) struct StopSignal {
        stopped: AtomicBool,
        event: EventHandle,
    }

    impl StopSignal {
        pub(super) fn new() -> Result<Self, IpcError> {
            Ok(Self {
                stopped: AtomicBool::new(false),
                event: EventHandle::new_manual_reset()?,
            })
        }

        pub(super) fn signal(&self) {
            self.stopped.store(true, Ordering::Release);
            self.event.signal();
        }

        pub(super) fn is_stopped(&self) -> bool {
            self.stopped.load(Ordering::Acquire)
        }

        fn event_raw(&self) -> HANDLE {
            self.event.raw()
        }
    }

    pub(super) struct TransportReader {
        handle: Arc<OwnedHandle>,
        event: EventHandle,
    }

    pub(super) struct TransportWriter {
        handle: Arc<OwnedHandle>,
        event: EventHandle,
    }

    impl TransportReader {
        pub(super) fn is_panel_process(&self) -> bool {
            use std::os::windows::ffi::OsStringExt;
            use windows_sys::Win32::System::{
                Pipes::GetNamedPipeClientProcessId,
                Threading::{
                    OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
                },
            };
            let Ok(me) = std::env::current_exe() else {
                return false;
            };
            let native = me.with_file_name("meapet-native-panel.exe");
            // Trust a single canonical sibling. A side-by-side legacy build
            // cannot claim the native panel's privileges.
            let expected = if native.is_file() {
                native
            } else {
                me.with_file_name("meapet-panel.exe")
            };
            let mut pid = 0;
            let mut name = vec![0u16; 32768];
            let mut len = name.len() as u32;
            // SAFETY: the transport owns this pipe handle. The process handle
            // is released immediately after the bounded image name query.
            unsafe {
                if GetNamedPipeClientProcessId(self.handle.raw, &mut pid) == 0 {
                    return false;
                }
                let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
                if process.is_null() {
                    return false;
                }
                let ok = QueryFullProcessImageNameW(process, 0, name.as_mut_ptr(), &mut len);
                CloseHandle(process);
                if ok == 0 {
                    return false;
                }
            }
            let actual =
                std::path::PathBuf::from(std::ffi::OsString::from_wide(&name[..len as usize]));
            matches!((expected.canonicalize(),actual.canonicalize()), (Ok(a),Ok(b)) if a==b)
        }

        pub(super) fn read_chunk(
            &mut self,
            buf: &mut [u8],
            stop: &StopSignal,
        ) -> Result<usize, IpcError> {
            if stop.is_stopped() {
                return Ok(0);
            }
            let mut ov: OVERLAPPED = unsafe { std::mem::zeroed() };
            ov.hEvent = self.event.raw();
            let mut bytes_read = 0u32;

            let ok = unsafe {
                ReadFile(
                    self.handle.raw,
                    buf.as_mut_ptr(),
                    buf.len() as u32,
                    &mut bytes_read,
                    &mut ov,
                )
            };
            if ok != 0 {
                return Ok(bytes_read as usize);
            }

            let err = unsafe { GetLastError() };
            if err == ERROR_BROKEN_PIPE || err == ERROR_PIPE_NOT_CONNECTED || err == ERROR_NO_DATA {
                return Ok(0);
            }
            if err != ERROR_IO_PENDING {
                return Err(IpcError::Io(io::Error::from_raw_os_error(err as i32)));
            }

            let handles = [self.event.raw(), stop.event_raw()];
            let wait = unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, INFINITE) };
            if wait == WAIT_OBJECT_0 {
                let got = unsafe { GetOverlappedResult(self.handle.raw, &ov, &mut bytes_read, 1) };
                if got != 0 {
                    Ok(bytes_read as usize)
                } else {
                    let gerr = unsafe { GetLastError() };
                    if gerr == ERROR_BROKEN_PIPE
                        || gerr == ERROR_PIPE_NOT_CONNECTED
                        || gerr == ERROR_NO_DATA
                    {
                        Ok(0)
                    } else {
                        Err(IpcError::Io(io::Error::from_raw_os_error(gerr as i32)))
                    }
                }
            } else {
                // Stop signaled: cancel pending IRP and drain overlapped result before returning.
                unsafe {
                    CancelIoEx(self.handle.raw, &ov);
                    let _ = GetOverlappedResult(self.handle.raw, &ov, &mut bytes_read, 1);
                }
                Ok(0)
            }
        }
    }

    impl TransportWriter {
        pub(super) fn write_all(&mut self, data: &[u8], stop: &StopSignal) -> Result<(), IpcError> {
            let mut offset = 0usize;
            while offset < data.len() {
                if stop.is_stopped() {
                    return Err(IpcError::Disconnected);
                }
                let mut ov: OVERLAPPED = unsafe { std::mem::zeroed() };
                ov.hEvent = self.event.raw();
                let mut written = 0u32;
                let remaining = &data[offset..];

                let ok = unsafe {
                    WriteFile(
                        self.handle.raw,
                        remaining.as_ptr(),
                        remaining.len() as u32,
                        &mut written,
                        &mut ov,
                    )
                };
                if ok != 0 {
                    offset += written as usize;
                    continue;
                }

                let err = unsafe { GetLastError() };
                if err == ERROR_BROKEN_PIPE
                    || err == ERROR_NO_DATA
                    || err == ERROR_PIPE_NOT_CONNECTED
                {
                    return Err(IpcError::Disconnected);
                }
                if err != ERROR_IO_PENDING {
                    return Err(IpcError::Io(io::Error::from_raw_os_error(err as i32)));
                }

                let handles = [self.event.raw(), stop.event_raw()];
                let wait =
                    unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, WRITE_TIMEOUT_MS) };
                if wait == WAIT_OBJECT_0 {
                    let got = unsafe { GetOverlappedResult(self.handle.raw, &ov, &mut written, 1) };
                    if got != 0 {
                        offset += written as usize;
                    } else {
                        let gerr = unsafe { GetLastError() };
                        if gerr == ERROR_BROKEN_PIPE
                            || gerr == ERROR_NO_DATA
                            || gerr == ERROR_PIPE_NOT_CONNECTED
                        {
                            return Err(IpcError::Disconnected);
                        }
                        return Err(IpcError::Io(io::Error::from_raw_os_error(gerr as i32)));
                    }
                } else {
                    unsafe {
                        CancelIoEx(self.handle.raw, &ov);
                        let _ = GetOverlappedResult(self.handle.raw, &ov, &mut written, 1);
                    }
                    return Err(if wait == WAIT_TIMEOUT {
                        IpcError::Timeout
                    } else {
                        IpcError::Disconnected
                    });
                }
            }
            Ok(())
        }

        pub(super) fn shutdown_peer(&self) {
            unsafe {
                CancelIoEx(self.handle.raw, ptr::null());
            }
        }
    }

    struct OwnerOnlySecurityDescriptor {
        sd: PSECURITY_DESCRIPTOR,
    }

    impl Drop for OwnerOnlySecurityDescriptor {
        fn drop(&mut self) {
            if !self.sd.is_null() {
                unsafe {
                    LocalFree(self.sd as HLOCAL);
                }
                self.sd = ptr::null_mut();
            }
        }
    }

    fn current_user_sid_string() -> Result<String, IpcError> {
        let mut token: HANDLE = ptr::null_mut();
        let ok = unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) };
        if ok == 0 || token.is_null() {
            return Err(IpcError::Io(io::Error::last_os_error()));
        }
        let _token_guard = OwnedHandle {
            raw: token,
            is_server_pipe: false,
        };

        let mut needed: u32 = 0;
        let probe =
            unsafe { GetTokenInformation(token, TokenUser, ptr::null_mut(), 0, &mut needed) };
        if probe == 0 {
            let err = unsafe { GetLastError() };
            if err != ERROR_INSUFFICIENT_BUFFER || needed == 0 {
                return Err(IpcError::Io(io::Error::from_raw_os_error(err as i32)));
            }
        }

        // Allocate 8-byte aligned storage for TOKEN_USER + trailing SID bytes.
        let mut aligned = vec![0u64; (needed as usize).div_ceil(8).max(1)];
        let buf_bytes = (aligned.len() * std::mem::size_of::<u64>()) as u32;
        let ok = unsafe {
            GetTokenInformation(
                token,
                TokenUser,
                aligned.as_mut_ptr().cast(),
                buf_bytes,
                &mut needed,
            )
        };
        if ok == 0 {
            return Err(IpcError::Io(io::Error::last_os_error()));
        }

        let token_user = unsafe { &*(aligned.as_ptr() as *const TOKEN_USER) };
        let mut sid_w: *mut u16 = ptr::null_mut();
        let converted = unsafe { ConvertSidToStringSidW(token_user.User.Sid, &mut sid_w) };
        if converted == 0 || sid_w.is_null() {
            return Err(IpcError::Io(io::Error::last_os_error()));
        }

        let mut len = 0usize;
        unsafe {
            while *sid_w.add(len) != 0 {
                len += 1;
            }
            let slice = std::slice::from_raw_parts(sid_w, len);
            let sid = String::from_utf16_lossy(slice);
            LocalFree(sid_w as HLOCAL);
            Ok(sid)
        }
    }

    fn build_owner_only_security_descriptor() -> Result<OwnerOnlySecurityDescriptor, IpcError> {
        let user_sid = current_user_sid_string()?;
        // Protected DACL: grant full access strictly to current user, SYSTEM, and Administrators.
        let sddl = format!("D:P(A;;GA;;;{user_sid})(A;;GA;;;SY)(A;;GA;;;BA)");
        let sddl_w = encode_wide(&sddl);
        let mut sd: PSECURITY_DESCRIPTOR = ptr::null_mut();
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl_w.as_ptr(),
                SDDL_REVISION_1,
                &mut sd,
                ptr::null_mut(),
            )
        };
        if ok == 0 || sd.is_null() {
            return Err(IpcError::Io(io::Error::last_os_error()));
        }
        Ok(OwnerOnlySecurityDescriptor { sd })
    }

    fn create_pipe_instance(
        wide_name: &[u16],
        is_first_instance: bool,
    ) -> Result<OwnedHandle, IpcError> {
        let owner_sd = build_owner_only_security_descriptor()?;
        let sa = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: owner_sd.sd,
            bInheritHandle: 0,
        };
        let mut open_mode = PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED;
        if is_first_instance {
            open_mode |= FILE_FLAG_FIRST_PIPE_INSTANCE;
        }
        let pipe_mode =
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS;
        let raw = unsafe {
            CreateNamedPipeW(
                wide_name.as_ptr(),
                open_mode,
                pipe_mode,
                PIPE_UNLIMITED_INSTANCES,
                PIPE_BUF_SIZE,
                PIPE_BUF_SIZE,
                0,
                &sa,
            )
        };
        if raw.is_null() || raw == INVALID_HANDLE_VALUE {
            return Err(IpcError::Io(io::Error::last_os_error()));
        }
        Ok(OwnedHandle {
            raw,
            is_server_pipe: true,
        })
    }

    pub(super) struct TransportListener {
        wide_name: Vec<u16>,
        first_pipe: Mutex<Option<OwnedHandle>>,
        connect_event: EventHandle,
    }

    impl TransportListener {
        pub(super) fn bind(address: &str) -> Result<Self, IpcError> {
            let wide_name = encode_wide(address);
            // Synchronously create the first pipe instance with FILE_FLAG_FIRST_PIPE_INSTANCE
            // so clients connecting immediately after bind() never hit ERROR_FILE_NOT_FOUND
            // and no other process can hijack or squat the same pipe name.
            let first = create_pipe_instance(&wide_name, true)?;
            let connect_event = EventHandle::new_manual_reset()?;
            Ok(Self {
                wide_name,
                first_pipe: Mutex::new(Some(first)),
                connect_event,
            })
        }

        pub(super) fn accept(
            &self,
            stop: &StopSignal,
        ) -> Result<Option<(TransportReader, TransportWriter)>, IpcError> {
            let pipe = {
                let mut first = self.first_pipe.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(h) = first.take() {
                    h
                } else {
                    create_pipe_instance(&self.wide_name, false)?
                }
            };

            let mut ov: OVERLAPPED = unsafe { std::mem::zeroed() };
            ov.hEvent = self.connect_event.raw();

            let connected = unsafe { ConnectNamedPipe(pipe.raw, &mut ov) };
            if connected == 0 {
                let err = unsafe { GetLastError() };
                if err == ERROR_PIPE_CONNECTED {
                    // Client connected between CreateNamedPipeW and ConnectNamedPipe.
                } else if err == ERROR_IO_PENDING {
                    let handles = [self.connect_event.raw(), stop.event_raw()];
                    let wait = unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, INFINITE) };
                    if wait == WAIT_OBJECT_0 {
                        let mut dummy = 0u32;
                        let ok = unsafe { GetOverlappedResult(pipe.raw, &ov, &mut dummy, 1) };
                        if ok == 0 {
                            return Err(IpcError::Io(io::Error::last_os_error()));
                        }
                    } else {
                        let mut dummy = 0u32;
                        unsafe {
                            CancelIoEx(pipe.raw, &ov);
                            let _ = GetOverlappedResult(pipe.raw, &ov, &mut dummy, 1);
                        }
                        return Ok(None);
                    }
                } else {
                    return Err(IpcError::Io(io::Error::from_raw_os_error(err as i32)));
                }
            }

            let shared = Arc::new(pipe);
            let reader = TransportReader {
                handle: Arc::clone(&shared),
                event: EventHandle::new_manual_reset()?,
            };
            let writer = TransportWriter {
                handle: shared,
                event: EventHandle::new_manual_reset()?,
            };
            Ok(Some((reader, writer)))
        }
    }

    pub(super) fn connect_client(
        address: &str,
        timeout: Duration,
    ) -> Result<(TransportReader, TransportWriter), IpcError> {
        let wide_name = encode_wide(address);
        let deadline = Instant::now() + timeout;

        loop {
            let raw = unsafe {
                CreateFileW(
                    wide_name.as_ptr(),
                    GENERIC_READ | GENERIC_WRITE,
                    0,
                    ptr::null(),
                    OPEN_EXISTING,
                    FILE_FLAG_OVERLAPPED,
                    ptr::null_mut(),
                )
            };
            if !raw.is_null() && raw != INVALID_HANDLE_VALUE {
                let shared = Arc::new(OwnedHandle {
                    raw,
                    is_server_pipe: false,
                });
                let reader = TransportReader {
                    handle: Arc::clone(&shared),
                    event: EventHandle::new_manual_reset()?,
                };
                let writer = TransportWriter {
                    handle: shared,
                    event: EventHandle::new_manual_reset()?,
                };
                return Ok((reader, writer));
            }

            let err = unsafe { GetLastError() };
            let now = Instant::now();
            if now >= deadline {
                return Err(if err == ERROR_PIPE_BUSY || err == ERROR_FILE_NOT_FOUND {
                    IpcError::Timeout
                } else {
                    IpcError::Io(io::Error::from_raw_os_error(err as i32))
                });
            }

            let rem_ms = deadline
                .saturating_duration_since(now)
                .as_millis()
                .clamp(1, 50) as u32;
            if err == ERROR_PIPE_BUSY {
                unsafe {
                    WaitNamedPipeW(wide_name.as_ptr(), rem_ms);
                }
            } else if err == ERROR_FILE_NOT_FOUND {
                thread::sleep(Duration::from_millis(rem_ms.min(10) as u64));
            } else {
                return Err(IpcError::Io(io::Error::from_raw_os_error(err as i32)));
            }
        }
    }
}

#[cfg(unix)]
mod platform {
    use std::fs;
    use std::io::{self, Read, Write};
    use std::net::Shutdown;
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::thread;
    use std::time::{Duration, Instant};

    use crate::ipc::IpcError;

    pub(super) struct StopSignal {
        stopped: AtomicBool,
    }

    impl StopSignal {
        pub(super) fn new() -> Result<Self, IpcError> {
            Ok(Self {
                stopped: AtomicBool::new(false),
            })
        }

        pub(super) fn signal(&self) {
            self.stopped.store(true, Ordering::Release);
        }

        pub(super) fn is_stopped(&self) -> bool {
            self.stopped.load(Ordering::Acquire)
        }
    }

    pub(super) struct TransportReader {
        stream: UnixStream,
    }

    pub(super) struct TransportWriter {
        stream: UnixStream,
    }

    impl TransportReader {
        pub(super) fn is_panel_process(&self) -> bool {
            #[cfg(target_os = "linux")]
            {
                use std::os::fd::AsRawFd;
                let Ok(me) = std::env::current_exe() else {
                    return false;
                };
                let mut cred = libc::ucred {
                    pid: 0,
                    uid: 0,
                    gid: 0,
                };
                let mut len = std::mem::size_of_val(&cred) as libc::socklen_t;
                // SAFETY: credential output has exactly the requested ucred layout.
                if unsafe {
                    libc::getsockopt(
                        self.stream.as_raw_fd(),
                        libc::SOL_SOCKET,
                        libc::SO_PEERCRED,
                        (&mut cred as *mut libc::ucred).cast(),
                        &mut len,
                    )
                } != 0
                {
                    return false;
                }
                std::fs::read_link(format!("/proc/{}/exe", cred.pid))
                    .is_ok_and(|p| p == me.with_file_name("meapet-panel"))
            }
            #[cfg(not(target_os = "linux"))]
            {
                false
            }
        }

        pub(super) fn read_chunk(
            &mut self,
            buf: &mut [u8],
            stop: &StopSignal,
        ) -> Result<usize, IpcError> {
            loop {
                if stop.is_stopped() {
                    return Ok(0);
                }
                match self.stream.read(buf) {
                    Ok(n) => return Ok(n),
                    Err(e)
                        if e.kind() == io::ErrorKind::WouldBlock
                            || e.kind() == io::ErrorKind::TimedOut
                            || e.kind() == io::ErrorKind::Interrupted =>
                    {
                        continue;
                    }
                    Err(e)
                        if e.kind() == io::ErrorKind::BrokenPipe
                            || e.kind() == io::ErrorKind::ConnectionReset =>
                    {
                        return Ok(0);
                    }
                    Err(e) => return Err(IpcError::Io(e)),
                }
            }
        }
    }

    impl TransportWriter {
        pub(super) fn write_all(&mut self, data: &[u8], stop: &StopSignal) -> Result<(), IpcError> {
            if stop.is_stopped() {
                return Err(IpcError::Disconnected);
            }
            self.stream.write_all(data).map_err(|e| {
                if e.kind() == io::ErrorKind::BrokenPipe
                    || e.kind() == io::ErrorKind::ConnectionReset
                {
                    IpcError::Disconnected
                } else {
                    IpcError::Io(e)
                }
            })?;
            let _ = self.stream.flush();
            Ok(())
        }

        pub(super) fn shutdown_peer(&self) {
            let _ = self.stream.shutdown(Shutdown::Both);
        }
    }

    pub(super) struct TransportListener {
        path: PathBuf,
        listener: UnixListener,
    }

    impl TransportListener {
        pub(super) fn bind(address: &str) -> Result<Self, IpcError> {
            use std::os::unix::fs::{DirBuilderExt, MetadataExt};

            let path = PathBuf::from(address);
            let euid = unsafe { libc::geteuid() };
            if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
                if !parent.exists() {
                    let mut builder = fs::DirBuilder::new();
                    builder.recursive(true).mode(0o700);
                    builder.create(parent)?;
                }
                let meta = fs::symlink_metadata(parent)?;
                if !meta.file_type().is_dir() || meta.file_type().is_symlink() {
                    return Err(IpcError::Io(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        format!("IPC parent '{}' is not a real directory", parent.display()),
                    )));
                }
                if meta.uid() != euid {
                    return Err(IpcError::Io(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        format!(
                            "IPC directory '{}' is not owned by current user",
                            parent.display()
                        ),
                    )));
                }
                if meta.mode() & 0o077 != 0 {
                    fs::set_permissions(parent, fs::Permissions::from_mode(0o700))?;
                    let rechecked = fs::symlink_metadata(parent)?;
                    if rechecked.uid() != euid || (rechecked.mode() & 0o077 != 0) {
                        return Err(IpcError::Io(io::Error::new(
                            io::ErrorKind::PermissionDenied,
                            format!(
                                "IPC directory '{}' must be restricted to mode 0700",
                                parent.display()
                            ),
                        )));
                    }
                }
            }

            if let Ok(meta) = fs::symlink_metadata(&path) {
                if meta.file_type().is_symlink() {
                    return Err(IpcError::Io(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        format!(
                            "refusing to unlink symlink at IPC path '{}'",
                            path.display()
                        ),
                    )));
                }
                fs::remove_file(&path)?;
            }
            let listener = UnixListener::bind(&path)?;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
            listener.set_nonblocking(true)?;
            Ok(Self { path, listener })
        }

        pub(super) fn accept(
            &self,
            stop: &StopSignal,
        ) -> Result<Option<(TransportReader, TransportWriter)>, IpcError> {
            loop {
                if stop.is_stopped() {
                    return Ok(None);
                }
                match self.listener.accept() {
                    Ok((stream, _)) => {
                        stream.set_nonblocking(false)?;
                        stream.set_read_timeout(Some(Duration::from_millis(50)))?;
                        let writer_stream = stream.try_clone()?;
                        return Ok(Some((
                            TransportReader { stream },
                            TransportWriter {
                                stream: writer_stream,
                            },
                        )));
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(e) => return Err(IpcError::Io(e)),
                }
            }
        }
    }

    impl Drop for TransportListener {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.path);
        }
    }

    pub(super) fn connect_client(
        address: &str,
        timeout: Duration,
    ) -> Result<(TransportReader, TransportWriter), IpcError> {
        let deadline = Instant::now() + timeout;
        loop {
            match UnixStream::connect(address) {
                Ok(stream) => {
                    stream.set_read_timeout(Some(Duration::from_millis(50)))?;
                    let writer_stream = stream.try_clone()?;
                    return Ok((
                        TransportReader { stream },
                        TransportWriter {
                            stream: writer_stream,
                        },
                    ));
                }
                Err(e)
                    if (e.kind() == io::ErrorKind::NotFound
                        || e.kind() == io::ErrorKind::ConnectionRefused)
                        && Instant::now() < deadline =>
                {
                    thread::sleep(Duration::from_millis(10));
                }
                Err(_) if Instant::now() >= deadline => return Err(IpcError::Timeout),
                Err(e) => return Err(IpcError::Io(e)),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use super::*;

    #[test]
    fn endpoint_sanitization_and_address_format() {
        assert_eq!(sanitize_endpoint(""), "default");
        assert_eq!(sanitize_endpoint("  meapet-1234  "), "meapet-1234");
        assert_eq!(
            sanitize_endpoint(r"bad/name:with\chars!"),
            "bad_name_with_chars_"
        );
        assert_eq!(default_endpoint_for_pid(4242), "meapet-4242");

        let addr = endpoint_to_address("gate3-test");
        #[cfg(windows)]
        assert_eq!(addr, r"\\.\pipe\meapet-ipc-gate3-test");
        #[cfg(unix)]
        assert!(addr.ends_with("/meapet-ipc-gate3-test.sock"));
    }

    #[test]
    fn connection_waits_for_a_protocol_reply() {
        let endpoint = format!("mea-wrong-protocol-{}", std::process::id());
        let _server = IpcServer::bind(&endpoint, |req| PetToPanel::StateSnapshot {
            id: req.id,
            state: crate::PetSnapshot::default(),
        })
        .unwrap();
        assert!(matches!(
            IpcClient::connect(&endpoint),
            Err(IpcError::UnexpectedReply(_))
        ));
    }

    #[test]
    fn loopback_named_pipe_roundtrip_chinese_show_panel_and_reconnect() {
        let endpoint = format!("meapet-test-{}", std::process::id());
        let shared_state = Arc::new(Mutex::new(PetSnapshot {
            render_mode: "png".to_string(),
            window_pos: [100, 200],
            window_size: [300, 420],
            standby_click_through: false,
            last_motion: None,
            last_expression: None,
            last_chat_text: None,
            chat_count: 0,
            ..PetSnapshot::default()
        }));

        let server_state = Arc::clone(&shared_state);
        let server = IpcServer::bind(&endpoint, move |req| match req.command {
            PanelCommand::Ping => make_pong(&req),
            PanelCommand::GetState => {
                let st = server_state.lock().unwrap().clone();
                PetToPanel::StateSnapshot {
                    id: req.id,
                    state: st,
                }
            }
            PanelCommand::SubmitChat {
                text,
                motion_group,
                motion_index,
                ..
            } => {
                let mut st = server_state.lock().unwrap();
                st.last_chat_text = Some(text);
                st.chat_count += 1;
                if let Some(group) = motion_group {
                    st.last_motion = Some(format!("{group}:{}", motion_index.unwrap_or(0)));
                }
                PetToPanel::CommandAck {
                    id: req.id,
                    ok: true,
                    detail: "chat accepted".to_string(),
                    state: st.clone(),
                }
            }
            PanelCommand::TriggerMotion { group, index } => {
                let mut st = server_state.lock().unwrap();
                st.last_motion = Some(format!("{group}:{index}"));
                PetToPanel::CommandAck {
                    id: req.id,
                    ok: true,
                    detail: "motion triggered".to_string(),
                    state: st.clone(),
                }
            }
            PanelCommand::SetExpression { name } => {
                let mut st = server_state.lock().unwrap();
                st.last_expression = Some(name);
                PetToPanel::CommandAck {
                    id: req.id,
                    ok: true,
                    detail: "expression set".to_string(),
                    state: st.clone(),
                }
            }
            PanelCommand::SetStandbyClickThrough { enabled } => {
                let mut st = server_state.lock().unwrap();
                st.standby_click_through = enabled;
                PetToPanel::CommandAck {
                    id: req.id,
                    ok: true,
                    detail: "standby updated".to_string(),
                    state: st.clone(),
                }
            }
            PanelCommand::Shutdown => PetToPanel::CommandAck {
                id: req.id,
                ok: true,
                detail: "shutdown acknowledged".to_string(),
                state: server_state.lock().unwrap().clone(),
            },
            _ => PetToPanel::JsonResponse {
                id: req.id,
                ok: true,
                detail: "unhandled in loopback test".to_string(),
                payload: serde_json::json!({}),
            },
        })
        .expect("bind IpcServer");

        let client = IpcClient::connect(&endpoint).expect("connect IpcClient");
        let show_rx = client
            .take_show_panel_receiver()
            .expect("show_panel receiver");

        // 1. 100 Ping/Pong latency benchmark
        let mut rtts_us = Vec::with_capacity(100);
        for _ in 0..100 {
            let pong = client
                .ping(Duration::from_secs(2))
                .expect("ping round-trip");
            rtts_us.push(pong.rtt.as_secs_f64() * 1000.0);
        }
        rtts_us.sort_by(|a, b| a.total_cmp(b));
        let p50 = rtts_us[50];
        let p95 = rtts_us[95];
        let max = *rtts_us.last().unwrap();
        println!(
            "[meapet-protocol] 100x loopback IPC Ping/Pong latency: p50={p50:.3} ms, p95={p95:.3} ms, max={max:.3} ms (address={})",
            server.address()
        );
        assert!(p95 < 10.0, "expected p95 < 10 ms, got {p95:.3} ms");
        assert!(max < 25.0, "expected max < 25 ms, got {max:.3} ms");

        // 2. Chinese UTF-8 SubmitChat round-trip
        let chinese_msg = "你好，Mea！测试中文输入法";
        let ack = client
            .send_command_and_wait_reply(
                PanelCommand::SubmitChat {
                    route: None,
                    text: chinese_msg.to_string(),
                    motion_group: Some("Idle".to_string()),
                    motion_index: Some(0),
                    attachments: Vec::new(),
                },
                Duration::from_secs(2),
            )
            .expect("SubmitChat");
        match ack {
            PetToPanel::CommandAck { ok, state, .. } => {
                assert!(ok);
                assert_eq!(state.last_chat_text.as_deref(), Some(chinese_msg));
                assert_eq!(state.last_motion.as_deref(), Some("Idle:0"));
                assert_eq!(state.chat_count, 1);
            }
            other => panic!("expected CommandAck, got {other:?}"),
        }

        // A monitoring client must not consume a GUI launch request.
        assert_eq!(server.broadcast_show_panel("open_chat"), 0);
        client
            .send_command_and_wait_reply(PanelCommand::RegisterPanel, Duration::from_secs(2))
            .expect("register GUI");
        // 3. Unsolicited ShowPanel push notification from server -> client
        let delivered = server.broadcast_show_panel("pet_double_click");
        assert_eq!(delivered, 1, "expected 1 client to receive ShowPanel");
        let reason = show_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("ShowPanel delivered");
        assert_eq!(reason, "pet_double_click");

        // 4. Disconnect and cleanly reconnect a second client to the same server
        drop(client);
        let client2 = IpcClient::connect(&endpoint).expect("reconnect IpcClient #2");
        let state = client2
            .get_state(Duration::from_secs(2))
            .expect("GetState after reconnect");
        assert_eq!(state.chat_count, 1);
        assert_eq!(state.last_chat_text.as_deref(), Some(chinese_msg));
        assert_eq!(server.broadcast_show_panel("open_chat"), 0);

        drop(client2);
        drop(server);
    }

    #[cfg(windows)]
    #[test]
    fn windows_named_pipe_rejects_duplicate_server_bind() {
        let ep = format!("meapet-dup-bind-{}-{}", std::process::id(), 1);
        let server1 = IpcServer::bind(&ep, |req| make_pong(&req)).expect("first bind succeeds");
        let dup = IpcServer::bind(&ep, |req| make_pong(&req));
        assert!(
            dup.is_err(),
            "FILE_FLAG_FIRST_PIPE_INSTANCE must prevent duplicate pipe bind on '{ep}'"
        );
        drop(server1);
    }

    #[test]
    fn install_voice_pack_requires_verified_panel_privilege() {
        let ep = format!("meapet-voice-priv-{}-{}", std::process::id(), 1);
        let server = IpcServer::bind(&ep, |req| {
            if matches!(req.command, PanelCommand::Ping) {
                return make_pong(&req);
            }
            PetToPanel::JsonResponse {
                id: req.id,
                ok: true,
                detail: "reached_handler".to_string(),
                payload: serde_json::json!({ "verified": req.verified_panel }),
            }
        })
        .expect("bind IpcServer");
        let client = IpcClient::connect(&ep).expect("connect IpcClient");
        let reply = client
            .send_command_and_wait_reply(
                PanelCommand::InstallVoicePack {
                    preset: "aishell3_onnx".to_string(),
                },
                Duration::from_secs(2),
            )
            .expect("reply");
        match reply {
            PetToPanel::JsonResponse { ok, detail, .. } => {
                assert!(!ok, "unverified client must be blocked before handler");
                assert!(detail.contains("本机控制面板确认"));
            }
            other => panic!("expected JsonResponse rejection, got {other:?}"),
        }
        drop(client);
        drop(server);
    }

    #[test]
    fn clear_memory_requires_verified_panel_privilege() {
        let ep = format!("meapet-clear-mem-priv-{}-{}", std::process::id(), 1);
        let server = IpcServer::bind(&ep, |req| {
            if matches!(req.command, PanelCommand::Ping) {
                return make_pong(&req);
            }
            PetToPanel::JsonResponse {
                id: req.id,
                ok: true,
                detail: "reached_handler".to_string(),
                payload: serde_json::json!({ "verified": req.verified_panel }),
            }
        })
        .expect("bind IpcServer");
        let client = IpcClient::connect(&ep).expect("connect IpcClient");
        let reply = client
            .send_command_and_wait_reply(PanelCommand::ClearMemory, Duration::from_secs(2))
            .expect("reply");
        match reply {
            PetToPanel::JsonResponse { ok, detail, .. } => {
                assert!(!ok, "unverified client must be blocked before handler");
                assert!(detail.contains("本机控制面板确认"));
            }
            other => panic!("expected JsonResponse rejection, got {other:?}"),
        }
        drop(client);
        drop(server);
    }
}
