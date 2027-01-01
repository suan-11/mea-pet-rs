//! Typed NDJSON IPC protocol messages for MeaPet dual-shell (`meapet-pet-window` <-> `meapet-panel`).

use std::error::Error;
use std::fmt;
use std::io::BufRead;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

/// Maximum allowed size of a single NDJSON IPC frame (excluding the trailing `\n`).
/// Sized to 4 MiB so in-memory image/file chat attachments can traverse the local IPC pipe
/// safely without touching disk while still preventing unbounded allocations.
pub const MAX_IPC_FRAME_BYTES: usize = 4 * 1024 * 1024;

/// Returns current wall-clock timestamp in nanoseconds since `UNIX_EPOCH`.
pub fn unix_nanos_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos().min(u64::MAX as u128) as u64)
        .unwrap_or(0)
}

/// In-memory attachment sent from `meapet-panel` to `meapet-desktop` (never written to disk).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatAttachment {
    pub file_name: String,
    pub media_type: String,
    /// Base64-encoded bytes (image or small text document).
    pub base64_data: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
}

fn default_snapshot_scale() -> f32 {
    1.0
}

fn default_snapshot_fps() -> u32 {
    30
}

/// Snapshot of pet window state returned in `CommandAck` and `StateSnapshot`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PetSnapshot {
    pub render_mode: String,
    pub window_pos: [i32; 2],
    pub window_size: [u32; 2],
    pub standby_click_through: bool,
    pub last_motion: Option<String>,
    pub last_expression: Option<String>,
    pub last_chat_text: Option<String>,
    pub chat_count: u64,
    #[serde(default = "default_snapshot_scale")]
    pub size_factor: f32,
    #[serde(default = "default_snapshot_scale")]
    pub live2d_scale: f32,
    #[serde(default)]
    pub live2d_offset: [f32; 2],
    #[serde(default = "default_snapshot_fps")]
    pub fps: u32,
    #[serde(default)]
    pub voice_state: String,
    #[serde(default)]
    pub watcher_enabled: bool,
}

impl Default for PetSnapshot {
    fn default() -> Self {
        Self {
            render_mode: String::new(),
            window_pos: [0, 0],
            window_size: [0, 0],
            standby_click_through: false,
            last_motion: None,
            last_expression: None,
            last_chat_text: None,
            chat_count: 0,
            size_factor: 1.0,
            live2d_scale: 1.0,
            live2d_offset: [0.0, 0.0],
            fps: 30,
            voice_state: "idle".to_string(),
            watcher_enabled: false,
        }
    }
}

/// Never place an ephemeral test recipient in debug output.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TestRecipient(i64);

impl TestRecipient {
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        if !(5..=12).contains(&text.len())
            || text.starts_with('0')
            || !text.bytes().all(|b| b.is_ascii_digit())
        {
            return None;
        }
        text.parse().ok().map(Self)
    }
    pub fn number(&self) -> Option<i64> {
        (10_000..=999_999_999_999)
            .contains(&self.0)
            .then_some(self.0)
    }
}

impl std::fmt::Debug for TestRecipient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("TestRecipient([redacted])")
    }
}

/// Command payload sent from `meapet-panel` to `meapet-pet-window` / `meapet-desktop`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum PanelCommand {
    Ping,
    /// Opt in to receiving desktop navigation requests on this IPC connection.
    RegisterPanel,
    /// Fixed, single-use test. No message, group or arbitrary action is accepted.
    TestOnebotPrivate {
        recipient: TestRecipient,
    },
    GetState,
    GetLive2dPreview,
    SubmitChat {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        route: Option<serde_json::Value>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        motion_group: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        motion_index: Option<i32>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<ChatAttachment>,
    },
    CancelTurn,
    TriggerMotion {
        group: String,
        index: i32,
    },
    SetExpression {
        name: String,
    },
    SetStandbyClickThrough {
        enabled: bool,
    },
    SetVolume {
        tts_volume_percent: u8,
    },
    TriggerPetInteraction {
        zone: String,
    },
    UpdatePetDisplay {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        size_factor: Option<f32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        live2d_scale: Option<f32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        live2d_offset_x: Option<f32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        live2d_offset_y: Option<f32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fps: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reduced_motion: Option<bool>,
    },
    VoiceToggle {
        action: String,
    },
    TriggerWatchNow {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        scope: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        application: Option<String>,
    },
    TestConnectivity {
        target: String,
    },
    CheckUpdates,
    /// Requests a native confirmation dialog. Never transports the current token.
    ManageControlToken {
        action: String,
    },
    ListProviderPresets,
    ListVoicePacks,
    /// Installs a verified built-in offline voice pack side-by-side without modifying config.
    InstallVoicePack {
        preset: String,
    },
    /// Device names only. No recording stream is opened.
    ListInputDevices,
    /// Host-owned tasks. Only the authenticated local panel can use this endpoint.
    SkillTask {
        request: serde_json::Value,
    },
    ModelRoute {
        request: serde_json::Value,
    },
    ManagePlugin {
        action: String,
        plugin_id: String,
        package: String,
    },
    ListWindows,
    GetConfig,
    SaveConfig {
        config_json: String,
    },
    GetGrowth,
    CarePet {
        action: String,
    },
    GetTimeline {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<usize>,
    },
    ListMemories {
        page: usize,
        page_size: usize,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        memory_type: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        scope: Option<String>,
        #[serde(default)]
        pinned_only: bool,
        #[serde(default)]
        include_inactive: bool,
    },
    CreateMemory {
        content: String,
        importance: i64,
        memory_type: String,
        #[serde(default)]
        tags: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        scope: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        emotion: Option<String>,
        #[serde(default)]
        entities: Vec<String>,
        #[serde(default)]
        pinned: bool,
        #[serde(default)]
        locked: bool,
    },
    UpdateMemory {
        #[serde(rename = "record_id")]
        id: i64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        content: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        importance: Option<i64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        memory_type: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tags: Option<Vec<String>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        emotion: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        entities: Option<Vec<String>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pinned: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        locked: Option<bool>,
    },
    DeleteMemory {
        #[serde(rename = "record_id")]
        id: i64,
    },
    RestoreSupersededMemory {
        #[serde(rename = "record_id")]
        id: i64,
    },
    GetMemoryOverview {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        scope: Option<String>,
    },
    UpdateCoreProfileSlot {
        scope: String,
        slot_key: String,
        content: String,
        locked: bool,
    },
    ListDiaries {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        scope: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<usize>,
    },
    UpsertDiary {
        scope: String,
        diary_date: String,
        mood: String,
        title: String,
        content: String,
        #[serde(default)]
        highlights: Vec<String>,
    },
    DeleteDiary {
        #[serde(rename = "record_id")]
        id: i64,
    },
    ListLorebook {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        scope: Option<String>,
    },
    UpsertLorebookEntry {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[serde(rename = "record_id")]
        id: Option<i64>,
        scope: String,
        title: String,
        keywords: Vec<String>,
        content: String,
        priority: i64,
        enabled: bool,
    },
    DeleteLorebookEntry {
        #[serde(rename = "record_id")]
        id: i64,
    },
    ListForesights {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        scope: Option<String>,
        #[serde(default)]
        include_closed: bool,
    },
    UpsertForesight {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[serde(rename = "record_id")]
        id: Option<i64>,
        scope: String,
        content: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        due_at: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expires_at: Option<f64>,
    },
    SetForesightStatus {
        #[serde(rename = "record_id")]
        id: i64,
        status: String,
    },
    DeleteForesight {
        #[serde(rename = "record_id")]
        id: i64,
    },
    TriggerConsolidationNow {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        scope: Option<String>,
    },
    ExportMemoryMarkdown {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        scope: Option<String>,
    },
    ClearMemory,
    RunDoctor,
    Shutdown,
}

/// Envelope for commands sent from `meapet-panel` to `meapet-pet-window`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PanelToPet {
    /// Local transport metadata. Neither a frame nor RegisterPanel can set this.
    #[serde(skip)]
    pub verified_panel: bool,
    pub id: u64,
    pub sent_unix_nanos: u64,
    #[serde(flatten)]
    pub command: PanelCommand,
}

impl PanelToPet {
    /// Creates a command envelope stamped with `unix_nanos_now()`.
    pub fn new(id: u64, command: PanelCommand) -> Self {
        Self {
            verified_panel: false,
            id,
            sent_unix_nanos: unix_nanos_now(),
            command,
        }
    }
}

/// Replies and asynchronous push notifications sent from `meapet-pet-window` / `meapet-desktop` to `meapet-panel`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum PetToPanel {
    Pong {
        id: u64,
        sent_unix_nanos: u64,
        pet_recv_unix_nanos: u64,
    },
    CommandAck {
        id: u64,
        ok: bool,
        detail: String,
        state: PetSnapshot,
    },
    StateSnapshot {
        id: u64,
        state: PetSnapshot,
    },
    JsonResponse {
        id: u64,
        ok: bool,
        detail: String,
        payload: serde_json::Value,
    },
    ShowPanel {
        reason: String,
    },
    RuntimeEvent {
        event_kind: String,
        payload: serde_json::Value,
    },
}

impl PetToPanel {
    /// Returns the correlated request ID for request-reply messages, or `None` for
    /// unsolicited push notifications (`ShowPanel`, `RuntimeEvent`).
    pub const fn request_id(&self) -> Option<u64> {
        match self {
            PetToPanel::Pong { id, .. }
            | PetToPanel::CommandAck { id, .. }
            | PetToPanel::StateSnapshot { id, .. }
            | PetToPanel::JsonResponse { id, .. } => Some(*id),
            PetToPanel::ShowPanel { .. } | PetToPanel::RuntimeEvent { .. } => None,
        }
    }
}

/// Union wrapper for generic NDJSON logging/testing of either direction.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum IpcMessage {
    PanelToPet(PanelToPet),
    PetToPanel(PetToPanel),
}

/// Errors returned by NDJSON framing and serialization.
#[derive(Debug)]
pub enum ProtocolError {
    FrameTooLarge { len: usize, max: usize },
    Serialize(serde_json::Error),
    Deserialize(serde_json::Error),
    Io(std::io::Error),
}

impl fmt::Display for ProtocolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ProtocolError::FrameTooLarge { len, max } => {
                write!(f, "IPC frame size {len} exceeds maximum {max} bytes")
            }
            ProtocolError::Serialize(e) => write!(f, "IPC serialize error: {e}"),
            ProtocolError::Deserialize(e) => write!(f, "IPC deserialize error: {e}"),
            ProtocolError::Io(e) => write!(f, "IPC I/O error: {e}"),
        }
    }
}

impl Error for ProtocolError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            ProtocolError::Serialize(e) | ProtocolError::Deserialize(e) => Some(e),
            ProtocolError::Io(e) => Some(e),
            ProtocolError::FrameTooLarge { .. } => None,
        }
    }
}

impl From<std::io::Error> for ProtocolError {
    fn from(e: std::io::Error) -> Self {
        ProtocolError::Io(e)
    }
}

/// Serializes `msg` as a single-line NDJSON frame terminated by `\n`, enforcing [`MAX_IPC_FRAME_BYTES`].
pub fn encode_frame<T: Serialize>(msg: &T) -> Result<Vec<u8>, ProtocolError> {
    let mut bytes = serde_json::to_vec(msg).map_err(ProtocolError::Serialize)?;
    if bytes.len() > MAX_IPC_FRAME_BYTES {
        return Err(ProtocolError::FrameTooLarge {
            len: bytes.len(),
            max: MAX_IPC_FRAME_BYTES,
        });
    }
    bytes.push(b'\n');
    Ok(bytes)
}

/// Decodes a single NDJSON line (with or without trailing `\r\n`), enforcing [`MAX_IPC_FRAME_BYTES`].
pub fn decode_frame<T: DeserializeOwned>(line: &[u8]) -> Result<T, ProtocolError> {
    let trimmed = strip_crlf(line);
    if trimmed.len() > MAX_IPC_FRAME_BYTES {
        return Err(ProtocolError::FrameTooLarge {
            len: trimmed.len(),
            max: MAX_IPC_FRAME_BYTES,
        });
    }
    serde_json::from_slice(trimmed).map_err(ProtocolError::Deserialize)
}

/// Reads one bounded NDJSON line from `reader` without unbounded allocation.
///
/// Returns `Ok(None)` on clean EOF before any bytes were read.
pub fn read_frame<R: BufRead, T: DeserializeOwned>(
    reader: &mut R,
) -> Result<Option<T>, ProtocolError> {
    let mut buf = Vec::new();
    let max_with_nl = MAX_IPC_FRAME_BYTES + 2; // payload + optional \r\n

    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            if buf.is_empty() {
                return Ok(None);
            }
            return decode_frame(&buf).map(Some);
        }

        if let Some(nl_pos) = available.iter().position(|&b| b == b'\n') {
            let take = nl_pos + 1;
            if buf.len() + nl_pos > max_with_nl {
                reader.consume(take);
                return Err(ProtocolError::FrameTooLarge {
                    len: buf.len() + nl_pos,
                    max: MAX_IPC_FRAME_BYTES,
                });
            }
            buf.extend_from_slice(&available[..take]);
            reader.consume(take);
            return decode_frame(&buf).map(Some);
        }

        let avail_len = available.len();
        if buf.len() + avail_len > max_with_nl {
            // Drain up to the limit and report FrameTooLarge without OOMing.
            let total = buf.len() + avail_len;
            reader.consume(avail_len);
            return Err(ProtocolError::FrameTooLarge {
                len: total,
                max: MAX_IPC_FRAME_BYTES,
            });
        }
        buf.extend_from_slice(available);
        reader.consume(avail_len);
    }
}

fn strip_crlf(mut bytes: &[u8]) -> &[u8] {
    if let Some(rest) = bytes.strip_suffix(b"\n") {
        bytes = rest;
    }
    if let Some(rest) = bytes.strip_suffix(b"\r") {
        bytes = rest;
    }
    bytes
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    #[test]
    fn panel_identity_is_never_accepted_from_the_wire() {
        let raw = serde_json::json!({"cmd":"submit_chat","id":7,
            "sent_unix_nanos":123,"text":"检查 CLI","verified_panel":true});
        let mut decoded: PanelToPet = serde_json::from_value(raw).unwrap();
        assert!(!decoded.verified_panel);
        decoded.verified_panel = true;
        assert!(serde_json::to_value(decoded)
            .unwrap()
            .get("verified_panel")
            .is_none());
    }

    #[test]
    fn record_ids_are_distinct_from_ipc_request_ids() {
        for command in [
            PanelCommand::DeleteMemory { id: 27 },
            PanelCommand::RestoreSupersededMemory { id: 27 },
            PanelCommand::DeleteDiary { id: 27 },
            PanelCommand::DeleteLorebookEntry { id: 27 },
            PanelCommand::DeleteForesight { id: 27 },
        ] {
            let request = PanelToPet::new(501, command);
            let encoded = encode_frame(&request).unwrap();
            let decoded: PanelToPet = decode_frame(&encoded).unwrap();
            assert_eq!(decoded.id, 501);
            assert_eq!(serde_json::to_value(&decoded).unwrap()["record_id"], 27);
        }
    }

    #[test]
    fn serde_roundtrip_all_panel_to_pet_and_chinese_utf8() {
        let chinese = "你好，Mea！测试中文输入法 🎀";
        let samples = vec![
            PanelToPet::new(1, PanelCommand::Ping),
            PanelToPet::new(2, PanelCommand::GetState),
            PanelToPet::new(
                3,
                PanelCommand::SubmitChat {
                    route: None,
                    text: chinese.to_string(),
                    motion_group: Some("Idle".to_string()),
                    motion_index: Some(0),
                    attachments: Vec::new(),
                },
            ),
            PanelToPet::new(
                4,
                PanelCommand::TriggerMotion {
                    group: "Angry".to_string(),
                    index: 0,
                },
            ),
            PanelToPet::new(
                5,
                PanelCommand::SetExpression {
                    name: "happy".to_string(),
                },
            ),
            PanelToPet::new(6, PanelCommand::SetStandbyClickThrough { enabled: true }),
            PanelToPet::new(
                7,
                PanelCommand::InstallVoicePack {
                    preset: "aishell3_onnx".to_string(),
                },
            ),
            PanelToPet::new(8, PanelCommand::Shutdown),
        ];

        for msg in samples {
            let encoded = encode_frame(&msg).expect("encode");
            assert!(encoded.ends_with(b"\n"));
            assert!(!encoded[..encoded.len() - 1].contains(&b'\n'));
            let decoded: PanelToPet = decode_frame(&encoded).expect("decode");
            assert_eq!(decoded, msg);
        }
    }

    #[test]
    fn serde_roundtrip_all_pet_to_panel_variants() {
        let snapshot = PetSnapshot {
            render_mode: "live2d".to_string(),
            window_pos: [120, 240],
            window_size: [429, 600],
            standby_click_through: false,
            last_motion: Some("Idle:0".to_string()),
            last_expression: Some("001".to_string()),
            last_chat_text: Some("你好，Mea！测试中文输入法".to_string()),
            chat_count: 3,
            ..PetSnapshot::default()
        };
        let replies = vec![
            PetToPanel::Pong {
                id: 1,
                sent_unix_nanos: 100,
                pet_recv_unix_nanos: 120,
            },
            PetToPanel::CommandAck {
                id: 2,
                ok: true,
                detail: "已收到消息".to_string(),
                state: snapshot.clone(),
            },
            PetToPanel::StateSnapshot {
                id: 3,
                state: snapshot,
            },
            PetToPanel::ShowPanel {
                reason: "pet_double_click".to_string(),
            },
        ];

        for msg in replies {
            let encoded = encode_frame(&msg).expect("encode");
            let decoded: PetToPanel = decode_frame(&encoded).expect("decode");
            assert_eq!(decoded, msg);
        }
    }

    #[test]
    fn frame_size_cap_rejects_oversized_encode_and_read() {
        let huge = PanelToPet::new(
            99,
            PanelCommand::SubmitChat {
                route: None,
                text: "a".repeat(MAX_IPC_FRAME_BYTES + 128),
                motion_group: None,
                motion_index: None,
                attachments: Vec::new(),
            },
        );
        assert!(matches!(
            encode_frame(&huge),
            Err(ProtocolError::FrameTooLarge { .. })
        ));

        let mut oversized_wire = vec![b'x'; MAX_IPC_FRAME_BYTES + 64];
        oversized_wire.push(b'\n');
        let mut cursor = Cursor::new(oversized_wire);
        assert!(matches!(
            read_frame::<_, PanelToPet>(&mut cursor),
            Err(ProtocolError::FrameTooLarge { .. })
        ));
    }

    #[test]
    fn read_frame_returns_none_on_clean_eof() {
        let mut cursor = Cursor::new(Vec::<u8>::new());
        let got: Option<PanelToPet> = read_frame(&mut cursor).expect("clean eof");
        assert_eq!(got, None);
    }
}
