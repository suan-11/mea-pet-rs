//! Headless `AppRuntime` orchestrating the complete Phase 1 MVP loop:
//! `ConfigV2` + `MemoryStore` + `CapabilityRegistry` + `DirectClient` / `AgentLinkClient`
//! + `CompanionMcpServer` + `MeaPetOutputStreamParser` + `TurnPresentation`
//! + `GenerationGuard` + `TtsRouter` + `AudioPlayer` + unified `--doctor --doctor-format json`.
//!
//! Strictly UI-free: zero `winit`, `tauri`, OpenGL, or WebView dependencies.

pub mod doctor;
pub mod events;
pub mod interaction;
pub mod memory_worker;
mod provider;
pub mod updater;

use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::engine::general_purpose::STANDARD as BASE64_STD;
use base64::Engine as _;
use meapet_agent::{
    AgentBackend, AgentChatSubmit, AgentConnectionState, AgentLinkClient, AgentLinkConfig,
    AgentTurnEvent, HermesClient, HermesConfig, OpenClawClient, OpenClawConfig,
};
use meapet_audio::{probe_audio_output, AudioPlayer, EchoGate};
use meapet_config::{
    builtin_provider_presets, generate_hex_id, is_env_placeholder, ConfigV2, ACQUISITION_CHANNELS,
    PAID_CHANNEL_NOTICE,
};
use meapet_conversation::{
    build_output_protocol_prompt, GenerationGuard, MeaPetOutputStreamParser, PresentationAction,
    PresentationInput, TurnPresentation, TurnToken,
};
use meapet_direct::{
    CanonicalChatRequest, CanonicalMessage, ContentPart, DirectClient, DirectProtocol,
    DirectStreamEvent, MessageContent,
};
use meapet_mcp::{CompanionMcpServer, McpServerConfig};
use meapet_memory::{
    MemoryCreateInput, MemoryListFilter, MemoryScope, MemoryStore, MemoryUpdatePatch,
    RetrievalOptions, CORE_PROFILE_SLOT_KEYS, SCOPE_OWNER, SUMMARIZED_CHAT_RETENTION_DAYS,
};
use meapet_onebot::{
    validate_onebot_config, ConversationTarget, OneBotDoctorStatus, OneBotService,
};
use meapet_protocol::{
    builtin_tool_definitions, make_pong, CapabilityRegistry, ChatAttachment, CompanionState,
    ConversationKey, ErrorCategory, FileAttachmentMeta, FrontendCapabilities, PanelCommand,
    PanelToPet, PetSnapshot, PetToPanel, ReplySegment, SystemTimelineEntry, ToolErrorCode,
    ToolExecutionError, TurnStatus, TurnTranscript,
};
use meapet_tts::{
    non_empty_path, scan_voice_packs, GsvConfig, GsvReferenceAudio, MimoTtsConfig,
    TranslationRouterConfig, TtsEngineKind, TtsRouter, TtsRouterConfig, VoicePackInfo,
};
use meapet_vision::{
    build_watch_prompt, compute_next_watch_delay_ms, enumerate_visible_windows,
    relay_observe_image, resolve_vision_route, CaptureRegion, CaptureScope, VisionCaptureResult,
    VisionMode, VisionService, WatcherStatus,
};
use meapet_voice::{
    build_asr_backend, hotkey_is_safe, probe_voice_doctor, GlobalPushToTalk, KwsEvent,
    LiveKwsListener, LiveVoiceSession, PttEvent, VoicePipelineEvent,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::sync::{broadcast, mpsc};
use tokio_util::sync::CancellationToken;

pub use doctor::{BackendDoctorStatus, ConfigDoctorReport, DoctorReport, McpDoctorStatus};
pub use events::RuntimeEvent;
pub use interaction::{BodyZone, InteractionOutcome, PetInteractionEngine};
pub use updater::{check_for_updates, UpdateCheckResult};

const PROACTIVE_QUEUE_CAP: usize = 16;

/// Startup options for [`AppRuntime`].
#[derive(Clone, Default)]
pub struct RuntimeOptions {
    pub config_path: Option<PathBuf>,
    pub memory_db_path: Option<PathBuf>,
    pub renderer_name: String,
    pub supported_moods: Vec<String>,
    pub supported_motions: Vec<String>,
    pub enable_audio_output: bool,
    pub vision_service: Option<Arc<VisionService>>,
}

impl RuntimeOptions {
    pub fn headless_in_memory() -> Self {
        Self {
            config_path: None,
            memory_db_path: None,
            renderer_name: "png".to_string(),
            supported_moods: default_moods(),
            supported_motions: vec!["Idle:0".to_string(), "Angry:0".to_string()],
            enable_audio_output: false,
            vision_service: None,
        }
    }
}

fn default_moods() -> Vec<String> {
    vec![
        "neutral",
        "happy",
        "curious",
        "surprised",
        "annoyed",
        "sad",
        "shy",
        "angry",
        "soft",
    ]
    .into_iter()
    .map(String::from)
    .collect()
}

fn unix_now_f64() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

/// Core headless application runtime owning configuration, memory, backends, TTS/audio,
/// Phase 2 vision/voice/OneBot services, and events.
pub struct AppRuntime {
    config_path: Option<PathBuf>,
    migrated_config_backup: Option<PathBuf>,
    config: RwLock<ConfigV2>,
    memory: Arc<MemoryStore>,
    registry: Arc<CapabilityRegistry>,
    generation: Arc<GenerationGuard>,
    tts: RwLock<Arc<TtsRouter>>,
    audio: Mutex<Option<Arc<AudioPlayer>>>,
    echo_gate: EchoGate,
    vision: Arc<VisionService>,
    agent_backend: Mutex<Option<AgentBackend>>,
    agent_last_error: Mutex<Option<String>>,
    mcp_server: Mutex<Option<CompanionMcpServer>>,
    mcp_last_error: Mutex<Option<String>>,
    onebot: Mutex<Option<Arc<OneBotService>>>,
    onebot_last_error: Mutex<Option<String>>,
    onebot_poller_cancel: Mutex<Option<CancellationToken>>,
    active_onebot_turn_id: Mutex<Option<String>>,
    interaction_engine: PetInteractionEngine,
    voice_session: Mutex<Option<LiveVoiceSession>>,
    voice_state: Mutex<String>,
    ptt_hotkey: Mutex<Option<GlobalPushToTalk>>,
    ptt_last_error: Mutex<Option<String>>,
    ptt_active_session: AtomicBool,
    kws_listener: Mutex<Option<LiveKwsListener>>,
    kws_last_error: Mutex<Option<String>>,
    watcher_cancel: Mutex<Option<CancellationToken>>,
    consolidation_cancel: Mutex<Option<CancellationToken>>,
    consolidation_running: Arc<AtomicBool>,
    standby: AtomicBool,
    last_interaction_at: Mutex<Instant>,
    event_tx: broadcast::Sender<RuntimeEvent>,
    capabilities: RwLock<FrontendCapabilities>,
    companion_state: RwLock<CompanionState>,
    proactive_queue: Mutex<VecDeque<Vec<ReplySegment>>>,
    busy: AtomicBool,
    turn_counter: AtomicU64,
    active_turn_id: Mutex<Option<String>>,
}

impl AppRuntime {
    /// Initializes `AppRuntime`, migrating v1 config / v<6 SQLite DB safely with backups.
    pub async fn start(opts: RuntimeOptions) -> Result<Arc<Self>, String> {
        let (mut config, migrated_backup, _notes) = match opts.config_path.as_deref() {
            Some(path) => ConfigV2::load_or_migrate(path)?,
            None => (ConfigV2::default(), None, Vec::new()),
        };

        let ids_generated = config.ensure_runtime_ids();
        if ids_generated {
            if let Some(ref p) = opts.config_path {
                let _ = config.save(p);
            }
        }

        let memory = match opts.memory_db_path.as_deref() {
            Some(path) => Arc::new(MemoryStore::open(path)?),
            None => Arc::new(MemoryStore::open_in_memory()?),
        };
        let _ = memory.lifecycle_maintenance(SUMMARIZED_CHAT_RETENTION_DAYS);

        let tts_router = Arc::new(build_tts_router(&config));
        let hangover_ms = config
            .voice_input
            .echo_gate_tail_ms
            .max(config.audio.echo_gate_tail_ms);
        let audio_player = if opts.enable_audio_output {
            match AudioPlayer::with_hangover_ms(hangover_ms) {
                Ok(player) => {
                    player.set_volume_percent(config.audio.tts_volume_percent);
                    Some(Arc::new(player))
                }
                Err(_) => None,
            }
        } else {
            None
        };
        let echo_gate = audio_player
            .as_ref()
            .map(|p| p.echo_gate())
            .unwrap_or_else(|| EchoGate::new(hangover_ms));
        let vision = opts
            .vision_service
            .unwrap_or_else(|| Arc::new(VisionService::headless_default()));

        let renderer = if opts.renderer_name.trim().is_empty() {
            if config.live2d.enabled {
                "live2d".to_string()
            } else {
                "png".to_string()
            }
        } else {
            opts.renderer_name.clone()
        };
        let moods = if opts.supported_moods.is_empty() {
            default_moods()
        } else {
            opts.supported_moods.clone()
        };
        let motions = if opts.supported_motions.is_empty() {
            vec!["Idle:0".to_string()]
        } else {
            opts.supported_motions.clone()
        };

        let caps = FrontendCapabilities::new(
            renderer,
            moods,
            motions,
            tts_router.is_enabled(),
            tts_router.supported_languages(),
            true,
            true,
        );

        let tier = memory.get_affection_tier();
        let companion_state = CompanionState {
            affection_level: tier.label.to_string(),
            character_state: "idle".to_string(),
            current_mood: "neutral".to_string(),
            busy: false,
        };

        let (event_tx, _) = broadcast::channel(256);
        let runtime = Arc::new(Self {
            config_path: opts.config_path,
            migrated_config_backup: migrated_backup,
            config: RwLock::new(config),
            memory,
            registry: Arc::new(CapabilityRegistry::new()),
            generation: Arc::new(GenerationGuard::new()),
            tts: RwLock::new(tts_router),
            audio: Mutex::new(audio_player),
            echo_gate,
            vision,
            agent_backend: Mutex::new(None),
            agent_last_error: Mutex::new(None),
            mcp_server: Mutex::new(None),
            mcp_last_error: Mutex::new(None),
            onebot: Mutex::new(None),
            onebot_last_error: Mutex::new(None),
            onebot_poller_cancel: Mutex::new(None),
            active_onebot_turn_id: Mutex::new(None),
            interaction_engine: PetInteractionEngine::new(),
            voice_session: Mutex::new(None),
            voice_state: Mutex::new("idle".to_string()),
            ptt_hotkey: Mutex::new(None),
            ptt_last_error: Mutex::new(None),
            ptt_active_session: AtomicBool::new(false),
            kws_listener: Mutex::new(None),
            kws_last_error: Mutex::new(None),
            watcher_cancel: Mutex::new(None),
            consolidation_cancel: Mutex::new(None),
            consolidation_running: Arc::new(AtomicBool::new(false)),
            standby: AtomicBool::new(false),
            last_interaction_at: Mutex::new(Instant::now()),
            event_tx,
            capabilities: RwLock::new(caps),
            companion_state: RwLock::new(companion_state),
            proactive_queue: Mutex::new(VecDeque::with_capacity(PROACTIVE_QUEUE_CAP)),
            busy: AtomicBool::new(false),
            turn_counter: AtomicU64::new(1),
            active_turn_id: Mutex::new(None),
        });

        runtime.register_builtin_capabilities()?;
        runtime.rebuild_backends().await;
        Ok(runtime)
    }

    /// Subscribes to live [`RuntimeEvent`] updates.
    pub fn subscribe(&self) -> broadcast::Receiver<RuntimeEvent> {
        self.event_tx.subscribe()
    }

    pub fn memory(&self) -> &Arc<MemoryStore> {
        &self.memory
    }

    pub fn registry(&self) -> &Arc<CapabilityRegistry> {
        &self.registry
    }

    pub fn echo_gate(&self) -> EchoGate {
        self.echo_gate.clone()
    }

    pub fn onebot_service(&self) -> Option<Arc<OneBotService>> {
        self.onebot
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn config_snapshot(&self) -> ConfigV2 {
        self.config.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn capabilities_snapshot(&self) -> FrontendCapabilities {
        self.capabilities
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn set_renderer_name(&self, renderer: impl Into<String>) {
        let name = renderer.into();
        if !name.trim().is_empty() {
            self.capabilities
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .renderer = name;
        }
    }

    pub fn companion_state_snapshot(&self) -> CompanionState {
        let mut st = self
            .companion_state
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        st.busy = self.busy.load(Ordering::Acquire);
        st.affection_level = self.memory.get_affection_tier().label.to_string();
        st
    }

    pub fn current_conversation_key(&self) -> ConversationKey {
        let cfg = self.config_snapshot();
        if cfg.llm.mode == "agent" {
            ConversationKey::new("agent", cfg.llm.agent.kind, cfg.llm.agent.session_id)
        } else {
            ConversationKey::new("direct", cfg.llm.direct.protocol, "default")
        }
    }

    fn emit(&self, ev: RuntimeEvent) {
        let _ = self.event_tx.send(ev);
    }

    /// Registers the 4 unified capabilities (`meapet_say`, `meapet_express`, `meapet_get_state`,
    /// `meapet_capture_screen`) once in [`CapabilityRegistry`].
    fn register_builtin_capabilities(self: &Arc<Self>) -> Result<(), String> {
        let defs = builtin_tool_definitions();
        for def in defs {
            let rt = Arc::downgrade(self);
            let name = def.name.clone();
            self.registry.register(
                def,
                Arc::new(move |inv| {
                    let Some(runtime) = rt.upgrade() else {
                        return Err(ToolExecutionError::new(
                            ToolErrorCode::ExecutionFailed,
                            "MeaPet 运行时已停止。",
                            false,
                        ));
                    };
                    match name.as_str() {
                        "meapet_get_state" => Ok(json!({
                            "frontend_capabilities": runtime.capabilities_snapshot(),
                            "companion_state": runtime.companion_state_snapshot(),
                        })),
                        "meapet_express" => runtime.handle_tool_express(&inv.arguments),
                        "meapet_say" => runtime.handle_tool_say(&inv.arguments),
                        "meapet_capture_screen" => runtime.handle_tool_capture_screen(&inv.request_id, &inv.arguments),
                        _ => Err(ToolExecutionError::new(
                            ToolErrorCode::ToolUnavailable,
                            "未知工具。",
                            false,
                        )),
                    }
                }),
            )?;
        }
        Ok(())
    }

    fn handle_tool_capture_screen(
        &self,
        request_id: &str,
        args: &serde_json::Map<String, Value>,
    ) -> Result<Value, ToolExecutionError> {
        let scope_str = args
            .get("scope")
            .and_then(Value::as_str)
            .unwrap_or("full_screen");
        let region = args.get("region").and_then(|v| {
            if v.is_null() {
                None
            } else {
                serde_json::from_value::<CaptureRegion>(v.clone()).ok()
            }
        });
        let application = args
            .get("application")
            .and_then(Value::as_str)
            .unwrap_or("");
        let scope = CaptureScope::from_args(scope_str, region, application).map_err(|msg| {
            ToolExecutionError::new(ToolErrorCode::InvalidArguments, msg, false)
        })?;
        let cfg = self.config_snapshot();
        match self.vision.request_capture_blocking(
            &cfg.vision,
            &cfg.llm,
            request_id.to_string(),
            scope,
            "meapet_capture_screen".to_string(),
        ) {
            Ok(result) => Ok(VisionService::to_tool_result_json(result)),
            Err(err) => Err(ToolExecutionError::new(
                ToolErrorCode::ExecutionFailed,
                err,
                true,
            )),
        }
    }

    fn handle_tool_express(
        &self,
        args: &serde_json::Map<String, Value>,
    ) -> Result<Value, ToolExecutionError> {
        let caps = self.capabilities_snapshot();
        let mood = args
            .get("mood")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        let motion = args
            .get("motion")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();

        if mood.is_empty() && motion.is_empty() {
            return Err(ToolExecutionError::new(
                ToolErrorCode::InvalidArguments,
                "mood 与 motion 不能同时为空。",
                false,
            ));
        }

        if !mood.is_empty() && !caps.supported_moods.iter().any(|m| m == &mood) {
            return Ok(json!({
                "status": "unsupported",
                "field": "mood",
                "requested": mood,
            }));
        }
        if !motion.is_empty() && !caps.supported_motions.iter().any(|m| m == &motion) {
            return Ok(json!({
                "status": "unsupported",
                "field": "motion",
                "requested": motion,
            }));
        }

        if !mood.is_empty() {
            self.companion_state
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .current_mood = mood.clone();
            self.emit(RuntimeEvent::MoodChanged { mood: mood.clone() });
        }
        if !motion.is_empty() {
            let (group, index) = match motion.split_once(':') {
                Some((g, i)) => (g.trim().to_string(), i.trim().parse::<i32>().unwrap_or(0)),
                None => (motion.clone(), 0),
            };
            self.emit(RuntimeEvent::MotionRequested { group, index });
        }

        Ok(json!({
            "status": "applied",
            "mood": mood,
            "motion": motion,
        }))
    }

    fn handle_tool_say(
        self: &Arc<Self>,
        args: &serde_json::Map<String, Value>,
    ) -> Result<Value, ToolExecutionError> {
        let raw_segments = args
            .get("segments")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                ToolExecutionError::new(
                    ToolErrorCode::InvalidArguments,
                    "segments 必须是非空数组。",
                    false,
                )
            })?;
        if raw_segments.is_empty() {
            return Err(ToolExecutionError::new(
                ToolErrorCode::InvalidArguments,
                "segments 至少包含一个分段。",
                false,
            ));
        }

        let mut parsed = Vec::with_capacity(raw_segments.len());
        for (idx, item) in raw_segments.iter().enumerate() {
            let Some(obj) = item.as_object() else {
                return Err(ToolExecutionError::new(
                    ToolErrorCode::InvalidArguments,
                    "segments 元素必须是对象。",
                    false,
                ));
            };
            let mut provided = Vec::new();
            for field in [
                "display_text",
                "voice_text",
                "voice_language",
                "mood",
                "tts_style",
            ] {
                if obj.contains_key(field) {
                    provided.push(field);
                }
            }
            let get_s = |k: &str| obj.get(k).and_then(Value::as_str).unwrap_or("").to_string();
            let seg = ReplySegment::with_provided_fields(
                get_s("display_text"),
                get_s("voice_text"),
                get_s("voice_language"),
                get_s("mood"),
                get_s("tts_style"),
                idx,
                provided,
            );
            let missing = seg.missing_required_fields();
            if !missing.is_empty() {
                return Err(ToolExecutionError::new(
                    ToolErrorCode::InvalidArguments,
                    format!("第 {idx} 段缺少必需字段: {}", missing.join(", ")),
                    false,
                ));
            }
            parsed.push(seg);
        }

        let is_busy = self.busy.load(Ordering::Acquire);
        if is_busy {
            let mut q = self
                .proactive_queue
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if q.len() >= PROACTIVE_QUEUE_CAP {
                q.pop_front();
            }
            q.push_back(parsed);
            return Ok(json!({"status": "queued", "deferred": true}));
        }

        // Present immediately in a background task
        let rt = Arc::clone(self);
        let token = self.generation.begin_next();
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                rt.present_proactive_segments(parsed, token).await;
            });
        }
        Ok(json!({"status": "queued", "deferred": false}))
    }

    async fn present_proactive_segments(
        self: &Arc<Self>,
        segments: Vec<ReplySegment>,
        token: TurnToken,
    ) {
        let cfg = self.config_snapshot();
        let turn_id = format!(
            "proactive-{}",
            self.turn_counter.fetch_add(1, Ordering::Relaxed)
        );
        let min_ms = cfg.bubble_duration_ms.reply;
        let tts = self.tts.read().unwrap_or_else(|e| e.into_inner()).clone();
        for seg in segments {
            if token.is_cancelled() {
                return;
            }
            self.present_single_segment(&turn_id, seg, min_ms, &tts, &token)
                .await;
        }
    }

    /// Rebuilds the active backend (Agent Link v1 / Hermes / OpenClaw or Direct),
    /// Companion MCP server, and OneBot v11 channel + Hub.
    async fn rebuild_backends(self: &Arc<Self>) {
        // Shut down existing Agent, MCP server, and OneBot service first
        if let Some(old_agent) = self
            .agent_backend
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            old_agent.shutdown();
        }
        *self
            .agent_last_error
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;

        if let Some(old_mcp) = self
            .mcp_server
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            old_mcp.shutdown();
        }
        *self
            .mcp_last_error
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;

        if let Some(old_cancel) = self
            .onebot_poller_cancel
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            old_cancel.cancel();
        }
        if let Some(old_watch) = self
            .watcher_cancel
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            old_watch.cancel();
        }
        if let Some(old_cons) = self
            .consolidation_cancel
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            old_cons.cancel();
        }
        // Always unregister previous global PTT hotkey & KWS listener before applying updated config.
        let _ = self
            .ptt_hotkey
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        *self
            .ptt_last_error
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
        self.ptt_active_session.store(false, Ordering::Release);
        if let Some(mut old_kws) = self
            .kws_listener
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            old_kws.stop();
        }
        *self
            .kws_last_error
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
        if let Some(old_ob) = self
            .onebot
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            old_ob.shutdown();
        }
        *self
            .onebot_last_error
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;

        let mut cfg = self.config_snapshot();
        let new_tts = Arc::new(build_tts_router(&cfg));
        {
            let mut tts_guard = self.tts.write().unwrap_or_else(|e| e.into_inner());
            tts_guard.stop_workers();
            *tts_guard = Arc::clone(&new_tts);
        }
        {
            let mut caps = self.capabilities.write().unwrap_or_else(|e| e.into_inner());
            caps.tts_enabled = new_tts.is_enabled();
            caps.tts_languages = new_tts.supported_languages();
        }
        let hangover_ms = cfg
            .voice_input
            .echo_gate_tail_ms
            .max(cfg.audio.echo_gate_tail_ms);
        self.echo_gate.set_hangover_ms(hangover_ms);
        if let Some(ref player) = *self.audio.lock().unwrap_or_else(|e| e.into_inner()) {
            player.set_volume_percent(cfg.audio.tts_volume_percent);
            player.echo_gate().set_hangover_ms(hangover_ms);
        }

        // Start active Agent backend when mode == "agent" (`agent_link` | `hermes` | `openclaw`)
        let is_agent_link =
            cfg.llm.mode == "agent" && cfg.llm.agent.kind.eq_ignore_ascii_case("agent_link");
        if cfg.llm.mode == "agent" {
            let kind_lower = cfg.llm.agent.kind.trim().to_ascii_lowercase();
            let started: Result<AgentBackend, String> = match kind_lower.as_str() {
                "agent_link" => AgentLinkClient::start(
                    AgentLinkConfig {
                        base_url: cfg.llm.agent.base_url.clone(),
                        auth_token: cfg.llm.agent.resolved_auth_token(),
                        device_id: cfg.llm.agent.device_id.clone(),
                        session_id: cfg.llm.agent.session_id.clone(),
                        client_version: env!("CARGO_PKG_VERSION").to_string(),
                        allow_insecure_ws: cfg.llm.agent.allow_insecure_ws,
                        verify_tls: cfg.llm.agent.tls.verify,
                        ca_file: cfg.llm.agent.tls.ca_file.clone(),
                        timeout_seconds: cfg.llm.agent.timeout_seconds,
                        extensions: cfg.llm.agent.extensions.clone(),
                    },
                    Arc::clone(&self.registry),
                )
                .map(|c| AgentBackend::AgentLink(Arc::new(c))),
                "hermes" => HermesClient::start(HermesConfig {
                    base_url: cfg.llm.agent.base_url.clone(),
                    auth_token: cfg.llm.agent.resolved_auth_token(),
                    model: cfg.llm.agent.model.clone(),
                    session_id: cfg.llm.agent.session_id.clone(),
                    remote_session_id: cfg.llm.agent.remote_session_id.clone(),
                    history_turns: cfg.llm.agent.history_turns,
                    timeout_seconds: cfg.llm.agent.timeout_seconds,
                    allow_insecure_ws: cfg.llm.agent.allow_insecure_ws,
                    verify_tls: cfg.llm.agent.tls.verify,
                    ca_file: cfg.llm.agent.tls.ca_file.clone(),
                })
                .map(|c| AgentBackend::Hermes(Arc::new(c))),
                "openclaw" => {
                    let resolved_identity_path = if !cfg.llm.agent.identity_path.trim().is_empty() {
                        cfg.llm.agent.identity_path.clone()
                    } else if let Some(ref cfg_path) = self.config_path {
                        cfg_path
                            .parent()
                            .unwrap_or_else(|| Path::new("."))
                            .join("openclaw_device_identity.json")
                            .to_string_lossy()
                            .into_owned()
                    } else {
                        String::new()
                    };
                    OpenClawClient::start(OpenClawConfig {
                        base_url: cfg.llm.agent.base_url.clone(),
                        auth_token: cfg.llm.agent.resolved_auth_token(),
                        session_key: cfg.llm.agent.session_key.clone(),
                        session_id: cfg.llm.agent.session_id.clone(),
                        identity_path: resolved_identity_path,
                        client_version: env!("CARGO_PKG_VERSION").to_string(),
                        timeout_seconds: cfg.llm.agent.timeout_seconds,
                        allow_insecure_ws: cfg.llm.agent.allow_insecure_ws,
                        verify_tls: cfg.llm.agent.tls.verify,
                        ca_file: cfg.llm.agent.tls.ca_file.clone(),
                    })
                    .map(|c| AgentBackend::OpenClaw(Arc::new(c)))
                }
                other => Err(format!("不支持的 Agent 类型: {other}")),
            };
            match started {
                Ok(backend) => {
                    *self
                        .agent_backend
                        .lock()
                        .unwrap_or_else(|e| e.into_inner()) = Some(backend);
                }
                Err(err) => {
                    *self
                        .agent_last_error
                        .lock()
                        .unwrap_or_else(|e| e.into_inner()) = Some(err);
                }
            }
        }

        // Start Companion MCP ONLY when enabled AND not using Agent Link (`docs/backend-and-control.md` §3.4)
        if cfg.agent_control.enabled && !is_agent_link {
            let raw_token = cfg.agent_control.auth_token.trim();
            if raw_token.is_empty() {
                // Auto-generate >= 32 char OS CSPRNG token and persist back to config ONLY when raw field is empty
                let generated = generate_hex_id(24); // 48 hex chars
                cfg.agent_control.auth_token = generated;
                *self.config.write().unwrap_or_else(|e| e.into_inner()) = cfg.clone();
                if let Some(ref p) = self.config_path {
                    let _ = cfg.save(p);
                }
            } else if is_env_placeholder(raw_token)
                && cfg.agent_control.resolved_auth_token().is_empty()
            {
                // Fail-closed: NEVER overwrite a configured $ENV_VAR placeholder on disk when unset!
                *self
                    .mcp_last_error
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()) = Some(format!(
                    "Companion MCP auth_token 引用的环境变量 '{raw_token}' 未设置，已拒绝启动（未覆盖磁盘配置）。"
                ));
            }

            if !is_env_placeholder(cfg.agent_control.auth_token.trim())
                || !cfg.agent_control.resolved_auth_token().is_empty()
            {
                let mcp_cfg = McpServerConfig {
                    listen_host: cfg.agent_control.listen_host.clone(),
                    port: cfg.agent_control.port,
                    allowed_agent_ip: cfg.agent_control.allowed_agent_ip.clone(),
                    auth_token: cfg.agent_control.resolved_auth_token(),
                    allow_insecure_http: cfg.agent_control.allow_insecure_http,
                    cert_file: cfg.agent_control.cert_file.clone(),
                    key_file: cfg.agent_control.key_file.clone(),
                    ca_file: cfg.agent_control.ca_file.clone(),
                    ..McpServerConfig::default()
                };
                match CompanionMcpServer::start(mcp_cfg, Arc::clone(&self.registry)).await {
                    Ok(server) => {
                        *self.mcp_server.lock().unwrap_or_else(|e| e.into_inner()) = Some(server);
                    }
                    Err(reason) => {
                        *self
                            .mcp_last_error
                            .lock()
                            .unwrap_or_else(|e| e.into_inner()) = Some(reason);
                    }
                }
            }
        }

        // Start OneBot v11 channel + Hub when enabled (errors are isolated and never crash core)
        if cfg.onebot.enabled {
            match OneBotService::start(cfg.onebot.clone()).await {
                Ok(service) => {
                    *self.onebot.lock().unwrap_or_else(|e| e.into_inner()) =
                        Some(Arc::clone(&service));
                    let poller_cancel = CancellationToken::new();
                    *self
                        .onebot_poller_cancel
                        .lock()
                        .unwrap_or_else(|e| e.into_inner()) = Some(poller_cancel.clone());
                    let rt_weak = Arc::downgrade(self);
                    tokio::spawn(async move {
                        loop {
                            tokio::select! {
                                _ = poller_cancel.cancelled() => break,
                                _ = tokio::time::sleep(Duration::from_millis(200)) => {}
                            }
                            let Some(rt) = rt_weak.upgrade() else {
                                break;
                            };
                            if rt.busy.load(Ordering::Acquire) {
                                continue;
                            }
                            if let Some(turn) = service.take_ready_turn() {
                                *rt.active_onebot_turn_id
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner()) =
                                    Some(turn.turn_id.clone());
                                let cfg_snap = rt.config_snapshot();
                                let scope = match turn.target {
                                    ConversationTarget::Group { group_id } => {
                                        MemoryScope::OneBotGroup(group_id.to_string())
                                    }
                                    ConversationTarget::Private { user_id } => {
                                        MemoryScope::for_onebot(
                                            false,
                                            None,
                                            &user_id.to_string(),
                                            &cfg_snap.memory.owner_onebot_user_ids,
                                        )
                                    }
                                };
                                if rt
                                    .submit_chat_with_onebot(
                                        turn.prompt,
                                        "onebot",
                                        Some(turn.turn_id.clone()),
                                        scope,
                                    )
                                    .is_err()
                                {
                                    {
                                        let mut guard = rt
                                            .active_onebot_turn_id
                                            .lock()
                                            .unwrap_or_else(|e| e.into_inner());
                                        if guard.as_deref() == Some(turn.turn_id.as_str()) {
                                            *guard = None;
                                        }
                                    }
                                    service.fail_turn(&turn.turn_id, None).await;
                                }
                            }
                        }
                    });
                }
                Err(reason) => {
                    *self
                        .onebot_last_error
                        .lock()
                        .unwrap_or_else(|e| e.into_inner()) = Some(reason);
                }
            }
        }

        // Start optional background proactive screen Watcher (strictly OFF by default!)
        if cfg.watcher.enabled {
            let watch_cancel = CancellationToken::new();
            *self
                .watcher_cancel
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = Some(watch_cancel.clone());
            let rt_weak = Arc::downgrade(self);
            tokio::spawn(async move {
                let mut tick: u64 = 1;
                loop {
                    let delay_ms = {
                        let Some(rt) = rt_weak.upgrade() else {
                            break;
                        };
                        let wcfg = rt.config_snapshot().watcher;
                        if !wcfg.enabled {
                            break;
                        }
                        compute_next_watch_delay_ms(&wcfg, tick)
                    };
                    tick = tick.wrapping_add(1);
                    tokio::select! {
                        _ = watch_cancel.cancelled() => break,
                        _ = tokio::time::sleep(Duration::from_millis(delay_ms)) => {}
                    }
                    let Some(rt) = rt_weak.upgrade() else {
                        break;
                    };
                    let wcfg = rt.config_snapshot().watcher;
                    if !wcfg.enabled || rt.standby.load(Ordering::Acquire) {
                        continue;
                    }
                    if wcfg.idle_only && rt.busy.load(Ordering::Acquire) {
                        continue;
                    }
                    let _ = rt.trigger_watch_now(None, None).await;
                }
            });
        }

        // Start background Sleep-time Consolidation scheduler (Direct mode + memory enabled only)
        if cfg.llm.mode == "direct"
            && cfg.memory.enabled
            && cfg.memory.sleep_consolidation.enabled
        {
            let cons_cancel = CancellationToken::new();
            *self
                .consolidation_cancel
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = Some(cons_cancel.clone());
            let rt_weak = Arc::downgrade(self);
            tokio::spawn(async move {
                loop {
                    tokio::select! {
                        _ = cons_cancel.cancelled() => break,
                        _ = tokio::time::sleep(Duration::from_secs(60)) => {}
                    }
                    let Some(rt) = rt_weak.upgrade() else {
                        break;
                    };
                    let cfg_now = rt.config_snapshot();
                    let reports = memory_worker::run_sleep_consolidation_tick(
                        &rt.memory,
                        &cfg_now,
                        &rt.busy,
                        &rt.consolidation_running,
                        cons_cancel.clone(),
                    )
                    .await;
                    for rep in reports {
                        rt.emit(RuntimeEvent::MemoryConsolidated {
                            scope: rep.scope,
                            memories_added: rep.memories_added,
                            memories_superseded: rep.memories_superseded,
                            profile_updated: rep.profile_updated,
                            diary_updated: rep.diary_updated,
                            foresights_changed: rep.foresights_changed,
                        });
                    }
                }
            });
        }

        // Sync global Push-to-Talk hotkey (strictly gated on `voice_input.enabled`).
        if !cfg.voice_input.enabled {
            if let Some(mut vs) = self
                .voice_session
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take()
            {
                vs.stop();
                *self.voice_state.lock().unwrap_or_else(|e| e.into_inner()) = "idle".to_string();
            }
        } else {
            let hotkey = cfg.voice_input.ptt_hotkey.trim().to_string();
            if !hotkey.is_empty() {
                if !hotkey_is_safe(&hotkey) {
                    *self
                        .ptt_last_error
                        .lock()
                        .unwrap_or_else(|e| e.into_inner()) = Some(format!(
                        "全局 PTT 热键 '{hotkey}' 缺少修饰键或无法解析，已拒绝注册。"
                    ));
                } else {
                    let rt_weak = Arc::downgrade(self);
                    let handle = tokio::runtime::Handle::current();
                    match GlobalPushToTalk::start(&hotkey, move |ev| {
                        let Some(rt) = rt_weak.upgrade() else {
                            return;
                        };
                        match ev {
                            PttEvent::Pressed => {
                                // Only start a PTT-owned capture if no voice session is already active.
                                let already_running = rt
                                    .voice_session
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .is_some();
                                if already_running {
                                    return;
                                }
                                match rt.start_voice_input_internal(true, &handle) {
                                    Ok(_) => {
                                        rt.ptt_active_session.store(true, Ordering::Release);
                                    }
                                    Err(err) => {
                                        rt.emit(RuntimeEvent::VoiceStateChanged {
                                            state: "error".to_string(),
                                            detail: err,
                                            transcript: None,
                                        });
                                    }
                                }
                            }
                            PttEvent::Released => {
                                if rt.ptt_active_session.swap(false, Ordering::AcqRel) {
                                    let _ = rt.toggle_voice_input("stop", &handle);
                                }
                            }
                        }
                    }) {
                        Ok(ptt) => {
                            *self.ptt_hotkey.lock().unwrap_or_else(|e| e.into_inner()) = Some(ptt);
                        }
                        Err(reason) => {
                            *self
                                .ptt_last_error
                                .lock()
                                .unwrap_or_else(|e| e.into_inner()) = Some(reason);
                        }
                    }
                }
            }

            // Dual privacy gate: KWS always-on wake-word listener ONLY starts when BOTH
            // `voice_input.enabled` AND `voice_input.wake_word.enabled` are explicitly true.
            if cfg.voice_input.wake_word.enabled {
                let sherpa_lib = non_empty_path(&cfg.voice_input.sherpa_library_path)
                    .or_else(|| non_empty_path(&cfg.tts.sherpa_library_path));
                let rt_weak = Arc::downgrade(self);
                let handle = tokio::runtime::Handle::current();
                match LiveKwsListener::start(
                    &cfg.voice_input,
                    sherpa_lib.as_deref(),
                    Some(self.echo_gate.clone()),
                    move |ev| {
                        let Some(rt) = rt_weak.upgrade() else {
                            return;
                        };
                        match ev {
                            KwsEvent::Detected { keyword } => {
                                rt.emit(RuntimeEvent::VoiceStateChanged {
                                    state: rt.voice_state_snapshot(),
                                    detail: format!("听到唤醒词「{keyword}」"),
                                    transcript: None,
                                });
                                let already_running = rt
                                    .voice_session
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .is_some();
                                if !already_running {
                                    if let Err(err) = rt.start_voice_input_internal(false, &handle)
                                    {
                                        rt.emit(RuntimeEvent::VoiceStateChanged {
                                            state: "error".to_string(),
                                            detail: err,
                                            transcript: None,
                                        });
                                    }
                                }
                            }
                            KwsEvent::Error { safe_message } => {
                                *rt.kws_last_error.lock().unwrap_or_else(|e| e.into_inner()) =
                                    Some(safe_message.clone());
                                rt.emit(RuntimeEvent::VoiceStateChanged {
                                    state: "error".to_string(),
                                    detail: safe_message,
                                    transcript: None,
                                });
                            }
                        }
                    },
                ) {
                    Ok(listener) => {
                        *self.kws_listener.lock().unwrap_or_else(|e| e.into_inner()) =
                            Some(listener);
                    }
                    Err(reason) => {
                        *self
                            .kws_last_error
                            .lock()
                            .unwrap_or_else(|e| e.into_inner()) = Some(reason);
                    }
                }
            }
        }
    }

    /// Returns whether the background KWS wake-word listener is currently running.
    pub fn kws_is_active(&self) -> bool {
        self.kws_listener
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
    }

    /// Returns the last non-fatal KWS startup or runtime error.
    pub fn kws_last_error(&self) -> Option<String> {
        self.kws_last_error
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Returns whether a global Push-to-Talk hotkey is currently registered and armed.
    pub fn ptt_is_armed(&self) -> bool {
        self.ptt_hotkey
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .is_some_and(GlobalPushToTalk::is_armed)
    }

    /// Returns the last non-fatal PTT registration error (e.g., unsafe hotkey or conflict).
    pub fn ptt_last_error(&self) -> Option<String> {
        self.ptt_last_error
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Updates standby mode state (skips proactive watching when true).
    pub fn set_standby(&self, enabled: bool) {
        self.standby.store(enabled, Ordering::Release);
    }

    /// Returns current voice input pipeline state (`"idle"` / `"listening"` / `"processing"`).
    pub fn voice_state_snapshot(&self) -> String {
        self.voice_state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Executes a Phase 3A body-zone pet interaction (`upper` / `lower_left` / `lower_right`).
    pub fn trigger_pet_interaction(self: &Arc<Self>, zone_str: &str) -> Option<InteractionOutcome> {
        let cfg = self.config_snapshot();
        let base_dir = self
            .config_path
            .as_deref()
            .and_then(Path::parent)
            .filter(|p| !p.as_os_str().is_empty());
        let zone = BodyZone::parse(zone_str);
        let outcome = self.interaction_engine.trigger(
            zone,
            &cfg.click_feedback,
            base_dir,
            cfg.bubble_duration_ms.interaction,
        )?;

        *self
            .last_interaction_at
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Instant::now();

        let has_audio = if let Some(ref wav) = outcome.wav_bytes {
            let player = self
                .audio
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            if let Some(p) = player {
                p.set_volume_percent(cfg.audio.sfx_volume_percent);
                p.play_wav_bytes(wav.clone()).is_ok()
            } else {
                false
            }
        } else {
            false
        };

        self.companion_state
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .current_mood = outcome.mood.clone();

        self.emit(RuntimeEvent::PetInteraction {
            zone: outcome.zone.dir_name().to_string(),
            display_text: outcome.display_text.clone(),
            mood: outcome.mood.clone(),
        });
        self.emit(RuntimeEvent::MoodChanged {
            mood: outcome.mood.clone(),
        });
        self.emit(RuntimeEvent::MotionRequested {
            group: outcome.motion_group.clone(),
            index: outcome.motion_index,
        });
        self.emit(RuntimeEvent::BubbleFinalize {
            turn_id: format!("interaction-{}", outcome.zone.dir_name()),
            segment: ReplySegment::new(
                outcome.display_text.clone(),
                String::new(),
                String::new(),
                outcome.mood.clone(),
                String::new(),
                0,
            ),
            duration_ms: outcome.bubble_duration_ms,
            has_audio,
        });

        if outcome.award_affection {
            if let Ok(milestone) = self.memory.add_affection(1) {
                let aff = self.memory.get_affection();
                let tier = self.memory.get_affection_tier();
                self.emit(RuntimeEvent::AffectionChanged {
                    affection: aff,
                    tier: tier.label.to_string(),
                    milestone_line: milestone.map(String::from),
                });
            }
        }

        Some(outcome)
    }

    /// Processes a recognized voice transcript (used by live `cpal` pipeline and E2E tests).
    pub fn handle_voice_transcript(
        self: &Arc<Self>,
        text: String,
        auto_send: bool,
    ) -> Option<String> {
        let clean = text.trim().to_string();
        if clean.is_empty() {
            return None;
        }
        self.emit(RuntimeEvent::VoiceStateChanged {
            state: self.voice_state_snapshot(),
            detail: format!("语音识别结果：{clean}"),
            transcript: Some(clean.clone()),
        });
        if auto_send {
            self.submit_chat(clean, "voice").ok()
        } else {
            None
        }
    }

    /// Starts, stops, or toggles the live `cpal` + `EchoGate` + VAD + ASR microphone session.
    pub fn toggle_voice_input(
        self: &Arc<Self>,
        action: &str,
        rt_handle: &tokio::runtime::Handle,
    ) -> Result<String, String> {
        let want_start = {
            let guard = self
                .voice_session
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let currently_active = guard.is_some();
            match action.trim().to_ascii_lowercase().as_str() {
                "start" => true,
                "stop" => false,
                _ => !currently_active,
            }
        };

        if !want_start {
            self.ptt_active_session.store(false, Ordering::Release);
            let old = self
                .voice_session
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take();
            if let Some(mut sess) = old {
                sess.stop();
            }
            *self.voice_state.lock().unwrap_or_else(|e| e.into_inner()) = "idle".to_string();
            self.emit(RuntimeEvent::VoiceStateChanged {
                state: "idle".to_string(),
                detail: "语音输入已停止".to_string(),
                transcript: None,
            });
            return Ok("idle".to_string());
        }

        self.start_voice_input_internal(false, rt_handle)
    }

    fn start_voice_input_internal(
        self: &Arc<Self>,
        force_manual_ptt: bool,
        rt_handle: &tokio::runtime::Handle,
    ) -> Result<String, String> {
        let mut guard = self
            .voice_session
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if guard.is_some() {
            return Ok(self.voice_state_snapshot());
        }

        let cfg = self.config_snapshot();
        if !cfg.voice_input.enabled {
            return Err("语音输入当前处于关闭状态，请在配置向导中开启 voice_input.enabled。".to_string());
        }
        let sherpa_lib = non_empty_path(&cfg.voice_input.sherpa_library_path)
            .or_else(|| non_empty_path(&cfg.tts.sherpa_library_path));
        let asr = Arc::from(build_asr_backend(
            sherpa_lib.as_deref(),
            &cfg.voice_input.asr,
            &cfg.voice_input.language,
        )?);
        let mut effective_voice_cfg = cfg.voice_input.clone();
        if effective_voice_cfg.sherpa_library_path.trim().is_empty() {
            if let Some(ref lib_p) = sherpa_lib {
                effective_voice_cfg.sherpa_library_path = lib_p.to_string_lossy().into_owned();
            }
        }
        let rt_weak = Arc::downgrade(self);
        let handle = rt_handle.clone();
        let session = LiveVoiceSession::start_with_mode(
            &effective_voice_cfg,
            force_manual_ptt,
            Some(self.echo_gate.clone()),
            asr,
            move |ev| {
                let Some(rt) = rt_weak.upgrade() else {
                    return;
                };
                match ev {
                    VoicePipelineEvent::StateChanged { state, detail } => {
                        *rt.voice_state.lock().unwrap_or_else(|e| e.into_inner()) = state.clone();
                        rt.emit(RuntimeEvent::VoiceStateChanged {
                            state,
                            detail,
                            transcript: None,
                        });
                    }
                    VoicePipelineEvent::TranscriptReady { text, auto_send } => {
                        let _enter = handle.enter();
                        let _ = rt.handle_voice_transcript(text, auto_send);
                    }
                    VoicePipelineEvent::Error { safe_message } => {
                        *rt.voice_state.lock().unwrap_or_else(|e| e.into_inner()) =
                            "idle".to_string();
                        rt.emit(RuntimeEvent::VoiceStateChanged {
                            state: "error".to_string(),
                            detail: safe_message,
                            transcript: None,
                        });
                    }
                }
            },
        )?;
        *guard = Some(session);
        *self.voice_state.lock().unwrap_or_else(|e| e.into_inner()) = "listening".to_string();
        Ok("listening".to_string())
    }

    /// Executes one privacy-gated screen observation (manual or scheduled Watcher).
    pub async fn trigger_watch_now(
        self: &Arc<Self>,
        scope_override: Option<&str>,
        application: Option<&str>,
    ) -> Result<String, String> {
        let cfg = self.config_snapshot();
        let route = resolve_vision_route(&cfg.vision, &cfg.llm);
        if route.mode == VisionMode::Disabled || !route.available {
            return Err(format!("屏幕观察暂不可用：{}", route.reason));
        }
        let scope_name = scope_override
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&cfg.vision.default_scope);
        let scope = match scope_name.trim().to_ascii_lowercase().as_str() {
            "application" => CaptureScope::Application {
                application: application.unwrap_or("").trim().to_string(),
            },
            "region" => CaptureScope::Region {
                region: CaptureRegion {
                    x: 0,
                    y: 0,
                    width: 1280,
                    height: 720,
                },
            },
            _ => CaptureScope::FullScreen,
        };

        let req_id = format!("watch-{}", generate_hex_id(8));
        self.emit(RuntimeEvent::StatusUpdate {
            state: "watching".to_string(),
            safe_text: "正在请求单次屏幕观察确认…".to_string(),
        });

        let capture = self
            .vision
            .request_capture(
                &cfg.vision,
                &cfg.llm,
                req_id,
                scope,
                "主动看屏观察（仅本机内存处理，绝不落盘）".to_string(),
            )
            .await?;

        let image = match capture {
            VisionCaptureResult::Captured { image, .. } => image,
            VisionCaptureResult::Denied { safe_message, .. } => {
                self.emit(RuntimeEvent::StatusUpdate {
                    state: "idle".to_string(),
                    safe_text: safe_message.clone(),
                });
                return Err(safe_message);
            }
        };

        let idle_mins = self
            .last_interaction_at
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .elapsed()
            .as_secs_f64()
            / 60.0;

        if route.mode == VisionMode::Relay {
            let obs = relay_observe_image(
                &cfg.vision,
                &image,
                "简明描述用户当前屏幕内容与活动",
                CancellationToken::new(),
            )
            .await?;
            let prompt = build_watch_prompt(&cfg.watcher, idle_mins, Some(&obs));
            self.submit_chat_with_attachments(prompt, "watcher", Vec::new(), None)
        } else {
            let prompt = build_watch_prompt(&cfg.watcher, idle_mins, None);
            let att = ChatAttachment {
                file_name: "screen_watch.png".to_string(),
                media_type: image.media_type.clone(),
                base64_data: image.to_base64(),
                sha256: None,
            };
            self.submit_chat_with_attachments(prompt, "watcher", vec![att], None)
        }
    }

    /// Runs non-destructive connectivity or TTS audition probes for the setup wizard.
    pub async fn test_connectivity(self: &Arc<Self>, target: &str) -> Value {
        let cfg = self.config_snapshot();
        match target.trim().to_ascii_lowercase().as_str() {
            "direct" => match provider::client_config(&cfg.llm.direct) {
                Ok(client) => match client.provider_catalog().await {
                    Ok(models) => json!({"ok": true, "target": "direct",
                        "message": format!("直连服务返回了 {} 个模型。", models.len())}),
                    Err(e) => json!({"ok": false, "target": "direct", "message": e.safe_message}),
                },
                Err(e) => json!({"ok": false, "target": "direct", "message": e.safe_message}),
            },
            "agent" => {
                let state = self
                    .agent_backend
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .as_ref()
                    .map(|b| (b.kind().to_string(), b.state(), b.fatal_reason()));
                match state {
                    Some((kind, AgentConnectionState::Online, _)) => json!({
                        "ok": true,
                        "target": "agent",
                        "message": format!("Agent ({kind}) 当前在线且连接正常。")
                    }),
                    Some((
                        kind,
                        AgentConnectionState::Handshaking
                        | AgentConnectionState::Syncing
                        | AgentConnectionState::Disconnected,
                        _,
                    )) => json!({
                        "ok": false,
                        "target": "agent",
                        "message": format!("Agent ({kind}) 尚未在线，请确认网关已启动。")
                    }),
                    Some((kind, AgentConnectionState::Fatal, reason)) => json!({
                        "ok": false,
                        "target": "agent",
                        "message": format!("Agent ({kind}) 连接失败：{}", reason.unwrap_or_else(|| "认证或协议错误".to_string()))
                    }),
                    _ => json!({
                        "ok": false,
                        "target": "agent",
                        "message": "当前未处于 Agent 模式或 Agent 客户端未启动。"
                    }),
                }
            }
            "tts" | "tts_audition" => {
                let router = self.tts.read().unwrap_or_else(|e| e.into_inner()).clone();
                if !router.is_enabled() {
                    return json!({
                        "ok": false,
                        "target": target,
                        "message": "TTS 当前未启用。"
                    });
                }
                let sample = ReplySegment::new(
                    "你好呀，这是 MeaPet 语音试听测试。",
                    "你好呀，这是 MeaPet 语音试听测试。",
                    &cfg.tts.voice_lang,
                    "happy",
                    "",
                    0,
                );
                match router.synthesize_segment(&sample).await {
                    Ok(Some(audio)) => {
                        let played = if target.eq_ignore_ascii_case("tts_audition") {
                            let player = self
                                .audio
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .clone();
                            player
                                .map(|p| p.play_wav_bytes(audio.wav_bytes.clone()).is_ok())
                                .unwrap_or(false)
                        } else {
                            false
                        };
                        json!({
                            "ok": true,
                            "target": target,
                            "duration_ms": audio.duration_ms,
                            "synthesis_ms": audio.synthesis_ms,
                            "played": played,
                            "message": format!(
                                "TTS ({}) 合成成功：时长 {} ms，耗时 {} ms{}",
                                audio.engine.as_str(),
                                audio.duration_ms,
                                audio.synthesis_ms,
                                if played { "（已试听播放）" } else { "" }
                            )
                        })
                    }
                    Ok(None) => json!({
                        "ok": false,
                        "target": target,
                        "message": "当前引擎跳过该语种（可检查语音语言或开启跨语种翻译）。"
                    }),
                    Err(err) => json!({
                        "ok": false,
                        "target": target,
                        "message": format!("TTS 测试失败：{err}")
                    }),
                }
            }
            "vision" => {
                let diag = self.vision.diagnostics(&cfg.vision, &cfg.llm);
                let ok = matches!(diag, meapet_vision::VisionDoctorStatus::Ready { .. });
                json!({
                    "ok": ok,
                    "target": "vision",
                    "status": diag,
                    "message": if ok {
                        "屏幕识图路由配置就绪（实际截屏仍需每次本机确认）。"
                    } else {
                        "屏幕识图当前关闭或受隐私策略限制。"
                    }
                })
            }
            other => json!({
                "ok": false,
                "target": other,
                "message": format!("不支持的检测目标 '{other}'")
            }),
        }
    }

    /// Performs a read-only release metadata update check (never downloads or overwrites files).
    pub async fn check_updates(&self) -> UpdateCheckResult {
        let cfg = self.config_snapshot();
        check_for_updates(env!("CARGO_PKG_VERSION"), &cfg.update).await
    }

    /// Scans local directories for offline ONNX / VITS / GPT-SoVITS voice packs.
    pub fn list_voice_packs(&self) -> Vec<VoicePackInfo> {
        let cfg = self.config_snapshot();
        let mut roots = Vec::new();
        if let Some(p) = non_empty_path(&cfg.tts.onnx_model_dir) {
            roots.push(p);
        }
        if let Some(p) = non_empty_path(&cfg.tts.vits_model) {
            if let Some(parent) = p.parent() {
                roots.push(parent.to_path_buf());
            }
        }
        if let Some(p) = non_empty_path(&cfg.tts.gsv_root) {
            roots.push(p);
        }
        if let Some(base) = self.config_path.as_deref().and_then(Path::parent) {
            for sub in ["voice_packs", "addons", "models", "tts_models"] {
                roots.push(base.join(sub));
            }
        }
        scan_voice_packs(&roots)
    }

    /// Hot-reloads `ConfigV2`: cancels active generation, saves without expanding `$ENV`,
    /// and rebuilds the single active backend & MCP server (`docs/backend-and-control.md` §1).
    pub async fn reload_config(self: &Arc<Self>, mut new_cfg: ConfigV2) -> Result<(), String> {
        self.cancel_current_turn().await;
        new_cfg.ensure_runtime_ids();
        if let Some(ref p) = self.config_path {
            new_cfg.save(p)?;
        }
        let mode = new_cfg.llm.mode.clone();
        let backend_label = if mode == "agent" {
            new_cfg.llm.agent.kind.clone()
        } else {
            new_cfg.llm.direct.protocol.clone()
        };
        *self.config.write().unwrap_or_else(|e| e.into_inner()) = new_cfg;
        self.rebuild_backends().await;
        self.emit(RuntimeEvent::ConfigReloaded {
            mode,
            backend_label,
        });
        Ok(())
    }

    /// Updates TTS playback volume (`0..=100%`) live and updates config in memory.
    pub fn set_tts_volume_percent(&self, percent: u8) {
        let clamped = percent.min(100);
        self.config
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .audio
            .tts_volume_percent = clamped;
        if let Some(ref player) = *self.audio.lock().unwrap_or_else(|e| e.into_inner()) {
            player.set_volume_percent(clamped);
        }
    }

    /// Cancels any active turn, stops audio immediately, and sends `chat.cancel` in Agent mode.
    pub async fn cancel_current_turn(&self) {
        self.generation.cancel_active();
        if let Some(ref player) = *self.audio.lock().unwrap_or_else(|e| e.into_inner()) {
            player.stop();
        }
        let turn_id = self
            .active_turn_id
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(tid) = turn_id {
            let agent = self
                .agent_backend
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            if let Some(client) = agent {
                client.cancel_chat(&tid).await;
            }
            // Local user cancellation releases OneBot slot without sending an error back to QQ
            let ob_turn = self
                .active_onebot_turn_id
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take();
            if let (Some(ob_tid), Some(ob)) = (ob_turn, self.onebot_service()) {
                ob.fail_turn(&ob_tid, None).await;
            }
            self.emit(RuntimeEvent::TurnCancelled { turn_id: tid });
        }
        self.busy.store(false, Ordering::Release);
    }

    /// Starts a new conversation turn asynchronously and returns its `turn_id`.
    pub fn submit_chat(
        self: &Arc<Self>,
        user_text: impl Into<String>,
        source: impl Into<String>,
    ) -> Result<String, String> {
        self.submit_chat_with_attachments(user_text, source, Vec::new(), None)
    }

    /// Starts a new conversation turn with optional in-memory image/file attachments.
    ///
    /// Privacy invariant: ONLY `[{file_name, sha256}]` is persisted to SQLite
    /// (`conversation_turns.file_attachments`); raw attachment bytes are never written to disk.
    pub fn submit_chat_with_attachments(
        self: &Arc<Self>,
        user_text: impl Into<String>,
        source: impl Into<String>,
        attachments: Vec<ChatAttachment>,
        onebot_turn_id: Option<String>,
    ) -> Result<String, String> {
        self.submit_chat_scoped(
            user_text,
            source,
            attachments,
            onebot_turn_id,
            MemoryScope::Owner,
        )
    }

    pub fn submit_chat_scoped(
        self: &Arc<Self>,
        user_text: impl Into<String>,
        source: impl Into<String>,
        attachments: Vec<ChatAttachment>,
        onebot_turn_id: Option<String>,
        memory_scope: MemoryScope,
    ) -> Result<String, String> {
        let clean = user_text.into().trim().to_string();
        if clean.is_empty() && attachments.is_empty() {
            return Err("对话内容不能为空。".to_string());
        }
        let effective_text = if clean.is_empty() {
            "请查看我附带的文件或图片。".to_string()
        } else {
            clean
        };
        let source = source.into();
        *self
            .last_interaction_at
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Instant::now();
        let token = self.generation.begin_next();
        if let Some(ref player) = *self.audio.lock().unwrap_or_else(|e| e.into_inner()) {
            player.stop();
        }

        let seq = self.turn_counter.fetch_add(1, Ordering::Relaxed);
        let turn_id = format!("turn-{seq}");
        *self
            .active_turn_id
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(turn_id.clone());
        self.busy.store(true, Ordering::Release);

        let rt = Arc::clone(self);
        let tid = turn_id.clone();
        tokio::spawn(async move {
            rt.execute_turn(
                tid,
                effective_text,
                source,
                attachments,
                onebot_turn_id,
                memory_scope,
                token,
            )
            .await;
        });

        Ok(turn_id)
    }

    fn submit_chat_with_onebot(
        self: &Arc<Self>,
        user_text: impl Into<String>,
        source: impl Into<String>,
        onebot_turn_id: Option<String>,
        memory_scope: MemoryScope,
    ) -> Result<String, String> {
        self.submit_chat_scoped(user_text, source, Vec::new(), onebot_turn_id, memory_scope)
    }

    async fn release_onebot_turn_slot(&self, ob_turn_id: Option<&str>, fallback_reply: Option<&str>) {
        let Some(ob_tid) = ob_turn_id else {
            return;
        };
        {
            let mut guard = self
                .active_onebot_turn_id
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if guard.as_deref() == Some(ob_tid) {
                *guard = None;
            }
        }
        if let Some(ob) = self.onebot_service() {
            ob.fail_turn(ob_tid, fallback_reply).await;
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn execute_turn(
        self: &Arc<Self>,
        turn_id: String,
        user_text: String,
        source: String,
        attachments: Vec<ChatAttachment>,
        onebot_turn_id: Option<String>,
        memory_scope: MemoryScope,
        token: TurnToken,
    ) {
        let cfg = self.config_snapshot();
        let mode = cfg.llm.mode.clone();
        let conv_key = self.current_conversation_key();
        let created_at = unix_now_f64();
        let attachment_metas = compute_attachment_metas(&attachments);

        self.emit(RuntimeEvent::TurnStarted {
            turn_id: turn_id.clone(),
            user_text: user_text.clone(),
            mode: mode.clone(),
        });

        let mut system_entries: Vec<SystemTimelineEntry> = Vec::new();
        let caps = self.capabilities_snapshot();
        let tts_router = self.tts.read().unwrap_or_else(|e| e.into_inner()).clone();
        let tts_enabled = tts_router.is_enabled() && cfg.tts.sync_with_audio;
        let min_bubble_ms = cfg.bubble_duration_ms.reply;

        let mut parser = MeaPetOutputStreamParser::new();
        let mut presentation = TurnPresentation::new(
            tts_enabled,
            min_bubble_ms,
            &caps.supported_moods,
            cfg.tts.sentence_streaming,
        );

        let turn_outcome: Result<(), (ErrorCategory, String)> = if mode == "agent" {
            self.run_agent_turn(
                &cfg,
                &turn_id,
                &user_text,
                &attachments,
                &caps,
                &token,
                &mut parser,
                &mut presentation,
                &mut system_entries,
                &tts_router,
            )
            .await
        } else {
            self.run_direct_turn(
                &cfg,
                &turn_id,
                &user_text,
                &attachments,
                &memory_scope,
                &caps,
                &token,
                &mut parser,
                &mut presentation,
                &tts_router,
            )
            .await
        };

        let updated_at = unix_now_f64();
        match turn_outcome {
            Ok(()) if token.is_active() => {
                let parsed = parser.close(tts_enabled);
                let segments = if parsed.segments.is_empty() {
                    vec![ReplySegment::new(
                        "（未生成有效回复内容）",
                        "",
                        "",
                        "neutral",
                        "",
                        0,
                    )]
                } else {
                    parsed.segments.clone()
                };

                let joined_reply: String = segments
                    .iter()
                    .map(|s| s.display_text.as_str())
                    .collect::<Vec<_>>()
                    .join("\n");

                // OneBot replies are delivered immediately upon text finalization (without waiting for TTS!)
                if let Some(ref ob_tid) = onebot_turn_id {
                    {
                        let mut guard = self
                            .active_onebot_turn_id
                            .lock()
                            .unwrap_or_else(|e| e.into_inner());
                        if guard.as_deref() == Some(ob_tid.as_str()) {
                            *guard = None;
                        }
                    }
                    if let Some(ob) = self.onebot_service() {
                        let _ = ob.complete_turn(ob_tid, &joined_reply).await;
                    }
                }

                // Persist Hermes remote_session_id if updated by the adapter
                if mode == "agent" {
                    let new_remote = self
                        .agent_backend
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .as_ref()
                        .and_then(AgentBackend::remote_session_id);
                    if let Some(rsid) = new_remote {
                        let mut changed = false;
                        let snapshot_to_save = {
                            let mut guard = self.config.write().unwrap_or_else(|e| e.into_inner());
                            if guard.llm.agent.remote_session_id != rsid {
                                guard.llm.agent.remote_session_id = rsid;
                                changed = true;
                            }
                            guard.clone()
                        };
                        if changed {
                            if let Some(ref p) = self.config_path {
                                let _ = snapshot_to_save.save(p);
                            }
                        }
                    }
                }

                // If plain-text fallback wasn't streamed as XML segments, present them cleanly now
                if parsed.source_format != "meapet" {
                    for seg in &segments {
                        if token.is_cancelled() {
                            break;
                        }
                        self.present_single_segment(&turn_id, seg.clone(), min_bubble_ms, &tts_router, &token)
                            .await;
                    }
                } else {
                    let finish_actions = presentation.consume(PresentationInput::TurnCompleted {
                        turn_id: turn_id.clone(),
                        result: parsed,
                    });
                    self.dispatch_presentation_actions(
                        &turn_id,
                        finish_actions,
                        &mut presentation,
                        &tts_router,
                        &token,
                    )
                    .await;
                }

                // Persist terminal turn transcript & update Direct mode memory/affection.
                // Privacy rule: Watcher screen observations are strictly ephemeral (never stored in long-term memory),
                // and QQ non-owner scopes never mutate owner affection.
                let is_watcher = source == "watcher";
                let transcript = TurnTranscript {
                    conversation_key: conv_key,
                    turn_id: turn_id.clone(),
                    source,
                    user_text: user_text.clone(),
                    segments: segments.clone(),
                    system_entries,
                    file_attachments: attachment_metas,
                    created_at,
                    updated_at,
                    status: TurnStatus::Complete,
                    error_text: String::new(),
                };
                let _ = self
                    .memory
                    .save_conversation_turn(&transcript, cfg.ui.timeline_turns);

                if mode == "direct" && !is_watcher {
                    let last_mood = segments
                        .last()
                        .map(|s| s.mood.as_str())
                        .unwrap_or("neutral");
                    if cfg.memory.enabled {
                        let _ = self.memory.add_chat_in_scope(
                            &memory_scope,
                            "user",
                            &user_text,
                            "neutral",
                        );
                        let _ = self.memory.add_chat_in_scope(
                            &memory_scope,
                            "mea",
                            &joined_reply,
                            last_mood,
                        );
                    }
                    if memory_scope.is_owner() {
                        if let Ok(milestone) = self.memory.add_affection(1) {
                            let aff = self.memory.get_affection();
                            let tier = self.memory.get_affection_tier();
                            self.emit(RuntimeEvent::AffectionChanged {
                                affection: aff,
                                tier: tier.label.to_string(),
                                milestone_line: milestone.map(String::from),
                            });
                        }
                    }
                }

                self.emit(RuntimeEvent::TurnFinished {
                    turn_id: turn_id.clone(),
                    mode,
                });
            }
            Ok(()) => {
                // Cancelled before completion: release OneBot slot cleanly without sending error to QQ
                self.release_onebot_turn_slot(onebot_turn_id.as_deref(), None)
                    .await;
                let transcript = TurnTranscript {
                    conversation_key: conv_key,
                    turn_id: turn_id.clone(),
                    source,
                    user_text,
                    segments: Vec::new(),
                    system_entries,
                    file_attachments: attachment_metas,
                    created_at,
                    updated_at,
                    status: TurnStatus::Cancelled,
                    error_text: String::new(),
                };
                let _ = self
                    .memory
                    .save_conversation_turn(&transcript, cfg.ui.timeline_turns);
                self.emit(RuntimeEvent::TurnCancelled { turn_id });
            }
            Err((ErrorCategory::Cancelled, _)) => {
                self.release_onebot_turn_slot(onebot_turn_id.as_deref(), None)
                    .await;
                let transcript = TurnTranscript {
                    conversation_key: conv_key,
                    turn_id: turn_id.clone(),
                    source,
                    user_text,
                    segments: Vec::new(),
                    system_entries,
                    file_attachments: attachment_metas,
                    created_at,
                    updated_at,
                    status: TurnStatus::Cancelled,
                    error_text: String::new(),
                };
                let _ = self
                    .memory
                    .save_conversation_turn(&transcript, cfg.ui.timeline_turns);
                self.emit(RuntimeEvent::TurnCancelled { turn_id });
            }
            Err((category, safe_message)) => {
                self.release_onebot_turn_slot(onebot_turn_id.as_deref(), Some(&safe_message))
                    .await;
                let transcript = TurnTranscript {
                    conversation_key: conv_key,
                    turn_id: turn_id.clone(),
                    source,
                    user_text,
                    segments: Vec::new(),
                    system_entries,
                    file_attachments: attachment_metas,
                    created_at,
                    updated_at,
                    status: TurnStatus::Error,
                    error_text: safe_message.clone(),
                };
                let _ = self
                    .memory
                    .save_conversation_turn(&transcript, cfg.ui.timeline_turns);
                self.emit(RuntimeEvent::TurnFailed {
                    turn_id,
                    category,
                    safe_message,
                });
            }
        }

        if token.is_active() {
            *self
                .active_turn_id
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = None;
            self.busy.store(false, Ordering::Release);

            // Drain any deferred proactive speech queued during the user turn
            let next_proactive = self
                .proactive_queue
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .pop_front();
            if let Some(segs) = next_proactive {
                let rt = Arc::clone(self);
                let proactive_tok = self.generation.begin_next();
                tokio::spawn(async move {
                    rt.present_proactive_segments(segs, proactive_tok).await;
                });
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_direct_turn(
        &self,
        cfg: &ConfigV2,
        turn_id: &str,
        user_text: &str,
        attachments: &[ChatAttachment],
        memory_scope: &MemoryScope,
        caps: &FrontendCapabilities,
        token: &TurnToken,
        parser: &mut MeaPetOutputStreamParser,
        presentation: &mut TurnPresentation,
        tts_router: &Arc<TtsRouter>,
    ) -> Result<(), (ErrorCategory, String)> {
        if cfg.llm.direct.model.trim().is_empty() {
            return Err((ErrorCategory::Protocol, "请先选择或填写模型名。".into()));
        }
        let client = provider::client_config(&cfg.llm.direct)
            .and_then(DirectClient::new)
            .map_err(|e| (e.category, e.safe_message))?;

        let format_prompt = build_output_protocol_prompt(caps, &cfg.character.name);
        let cancel_for_embed = token.cancellation_token();
        let messages = if cfg.memory.enabled {
            let query_emb =
                memory_worker::embed_query_best_effort(cfg, user_text, cancel_for_embed).await;
            let ret_opts = RetrievalOptions {
                max_memories: cfg.memory.retrieval.max_memories,
                max_lorebook: cfg.memory.retrieval.max_lorebook,
                core_profile_max_chars: cfg.memory.retrieval.core_profile_max_chars,
                recent_turns: cfg.memory.retrieval.recent_turns,
                include_diaries: cfg.memory.retrieval.include_diaries,
                include_foresights: cfg.memory.retrieval.include_foresights,
                include_raw_chat_fallback: true,
                embedding_model: query_emb.as_ref().map(|(m, _)| m.clone()),
                query_embedding: query_emb.map(|(_, v)| v),
            };
            let bundle = self
                .memory
                .build_direct_context(memory_scope, user_text, &ret_opts)
                .unwrap_or_default();

            let full_system = if bundle.stable_prefix.trim().is_empty() {
                format_prompt
            } else {
                format!("{format_prompt}\n\n{}", bundle.stable_prefix)
            };

            let mut msgs = Vec::with_capacity(bundle.recent_messages.len() + 2);
            msgs.push(CanonicalMessage::text("system", full_system));

            // Keep strict user/assistant alternation (Anthropic compatibility) and avoid trailing user turn
            let mut prev_role = String::new();
            let mut clean_recent: Vec<(String, String)> = Vec::new();
            for (role, text) in bundle.recent_messages {
                if role == prev_role {
                    if let Some(last) = clean_recent.last_mut() {
                        last.1.push('\n');
                        last.1.push_str(&text);
                    }
                } else {
                    prev_role = role.clone();
                    clean_recent.push((role, text));
                }
            }
            if clean_recent.last().map(|(r, _)| r.as_str()) == Some("user") {
                clean_recent.pop();
            }
            for (role, text) in clean_recent {
                msgs.push(CanonicalMessage::text(role, text));
            }

            let effective_user_text = if bundle.dynamic_context.trim().is_empty() {
                user_text.to_string()
            } else {
                format!(
                    "[本轮参考记忆 — 自然融入即可，勿机械复述]\n{}\n---\n{}",
                    bundle.dynamic_context, user_text
                )
            };
            msgs.push(build_direct_user_message(&effective_user_text, attachments));
            msgs
        } else {
            vec![
                CanonicalMessage::text("system", format_prompt),
                build_direct_user_message(user_text, attachments),
            ]
        };

        let mut req = CanonicalChatRequest::new(cfg.llm.direct.model.clone(), messages);
        req.temperature = cfg.llm.direct.temperature;
        req.max_tokens = cfg.llm.direct.max_tokens;
        provider::apply_model_limits(&cfg.llm.direct, &mut req);

        let (tx, mut rx) = mpsc::channel(64);
        let cancel = token.cancellation_token();
        let stream_task = tokio::spawn(async move { client.stream_into(&req, cancel, &tx).await });

        while let Some(item) = rx.recv().await {
            if token.is_cancelled() {
                return Err((ErrorCategory::Cancelled, "回合已取消。".to_string()));
            }
            match item {
                Ok(DirectStreamEvent::TextDelta(delta)) => {
                    if let Ok(parse_events) = parser.feed(&delta) {
                        for pev in parse_events {
                            let acts = presentation.consume(PresentationInput::Stream(pev));
                            self.dispatch_presentation_actions(
                                turn_id,
                                acts,
                                presentation,
                                tts_router,
                                token,
                            )
                            .await;
                        }
                    }
                    if parser.overflowed() {
                        token.cancel();
                        return Err((
                            ErrorCategory::Protocol,
                            "模型输出长度超过安全上限，已中止本轮。".to_string(),
                        ));
                    }
                }
                Ok(DirectStreamEvent::ReasoningDelta(_)) | Ok(DirectStreamEvent::Usage(_)) => {
                    // Reasoning NEVER enters bubbles, TTS, or timeline text!
                }
                Ok(DirectStreamEvent::StreamDone { .. }) => break,
                Err(err) => return Err((err.category, err.safe_message)),
            }
        }

        match stream_task.await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(err)) => Err((err.category, err.safe_message)),
            Err(_) => Err((ErrorCategory::InternalError, "直连请求任务异常中止。".to_string())),
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_agent_turn(
        &self,
        cfg: &ConfigV2,
        turn_id: &str,
        user_text: &str,
        attachments: &[ChatAttachment],
        caps: &FrontendCapabilities,
        token: &TurnToken,
        parser: &mut MeaPetOutputStreamParser,
        presentation: &mut TurnPresentation,
        system_entries: &mut Vec<SystemTimelineEntry>,
        tts_router: &Arc<TtsRouter>,
    ) -> Result<(), (ErrorCategory, String)> {
        let client = self
            .agent_backend
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .ok_or_else(|| {
                let reason = self
                    .agent_last_error
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone()
                    .unwrap_or_else(|| "Agent 客户端未启动，请检查配置。".to_string());
                (ErrorCategory::Connection, reason)
            })?;

        client
            .wait_online(Duration::from_secs(10))
            .await
            .map_err(|msg| (ErrorCategory::Connection, msg))?;

        let format_prompt = build_output_protocol_prompt(caps, &cfg.character.name);
        let (extra_text, agent_attachments) = build_agent_attachments(attachments);
        let full_content = if extra_text.is_empty() {
            format!("{format_prompt}\n\n用户消息：{user_text}")
        } else {
            format!("{format_prompt}\n\n用户消息：{user_text}\n\n{extra_text}")
        };

        let mut rx = client
            .submit_chat(AgentChatSubmit {
                turn_id: turn_id.to_string(),
                content: full_content,
                user_text: user_text.to_string(),
                history: Vec::new(),
                frontend_context: json!({
                    "frontend_capabilities": caps,
                    "companion_state": self.companion_state_snapshot(),
                }),
                attachments: agent_attachments,
            })
            .await
            .map_err(|msg| (ErrorCategory::Connection, msg))?;

        let mut received_any_delta = false;
        let cancel_tok = token.cancellation_token();
        loop {
            let next_ev = tokio::select! {
                _ = cancel_tok.cancelled() => {
                    client.cancel_chat(turn_id).await;
                    return Err((ErrorCategory::Cancelled, "回合已取消。".to_string()));
                }
                ev = rx.recv() => ev,
            };
            let Some(ev) = next_ev else {
                break;
            };
            match ev {
                AgentTurnEvent::Accepted { safe_text } => {
                    system_entries.push(SystemTimelineEntry {
                        state: "accepted".to_string(),
                        safe_text: safe_text.clone(),
                        created_at: unix_now_f64(),
                    });
                    self.emit(RuntimeEvent::StatusUpdate {
                        state: "accepted".to_string(),
                        safe_text,
                    });
                }
                AgentTurnEvent::ToolStatus(status) => {
                    system_entries.push(SystemTimelineEntry {
                        state: status.state.clone(),
                        safe_text: status.safe_text.clone(),
                        created_at: unix_now_f64(),
                    });
                    self.emit(RuntimeEvent::StatusUpdate {
                        state: status.state,
                        safe_text: status.safe_text,
                    });
                }
                AgentTurnEvent::Delta { text, replace, .. } => {
                    received_any_delta = true;
                    let chunk = if replace {
                        // Snapshot-style replace: feed only the strictly newly appended suffix
                        let prev = parser.raw_text();
                        if prev.is_empty() {
                            text.as_str()
                        } else {
                            // Ignore duplicate/shorter/rewritten snapshot prefixes to avoid duplicating output
                            text.strip_prefix(prev).unwrap_or_default()
                        }
                    } else {
                        text.as_str()
                    };
                    if !chunk.is_empty() {
                        if let Ok(parse_events) = parser.feed(chunk) {
                            for pev in parse_events {
                                let acts = presentation.consume(PresentationInput::Stream(pev));
                                self.dispatch_presentation_actions(
                                    turn_id,
                                    acts,
                                    presentation,
                                    tts_router,
                                    token,
                                )
                                .await;
                            }
                        }
                        if parser.overflowed() {
                            token.cancel();
                            client.cancel_chat(turn_id).await;
                            return Err((
                                ErrorCategory::Protocol,
                                "Agent 输出长度超过安全上限，已中止本轮。".to_string(),
                            ));
                        }
                    }
                }
                AgentTurnEvent::Final { text } => {
                    if let Some(full) = text {
                        let tail = if !received_any_delta || parser.raw_text().is_empty() {
                            full.as_str()
                        } else {
                            full.strip_prefix(parser.raw_text()).unwrap_or("")
                        };
                        if !tail.is_empty() {
                            if let Ok(parse_events) = parser.feed(tail) {
                                for pev in parse_events {
                                    let acts =
                                        presentation.consume(PresentationInput::Stream(pev));
                                    self.dispatch_presentation_actions(
                                        turn_id,
                                        acts,
                                        presentation,
                                        tts_router,
                                        token,
                                    )
                                    .await;
                                }
                            }
                        }
                    }
                    return Ok(());
                }
                AgentTurnEvent::Error {
                    category,
                    safe_message,
                    ..
                } => return Err((category, safe_message)),
                AgentTurnEvent::Cancelled => {
                    return Err((ErrorCategory::Cancelled, "Agent 已取消本轮回复。".to_string()));
                }
            }
        }
        Ok(())
    }

    async fn dispatch_presentation_actions(
        &self,
        turn_id: &str,
        actions: Vec<PresentationAction>,
        presentation: &mut TurnPresentation,
        tts_router: &Arc<TtsRouter>,
        token: &TurnToken,
    ) {
        let mut pending_audio: BTreeMap<usize, Vec<u8>> = BTreeMap::new();
        let mut queue: VecDeque<PresentationAction> = actions.into();

        while let Some(action) = queue.pop_front() {
            if token.is_cancelled() {
                return;
            }
            match action {
                PresentationAction::BeginBubble { index } => {
                    self.emit(RuntimeEvent::BubbleBegin {
                        turn_id: turn_id.to_string(),
                        index,
                    });
                }
                PresentationAction::UpdateBubble { index, text } => {
                    self.emit(RuntimeEvent::BubbleUpdate {
                        turn_id: turn_id.to_string(),
                        index,
                        text,
                    });
                }
                PresentationAction::FinalizeBubble {
                    segment,
                    duration_ms,
                    has_audio,
                    ..
                } => {
                    self.companion_state
                        .write()
                        .unwrap_or_else(|e| e.into_inner())
                        .current_mood = segment.mood.clone();
                    self.emit(RuntimeEvent::MoodChanged {
                        mood: segment.mood.clone(),
                    });
                    self.emit(RuntimeEvent::BubbleFinalize {
                        turn_id: turn_id.to_string(),
                        segment,
                        duration_ms,
                        has_audio,
                    });
                }
                PresentationAction::SetMood { mood } => {
                    self.companion_state
                        .write()
                        .unwrap_or_else(|e| e.into_inner())
                        .current_mood = mood.clone();
                    self.emit(RuntimeEvent::MoodChanged { mood });
                }
                PresentationAction::SubmitTts { segment } => {
                    let idx = segment.index;
                    match tts_router.synthesize_segment(&segment).await {
                        Ok(Some(audio)) => {
                            let dur = audio.duration_ms;
                            pending_audio.insert(idx, audio.wav_bytes);
                            for next in presentation.tts_ready(idx, true, dur) {
                                queue.push_back(next);
                            }
                        }
                        Ok(None) | Err(_) => {
                            // TTS unavailable/failed -> immediately fall back to text-only bubble!
                            for next in presentation.tts_ready(idx, false, 0) {
                                queue.push_back(next);
                            }
                        }
                    }
                }
                PresentationAction::PlayAudio { index, duration_ms } => {
                    if let Some(wav_bytes) = pending_audio.remove(&index) {
                        self.play_wav_and_wait(wav_bytes, duration_ms, token).await;
                    }
                    for next in presentation.audio_finished(index) {
                        queue.push_back(next);
                    }
                }
                PresentationAction::ShowStatus { state, safe_text } => {
                    self.emit(RuntimeEvent::StatusUpdate { state, safe_text });
                }
                PresentationAction::CancelTts { .. } => {
                    if let Some(ref player) = *self.audio.lock().unwrap_or_else(|e| e.into_inner()) {
                        player.stop();
                    }
                }
                PresentationAction::RequestFormatRepair { .. }
                | PresentationAction::FinishTurn { .. }
                | PresentationAction::FailTurn { .. }
                | PresentationAction::CancelTurn { .. } => {}
            }
        }
    }

    async fn present_single_segment(
        &self,
        turn_id: &str,
        segment: ReplySegment,
        min_bubble_ms: u64,
        tts_router: &Arc<TtsRouter>,
        token: &TurnToken,
    ) {
        if token.is_cancelled() {
            return;
        }
        let synth = if tts_router.is_enabled() {
            tts_router.synthesize_segment(&segment).await.ok().flatten()
        } else {
            None
        };
        let (has_audio, duration_ms, wav_opt) = match synth {
            Some(audio) => (
                true,
                meapet_audio::bubble_duration_ms(audio.duration_ms, min_bubble_ms),
                Some((audio.wav_bytes, audio.duration_ms)),
            ),
            None => (false, min_bubble_ms, None),
        };
        self.companion_state
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .current_mood = segment.mood.clone();
        self.emit(RuntimeEvent::MoodChanged {
            mood: segment.mood.clone(),
        });
        self.emit(RuntimeEvent::BubbleFinalize {
            turn_id: turn_id.to_string(),
            segment,
            duration_ms,
            has_audio,
        });
        if let Some((wav, audio_ms)) = wav_opt {
            self.play_wav_and_wait(wav, audio_ms, token).await;
        }
    }

    async fn play_wav_and_wait(&self, wav_bytes: Vec<u8>, duration_ms: u64, token: &TurnToken) {
        let player_opt = self
            .audio
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let Some(player) = player_opt else {
            return;
        };
        if player.play_wav_bytes(wav_bytes).is_err() {
            return;
        }
        let cancel = token.cancellation_token();
        let max_wait = Duration::from_millis(duration_ms.saturating_add(1500));
        let deadline = tokio::time::Instant::now() + max_wait;
        while player.is_playing() && tokio::time::Instant::now() < deadline {
            tokio::select! {
                _ = cancel.cancelled() => {
                    player.stop();
                    return;
                }
                _ = tokio::time::sleep(Duration::from_millis(25)) => {}
            }
        }
    }

    /// Produces a unified, honest [`DoctorReport`] across all subsystems (`--doctor --doctor-format json`).
    pub fn run_doctor(&self) -> DoctorReport {
        let cfg = self.config_snapshot();
        let memory_diag = self.memory.diagnostics();
        let tts_diag = self
            .tts
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .doctor_report();
        let audio_diag = probe_audio_output();

        let backend_label = if cfg.llm.mode == "agent" {
            cfg.llm.agent.kind.clone()
        } else {
            cfg.llm.direct.protocol.clone()
        };

        let backend = if cfg.llm.mode == "agent" {
            let agent = self
                .agent_backend
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            match agent {
                Some(client) => match client.state() {
                    AgentConnectionState::Online => BackendDoctorStatus::Ready {
                        mode: "agent".to_string(),
                        protocol_or_kind: cfg.llm.agent.kind.clone(),
                        endpoint: cfg.llm.agent.base_url.clone(),
                    },
                    AgentConnectionState::Fatal => BackendDoctorStatus::AgentFatal {
                        kind: cfg.llm.agent.kind.clone(),
                        reason: client
                            .fatal_reason()
                            .unwrap_or_else(|| "Agent 认证或握手失败".to_string()),
                    },
                    _ => BackendDoctorStatus::AgentConnecting {
                        kind: cfg.llm.agent.kind.clone(),
                        endpoint: cfg.llm.agent.base_url.clone(),
                    },
                },
                None => BackendDoctorStatus::InvalidConfig {
                    reason: self
                        .agent_last_error
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .clone()
                        .unwrap_or_else(|| format!("不支持或未启动的 Agent 类型: {}", cfg.llm.agent.kind)),
                },
            }
        } else if cfg.llm.direct.model.trim().is_empty() {
            BackendDoctorStatus::InvalidConfig {
                reason: "请先选择或填写模型名。".into(),
            }
        } else {
            match DirectProtocol::parse(&cfg.llm.direct.protocol) {
                Ok(proto) => match meapet_direct::validate_base_url(&cfg.llm.direct.api_base) {
                    Ok(url) => {
                        let key = cfg.llm.direct.resolved_api_key();
                        if proto != DirectProtocol::OllamaChat && key.is_empty() {
                            BackendDoctorStatus::MissingApiKey {
                                mode: "direct".to_string(),
                                protocol: proto.as_str().to_string(),
                                endpoint: url,
                            }
                        } else {
                            BackendDoctorStatus::Ready {
                                mode: "direct".to_string(),
                                protocol_or_kind: proto.as_str().to_string(),
                                endpoint: url,
                            }
                        }
                    }
                    Err(err) => BackendDoctorStatus::InvalidConfig {
                        reason: err.safe_message,
                    },
                },
                Err(err) => BackendDoctorStatus::InvalidConfig {
                    reason: err.safe_message,
                },
            }
        };

        let is_agent_link =
            cfg.llm.mode == "agent" && cfg.llm.agent.kind.eq_ignore_ascii_case("agent_link");
        let companion_mcp = if !cfg.agent_control.enabled {
            McpDoctorStatus::Disabled
        } else if is_agent_link {
            McpDoctorStatus::SkippedForAgentLink
        } else if let Some(ref srv) = *self.mcp_server.lock().unwrap_or_else(|e| e.into_inner()) {
            McpDoctorStatus::Running {
                endpoint: srv.endpoint_url(),
            }
        } else {
            McpDoctorStatus::Failed {
                reason: self
                    .mcp_last_error
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone()
                    .unwrap_or_else(|| "Companion MCP 未启动".to_string()),
            }
        };

        let vision_diag = self.vision.diagnostics(&cfg.vision, &cfg.llm);
        let sherpa_fallback = non_empty_path(&cfg.tts.sherpa_library_path);
        let voice_diag = probe_voice_doctor(
            &cfg.voice_input,
            sherpa_fallback.as_deref(),
            Some(&self.echo_gate),
        );
        let onebot_diag = if !cfg.onebot.enabled {
            OneBotDoctorStatus::Disabled
        } else {
            let issues = validate_onebot_config(&cfg.onebot);
            if !issues.is_empty() {
                OneBotDoctorStatus::InvalidConfig { issues }
            } else if let Some(ob) = self.onebot_service() {
                ob.doctor_status()
            } else {
                OneBotDoctorStatus::Failed {
                    reason: self
                        .onebot_last_error
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .clone()
                        .unwrap_or_else(|| "OneBot 服务未启动".to_string()),
                }
            }
        };

        let overall_ready = memory_diag.schema_version == meapet_memory::SCHEMA_VERSION
            && matches!(backend, BackendDoctorStatus::Ready { .. });

        DoctorReport {
            doctor_schema_version: 1,
            overall_ready,
            config: ConfigDoctorReport {
                path: self
                    .config_path
                    .as_ref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| "(in-memory)".to_string()),
                schema_version: cfg.schema_version,
                migrated_backup: self
                    .migrated_config_backup
                    .as_ref()
                    .map(|p| p.display().to_string()),
                mode: cfg.llm.mode,
                backend_label,
            },
            memory: memory_diag,
            backend,
            companion_mcp,
            tts: tts_diag,
            audio: audio_diag,
            vision: vision_diag,
            watcher: WatcherStatus::from(&cfg.watcher),
            voice: voice_diag,
            onebot: onebot_diag,
            capabilities: self.capabilities_snapshot(),
        }
    }

    /// Handles a local IPC `PanelToPet` command synchronously from the IPC worker thread,
    /// bridging async operations cleanly via the provided Tokio handle.
    pub fn handle_ipc_request(
        self: &Arc<Self>,
        req: PanelToPet,
        rt_handle: &tokio::runtime::Handle,
        snapshot_provider: impl FnOnce() -> PetSnapshot,
    ) -> PetToPanel {
        let id = req.id;
        match req.command {
            PanelCommand::Ping => make_pong(&req),
            PanelCommand::GetState => PetToPanel::StateSnapshot {
                id,
                state: snapshot_provider(),
            },
            PanelCommand::SubmitChat {
                text,
                motion_group,
                motion_index,
                attachments,
            } => {
                if let Some(group) = motion_group.filter(|g| !g.trim().is_empty()) {
                    self.emit(RuntimeEvent::MotionRequested {
                        group,
                        index: motion_index.unwrap_or(0),
                    });
                }
                let _enter = rt_handle.enter();
                match self.submit_chat_with_attachments(text, "panel", attachments, None) {
                    Ok(turn_id) => PetToPanel::CommandAck {
                        id,
                        ok: true,
                        detail: format!("turn_started:{turn_id}"),
                        state: snapshot_provider(),
                    },
                    Err(err) => PetToPanel::CommandAck {
                        id,
                        ok: false,
                        detail: err,
                        state: snapshot_provider(),
                    },
                }
            }
            PanelCommand::TriggerPetInteraction { zone } => {
                let outcome = self.trigger_pet_interaction(&zone);
                match outcome {
                    Some(res) => PetToPanel::JsonResponse {
                        id,
                        ok: true,
                        detail: res.display_text.clone(),
                        payload: json!({
                            "zone": res.zone.dir_name(),
                            "display_text": res.display_text,
                            "mood": res.mood,
                            "has_audio": res.wav_bytes.is_some(),
                            "bubble_duration_ms": res.bubble_duration_ms,
                        }),
                    },
                    None => PetToPanel::JsonResponse {
                        id,
                        ok: false,
                        detail: "互动冷却中或已关闭".to_string(),
                        payload: json!({}),
                    },
                }
            }
            PanelCommand::UpdatePetDisplay {
                size_factor,
                live2d_scale,
                live2d_offset_x,
                live2d_offset_y,
                fps,
                reduced_motion,
            } => {
                let updated_cfg = {
                    let mut guard = self.config.write().unwrap_or_else(|e| e.into_inner());
                    if let Some(sf) = size_factor.filter(|v| v.is_finite()) {
                        guard.display.size_factor = sf.clamp(0.3, 3.0);
                    }
                    if let Some(ls) = live2d_scale.filter(|v| v.is_finite()) {
                        guard.live2d.scale = ls.clamp(0.05, 3.0);
                    }
                    if let Some(ox) = live2d_offset_x.filter(|v| v.is_finite()) {
                        guard.live2d.offset_x = ox.clamp(-1.0, 1.0);
                    }
                    if let Some(oy) = live2d_offset_y.filter(|v| v.is_finite()) {
                        guard.live2d.offset_y = oy.clamp(-1.0, 1.0);
                    }
                    if let Some(f) = fps {
                        guard.display.fps = f.clamp(10, 120);
                    }
                    if let Some(rm) = reduced_motion {
                        guard.display.reduced_motion = rm;
                    }
                    guard.clone()
                };
                if let Some(ref p) = self.config_path {
                    let _ = updated_cfg.save(p);
                }
                self.emit(RuntimeEvent::DisplayUpdated {
                    size_factor: updated_cfg.display.size_factor,
                    live2d_scale: updated_cfg.live2d.scale,
                    live2d_offset: [updated_cfg.live2d.offset_x, updated_cfg.live2d.offset_y],
                    fps: updated_cfg.display.fps,
                });
                PetToPanel::CommandAck {
                    id,
                    ok: true,
                    detail: format!(
                        "display updated (size={:.0}% fps={})",
                        updated_cfg.display.size_factor * 100.0,
                        updated_cfg.display.fps
                    ),
                    state: snapshot_provider(),
                }
            }
            PanelCommand::VoiceToggle { action } => {
                match self.toggle_voice_input(&action, rt_handle) {
                    Ok(state) => PetToPanel::JsonResponse {
                        id,
                        ok: true,
                        detail: format!("voice_state={state}"),
                        payload: json!({ "state": state }),
                    },
                    Err(err) => PetToPanel::JsonResponse {
                        id,
                        ok: false,
                        detail: err,
                        payload: json!({ "state": self.voice_state_snapshot() }),
                    },
                }
            }
            PanelCommand::TriggerWatchNow { scope, application } => {
                let rt = Arc::clone(self);
                let res = rt_handle.block_on(async move {
                    rt.trigger_watch_now(scope.as_deref(), application.as_deref())
                        .await
                });
                match res {
                    Ok(turn_id) => PetToPanel::JsonResponse {
                        id,
                        ok: true,
                        detail: format!("watch_turn_started:{turn_id}"),
                        payload: json!({ "turn_id": turn_id }),
                    },
                    Err(err) => PetToPanel::JsonResponse {
                        id,
                        ok: false,
                        detail: err,
                        payload: json!({}),
                    },
                }
            }
            PanelCommand::TestConnectivity { target } => {
                let rt = Arc::clone(self);
                let res = rt_handle.block_on(async move { rt.test_connectivity(&target).await });
                let ok = res.get("ok").and_then(Value::as_bool).unwrap_or(false);
                let detail = res
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("done")
                    .to_string();
                PetToPanel::JsonResponse {
                    id,
                    ok,
                    detail,
                    payload: res,
                }
            }
            PanelCommand::CheckUpdates => {
                let rt = Arc::clone(self);
                let res = rt_handle.block_on(async move { rt.check_updates().await });
                let ok = res.status != "error";
                let detail = if res.status == "error" {
                    res.error.clone()
                } else {
                    res.status.clone()
                };
                PetToPanel::JsonResponse {
                    id,
                    ok,
                    detail,
                    payload: serde_json::to_value(res).unwrap_or_else(|_| json!({})),
                }
            }
            PanelCommand::ListProviderModels { draft } => {
                let saved = self.config_snapshot();
                match rt_handle.block_on(provider::list_models(&saved.llm.direct, draft)) {
                    Ok(catalog) => PetToPanel::JsonResponse {
                        id,
                        ok: true,
                        detail: "ok".to_string(),
                        payload: json!(catalog),
                    },
                    Err(error) => PetToPanel::JsonResponse {
                        id,
                        ok: false,
                        detail: error.safe_message,
                        payload: json!({}),
                    },
                }
            }
            PanelCommand::ListProviderPresets => {
                let presets = builtin_provider_presets();
                let channels: Vec<Value> = ACQUISITION_CHANNELS
                    .iter()
                    .map(|(label, value)| json!({ "label": label, "value": value }))
                    .collect();
                PetToPanel::JsonResponse {
                    id,
                    ok: true,
                    detail: "ok".to_string(),
                    payload: json!({
                        "presets": presets,
                        "paid_channel_notice": PAID_CHANNEL_NOTICE,
                        "acquisition_channels": channels,
                    }),
                }
            }
            PanelCommand::ListVoicePacks => {
                let packs = self.list_voice_packs();
                PetToPanel::JsonResponse {
                    id,
                    ok: true,
                    detail: "ok".to_string(),
                    payload: json!({ "packs": packs }),
                }
            }
            PanelCommand::ListWindows => {
                let windows = enumerate_visible_windows();
                PetToPanel::JsonResponse {
                    id,
                    ok: true,
                    detail: "ok".to_string(),
                    payload: json!({ "windows": windows }),
                }
            }
            PanelCommand::CancelTurn => {
                let rt = Arc::clone(self);
                rt_handle.block_on(async move { rt.cancel_current_turn().await });
                PetToPanel::CommandAck {
                    id,
                    ok: true,
                    detail: "turn_cancelled".to_string(),
                    state: snapshot_provider(),
                }
            }
            PanelCommand::SetVolume { tts_volume_percent } => {
                self.set_tts_volume_percent(tts_volume_percent);
                PetToPanel::CommandAck {
                    id,
                    ok: true,
                    detail: format!("tts_volume_percent={}", tts_volume_percent.min(100)),
                    state: snapshot_provider(),
                }
            }
            PanelCommand::GetConfig => {
                let redacted = self.config_snapshot().redacted();
                PetToPanel::JsonResponse {
                    id,
                    ok: true,
                    detail: "ok".to_string(),
                    payload: serde_json::to_value(redacted).unwrap_or_else(|_| json!({})),
                }
            }
            PanelCommand::SaveConfig { config_json } => {
                match serde_json::from_str::<ConfigV2>(&config_json) {
                    Ok(mut incoming) => {
                        // Restore every redacted ("***") secret field—including Memory v2 keys—
                        // using ConfigV2's single-source-of-truth restoration helper.
                        let existing = self.config_snapshot();
                        provider::detach_old_credentials(
                            &mut incoming.llm.direct,
                            &existing.llm.direct,
                        );
                        incoming.restore_redacted_secrets(&existing);
                        let rt = Arc::clone(self);
                        match rt_handle.block_on(async move { rt.reload_config(incoming).await }) {
                            Ok(()) => PetToPanel::JsonResponse {
                                id,
                                ok: true,
                                detail: "配置已保存并热重载。".to_string(),
                                payload: serde_json::to_value(self.config_snapshot().redacted())
                                    .unwrap_or_else(|_| json!({})),
                            },
                            Err(err) => PetToPanel::JsonResponse {
                                id,
                                ok: false,
                                detail: err,
                                payload: json!({}),
                            },
                        }
                    }
                    Err(e) => PetToPanel::JsonResponse {
                        id,
                        ok: false,
                        detail: format!("配置 JSON 格式错误: {e}"),
                        payload: json!({}),
                    },
                }
            }
            PanelCommand::GetTimeline { limit } => {
                let key = self.current_conversation_key();
                let max = limit.unwrap_or(20).clamp(1, 100);
                match self.memory.load_conversation_turns(Some(&key), max) {
                    Ok(turns) => PetToPanel::JsonResponse {
                        id,
                        ok: true,
                        detail: "ok".to_string(),
                        payload: json!({
                            "conversation_key": key,
                            "affection": self.memory.get_affection(),
                            "affection_tier": self.memory.get_affection_tier().label,
                            "turns": turns,
                        }),
                    },
                    Err(err) => PetToPanel::JsonResponse {
                        id,
                        ok: false,
                        detail: err,
                        payload: json!({}),
                    },
                }
            }
            PanelCommand::ListMemories {
                page,
                page_size,
                query,
                memory_type,
                scope,
                pinned_only,
                include_inactive,
            } => {
                let page_size = page_size.clamp(1, 50);
                let parsed_scope = scope
                    .as_deref()
                    .map(MemoryScope::parse)
                    .unwrap_or(MemoryScope::Owner);
                let result = if let Some(q) = query.filter(|s| !s.trim().is_empty()) {
                    self.memory
                        .search_memories_hybrid(
                            &parsed_scope,
                            &q,
                            page_size,
                            memory_type.as_deref(),
                            None,
                            None,
                        )
                        .map(|items| {
                            let len = items.len();
                            (items, len)
                        })
                } else {
                    let filter = MemoryListFilter {
                        scope: Some(parsed_scope.as_db_str()),
                        kind: memory_type,
                        pinned_only,
                        include_inactive,
                    };
                    self.memory.list_memories_v2(page.max(1), page_size, &filter)
                };
                match result {
                    Ok((items, total)) => PetToPanel::JsonResponse {
                        id,
                        ok: true,
                        detail: "ok".to_string(),
                        payload: json!({
                            "scope": parsed_scope.as_db_str(),
                            "items": items,
                            "total": total,
                            "affection": self.memory.get_affection(),
                            "affection_tier": self.memory.get_affection_tier().label,
                        }),
                    },
                    Err(err) => PetToPanel::JsonResponse {
                        id,
                        ok: false,
                        detail: err,
                        payload: json!({}),
                    },
                }
            }
            PanelCommand::CreateMemory {
                content,
                importance,
                memory_type,
                tags,
                scope,
                emotion,
                entities,
                pinned,
                locked,
            } => {
                let input = MemoryCreateInput {
                    scope: scope
                        .as_deref()
                        .map(|s| MemoryScope::parse(s).as_db_str())
                        .unwrap_or_else(|| SCOPE_OWNER.to_string()),
                    content,
                    importance,
                    kind: memory_type,
                    emotion: emotion.unwrap_or_default(),
                    entities,
                    tags,
                    source: "panel".to_string(),
                    metadata: json!({"source": "panel"}),
                    source_ids: Vec::new(),
                    decay_factor: 1.0,
                    pinned,
                    locked,
                    valid_from: None,
                    valid_until: None,
                };
                match self.memory.create_memory_v2(&input) {
                    Ok(mid) => PetToPanel::JsonResponse {
                        id,
                        ok: true,
                        detail: format!("已创建记忆 #{mid}"),
                        payload: json!({"id": mid}),
                    },
                    Err(err) => PetToPanel::JsonResponse {
                        id,
                        ok: false,
                        detail: err,
                        payload: json!({}),
                    },
                }
            }
            PanelCommand::UpdateMemory {
                id: mem_id,
                content,
                importance,
                memory_type,
                tags,
                emotion,
                entities,
                pinned,
                locked,
            } => {
                let patch = MemoryUpdatePatch {
                    content,
                    importance,
                    kind: memory_type,
                    emotion,
                    entities,
                    tags,
                    pinned,
                    locked,
                    valid_from: None,
                    valid_until: None,
                };
                match self.memory.update_memory_v2(mem_id, &patch) {
                    Ok(updated) => PetToPanel::JsonResponse {
                        id,
                        ok: updated,
                        detail: if updated {
                            format!("已更新记忆 #{mem_id}")
                        } else {
                            format!("未找到记忆 #{mem_id}")
                        },
                        payload: json!({"updated": updated}),
                    },
                    Err(err) => PetToPanel::JsonResponse {
                        id,
                        ok: false,
                        detail: err,
                        payload: json!({}),
                    },
                }
            }
            PanelCommand::DeleteMemory { id: mem_id } => match self.memory.delete_memory(mem_id) {
                Ok(deleted) => PetToPanel::JsonResponse {
                    id,
                    ok: deleted,
                    detail: if deleted {
                        format!("已删除记忆 #{mem_id}")
                    } else {
                        format!("未找到记忆 #{mem_id}")
                    },
                    payload: json!({"deleted": deleted}),
                },
                Err(err) => PetToPanel::JsonResponse {
                    id,
                    ok: false,
                    detail: err,
                    payload: json!({}),
                },
            },
            PanelCommand::RestoreSupersededMemory { id: mem_id } => {
                match self.memory.restore_superseded_memory(mem_id) {
                    Ok(restored) => PetToPanel::JsonResponse {
                        id,
                        ok: restored,
                        detail: if restored {
                            format!("已恢复历史记忆 #{mem_id}")
                        } else {
                            format!("未找到记忆 #{mem_id}")
                        },
                        payload: json!({"restored": restored}),
                    },
                    Err(err) => PetToPanel::JsonResponse {
                        id,
                        ok: false,
                        detail: err,
                        payload: json!({}),
                    },
                }
            }
            PanelCommand::GetMemoryOverview { scope } => {
                let cfg = self.config_snapshot();
                let parsed_scope = scope
                    .as_deref()
                    .map(MemoryScope::parse)
                    .unwrap_or(MemoryScope::Owner);
                let scopes = self.memory.list_scopes().unwrap_or_else(|_| vec![SCOPE_OWNER.to_string()]);
                let slots = self
                    .memory
                    .list_core_profile_slots(&parsed_scope)
                    .unwrap_or_default();
                let runs = self.memory.list_consolidation_runs(10).unwrap_or_default();
                let diag = self.memory.diagnostics();
                let slot_defs: Vec<Value> = CORE_PROFILE_SLOT_KEYS
                    .iter()
                    .map(|(k, label)| json!({"slot_key": k, "label": label}))
                    .collect();
                PetToPanel::JsonResponse {
                    id,
                    ok: true,
                    detail: "ok".to_string(),
                    payload: json!({
                        "mode": cfg.llm.mode,
                        "memory_enabled": cfg.memory.enabled,
                        "sleep_enabled": cfg.memory.sleep_consolidation.enabled,
                        "embedding_enabled": cfg.memory.embedding.enabled,
                        "scope": parsed_scope.as_db_str(),
                        "scopes": scopes,
                        "slot_defs": slot_defs,
                        "profile_slots": slots,
                        "diagnostics": diag,
                        "recent_runs": runs,
                    }),
                }
            }
            PanelCommand::UpdateCoreProfileSlot {
                scope,
                slot_key,
                content,
                locked,
            } => {
                let parsed_scope = MemoryScope::parse(&scope);
                match self
                    .memory
                    .upsert_core_profile_slot(&parsed_scope, &slot_key, &content, locked)
                {
                    Ok(()) => PetToPanel::JsonResponse {
                        id,
                        ok: true,
                        detail: format!("已保存核心档案槽位 {slot_key}"),
                        payload: json!({"saved": true}),
                    },
                    Err(err) => PetToPanel::JsonResponse {
                        id,
                        ok: false,
                        detail: err,
                        payload: json!({}),
                    },
                }
            }
            PanelCommand::ListDiaries { scope, limit } => {
                let parsed_scope = scope
                    .as_deref()
                    .map(MemoryScope::parse)
                    .unwrap_or(MemoryScope::Owner);
                match self.memory.list_diaries(&parsed_scope, limit.unwrap_or(30)) {
                    Ok(items) => PetToPanel::JsonResponse {
                        id,
                        ok: true,
                        detail: "ok".to_string(),
                        payload: json!({
                            "scope": parsed_scope.as_db_str(),
                            "allows_diary": parsed_scope.allows_diary(),
                            "items": items,
                        }),
                    },
                    Err(err) => PetToPanel::JsonResponse {
                        id,
                        ok: false,
                        detail: err,
                        payload: json!({}),
                    },
                }
            }
            PanelCommand::UpsertDiary {
                scope,
                diary_date,
                mood,
                title,
                content,
                highlights,
            } => {
                let parsed_scope = MemoryScope::parse(&scope);
                match self.memory.upsert_diary(
                    &parsed_scope,
                    &diary_date,
                    &mood,
                    &title,
                    &content,
                    &highlights,
                    true,
                ) {
                    Ok(did) => PetToPanel::JsonResponse {
                        id,
                        ok: true,
                        detail: format!("已保存 {diary_date} 日记（已标记手动修订保护）"),
                        payload: json!({"id": did}),
                    },
                    Err(err) => PetToPanel::JsonResponse {
                        id,
                        ok: false,
                        detail: err,
                        payload: json!({}),
                    },
                }
            }
            PanelCommand::DeleteDiary { id: did } => match self.memory.delete_diary(did) {
                Ok(deleted) => PetToPanel::JsonResponse {
                    id,
                    ok: deleted,
                    detail: if deleted {
                        format!("已删除日记 #{did}")
                    } else {
                        format!("未找到日记 #{did}")
                    },
                    payload: json!({"deleted": deleted}),
                },
                Err(err) => PetToPanel::JsonResponse {
                    id,
                    ok: false,
                    detail: err,
                    payload: json!({}),
                },
            },
            PanelCommand::ListLorebook { scope } => {
                let parsed_scope = scope
                    .as_deref()
                    .map(MemoryScope::parse)
                    .unwrap_or(MemoryScope::Owner);
                match self.memory.list_lorebook(&parsed_scope) {
                    Ok(items) => PetToPanel::JsonResponse {
                        id,
                        ok: true,
                        detail: "ok".to_string(),
                        payload: json!({"scope": parsed_scope.as_db_str(), "items": items}),
                    },
                    Err(err) => PetToPanel::JsonResponse {
                        id,
                        ok: false,
                        detail: err,
                        payload: json!({}),
                    },
                }
            }
            PanelCommand::UpsertLorebookEntry {
                id: eid,
                scope,
                title,
                keywords,
                content,
                priority,
                enabled,
            } => {
                let parsed_scope = MemoryScope::parse(&scope);
                match self.memory.upsert_lorebook_entry(
                    eid,
                    &parsed_scope,
                    &title,
                    &keywords,
                    &content,
                    priority,
                    enabled,
                ) {
                    Ok(saved_id) => PetToPanel::JsonResponse {
                        id,
                        ok: true,
                        detail: format!("已保存世界书条目 #{saved_id}"),
                        payload: json!({"id": saved_id}),
                    },
                    Err(err) => PetToPanel::JsonResponse {
                        id,
                        ok: false,
                        detail: err,
                        payload: json!({}),
                    },
                }
            }
            PanelCommand::DeleteLorebookEntry { id: eid } => {
                match self.memory.delete_lorebook_entry(eid) {
                    Ok(deleted) => PetToPanel::JsonResponse {
                        id,
                        ok: deleted,
                        detail: if deleted {
                            format!("已删除世界书条目 #{eid}")
                        } else {
                            format!("未找到世界书条目 #{eid}")
                        },
                        payload: json!({"deleted": deleted}),
                    },
                    Err(err) => PetToPanel::JsonResponse {
                        id,
                        ok: false,
                        detail: err,
                        payload: json!({}),
                    },
                }
            }
            PanelCommand::ListForesights {
                scope,
                include_closed,
            } => {
                let parsed_scope = scope
                    .as_deref()
                    .map(MemoryScope::parse)
                    .unwrap_or(MemoryScope::Owner);
                match self.memory.list_foresights(&parsed_scope, include_closed) {
                    Ok(items) => PetToPanel::JsonResponse {
                        id,
                        ok: true,
                        detail: "ok".to_string(),
                        payload: json!({"scope": parsed_scope.as_db_str(), "items": items}),
                    },
                    Err(err) => PetToPanel::JsonResponse {
                        id,
                        ok: false,
                        detail: err,
                        payload: json!({}),
                    },
                }
            }
            PanelCommand::UpsertForesight {
                id: fid,
                scope,
                content,
                due_at,
                expires_at,
            } => {
                let parsed_scope = MemoryScope::parse(&scope);
                match self
                    .memory
                    .upsert_foresight(fid, &parsed_scope, &content, due_at, expires_at)
                {
                    Ok(saved_id) => PetToPanel::JsonResponse {
                        id,
                        ok: true,
                        detail: format!("已保存惦记事项 #{saved_id}"),
                        payload: json!({"id": saved_id}),
                    },
                    Err(err) => PetToPanel::JsonResponse {
                        id,
                        ok: false,
                        detail: err,
                        payload: json!({}),
                    },
                }
            }
            PanelCommand::SetForesightStatus { id: fid, status } => {
                match self.memory.set_foresight_status(fid, &status) {
                    Ok(updated) => PetToPanel::JsonResponse {
                        id,
                        ok: updated,
                        detail: if updated {
                            format!("已更新惦记事项 #{fid} 状态为 {status}")
                        } else {
                            format!("未找到惦记事项 #{fid}")
                        },
                        payload: json!({"updated": updated}),
                    },
                    Err(err) => PetToPanel::JsonResponse {
                        id,
                        ok: false,
                        detail: err,
                        payload: json!({}),
                    },
                }
            }
            PanelCommand::DeleteForesight { id: fid } => match self.memory.delete_foresight(fid) {
                Ok(deleted) => PetToPanel::JsonResponse {
                    id,
                    ok: deleted,
                    detail: if deleted {
                        format!("已删除惦记事项 #{fid}")
                    } else {
                        format!("未找到惦记事项 #{fid}")
                    },
                    payload: json!({"deleted": deleted}),
                },
                Err(err) => PetToPanel::JsonResponse {
                    id,
                    ok: false,
                    detail: err,
                    payload: json!({}),
                },
            },
            PanelCommand::TriggerConsolidationNow { scope } => {
                let cfg = self.config_snapshot();
                let mem = Arc::clone(&self.memory);
                let running = Arc::clone(&self.consolidation_running);
                let rt = Arc::clone(self);
                let res = rt_handle.block_on(async move {
                    memory_worker::trigger_consolidation_now(
                        &mem,
                        &cfg,
                        scope.as_deref(),
                        &running,
                        CancellationToken::new(),
                    )
                    .await
                });
                match res {
                    Ok(reports) => {
                        let total_added: usize = reports.iter().map(|r| r.memories_added).sum();
                        let total_sup: usize = reports.iter().map(|r| r.memories_superseded).sum();
                        let total_chats: usize = reports.iter().map(|r| r.chats_marked).sum();
                        for rep in &reports {
                            rt.emit(RuntimeEvent::MemoryConsolidated {
                                scope: rep.scope.clone(),
                                memories_added: rep.memories_added,
                                memories_superseded: rep.memories_superseded,
                                profile_updated: rep.profile_updated,
                                diary_updated: rep.diary_updated,
                                foresights_changed: rep.foresights_changed,
                            });
                        }
                        let detail = if reports.is_empty() {
                            "当前没有待整理的未归档对话。".to_string()
                        } else {
                            format!(
                                "整理完成：处理 {total_chats} 条对话，新增 {total_added} 条记忆，更新替代 {total_sup} 条。"
                            )
                        };
                        PetToPanel::JsonResponse {
                            id,
                            ok: true,
                            detail,
                            payload: json!({"reports": reports}),
                        }
                    }
                    Err(err) => PetToPanel::JsonResponse {
                        id,
                        ok: false,
                        detail: err,
                        payload: json!({}),
                    },
                }
            }
            PanelCommand::ExportMemoryMarkdown { scope } => {
                let cfg = self.config_snapshot();
                let parsed_scope = scope
                    .as_deref()
                    .map(MemoryScope::parse)
                    .unwrap_or(MemoryScope::Owner);
                match self
                    .memory
                    .export_scope_markdown(&parsed_scope, &cfg.character.name)
                {
                    Ok(markdown) => PetToPanel::JsonResponse {
                        id,
                        ok: true,
                        detail: "已生成 Markdown 记忆本".to_string(),
                        payload: json!({
                            "scope": parsed_scope.as_db_str(),
                            "markdown": markdown,
                        }),
                    },
                    Err(err) => PetToPanel::JsonResponse {
                        id,
                        ok: false,
                        detail: err,
                        payload: json!({}),
                    },
                }
            }
            PanelCommand::ClearMemory => {
                let mut cfg = self.config_snapshot();
                if cfg.llm.mode == "agent" {
                    // Per docs/backend-and-control.md §9: Agent mode creates a new session_id
                    // and leaves old timelines read-only; never claims to delete Agent internal memory!
                    cfg.llm.agent.session_id = format!("meapet-sess-{}", generate_hex_id(12));
                    let new_sid = cfg.llm.agent.session_id.clone();
                    let rt = Arc::clone(self);
                    let res = rt_handle.block_on(async move { rt.reload_config(cfg).await });
                    match res {
                        Ok(()) => PetToPanel::JsonResponse {
                            id,
                            ok: true,
                            detail: format!("已为 Agent 模式创建新会话 {new_sid}（旧时间线只读保留）。"),
                            payload: json!({"mode": "agent", "new_session_id": new_sid}),
                        },
                        Err(err) => PetToPanel::JsonResponse {
                            id,
                            ok: false,
                            detail: err,
                            payload: json!({}),
                        },
                    }
                } else {
                    match self.memory.reset_all() {
                        Ok(()) => PetToPanel::JsonResponse {
                            id,
                            ok: true,
                            detail: "已清空直连模式本地记忆、对话历史与时间线。".to_string(),
                            payload: json!({"mode": "direct", "cleared": true}),
                        },
                        Err(err) => PetToPanel::JsonResponse {
                            id,
                            ok: false,
                            detail: err,
                            payload: json!({}),
                        },
                    }
                }
            }
            PanelCommand::RunDoctor => {
                let report = self.run_doctor();
                PetToPanel::JsonResponse {
                    id,
                    ok: true,
                    detail: "ok".to_string(),
                    payload: serde_json::to_value(report).unwrap_or_else(|_| json!({})),
                }
            }
            PanelCommand::TriggerMotion { group, index } => {
                self.emit(RuntimeEvent::MotionRequested {
                    group: group.clone(),
                    index,
                });
                PetToPanel::CommandAck {
                    id,
                    ok: true,
                    detail: format!("motion {group}:{index} queued"),
                    state: snapshot_provider(),
                }
            }
            PanelCommand::SetExpression { name } => {
                self.companion_state
                    .write()
                    .unwrap_or_else(|e| e.into_inner())
                    .current_mood = name.clone();
                self.emit(RuntimeEvent::MoodChanged { mood: name.clone() });
                PetToPanel::CommandAck {
                    id,
                    ok: true,
                    detail: format!("expression '{name}' applied"),
                    state: snapshot_provider(),
                }
            }
            PanelCommand::SetStandbyClickThrough { enabled } => {
                self.set_standby(enabled);
                PetToPanel::CommandAck {
                    id,
                    ok: true,
                    detail: format!("standby_click_through={enabled}"),
                    state: snapshot_provider(),
                }
            }
            PanelCommand::Shutdown => PetToPanel::CommandAck {
                id,
                ok: true,
                detail: "shutdown".to_string(),
                state: snapshot_provider(),
            },
        }
    }

    /// Gracefully stops active turns, audio, TTS subprocess workers, Agent backend,
    /// Companion MCP server, and OneBot channel/Hub.
    pub async fn shutdown(&self) {
        self.cancel_current_turn().await;
        // Unregister global PTT hotkey & stop KWS listener BEFORE stopping active voice session.
        let _ = self
            .ptt_hotkey
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        self.ptt_active_session.store(false, Ordering::Release);
        if let Some(mut kws) = self
            .kws_listener
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            kws.stop();
        }
        if let Some(mut vs) = self
            .voice_session
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            vs.stop();
        }
        if let Some(watch_cancel) = self
            .watcher_cancel
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            watch_cancel.cancel();
        }
        self.tts.read().unwrap_or_else(|e| e.into_inner()).stop_workers();
        if let Some(cancel) = self
            .onebot_poller_cancel
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            cancel.cancel();
        }
        if let Some(ob) = self
            .onebot
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            ob.shutdown();
        }
        if let Some(agent) = self
            .agent_backend
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            agent.shutdown();
        }
        if let Some(mcp) = self
            .mcp_server
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            mcp.shutdown();
        }
    }
}

fn build_tts_router(cfg: &ConfigV2) -> TtsRouter {
    let mut ref_audios = BTreeMap::new();
    let mut gsv_refs = BTreeMap::new();
    for (lang, r) in &cfg.tts.reference_audios {
        if !r.path.trim().is_empty() {
            ref_audios.insert(lang.clone(), r.path.clone());
            gsv_refs.insert(
                lang.clone(),
                GsvReferenceAudio {
                    path: r.path.clone(),
                    text: r.text.clone(),
                },
            );
        }
    }
    let mimo = MimoTtsConfig {
        api_key: cfg.tts.resolved_api_key(),
        api_base: cfg.tts.api_base.clone(),
        model: cfg.tts.model.clone(),
        voice: cfg.tts.voice.clone(),
        style: cfg.tts.style.clone(),
        voice_clone: cfg.tts.voice_clone,
        clone_ref: cfg.tts.clone_ref.clone(),
        reference_audios: ref_audios,
        timeout_seconds: 60,
    };
    let gsv = GsvConfig {
        python_exe: non_empty_path(&cfg.tts.gsv_python),
        infer_script: non_empty_path(&cfg.tts.gsv_script),
        gsv_root: non_empty_path(&cfg.tts.gsv_root),
        gpt_path: non_empty_path(&cfg.tts.gsv_gpt_path),
        sovits_path: non_empty_path(&cfg.tts.gsv_sovits_path),
        timeout_seconds: cfg.tts.gsv_timeout_seconds.clamp(10, 600),
        top_k: cfg.tts.gsv_top_k,
        top_p: cfg.tts.gsv_top_p,
        temperature: cfg.tts.gsv_temperature,
        speed: cfg.tts.gsv_speed,
        sample_steps: cfg.tts.gsv_sample_steps,
        reference_audios: gsv_refs,
    };
    let translation = TranslationRouterConfig {
        prefer_model_target_lang: cfg.tts.translation.prefer_model_target_lang,
        translate_when_unsupported: cfg.tts.translation.translate_when_unsupported,
        max_attempts: cfg.tts.translation.max_attempts.clamp(1, 3),
        providers: cfg.tts.translation.providers.clone(),
        custom_endpoint: cfg.tts.translation.custom_endpoint.clone(),
    };

    TtsRouter::new(TtsRouterConfig {
        enabled: cfg.tts.enabled,
        engine: TtsEngineKind::parse(&cfg.tts.engine),
        voice_lang: cfg.tts.voice_lang.clone(),
        sherpa_library_path: non_empty_path(&cfg.tts.sherpa_library_path),
        sherpa_model_dir: non_empty_path(&cfg.tts.onnx_model_dir),
        sherpa_speaker_id: cfg.tts.onnx_speaker,
        sherpa_speed: cfg.tts.onnx_speed,
        sherpa_num_threads: cfg.tts.onnx_num_threads,
        vits_python: non_empty_path(&cfg.tts.vits_python),
        vits_script: non_empty_path(&cfg.tts.vits_script),
        vits_model: non_empty_path(&cfg.tts.vits_model),
        vits_config: non_empty_path(&cfg.tts.vits_config),
        vits_speaker: cfg.tts.vits_speaker.clone(),
        gsv,
        mimo,
        translation,
    })
}

fn compute_attachment_metas(attachments: &[ChatAttachment]) -> Vec<FileAttachmentMeta> {
    attachments
        .iter()
        .map(|att| {
            let sha256 = att
                .sha256
                .as_deref()
                .map(str::trim)
                .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
                .map(|s| s.to_ascii_lowercase())
                .unwrap_or_else(|| {
                    let bytes = BASE64_STD
                        .decode(att.base64_data.trim())
                        .unwrap_or_else(|_| att.base64_data.as_bytes().to_vec());
                    let mut hasher = Sha256::new();
                    hasher.update(&bytes);
                    format!("{:x}", hasher.finalize())
                });
            FileAttachmentMeta {
                file_name: att.file_name.clone(),
                sha256,
            }
        })
        .collect()
}

fn build_direct_user_message(user_text: &str, attachments: &[ChatAttachment]) -> CanonicalMessage {
    if attachments.is_empty() {
        return CanonicalMessage::text("user", user_text);
    }
    let mut parts = vec![ContentPart::Text {
        text: user_text.to_string(),
    }];
    for att in attachments {
        if att.media_type.to_ascii_lowercase().starts_with("image/") {
            parts.push(ContentPart::Image {
                media_type: att.media_type.clone(),
                data: att.base64_data.trim().to_string(),
            });
        } else if let Ok(raw) = BASE64_STD.decode(att.base64_data.trim()) {
            let excerpt = String::from_utf8_lossy(&raw);
            let bounded: String = excerpt.chars().take(8000).collect();
            parts.push(ContentPart::Text {
                text: format!("\n[附件 {}]\n{}", att.file_name, bounded),
            });
        }
    }
    CanonicalMessage {
        role: "user".to_string(),
        content: MessageContent::Parts(parts),
    }
}

fn build_agent_attachments(attachments: &[ChatAttachment]) -> (String, Vec<Value>) {
    let mut text_blocks = Vec::new();
    let mut values = Vec::new();
    for att in attachments {
        if att.media_type.to_ascii_lowercase().starts_with("image/") {
            values.push(json!({
                "type": "image",
                "file_name": att.file_name,
                "media_type": att.media_type,
                "data": att.base64_data.trim(),
            }));
        } else if let Ok(raw) = BASE64_STD.decode(att.base64_data.trim()) {
            let excerpt: String = String::from_utf8_lossy(&raw).chars().take(8000).collect();
            text_blocks.push(format!("[附件 {}]\n{}", att.file_name, excerpt));
        }
    }
    (text_blocks.join("\n\n"), values)
}

/// Convenience helper for CLI `--doctor --doctor-format json` without starting UI.
pub async fn run_cli_doctor(
    config_path: Option<&Path>,
    memory_db_path: Option<&Path>,
) -> Result<DoctorReport, String> {
    let opts = RuntimeOptions {
        config_path: config_path.map(Path::to_path_buf),
        memory_db_path: memory_db_path.map(Path::to_path_buf),
        enable_audio_output: false,
        ..RuntimeOptions::headless_in_memory()
    };
    let rt = AppRuntime::start(opts).await?;
    let report = rt.run_doctor();
    rt.shutdown().await;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use axum::http::StatusCode;
    use axum::routing::post;
    use axum::Router;
    use tokio::net::TcpListener;

    use super::*;

    #[tokio::test]
    async fn direct_llm_end_to_end_streaming_bubble_memory_affection_and_doctor() {
        let sse_body = concat!(
            "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"绝密推理内容不应出现\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"<MEAPET_SEGMENT><DISPLAY>你好呀，主人！</DISPLAY>\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"<META>{\\\"voice_text\\\":\\\"你好呀，主人！\\\",\\\"voice_language\\\":\\\"zh-CN\\\",\\\"mood\\\":\\\"happy\\\",\\\"tts_style\\\":\\\"轻快\\\"}</META></MEAPET_SEGMENT><MEAPET_DONE />\"}}]}\n\n",
            "data: [DONE]\n\n"
        );
        let app = Router::new().route(
            "/v1/chat/completions",
            post(
                move |axum::Json(body): axum::Json<serde_json::Value>| async move {
                    assert_eq!(body["model"], "fixture");
                    assert_eq!(body["max_tokens"], 384);
                    (
                        StatusCode::OK,
                        [("content-type", "text/event-stream")],
                        sse_body,
                    )
                },
            ),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let rt = AppRuntime::start(RuntimeOptions::headless_in_memory())
            .await
            .unwrap();
        let mut cfg = rt.config_snapshot();
        cfg.llm.mode = "direct".to_string();
        cfg.llm.direct.protocol = "openai_chat".to_string();
        cfg.llm.direct.model = "fixture".into();
        cfg.llm.direct.api_base = format!("http://{addr}/v1");
        cfg.llm.direct.api_key = "test-key".to_string();
        cfg.llm
            .direct
            .model_limits
            .push(meapet_config::DirectModelLimits {
                model: cfg.llm.direct.model.clone(),
                protocol: cfg.llm.direct.protocol.clone(),
                api_base: cfg.llm.direct.api_base.clone(),
                reported_context: Some(32_768),
                max_output_tokens: Some(384),
                ..Default::default()
            });
        cfg.tts.enabled = false;
        rt.reload_config(cfg).await.unwrap();

        let doctor = rt.run_doctor();
        assert!(doctor.overall_ready);
        assert_eq!(doctor.memory.schema_version, meapet_memory::SCHEMA_VERSION);

        let mut events = rt.subscribe();
        let turn_id = rt.submit_chat("早安，梅尔！", "test").unwrap();

        let mut finalized_text = String::new();
        let mut saw_finished = false;
        let mut saw_affection = false;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while tokio::time::Instant::now() < deadline {
            if let Ok(Ok(ev)) =
                tokio::time::timeout(Duration::from_millis(500), events.recv()).await
            {
                match ev {
                    RuntimeEvent::BubbleFinalize { segment, .. } => {
                        assert!(!segment.display_text.contains("绝密推理"));
                        finalized_text = segment.display_text;
                        assert_eq!(segment.mood, "happy");
                    }
                    RuntimeEvent::AffectionChanged { affection, .. } => {
                        assert_eq!(affection, 6);
                        saw_affection = true;
                    }
                    RuntimeEvent::TurnFinished { turn_id: tid, .. } if tid == turn_id => {
                        saw_finished = true;
                        break;
                    }
                    _ => {}
                }
            }
        }

        assert!(saw_finished);
        assert!(saw_affection);
        assert_eq!(finalized_text, "你好呀，主人！");

        // Verify persisted conversation_turns timeline
        let turns = rt
            .memory()
            .load_conversation_turns(Some(&rt.current_conversation_key()), 10)
            .unwrap();
        assert_eq!(turns.len(), 1);
        assert_eq!(turns[0].status, TurnStatus::Complete);
        assert_eq!(turns[0].segments[0].display_text, "你好呀，主人！");

        rt.shutdown().await;
    }

    #[tokio::test]
    async fn tts_failure_falls_back_to_text_bubble_immediately_without_blocking() {
        let sse_body = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"<MEAPET_SEGMENT><DISPLAY>语音失败也要展示气泡！</DISPLAY><META>{\\\"voice_text\\\":\\\"语音失败也要展示气泡！\\\",\\\"voice_language\\\":\\\"zh-CN\\\",\\\"mood\\\":\\\"curious\\\",\\\"tts_style\\\":\\\"\\\"}</META></MEAPET_SEGMENT><MEAPET_DONE />\"}}]}\n\n",
            "data: [DONE]\n\n"
        );
        let app = Router::new().route(
            "/v1/chat/completions",
            post(move || async move {
                (
                    StatusCode::OK,
                    [("content-type", "text/event-stream")],
                    sse_body,
                )
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let rt = AppRuntime::start(RuntimeOptions::headless_in_memory())
            .await
            .unwrap();
        let mut cfg = rt.config_snapshot();
        cfg.llm.direct.model = "fixture".into();
        cfg.llm.direct.api_base = format!("http://{addr}/v1");
        cfg.llm.direct.api_key = "k".to_string();
        // Enable MiMo TTS with NO API key -> guaranteed failure -> must fall back to text bubble!
        cfg.tts.enabled = true;
        cfg.tts.engine = "mimo".to_string();
        cfg.tts.api_key = String::new();
        rt.reload_config(cfg).await.unwrap();

        let mut events = rt.subscribe();
        let turn_id = rt.submit_chat("测试语音回退", "test").unwrap();

        let mut got_fallback_bubble = false;
        let mut saw_finished = false;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while tokio::time::Instant::now() < deadline {
            if let Ok(Ok(ev)) =
                tokio::time::timeout(Duration::from_millis(500), events.recv()).await
            {
                match ev {
                    RuntimeEvent::BubbleFinalize {
                        segment,
                        has_audio,
                        duration_ms,
                        ..
                    } => {
                        assert!(!has_audio);
                        assert_eq!(duration_ms, 8000);
                        assert_eq!(segment.display_text, "语音失败也要展示气泡！");
                        got_fallback_bubble = true;
                    }
                    RuntimeEvent::TurnFinished { turn_id: tid, .. } if tid == turn_id => {
                        saw_finished = true;
                        break;
                    }
                    _ => {}
                }
            }
        }
        assert!(got_fallback_bubble);
        assert!(saw_finished);
        rt.shutdown().await;
    }

    #[tokio::test]
    async fn agent_link_v1_end_to_end_through_app_runtime_with_tools_and_isolated_timeline() {
        use futures_util::{SinkExt, StreamExt};
        use meapet_agent::AgentEnvelope;
        use tokio_tungstenite::accept_async;
        use tokio_tungstenite::tungstenite::Message;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server_task = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = accept_async(stream).await.unwrap();

            let hello: AgentEnvelope =
                serde_json::from_str(&ws.next().await.unwrap().unwrap().into_text().unwrap())
                    .unwrap();
            assert_eq!(hello.msg_type, "control.hello");

            let ready = AgentEnvelope::new(
                "control.ready",
                "r-1",
                &hello.session_id,
                &hello.id,
                json!({
                    "version": "1.0",
                    "authenticated": true,
                    "agent_name": "E2EAgent",
                    "server_version": "1.0",
                    "capabilities": {
                        "chat": {"submit": true, "streaming": true, "cancel": true},
                        "tools": {"dynamic": true, "call": true, "cancel": true}
                    },
                    "required_extensions": []
                })
                .as_object()
                .unwrap()
                .clone(),
                serde_json::Map::new(),
            );
            ws.send(Message::Text(serde_json::to_string(&ready).unwrap()))
                .await
                .unwrap();

            // Receive tools.snapshot
            let snap: AgentEnvelope =
                serde_json::from_str(&ws.next().await.unwrap().unwrap().into_text().unwrap())
                    .unwrap();
            assert_eq!(snap.msg_type, "tools.snapshot");

            // Call meapet_get_state and verify ZERO secret leakage
            let get_state_call = AgentEnvelope::new(
                "tool.call",
                "call-state-1",
                &hello.session_id,
                "",
                json!({"name": "meapet_get_state", "arguments": {}})
                    .as_object()
                    .unwrap()
                    .clone(),
                serde_json::Map::new(),
            );
            ws.send(Message::Text(
                serde_json::to_string(&get_state_call).unwrap(),
            ))
            .await
            .unwrap();

            let mut deferred_submit = None;
            let mut saw_state_result = false;
            while !saw_state_result {
                let frame: AgentEnvelope =
                    serde_json::from_str(&ws.next().await.unwrap().unwrap().into_text().unwrap())
                        .unwrap();
                match frame.msg_type.as_str() {
                    "chat.submit" => deferred_submit = Some(frame),
                    "tool.result" if frame.reply_to == "call-state-1" => {
                        let text = serde_json::to_string(&frame.payload).unwrap();
                        assert!(!text.contains("super-secret-agent-token"));
                        assert!(frame.payload["result"]["frontend_capabilities"].is_object());
                        assert!(frame.payload["result"]["companion_state"].is_object());
                        saw_state_result = true;
                    }
                    _ => {}
                }
            }

            let submit = match deferred_submit {
                Some(s) => s,
                None => loop {
                    let frame: AgentEnvelope = serde_json::from_str(
                        &ws.next().await.unwrap().unwrap().into_text().unwrap(),
                    )
                    .unwrap();
                    if frame.msg_type == "chat.submit" {
                        break frame;
                    }
                },
            };

            let delta = AgentEnvelope::new(
                "chat.delta",
                "d-1",
                &hello.session_id,
                &submit.id,
                json!({
                    "seq": 1,
                    "text": "<MEAPET_SEGMENT><DISPLAY>来自 Agent Link 的回复！</DISPLAY><META>{\"voice_text\":\"来自 Agent Link 的回复！\",\"voice_language\":\"zh-CN\",\"mood\":\"happy\",\"tts_style\":\"\"}</META></MEAPET_SEGMENT><MEAPET_DONE />",
                    "replace": false
                })
                .as_object()
                .unwrap()
                .clone(),
                serde_json::Map::new(),
            );
            let fin = AgentEnvelope::new(
                "chat.final",
                "f-1",
                &hello.session_id,
                &submit.id,
                serde_json::Map::new(),
                serde_json::Map::new(),
            );
            ws.send(Message::Text(serde_json::to_string(&delta).unwrap()))
                .await
                .unwrap();
            ws.send(Message::Text(serde_json::to_string(&fin).unwrap()))
                .await
                .unwrap();
        });

        let rt = AppRuntime::start(RuntimeOptions::headless_in_memory())
            .await
            .unwrap();
        let mut cfg = rt.config_snapshot();
        cfg.llm.mode = "agent".to_string();
        cfg.llm.agent.kind = "agent_link".to_string();
        cfg.llm.agent.base_url = format!("ws://{addr}/agent-link");
        cfg.llm.agent.auth_token = "super-secret-agent-token".to_string();
        // Even if agent_control.enabled=true, Companion MCP must be skipped in Agent Link mode!
        cfg.agent_control.enabled = true;
        rt.reload_config(cfg).await.unwrap();

        let doc = rt.run_doctor();
        assert_eq!(doc.companion_mcp, McpDoctorStatus::SkippedForAgentLink);

        let mut events = rt.subscribe();
        let turn_id = rt.submit_chat("你好 Agent", "test").unwrap();

        let mut got_reply = String::new();
        let mut finished = false;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while tokio::time::Instant::now() < deadline {
            if let Ok(Ok(ev)) =
                tokio::time::timeout(Duration::from_millis(500), events.recv()).await
            {
                match ev {
                    RuntimeEvent::BubbleFinalize { segment, .. } => got_reply = segment.display_text,
                    RuntimeEvent::TurnFinished { turn_id: tid, mode } if tid == turn_id => {
                        assert_eq!(mode, "agent");
                        finished = true;
                        break;
                    }
                    _ => {}
                }
            }
        }
        server_task.await.unwrap();
        assert!(finished);
        assert_eq!(got_reply, "来自 Agent Link 的回复！");
        // Agent mode must NOT mutate Direct mode chat_history!
        assert!(rt.memory().get_recent_chats(10, false).unwrap().is_empty());

        rt.shutdown().await;
    }

    #[tokio::test]
    async fn companion_mcp_capability_validation_and_redaction_through_app_runtime() {
        let rt = AppRuntime::start(RuntimeOptions::headless_in_memory())
            .await
            .unwrap();
        let mut cfg = rt.config_snapshot();
        cfg.llm.mode = "direct".to_string();
        cfg.llm.direct.api_key = "sk-top-secret-must-never-leak".to_string();
        cfg.agent_control.enabled = true;
        cfg.agent_control.listen_host = "127.0.0.1".to_string();
        cfg.agent_control.port = 0; // ephemeral port
        cfg.agent_control.allowed_agent_ip = "127.0.0.1".to_string();
        cfg.agent_control.auth_token = "companion-mcp-test-token-with-more-than-32-chars".to_string();
        rt.reload_config(cfg).await.unwrap();

        let doc = rt.run_doctor();
        assert!(matches!(doc.companion_mcp, McpDoctorStatus::Running { .. }));

        // Verify meapet_express returns "unsupported" for unknown mood and "applied" for valid mood
        let bad_mood = rt
            .registry()
            .invoke("meapet_express", "req-1", json!({"mood": "alien_rage"}))
            .unwrap();
        assert_eq!(bad_mood["status"], "unsupported");

        let ok_mood = rt
            .registry()
            .invoke("meapet_express", "req-2", json!({"mood": "happy"}))
            .unwrap();
        assert_eq!(ok_mood["status"], "applied");

        // Verify meapet_get_state never leaks API keys or tokens
        let st = rt
            .registry()
            .invoke("meapet_get_state", "req-3", json!({}))
            .unwrap();
        let st_str = serde_json::to_string(&st).unwrap();
        assert!(!st_str.contains("sk-top-secret"));
        assert!(!st_str.contains("companion-mcp-test-token"));
        assert_eq!(st["companion_state"]["current_mood"], "happy");

        rt.shutdown().await;
    }

    #[tokio::test]
    async fn phase2_vision_consent_capture_and_onebot_pet_reply_loop_through_app_runtime() {
        use futures_util::{SinkExt, StreamExt};
        use meapet_vision::{
            CaptureError, CapturedImage, ConsentOutcome, ConsentPrompter, ConsentRequest,
            ScreenCapturer,
        };
        use tokio_tungstenite::tungstenite::Message;

        struct ApproveOncePrompter;
        impl ConsentPrompter for ApproveOncePrompter {
            fn prompt(&self, request: &ConsentRequest) -> ConsentOutcome {
                ConsentOutcome::Approved(request.requested_scope.clone())
            }
        }
        struct StaticCapturer;
        impl ScreenCapturer for StaticCapturer {
            fn capture(&self, _scope: &CaptureScope) -> Result<CapturedImage, CaptureError> {
                CapturedImage::from_rgba8(1, 1, &[0xFF, 0x9D, 0xBE, 0xFF])
            }
        }

        let sse_body = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"<MEAPET_SEGMENT><DISPLAY>QQ 收到啦，主人！</DISPLAY><META>{\\\"voice_text\\\":\\\"QQ 收到啦，主人！\\\",\\\"voice_language\\\":\\\"zh-CN\\\",\\\"mood\\\":\\\"happy\\\",\\\"tts_style\\\":\\\"\\\"}</META></MEAPET_SEGMENT><MEAPET_DONE />\"}}]}\n\n",
            "data: [DONE]\n\n"
        );
        let app = Router::new().route(
            "/v1/chat/completions",
            post(move || async move {
                (
                    StatusCode::OK,
                    [("content-type", "text/event-stream")],
                    sse_body,
                )
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let llm_addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let mut opts = RuntimeOptions::headless_in_memory();
        opts.vision_service = Some(Arc::new(VisionService::new(
            Arc::new(ApproveOncePrompter),
            Arc::new(StaticCapturer),
            Duration::from_secs(5),
            true,
        )));
        let rt = AppRuntime::start(opts).await.unwrap();

        let mut cfg = rt.config_snapshot();
        cfg.llm.mode = "direct".to_string();
        cfg.llm.direct.model = "fixture".into();
        cfg.llm.direct.api_base = format!("http://{llm_addr}/v1");
        cfg.llm.direct.api_key = "test-key".to_string();
        cfg.vision.enabled = true;
        cfg.vision.mode = "inherit".to_string();
        cfg.vision.main_model_supports_images = true;
        cfg.onebot.enabled = true;
        cfg.onebot.reply_mode = "pet".to_string();
        cfg.onebot.reverse_ws.enabled = true;
        cfg.onebot.reverse_ws.port = 0;
        cfg.onebot.reverse_ws.access_token = "ob-core-tok".to_string();
        rt.reload_config(cfg).await.unwrap();

        // 1. Vision tool via CapabilityRegistry -> in-memory PNG captured, persisted_to_disk=false
        let cap_res = rt
            .registry()
            .invoke(
                "meapet_capture_screen",
                "cap-1",
                json!({"scope": "full_screen"}),
            )
            .expect("capture ok");
        assert_eq!(cap_res["status"], "captured");
        assert_eq!(cap_res["persisted_to_disk"], false);
        assert_eq!(cap_res["width"], 1);

        // 2. Doctor report includes vision, voice, and onebot!
        let doc = rt.run_doctor();
        assert!(matches!(doc.vision, meapet_vision::VisionDoctorStatus::Ready { .. }));
        assert!(matches!(doc.onebot, OneBotDoctorStatus::Running { .. }));

        // 3. OneBot private message -> AppRuntime Direct LLM -> reply delivered back over reverse WS!
        let ob = rt.onebot_service().expect("onebot running");
        let ob_addr = ob.listening_addrs()[0].clone();
        let (ws, _) = tokio_tungstenite::connect_async(format!(
            "ws://{ob_addr}/onebot/v11/ws?access_token=ob-core-tok"
        ))
        .await
        .unwrap();
        let (mut ws_tx, mut ws_rx) = ws.split();
        tokio::time::sleep(Duration::from_millis(40)).await;

        ws_tx
            .send(Message::Text(
                json!({
                    "post_type": "message",
                    "message_type": "private",
                    "self_id": 10000,
                    "user_id": 777,
                    "message_id": 42,
                    "message": "在吗梅尔",
                    "sender": {"nickname": "主人"}
                })
                .to_string(),
            ))
            .await
            .unwrap();

        let reply_raw = tokio::time::timeout(Duration::from_secs(5), ws_rx.next())
            .await
            .expect("onebot reply timeout")
            .unwrap()
            .unwrap()
            .into_text()
            .unwrap();
        let api_call: Value = serde_json::from_str(&reply_raw).unwrap();
        assert_eq!(api_call["action"], "send_private_msg");
        assert_eq!(api_call["params"]["user_id"], 777);
        assert_eq!(
            api_call["params"]["message"],
            json!([{ "type": "text", "data": { "text": "QQ 收到啦，主人！" } }])
        );

        // 4. Local user preemption of an active OneBot turn must release OneBot's serial slot
        ws_tx
            .send(Message::Text(
                json!({
                    "post_type": "message",
                    "message_type": "private",
                    "self_id": 10000,
                    "user_id": 777,
                    "message_id": 43,
                    "message": "第一条将被本地打断",
                    "sender": {"nickname": "主人"}
                })
                .to_string(),
            ))
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(250)).await;
        // Preempt from local panel while OneBot turn may be active
        let _ = rt.submit_chat("本地抢占测试", "panel");
        tokio::time::sleep(Duration::from_millis(350)).await;
        // Send another QQ message -> MUST NOT be wedged!
        ws_tx
            .send(Message::Text(
                json!({
                    "post_type": "message",
                    "message_type": "private",
                    "self_id": 10000,
                    "user_id": 777,
                    "message_id": 44,
                    "message": "打断后的第二条QQ消息",
                    "sender": {"nickname": "主人"}
                })
                .to_string(),
            ))
            .await
            .unwrap();
        let mut got_second = false;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while tokio::time::Instant::now() < deadline {
            if let Ok(Some(Ok(Message::Text(raw)))) =
                tokio::time::timeout(Duration::from_millis(400), ws_rx.next()).await
            {
                if let Ok(v) = serde_json::from_str::<Value>(&raw) {
                    if v["action"] == "send_private_msg" {
                        got_second = true;
                        break;
                    }
                }
            }
        }
        assert!(got_second, "OneBot queue must remain un-wedged after local preemption");

        rt.shutdown().await;
    }

    #[tokio::test]
    async fn phase2_hermes_backend_and_companion_mcp_coexist_in_app_runtime() {
        use axum::extract::ws::{Message as AxMsg, WebSocketUpgrade};
        use axum::routing::get;
        use axum::Router;
        use futures_util::StreamExt;
        use tokio::net::TcpListener;

        let hermes_app = Router::new().route(
            "/api/ws",
            get(|ws: WebSocketUpgrade| async move {
                ws.on_upgrade(|mut socket| async move {
                    let _ = socket
                        .send(AxMsg::Text(
                            json!({"jsonrpc":"2.0","method":"event","params":{"type":"gateway.ready"}}).to_string(),
                        ))
                        .await;
                    while let Some(Ok(AxMsg::Text(raw))) = socket.next().await {
                        let req: Value = serde_json::from_str(&raw).unwrap();
                        let id = req["id"].clone();
                        let method = req["method"].as_str().unwrap_or("");
                        match method {
                            "session.create" => {
                                let _ = socket
                                    .send(AxMsg::Text(
                                        json!({
                                            "jsonrpc":"2.0",
                                            "id":id,
                                            "result":{
                                                "session_id":"rt-77",
                                                "stored_session_id":"hermes-sess-77"
                                            }
                                        })
                                        .to_string(),
                                    ))
                                    .await;
                            }
                            "session.history" => {
                                let _ = socket
                                    .send(AxMsg::Text(
                                        json!({"jsonrpc":"2.0","id":id,"result":{"messages":[]}}).to_string(),
                                    ))
                                    .await;
                            }
                            "prompt.submit" => {
                                let _ = socket
                                    .send(AxMsg::Text(
                                        json!({"jsonrpc":"2.0","id":id,"result":{"accepted":true}}).to_string(),
                                    ))
                                    .await;
                                let _ = socket
                                    .send(AxMsg::Text(
                                        json!({
                                            "jsonrpc":"2.0",
                                            "method":"event",
                                            "params":{
                                                "session_id":"rt-77",
                                                "type":"message.delta",
                                                "payload":{"text":"Hermes 联调"}
                                            }
                                        })
                                        .to_string(),
                                    ))
                                    .await;
                                let _ = socket
                                    .send(AxMsg::Text(
                                        json!({
                                            "jsonrpc":"2.0",
                                            "method":"event",
                                            "params":{
                                                "session_id":"rt-77",
                                                "type":"message.complete",
                                                "payload":{"status":"complete","content":"Hermes 联调成功！"}
                                            }
                                        })
                                        .to_string(),
                                    ))
                                    .await;
                            }
                            _ => {}
                        }
                    }
                })
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, hermes_app).await;
        });

        let rt = AppRuntime::start(RuntimeOptions::headless_in_memory())
            .await
            .unwrap();
        let mut rx = rt.subscribe();

        let mut cfg = rt.config_snapshot();
        cfg.llm.mode = "agent".to_string();
        cfg.llm.agent.kind = "hermes".to_string();
        cfg.llm.agent.base_url = format!("ws://{addr}");
        cfg.llm.agent.auth_token = "hermes-secret-tok".to_string();
        cfg.agent_control.enabled = true;
        cfg.agent_control.port = 0;
        cfg.agent_control.auth_token = "a".repeat(40);
        rt.reload_config(cfg).await.unwrap();

        // Companion MCP MUST be running (NOT skipped!) for Hermes
        tokio::time::sleep(Duration::from_millis(80)).await;
        let doc = rt.run_doctor();
        assert!(matches!(doc.companion_mcp, McpDoctorStatus::Running { .. }));

        let _tid = rt.submit_chat("你好 Hermes", "panel").unwrap();
        let mut finalized = String::new();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while tokio::time::Instant::now() < deadline {
            if let Ok(Ok(ev)) = tokio::time::timeout(Duration::from_millis(400), rx.recv()).await {
                match ev {
                    RuntimeEvent::BubbleFinalize { segment, .. } => {
                        finalized.push_str(&segment.display_text);
                    }
                    RuntimeEvent::TurnFinished { .. } => break,
                    _ => {}
                }
            }
        }
        assert_eq!(finalized, "Hermes 联调成功！");
        // Remote session ID should be persisted into runtime config snapshot
        assert_eq!(
            rt.config_snapshot().llm.agent.remote_session_id,
            "hermes-sess-77"
        );

        rt.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn phase3_interaction_multimodal_attachment_privacy_voice_transcript_and_watch_e2e() {
        use axum::routing::get;
        use std::sync::atomic::AtomicBool as StdAtomicBool;

        let saw_image_part = Arc::new(StdAtomicBool::new(false));
        let saw_img_srv = Arc::clone(&saw_image_part);

        let app = Router::new()
            .route(
                "/v1/models",
                get(|| async { (StatusCode::OK, "{\"data\":[{\"id\":\"gpt-4o-mini\"}]}") }),
            )
            .route(
                "/v1/chat/completions",
                post({
                    let saw = Arc::clone(&saw_img_srv);
                    move |body: axum::body::Bytes| {
                        let saw = Arc::clone(&saw);
                        async move {
                            let s = String::from_utf8_lossy(&body);
                            if s.contains("image_url") && s.contains("data:image/png;base64,") {
                                saw.store(true, Ordering::SeqCst);
                            }
                            let sse = concat!(
                                "data: {\"choices\":[{\"delta\":{\"content\":\"<MEAPET_SEGMENT><DISPLAY>收到图片与语音啦！</DISPLAY><META>{\\\"voice_text\\\":\\\"收到图片与语音啦！\\\",\\\"voice_language\\\":\\\"zh-CN\\\",\\\"mood\\\":\\\"happy\\\",\\\"tts_style\\\":\\\"\\\"}</META></MEAPET_SEGMENT><MEAPET_DONE />\"}}]}\n\n",
                                "data: [DONE]\n\n"
                            );
                            (StatusCode::OK, [("content-type", "text/event-stream")], sse)
                        }
                    }
                }),
            );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let rt = AppRuntime::start(RuntimeOptions::headless_in_memory())
            .await
            .unwrap();
        let mut rx = rt.subscribe();

        let mut cfg = rt.config_snapshot();
        cfg.llm.mode = "direct".to_string();
        cfg.llm.direct.protocol = "openai_chat".to_string();
        cfg.llm.direct.model = "fixture".into();
        cfg.llm.direct.api_base = format!("http://{addr}/v1");
        cfg.llm.direct.api_key = "test-phase3-key".to_string();
        cfg.tts.enabled = false;
        rt.reload_config(cfg).await.unwrap();

        // 1. Connectivity probe succeeds against mock /v1/models
        let probe = rt.test_connectivity("direct").await;
        assert_eq!(probe["ok"], true);

        // 2. Phase 3A body-zone interaction emits PetInteraction + BubbleFinalize
        let outcome = rt.trigger_pet_interaction("upper").expect("upper pat");
        assert_eq!(outcome.zone, BodyZone::Upper);
        assert!(!outcome.display_text.is_empty());

        // 3. Phase 3B multimodal attachment: Direct receives image_url, SQLite stores ONLY {file_name, sha256}
        let fake_png = b"\x89PNG\r\n\x1a\nFAKE_PIXEL_PAYLOAD";
        let att = ChatAttachment {
            file_name: "demo_shot.png".to_string(),
            media_type: "image/png".to_string(),
            base64_data: BASE64_STD.encode(fake_png),
            sha256: None,
        };
        let _tid = rt
            .submit_chat_with_attachments("帮我看看这张图", "panel", vec![att], None)
            .unwrap();

        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while tokio::time::Instant::now() < deadline {
            if let Ok(Ok(RuntimeEvent::TurnFinished { .. })) =
                tokio::time::timeout(Duration::from_millis(300), rx.recv()).await
            {
                break;
            }
        }
        assert!(
            saw_image_part.load(Ordering::SeqCst),
            "Direct LLM must receive in-memory base64 image_url part"
        );
        let turns = rt
            .memory()
            .load_conversation_turns(Some(&rt.current_conversation_key()), 5)
            .unwrap();
        assert_eq!(turns.len(), 1);
        assert_eq!(turns[0].file_attachments.len(), 1);
        assert_eq!(turns[0].file_attachments[0].file_name, "demo_shot.png");
        assert_eq!(turns[0].file_attachments[0].sha256.len(), 64);

        // 4. Phase 3B voice transcript auto-send starts a new conversation turn
        let v_tid = rt
            .handle_voice_transcript("语音测试一句话".to_string(), true)
            .expect("auto_send must spawn a turn");
        assert!(v_tid.starts_with("turn-"));
        let deadline2 = tokio::time::Instant::now() + Duration::from_secs(5);
        while tokio::time::Instant::now() < deadline2 {
            if let Ok(Ok(RuntimeEvent::TurnFinished { turn_id, .. })) =
                tokio::time::timeout(Duration::from_millis(300), rx.recv()).await
            {
                if turn_id == v_tid {
                    break;
                }
            }
        }

        // 5. Phase 3C doctor includes watcher status (disabled by default)
        let doc = rt.run_doctor();
        assert!(!doc.watcher.enabled);
        assert!(doc.overall_ready);

        rt.shutdown().await;
    }

    #[tokio::test]
    async fn global_ptt_respects_privacy_switch_rejects_unsafe_key_and_cleans_up() {
        let dir = std::env::temp_dir().join(format!(
            "meapet_ptt_lifecycle_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg_path = dir.join("config.json");

        // 1. Privacy default: voice_input.enabled = false -> NEVER arm PTT even if hotkey set
        let mut cfg = ConfigV2::default();
        cfg.voice_input.enabled = false;
        cfg.voice_input.ptt_hotkey = "Ctrl+Alt+Shift+F24".to_string();
        cfg.save(&cfg_path).unwrap();

        let rt = AppRuntime::start(RuntimeOptions {
            config_path: Some(cfg_path.clone()),
            memory_db_path: None,
            enable_audio_output: false,
            ..RuntimeOptions::default()
        })
        .await
        .unwrap();
        assert!(!rt.ptt_is_armed());
        assert!(rt.ptt_last_error().is_none());

        // 2. Enabled with unsafe bare hotkey -> rejected with clear error, never armed
        let mut unsafe_cfg = rt.config_snapshot();
        unsafe_cfg.voice_input.enabled = true;
        unsafe_cfg.voice_input.ptt_hotkey = "Space".to_string();
        rt.reload_config(unsafe_cfg).await.unwrap();
        assert!(!rt.ptt_is_armed());
        assert!(rt
            .ptt_last_error()
            .as_deref()
            .unwrap_or("")
            .contains("修饰键"));

        // 3. Enabled with safe rare hotkey -> armed on Windows (or clean platform/conflict error)
        let mut safe_cfg = rt.config_snapshot();
        safe_cfg.voice_input.enabled = true;
        safe_cfg.voice_input.ptt_hotkey = "Ctrl+Alt+Shift+F24".to_string();
        rt.reload_config(safe_cfg).await.unwrap();
        #[cfg(target_os = "windows")]
        assert!(
            rt.ptt_is_armed() || rt.ptt_last_error().is_some(),
            "on Windows PTT must either arm or record an explicit registration error"
        );

        // 4. Disabling voice_input or shutting down unregisters PTT cleanly
        let mut off_cfg = rt.config_snapshot();
        off_cfg.voice_input.enabled = false;
        rt.reload_config(off_cfg).await.unwrap();
        assert!(!rt.ptt_is_armed());

        rt.shutdown().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn kws_respects_dual_privacy_gate_and_reports_missing_model_safely() {
        let dir = std::env::temp_dir().join(format!(
            "meapet_kws_lifecycle_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg_path = dir.join("config.json");

        // 1. Master voice_input.enabled = false with wake_word.enabled = true -> NEVER starts KWS
        let mut cfg = ConfigV2::default();
        cfg.voice_input.enabled = false;
        cfg.voice_input.wake_word.enabled = true;
        cfg.voice_input.wake_word.model_dir = dir.join("nonexistent_kws").to_string_lossy().into_owned();
        cfg.save(&cfg_path).unwrap();

        let rt = AppRuntime::start(RuntimeOptions {
            config_path: Some(cfg_path.clone()),
            memory_db_path: None,
            enable_audio_output: false,
            ..RuntimeOptions::default()
        })
        .await
        .unwrap();
        assert!(!rt.kws_is_active());
        assert!(rt.kws_last_error().is_none());

        // 2. voice_input.enabled = true with wake_word.enabled = false -> STILL never starts KWS
        let mut voice_only = rt.config_snapshot();
        voice_only.voice_input.enabled = true;
        voice_only.voice_input.wake_word.enabled = false;
        rt.reload_config(voice_only).await.unwrap();
        assert!(!rt.kws_is_active());
        assert!(rt.kws_last_error().is_none());

        // 3. Both enabled with missing KWS model -> fails gracefully without crashing runtime
        let mut both_on = rt.config_snapshot();
        both_on.voice_input.enabled = true;
        both_on.voice_input.wake_word.enabled = true;
        both_on.voice_input.wake_word.model_dir =
            dir.join("nonexistent_kws").to_string_lossy().into_owned();
        rt.reload_config(both_on).await.unwrap();
        assert!(!rt.kws_is_active());
        assert!(rt
            .kws_last_error()
            .as_deref()
            .unwrap_or("")
            .contains("KWS"));

        // 4. Turning wake_word back off clears error cleanly
        let mut off_cfg = rt.config_snapshot();
        off_cfg.voice_input.wake_word.enabled = false;
        rt.reload_config(off_cfg).await.unwrap();
        assert!(!rt.kws_is_active());
        assert!(rt.kws_last_error().is_none());

        rt.shutdown().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn memory_v2_sleep_consolidation_embedding_watcher_and_group_isolation_e2e() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let captured_requests = Arc::new(Mutex::new(Vec::<String>::new()));
        let cap_clone = Arc::clone(&captured_requests);

        tokio::spawn(async move {
            for _ in 0..8 {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let cap = Arc::clone(&cap_clone);
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 32768];
                    let n = socket.read(&mut buf).await.unwrap_or(0);
                    let raw_req = String::from_utf8_lossy(&buf[..n]).into_owned();
                    cap.lock().unwrap().push(raw_req.clone());

                    let first_line = raw_req.lines().next().unwrap_or("");
                    if first_line.contains("/v1/embeddings") {
                        let body = json!({
                            "data": [{"index": 0, "embedding": [0.8, 0.2, 0.0, 0.0]}]
                        })
                        .to_string();
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        );
                        let _ = socket.write_all(resp.as_bytes()).await;
                    } else if raw_req.contains("\"stream\":false") {
                        let cons_json = json!({
                            "profile_updates": [
                                {"slot_key": "current_focus", "content": "准备周五 Rust 分享会"}
                            ],
                            "new_memories": [
                                {
                                    "content": "主人周五要在团队做 Rust 内存安全分享，有点紧张但很期待",
                                    "kind": "episode",
                                    "emotion": "紧张",
                                    "importance": 5,
                                    "entities": ["Rust", "分享会"],
                                    "tags": ["工作"]
                                }
                            ],
                            "foresights": [
                                {"action": "add", "content": "主人周五 Rust 分享会", "expires_days": 5}
                            ],
                            "diary_entry": {
                                "title": "为分享会打气",
                                "mood": "期待",
                                "content": "主人说周五要做 Rust 分享会，虽然有点紧张但肯定没问题的喵。",
                                "highlights": ["Rust分享会"]
                            }
                        })
                        .to_string();
                        let body = json!({
                            "choices": [{"message": {"role": "assistant", "content": cons_json}}]
                        })
                        .to_string();
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        );
                        let _ = socket.write_all(resp.as_bytes()).await;
                    } else {
                        let body = concat!(
                            "data: {\"choices\":[{\"delta\":{\"content\":\"<reply><segment mood=\\\"happy\\\" lang=\\\"zh-CN\\\"><display>加油喵！</display><tts>加油喵！</tts></segment></reply>\"}}]}\n\n",
                            "data: [DONE]\n\n"
                        );
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        );
                        let _ = socket.write_all(resp.as_bytes()).await;
                    }
                });
            }
        });

        let rt = AppRuntime::start(RuntimeOptions::headless_in_memory())
            .await
            .unwrap();
        let mut cfg = rt.config_snapshot();
        cfg.llm.mode = "direct".to_string();
        cfg.llm.direct.protocol = "openai_chat".to_string();
        cfg.llm.direct.model = "fixture".into();
        cfg.llm.direct.api_base = format!("http://{addr}/v1");
        cfg.llm.direct.api_key = "test-key".to_string();
        cfg.tts.enabled = false;
        cfg.memory.enabled = true;
        cfg.memory.sleep_consolidation.enabled = true;
        cfg.memory.embedding.enabled = true;
        cfg.memory.embedding.model = "mock-embed".to_string();
        rt.reload_config(cfg.clone()).await.unwrap();

        // 1. Owner turn -> logged to owner scope
        let mut events = rt.subscribe();
        let t1 = rt
            .submit_chat("我周五要在团队做 Rust 分享会，有点紧张", "panel")
            .unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while tokio::time::Instant::now() < deadline {
            if let Ok(Ok(RuntimeEvent::TurnFinished { turn_id, .. })) =
                tokio::time::timeout(Duration::from_millis(200), events.recv()).await
            {
                if turn_id == t1 {
                    break;
                }
            }
        }
        assert_eq!(rt.memory().diagnostics().pending_consolidation_chats, 2);

        // 2. Watcher turn -> strictly ephemeral, MUST NOT add to chat_history!
        let t2 = rt
            .submit_chat("屏幕看到用户在写 Rust 代码", "watcher")
            .unwrap();
        let deadline2 = tokio::time::Instant::now() + Duration::from_secs(5);
        while tokio::time::Instant::now() < deadline2 {
            if let Ok(Ok(RuntimeEvent::TurnFinished { turn_id, .. })) =
                tokio::time::timeout(Duration::from_millis(200), events.recv()).await
            {
                if turn_id == t2 {
                    break;
                }
            }
        }
        assert_eq!(rt.memory().diagnostics().pending_consolidation_chats, 2);

        // 3. Trigger Sleep-time Consolidation -> verifies memory + profile + diary + foresight + dense embedding
        let reports = memory_worker::trigger_consolidation_now(
            rt.memory(),
            &rt.config_snapshot(),
            Some("owner"),
            &rt.consolidation_running,
            CancellationToken::new(),
        )
        .await
        .expect("manual consolidation succeeds");
        assert_eq!(reports.len(), 1);
        assert_eq!(reports[0].memories_added, 1);
        assert_eq!(reports[0].profile_updated, 1);
        assert!(reports[0].diary_updated);
        assert_eq!(reports[0].foresights_changed, 1);

        let diag = rt.memory().diagnostics();
        assert_eq!(diag.pending_consolidation_chats, 0);
        assert_eq!(diag.diary_count, 1);
        assert_eq!(diag.active_foresight_count, 1);
        assert_eq!(diag.dense_embedded_count, 1);

        // 4. QQ group scoped turn MUST NOT leak owner core profile / diary / foresight into LLM payload
        let t3 = rt
            .submit_chat_scoped(
                "群里大家好，聊聊 Rust",
                "onebot",
                Vec::new(),
                None,
                MemoryScope::OneBotGroup("888888".into()),
            )
            .unwrap();
        let deadline3 = tokio::time::Instant::now() + Duration::from_secs(5);
        while tokio::time::Instant::now() < deadline3 {
            if let Ok(Ok(RuntimeEvent::TurnFinished { turn_id, .. })) =
                tokio::time::timeout(Duration::from_millis(200), events.recv()).await
            {
                if turn_id == t3 {
                    break;
                }
            }
        }
        {
            let reqs = captured_requests.lock().unwrap();
            let group_req = reqs
                .iter()
                .rev()
                .find(|r| r.contains("群里大家好"))
                .expect("captured group chat request");
            assert!(group_req.contains("888888"));
            assert!(!group_req.contains("为分享会打气"));
            assert!(!group_req.contains("主人周五 Rust 分享会"));
            assert!(!group_req.contains("准备周五 Rust 分享会"));
        }

        rt.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn save_config_preserves_memory_v2_secrets_and_mcp_never_overwrites_unset_env_placeholder()
    {
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("meapet_core_sec_{ts}"));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg_path = dir.join("config.json");

        let mut cfg = ConfigV2::default();
        cfg.agent_control.enabled = true;
        cfg.agent_control.auth_token = "$MEAPET_UNSET_TEST_MCP_TOKEN_9999".to_string();
        cfg.memory.sleep_consolidation.model_override.api_key = "sk-sleep-secret".to_string();
        cfg.memory.embedding.api_key = "sk-embed-secret".to_string();
        cfg.save(&cfg_path).unwrap();

        let opts = RuntimeOptions {
            config_path: Some(cfg_path.clone()),
            memory_db_path: None,
            enable_audio_output: false,
            ..RuntimeOptions::headless_in_memory()
        };
        let rt = AppRuntime::start(opts).await.expect("start runtime");

        // CORE-02: unset $ENV_VAR placeholder must NOT be overwritten on disk or in memory, and MCP must fail-closed
        assert_eq!(
            rt.config_snapshot().agent_control.auth_token,
            "$MEAPET_UNSET_TEST_MCP_TOKEN_9999"
        );
        let disk_raw = std::fs::read_to_string(&cfg_path).unwrap();
        assert!(disk_raw.contains("$MEAPET_UNSET_TEST_MCP_TOKEN_9999"));
        assert!(rt.mcp_server.lock().unwrap().is_none());
        assert!(rt
            .mcp_last_error
            .lock()
            .unwrap()
            .as_deref()
            .unwrap_or("")
            .contains("未设置"));

        // CORE-05: panel round-trip of redacted config must preserve Memory v2 plaintext keys
        let redacted_json = serde_json::to_string(&rt.config_snapshot().redacted()).unwrap();
        assert!(!redacted_json.contains("sk-sleep-secret"));
        assert!(!redacted_json.contains("sk-embed-secret"));
        let handle = tokio::runtime::Handle::current();
        let rt_clone = Arc::clone(&rt);
        let resp = tokio::task::spawn_blocking(move || {
            rt_clone.handle_ipc_request(
                meapet_protocol::PanelToPet {
                    id: 1,
                    sent_unix_nanos: 0,
                    command: PanelCommand::SaveConfig {
                        config_json: redacted_json,
                    },
                },
                &handle,
                PetSnapshot::default,
            )
        })
        .await
        .unwrap();
        assert!(matches!(resp, PetToPanel::JsonResponse { ok: true, .. }));
        let after = rt.config_snapshot();
        assert_eq!(
            after.memory.sleep_consolidation.model_override.api_key,
            "sk-sleep-secret"
        );
        assert_eq!(after.memory.embedding.api_key, "sk-embed-secret");

        rt.shutdown().await;
        let _ = std::fs::remove_dir_all(&dir);
    }
}
