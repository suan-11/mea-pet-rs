//! Clean `ConfigV2` schema, `$ENV_VAR` placeholder resolver, and lossless v1→v2 migrator.
//!
//! Strictly UI-free: zero window, graphics, or WebView dependencies.

pub mod env;
pub mod memory;
pub mod migrate;
pub mod phase2;
pub mod phase3;

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub use env::{is_env_placeholder, parse_env_var_name, redact_secret_for_display, resolve_env, resolve_env_with};
pub use memory::{
    MemoryConfig, MemoryEmbeddingConfig, MemoryModelOverride, MemoryRetrievalConfig,
    SleepConsolidationConfig,
};
pub use migrate::{infer_direct_protocol, parse_or_migrate_value, MigrationOutcome};
pub use phase2::{
    OneBotAllowConfig, OneBotConfig, OneBotForwardWsConfig, OneBotHttpApiConfig,
    OneBotHttpPostConfig, OneBotHubConfig, OneBotQueueConfig, OneBotReverseWsConfig, VisionConfig,
    VoiceInputConfig, VoiceVadConfig, WakeWordConfig,
};
pub use phase3::{
    assert_update_safe, builtin_provider_presets, clamp_position_to_work_areas,
    detect_preset_by_url, is_cargo_target_output_dir, is_protected_relpath, load_pet_window_state,
    load_wizard_window_state, platform_user_data_dir, preset_by_id, resolve_default_data_dir,
    resolve_portable_data_dir_with, save_pet_window_state, save_wizard_window_state,
    state_path_for_config, ClickFeedbackConfig, PetWindowState, ProviderPreset, ScreenRect,
    TtsTranslationConfig, UpdateConfig, UpdateProtectedError, VoiceAsrConfig, WatcherConfig,
    WizardWindowState, ACQUISITION_CHANNELS, PAID_CHANNEL_NOTICE, PET_WINDOW_STATE_FILENAME,
    UPDATE_PROTECTED, WIZARD_WINDOW_STATE_FILENAME,
};

/// Current configuration schema version.
pub const SCHEMA_VERSION_V2: u32 = 2;

fn default_schema_version() -> u32 {
    SCHEMA_VERSION_V2
}

/// Top-level `ConfigV2` document stored in `config.json`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ConfigV2 {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    #[serde(default)]
    pub llm: LlmConfig,
    #[serde(default)]
    pub agent_control: AgentControlConfig,
    #[serde(default)]
    pub audio: AudioConfig,
    #[serde(default)]
    pub ui: UiConfig,
    #[serde(default)]
    pub tts: TtsConfig,
    #[serde(default)]
    pub display: DisplayConfig,
    #[serde(default)]
    pub character: CharacterConfig,
    #[serde(default)]
    pub live2d: Live2dConfig,
    #[serde(default)]
    pub bubble_duration_ms: BubbleDurationConfig,
    #[serde(default)]
    pub vision: VisionConfig,
    #[serde(default)]
    pub voice_input: VoiceInputConfig,
    #[serde(default)]
    pub onebot: OneBotConfig,
    #[serde(default)]
    pub click_feedback: ClickFeedbackConfig,
    #[serde(default)]
    pub watcher: WatcherConfig,
    #[serde(default)]
    pub update: UpdateConfig,
    #[serde(default)]
    pub memory: MemoryConfig,
    /// Losslessly preserves custom or legacy extension sections (`fidus`, etc.).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub extra: BTreeMap<String, Value>,
}

impl Default for ConfigV2 {
    fn default() -> Self {
        Self {
            schema_version: SCHEMA_VERSION_V2,
            llm: LlmConfig::default(),
            agent_control: AgentControlConfig::default(),
            audio: AudioConfig::default(),
            ui: UiConfig::default(),
            tts: TtsConfig::default(),
            display: DisplayConfig::default(),
            character: CharacterConfig::default(),
            live2d: Live2dConfig::default(),
            bubble_duration_ms: BubbleDurationConfig::default(),
            vision: VisionConfig::default(),
            voice_input: VoiceInputConfig::default(),
            onebot: OneBotConfig::default(),
            click_feedback: ClickFeedbackConfig::default(),
            watcher: WatcherConfig::default(),
            update: UpdateConfig::default(),
            memory: MemoryConfig::default(),
            extra: BTreeMap::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LlmConfig {
    /// `"direct"` or `"agent"`
    #[serde(default = "default_llm_mode")]
    pub mode: String,
    #[serde(default)]
    pub direct: DirectLlmConfig,
    #[serde(default)]
    pub agent: AgentConfig,
}

fn default_llm_mode() -> String {
    "direct".to_string()
}

impl Default for LlmConfig {
    fn default() -> Self {
        Self {
            mode: default_llm_mode(),
            direct: DirectLlmConfig::default(),
            agent: AgentConfig::default(),
        }
    }
}

/// Context preferences belong to an exact model on one provider, not its display name.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirectModelLimits {
    pub protocol: String,
    pub api_base: String,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manual_context: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reported_context: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DirectLlmConfig {
    /// `openai_chat` | `openai_responses` | `anthropic_messages` | `ollama_chat`
    #[serde(default = "default_direct_protocol")]
    pub protocol: String,
    #[serde(default = "default_direct_api_base")]
    pub api_base: String,
    #[serde(default)]
    pub model: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub model_limits: Vec<DirectModelLimits>,
    /// May hold `$ENV_VAR` or `${ENV_VAR}` placeholder (never expanded when saved).
    #[serde(default)]
    pub api_key: String,
    #[serde(default = "default_temperature")]
    pub temperature: f64,
    #[serde(default = "default_max_tokens")]
    pub max_tokens: u32,
    #[serde(default = "default_timeout_seconds")]
    pub timeout_seconds: u64,
    #[serde(default = "default_true")]
    pub verify_tls: bool,
    #[serde(default)]
    pub ca_file: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub extra_headers: BTreeMap<String, String>,
}

fn default_direct_protocol() -> String {
    "openai_chat".to_string()
}
fn default_direct_api_base() -> String {
    "https://api.openai.com/v1".to_string()
}
fn default_temperature() -> f64 {
    0.7
}
fn default_max_tokens() -> u32 {
    2048
}
fn default_timeout_seconds() -> u64 {
    120
}
fn default_true() -> bool {
    true
}

impl Default for DirectLlmConfig {
    fn default() -> Self {
        Self {
            protocol: default_direct_protocol(),
            api_base: default_direct_api_base(),
            model: String::new(),
            model_limits: Vec::new(),
            api_key: "$MEAPET_API_KEY".to_string(),
            temperature: default_temperature(),
            max_tokens: default_max_tokens(),
            timeout_seconds: default_timeout_seconds(),
            verify_tls: true,
            ca_file: String::new(),
            extra_headers: BTreeMap::new(),
        }
    }
}

impl DirectLlmConfig {
    /// Resolves `api_key` in memory using process environment variables.
    pub fn resolved_api_key(&self) -> String {
        resolve_env(&self.api_key)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TlsConfig {
    #[serde(default = "default_true")]
    pub verify: bool,
    #[serde(default)]
    pub ca_file: String,
}

impl Default for TlsConfig {
    fn default() -> Self {
        Self {
            verify: true,
            ca_file: String::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AgentConfig {
    /// `"agent_link"` | `"hermes"` | `"openclaw"`
    #[serde(default = "default_agent_kind")]
    pub kind: String,
    #[serde(default = "default_agent_url")]
    pub base_url: String,
    /// May hold `$AGENT_LINK_TOKEN` or `${MEAPET_AGENT_TOKEN}` placeholder.
    #[serde(default = "default_agent_token")]
    pub auth_token: String,
    /// Optional model override (used by Hermes `session.create`).
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub device_id: String,
    #[serde(default)]
    pub session_id: String,
    /// OpenClaw Gateway session routing key (auto-generated when empty).
    #[serde(default)]
    pub session_key: String,
    /// Persistent Hermes `stored_session_id` written back by adapter on create/resume.
    #[serde(default)]
    pub remote_session_id: String,
    /// Optional explicit path for OpenClaw Ed25519 device identity JSON file.
    #[serde(default)]
    pub identity_path: String,
    #[serde(default = "default_history_turns")]
    pub history_turns: usize,
    #[serde(default = "default_timeout_seconds")]
    pub timeout_seconds: u64,
    #[serde(default)]
    pub allow_insecure_ws: bool,
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub extensions: Map<String, Value>,
    #[serde(default)]
    pub tls: TlsConfig,
}

fn default_agent_kind() -> String {
    "agent_link".to_string()
}
fn default_agent_url() -> String {
    "ws://127.0.0.1:8766/agent-link".to_string()
}
fn default_agent_token() -> String {
    "$AGENT_LINK_TOKEN".to_string()
}
fn default_history_turns() -> usize {
    5
}

impl Default for AgentConfig {
    fn default() -> Self {
        Self {
            kind: default_agent_kind(),
            base_url: default_agent_url(),
            auth_token: default_agent_token(),
            model: String::new(),
            device_id: String::new(),
            session_id: String::new(),
            session_key: String::new(),
            remote_session_id: String::new(),
            identity_path: String::new(),
            history_turns: default_history_turns(),
            timeout_seconds: default_timeout_seconds(),
            allow_insecure_ws: false,
            extensions: Map::new(),
            tls: TlsConfig::default(),
        }
    }
}

impl AgentConfig {
    /// Resolves `auth_token` in memory using process environment variables.
    pub fn resolved_auth_token(&self) -> String {
        resolve_env(&self.auth_token)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AgentControlConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_loopback")]
    pub listen_host: String,
    #[serde(default = "default_mcp_port")]
    pub port: u16,
    #[serde(default = "default_loopback")]
    pub allowed_agent_ip: String,
    #[serde(default)]
    pub auth_token: String,
    #[serde(default)]
    pub allow_insecure_http: bool,
    #[serde(default)]
    pub cert_file: String,
    #[serde(default)]
    pub key_file: String,
    #[serde(default)]
    pub ca_file: String,
}

fn default_loopback() -> String {
    "127.0.0.1".to_string()
}
fn default_mcp_port() -> u16 {
    8765
}

impl Default for AgentControlConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            listen_host: default_loopback(),
            port: default_mcp_port(),
            allowed_agent_ip: default_loopback(),
            auth_token: String::new(),
            allow_insecure_http: false,
            cert_file: String::new(),
            key_file: String::new(),
            ca_file: String::new(),
        }
    }
}

impl AgentControlConfig {
    pub fn resolved_auth_token(&self) -> String {
        resolve_env(&self.auth_token)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AudioConfig {
    #[serde(default = "default_volume")]
    pub sfx_volume_percent: u8,
    #[serde(default = "default_volume")]
    pub tts_volume_percent: u8,
    #[serde(default = "default_echo_tail")]
    pub echo_gate_tail_ms: u64,
}

fn default_volume() -> u8 {
    60
}
fn default_echo_tail() -> u64 {
    150
}

impl Default for AudioConfig {
    fn default() -> Self {
        Self {
            sfx_volume_percent: 60,
            tts_volume_percent: 60,
            echo_gate_tail_ms: 150,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UiConfig {
    #[serde(default)]
    pub first_run_hint_shown: bool,
    #[serde(default = "default_history_turns")]
    pub timeline_turns: usize,
    #[serde(default = "default_theme")]
    pub theme: String,
    #[serde(default = "default_text_color")]
    pub text_color: String,
}

fn default_theme() -> String {
    "ink-sakura-night".to_string()
}
fn default_text_color() -> String {
    "#FAF6FB".to_string()
}

impl Default for UiConfig {
    fn default() -> Self {
        Self {
            first_run_hint_shown: false,
            timeline_turns: 5,
            theme: default_theme(),
            text_color: default_text_color(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ReferenceAudioConfig {
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TtsConfig {
    /// `"disabled"` | `"sherpa_onnx"` | `"vits_subprocess"` | `"mimo"`
    #[serde(default = "default_tts_engine")]
    pub engine: String,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_true")]
    pub sync_with_audio: bool,
    #[serde(default)]
    pub sentence_streaming: bool,
    #[serde(default = "default_voice_lang")]
    pub voice_lang: String,
    /// MiMo TTS API key (`$MIMO_API_KEY` or literal, never expanded on save).
    #[serde(default)]
    pub api_key: String,
    #[serde(default = "default_mimo_base")]
    pub api_base: String,
    #[serde(default = "default_mimo_model")]
    pub model: String,
    #[serde(default = "default_mimo_voice")]
    pub voice: String,
    #[serde(default)]
    pub style: String,
    #[serde(default)]
    pub voice_clone: bool,
    #[serde(default)]
    pub clone_ref: String,
    #[serde(default)]
    pub clone_dir: String,
    #[serde(default)]
    pub reference_audios: BTreeMap<String, ReferenceAudioConfig>,
    // sherpa-onnx offline config
    #[serde(default)]
    pub sherpa_library_path: String,
    #[serde(default)]
    pub onnx_model_dir: String,
    #[serde(default)]
    pub onnx_speaker: i32,
    #[serde(default = "default_speed")]
    pub onnx_speed: f32,
    #[serde(default = "default_threads")]
    pub onnx_num_threads: i32,
    // external persistent vits_infer.py --serve config
    #[serde(default)]
    pub vits_python: String,
    #[serde(default)]
    pub vits_script: String,
    #[serde(default)]
    pub vits_model: String,
    #[serde(default)]
    pub vits_config: String,
    #[serde(default = "default_vits_speaker")]
    pub vits_speaker: String,
    // external GPT-SoVITS subprocess config (Phase 3C)
    #[serde(default)]
    pub gsv_python: String,
    #[serde(default)]
    pub gsv_script: String,
    #[serde(default)]
    pub gsv_root: String,
    #[serde(default)]
    pub gsv_gpt_path: String,
    #[serde(default)]
    pub gsv_sovits_path: String,
    #[serde(default = "default_gsv_timeout")]
    pub gsv_timeout_seconds: u64,
    #[serde(default = "default_gsv_top_k")]
    pub gsv_top_k: u32,
    #[serde(default = "default_gsv_top_p")]
    pub gsv_top_p: f32,
    #[serde(default = "default_gsv_temperature")]
    pub gsv_temperature: f32,
    #[serde(default = "default_speed")]
    pub gsv_speed: f32,
    #[serde(default = "default_gsv_sample_steps")]
    pub gsv_sample_steps: u32,
    // cross-language non-LLM TTS translation config (Phase 3C)
    #[serde(default)]
    pub translation: TtsTranslationConfig,
}

fn default_gsv_timeout() -> u64 {
    120
}
fn default_gsv_top_k() -> u32 {
    5
}
fn default_gsv_top_p() -> f32 {
    1.0
}
fn default_gsv_temperature() -> f32 {
    1.0
}
fn default_gsv_sample_steps() -> u32 {
    32
}

fn default_tts_engine() -> String {
    "sherpa_onnx".to_string()
}
fn default_voice_lang() -> String {
    "zh-CN".to_string()
}
fn default_mimo_base() -> String {
    "https://api.xiaomimimo.com/v1".to_string()
}
fn default_mimo_model() -> String {
    "mimo-v2.5-tts".to_string()
}
fn default_mimo_voice() -> String {
    "冰糖".to_string()
}
fn default_speed() -> f32 {
    1.0
}
fn default_threads() -> i32 {
    2
}
fn default_vits_speaker() -> String {
    "Mea".to_string()
}

impl Default for TtsConfig {
    fn default() -> Self {
        Self {
            engine: default_tts_engine(),
            enabled: false,
            sync_with_audio: true,
            sentence_streaming: false,
            voice_lang: default_voice_lang(),
            api_key: String::new(),
            api_base: default_mimo_base(),
            model: default_mimo_model(),
            voice: default_mimo_voice(),
            style: String::new(),
            voice_clone: false,
            clone_ref: String::new(),
            clone_dir: String::new(),
            reference_audios: BTreeMap::new(),
            sherpa_library_path: String::new(),
            onnx_model_dir: String::new(),
            onnx_speaker: 0,
            onnx_speed: 1.0,
            onnx_num_threads: 2,
            vits_python: String::new(),
            vits_script: String::new(),
            vits_model: String::new(),
            vits_config: String::new(),
            vits_speaker: default_vits_speaker(),
            gsv_python: String::new(),
            gsv_script: String::new(),
            gsv_root: String::new(),
            gsv_gpt_path: String::new(),
            gsv_sovits_path: String::new(),
            gsv_timeout_seconds: default_gsv_timeout(),
            gsv_top_k: default_gsv_top_k(),
            gsv_top_p: default_gsv_top_p(),
            gsv_temperature: default_gsv_temperature(),
            gsv_speed: 1.0,
            gsv_sample_steps: default_gsv_sample_steps(),
            translation: TtsTranslationConfig::default(),
        }
    }
}

impl TtsConfig {
    pub fn resolved_api_key(&self) -> String {
        resolve_env(&self.api_key)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DisplayConfig {
    #[serde(default = "default_scale")]
    pub scale: f32,
    #[serde(default = "default_fps")]
    pub fps: u32,
    #[serde(default = "default_one")]
    pub size_factor: f32,
    #[serde(default = "default_one")]
    pub font_scale: f32,
    #[serde(default)]
    pub reduced_motion: bool,
}

fn default_scale() -> f32 {
    0.5
}
fn default_fps() -> u32 {
    30
}
fn default_one() -> f32 {
    1.0
}

impl Default for DisplayConfig {
    fn default() -> Self {
        Self {
            scale: 0.5,
            fps: 30,
            size_factor: 1.0,
            font_scale: 1.0,
            reduced_motion: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CharacterConfig {
    #[serde(default = "default_char_name")]
    pub name: String,
    #[serde(default = "default_outfit")]
    pub default_outfit: String,
    #[serde(default = "default_dir")]
    pub default_direction: String,
    #[serde(default = "default_sprite_dir")]
    pub sprite_dir: String,
}

fn default_char_name() -> String {
    "梅尔".to_string()
}
fn default_outfit() -> String {
    "01".to_string()
}
fn default_dir() -> String {
    "A".to_string()
}
fn default_sprite_dir() -> String {
    "./sprites".to_string()
}

impl Default for CharacterConfig {
    fn default() -> Self {
        Self {
            name: default_char_name(),
            default_outfit: default_outfit(),
            default_direction: default_dir(),
            sprite_dir: default_sprite_dir(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Live2dConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_live2d_dir")]
    pub model_dir: String,
    #[serde(default = "default_live2d_scale")]
    pub scale: f32,
    /// Horizontal viewport offset in normalized canvas coordinates (`-1.0..=1.0`).
    #[serde(default)]
    pub offset_x: f32,
    /// Vertical viewport offset in normalized canvas coordinates (`-1.0..=1.0`).
    #[serde(default)]
    pub offset_y: f32,
}

fn default_live2d_dir() -> String {
    "./live2d/model/mea_live2d".to_string()
}
fn default_live2d_scale() -> f32 {
    0.15
}

impl Default for Live2dConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            model_dir: default_live2d_dir(),
            scale: default_live2d_scale(),
            offset_x: 0.0,
            offset_y: 0.0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BubbleDurationConfig {
    #[serde(default = "default_bubble_default")]
    pub default: u64,
    #[serde(default = "default_bubble_reply")]
    pub reply: u64,
    #[serde(default = "default_bubble_watch")]
    pub watch: u64,
    #[serde(default = "default_bubble_interaction")]
    pub interaction: u64,
    #[serde(default)]
    pub thinking: u64,
}

fn default_bubble_default() -> u64 {
    5000
}
fn default_bubble_reply() -> u64 {
    8000
}
fn default_bubble_watch() -> u64 {
    7000
}
fn default_bubble_interaction() -> u64 {
    3000
}

impl Default for BubbleDurationConfig {
    fn default() -> Self {
        Self {
            default: 5000,
            reply: 8000,
            watch: 7000,
            interaction: 3000,
            thinking: 0,
        }
    }
}

impl ConfigV2 {
    /// Loads a config file from `path`.
    ///
    /// - If `path` does not exist, returns `ConfigV2::default()`.
    /// - If `path` is a v1 config, automatically backs up the original file to
    ///   `config.v1.bak.json` in the same directory, migrates losslessly to `ConfigV2`
    ///   (preserving `$ENV_VAR` placeholders), and persists the migrated v2 config.
    pub fn load_or_migrate(path: &Path) -> Result<(Self, Option<PathBuf>, Vec<String>), String> {
        if !path.exists() {
            return Ok((Self::default(), None, Vec::new()));
        }
        let raw_text = fs::read_to_string(path)
            .map_err(|e| format!("failed to read config '{}': {e}", path.display()))?;
        let raw_json: Value = serde_json::from_str(&raw_text)
            .map_err(|e| format!("invalid JSON in '{}': {e}", path.display()))?;

        let outcome = parse_or_migrate_value(raw_json)?;
        if !outcome.migrated_from_v1 {
            return Ok((outcome.config, None, outcome.notes));
        }

        let backup_path = backup_v1_config(path)?;
        outcome.config.save(path)?;
        Ok((outcome.config, Some(backup_path), outcome.notes))
    }

    /// Saves `ConfigV2` atomically (write temp file + rename) without expanding `$ENV_VAR` placeholders.
    pub fn save(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent).map_err(|e| {
                    format!("failed to create config dir '{}': {e}", parent.display())
                })?;
            }
        }
        let mut copy = self.clone();
        copy.schema_version = SCHEMA_VERSION_V2;
        let pretty = serde_json::to_string_pretty(&copy)
            .map_err(|e| format!("failed to serialize ConfigV2: {e}"))?;

        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("config.json");
        let tmp_path = path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join(format!(".{file_name}.{}.tmp", std::process::id()));

        #[cfg(unix)]
        {
            use std::io::Write;
            use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
            let mut f = fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .mode(0o600)
                .open(&tmp_path)
                .map_err(|e| format!("failed to open temp config '{}': {e}", tmp_path.display()))?;
            f.write_all(format!("{pretty}\n").as_bytes())
                .and_then(|_| f.sync_all())
                .map_err(|e| format!("failed to write temp config '{}': {e}", tmp_path.display()))?;
            let _ = fs::set_permissions(&tmp_path, fs::Permissions::from_mode(0o600));
            fs::rename(&tmp_path, path).map_err(|e| {
                let _ = fs::remove_file(&tmp_path);
                format!("failed to replace config '{}': {e}", path.display())
            })?;
        }
        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStrExt;
            const MOVEFILE_REPLACE_EXISTING: u32 = 0x1;
            const MOVEFILE_WRITE_THROUGH: u32 = 0x8;
            #[link(name = "kernel32")]
            extern "system" {
                fn MoveFileExW(
                    lp_existing_file_name: *const u16,
                    lp_new_file_name: *const u16,
                    dw_flags: u32,
                ) -> i32;
            }
            fs::write(&tmp_path, format!("{pretty}\n")).map_err(|e| {
                format!("failed to write temp config '{}': {e}", tmp_path.display())
            })?;
            let src_w: Vec<u16> = tmp_path
                .as_os_str()
                .encode_wide()
                .chain(Some(0))
                .collect();
            let dst_w: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
            let ok = unsafe {
                MoveFileExW(
                    src_w.as_ptr(),
                    dst_w.as_ptr(),
                    MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
                )
            };
            if ok == 0 {
                let err = std::io::Error::last_os_error();
                let _ = fs::remove_file(&tmp_path);
                return Err(format!("failed to atomically replace config '{}': {err}", path.display()));
            }
        }
        #[cfg(not(any(unix, windows)))]
        {
            fs::write(&tmp_path, format!("{pretty}\n")).map_err(|e| {
                format!("failed to write temp config '{}': {e}", tmp_path.display())
            })?;
            fs::rename(&tmp_path, path).map_err(|e| {
                let _ = fs::remove_file(&tmp_path);
                format!("failed to replace config '{}': {e}", path.display())
            })?;
        }
        Ok(())
    }

    /// Returns a copy with all plaintext secrets masked (`***`) while keeping `$ENV_VAR` placeholders intact.
    pub fn redacted(&self) -> Self {
        let mut copy = self.clone();
        copy.llm.direct.api_key = redact_secret_for_display(&copy.llm.direct.api_key);
        copy.llm.agent.auth_token = redact_secret_for_display(&copy.llm.agent.auth_token);
        copy.agent_control.auth_token = redact_secret_for_display(&copy.agent_control.auth_token);
        copy.tts.api_key = redact_secret_for_display(&copy.tts.api_key);
        copy.vision = copy.vision.redacted();
        copy.voice_input = copy.voice_input.redacted();
        copy.onebot = copy.onebot.redacted();
        copy.memory = copy.memory.redacted();
        copy
    }

    /// Restores every secret field that arrived masked as `"***"` back to its value in `existing`.
    /// Must stay 1:1 with [`ConfigV2::redacted`].
    pub fn restore_redacted_secrets(&mut self, existing: &Self) {
        fn restore_if_masked(field: &mut String, prev: &str) {
            if field.trim() == "***" {
                *field = prev.to_string();
            }
        }
        restore_if_masked(&mut self.llm.direct.api_key, &existing.llm.direct.api_key);
        restore_if_masked(&mut self.llm.agent.auth_token, &existing.llm.agent.auth_token);
        restore_if_masked(
            &mut self.agent_control.auth_token,
            &existing.agent_control.auth_token,
        );
        restore_if_masked(&mut self.tts.api_key, &existing.tts.api_key);
        restore_if_masked(&mut self.vision.api_key, &existing.vision.api_key);
        restore_if_masked(
            &mut self.voice_input.asr.api_key,
            &existing.voice_input.asr.api_key,
        );
        restore_if_masked(
            &mut self.onebot.forward_ws.access_token,
            &existing.onebot.forward_ws.access_token,
        );
        restore_if_masked(
            &mut self.onebot.reverse_ws.access_token,
            &existing.onebot.reverse_ws.access_token,
        );
        restore_if_masked(
            &mut self.onebot.http_api.access_token,
            &existing.onebot.http_api.access_token,
        );
        restore_if_masked(
            &mut self.onebot.http_post.access_token,
            &existing.onebot.http_post.access_token,
        );
        restore_if_masked(
            &mut self.onebot.hub.access_token,
            &existing.onebot.hub.access_token,
        );
        restore_if_masked(
            &mut self.onebot.hub.push_token,
            &existing.onebot.hub.push_token,
        );
        restore_if_masked(
            &mut self.memory.sleep_consolidation.model_override.api_key,
            &existing.memory.sleep_consolidation.model_override.api_key,
        );
        restore_if_masked(
            &mut self.memory.embedding.api_key,
            &existing.memory.embedding.api_key,
        );
    }

    /// Generates installation-local IDs when `device_id`, `session_id`, or OpenClaw `session_key` is empty.
    pub fn ensure_runtime_ids(&mut self) -> bool {
        let mut changed = false;
        if self.llm.agent.device_id.trim().is_empty() {
            self.llm.agent.device_id = format!("meapet-dev-{}", generate_hex_id(12));
            changed = true;
        }
        if self.llm.agent.session_id.trim().is_empty() {
            self.llm.agent.session_id = format!("meapet-sess-{}", generate_hex_id(12));
            changed = true;
        }
        if self.llm.agent.kind.eq_ignore_ascii_case("openclaw")
            && self.llm.agent.session_key.trim().is_empty()
        {
            self.llm.agent.session_key = format!("meapet-oc-{}", generate_hex_id(12));
            changed = true;
        }
        changed
    }
}

/// Generates a cryptographically strong URL-safe hex token of `num_bytes * 2` characters
/// using the operating system's CSPRNG (minimum 32 chars for Companion MCP).
pub fn generate_hex_id(num_bytes: usize) -> String {
    let mut bytes = vec![0u8; num_bytes];
    getrandom::getrandom(&mut bytes)
        .expect("OS CSPRNG (getrandom) unavailable while generating token");
    let mut out = String::with_capacity(num_bytes * 2);
    for byte in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

fn backup_v1_config(config_path: &Path) -> Result<PathBuf, String> {
    let parent = config_path.parent().unwrap_or_else(|| Path::new("."));
    let primary = parent.join("config.v1.bak.json");
    let backup = if !primary.exists() {
        primary
    } else {
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        parent.join(format!("config.v1.bak.{ts}.json"))
    };
    fs::copy(config_path, &backup)
        .map_err(|e| format!("failed to back up v1 config to '{}': {e}", backup.display()))?;
    Ok(backup)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("meapet_cfg_test_{name}_{ts}"));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn direct_model_limits_survive_a_settings_reload_without_seeding_provider_models() {
        let dir = temp_dir("model_limits");
        let path = dir.join("config.json");
        let (mut cfg, _, _) = ConfigV2::load_or_migrate(&path).unwrap();
        let direct = &mut cfg.llm.direct;
        assert!(direct.model.is_empty() && direct.model_limits.is_empty());
        direct.model = "chosen".into();
        direct.model_limits.push(DirectModelLimits {
            protocol: direct.protocol.clone(),
            api_base: direct.api_base.clone(),
            model: direct.model.clone(),
            manual_context: Some(1_000_000),
            reported_context: Some(32_768),
            max_output_tokens: Some(384),
        });
        cfg.save(&path).unwrap();
        let (saved, _, _) = ConfigV2::load_or_migrate(&path).unwrap();
        assert_eq!(saved.llm.direct, cfg.llm.direct);
        fs::remove_file(path).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn v1_migration_creates_backup_and_preserves_env_placeholders_without_expanding() {
        let dir = temp_dir("v1_mig");
        let cfg_path = dir.join("config.json");

        let v1_json = serde_json::json!({
            "llm": {
                "mode": "agent",
                "backend": "hermes",
                "direct": {
                    "provider": "custom",
                    "protocol": "openai_chat",
                    "api_base": "https://api.openai.com/v1",
                    "model": "gpt-4o-mini",
                    "api_key": "$MEAPET_SECRET_KEY",
                    "temperature": 0.65,
                    "max_tokens": 1024
                },
                "agent": {
                    "kind": "agent_link",
                    "base_url": "wss://192.0.2.10:8766/agent-link",
                    "auth_token": "${AGENT_LINK_TOKEN}",
                    "history_turns": 8
                }
            },
            "audio": {
                "sfx_volume_percent": 55,
                "tts_volume_percent": 72
            },
            "tts": {
                "engine": "onnx",
                "enabled": true,
                "api_key": "$MIMO_KEY"
            },
            "onebot": {
                "enabled": false
            }
        });
        fs::write(&cfg_path, serde_json::to_string_pretty(&v1_json).unwrap()).unwrap();

        let (cfg, backup, notes) = ConfigV2::load_or_migrate(&cfg_path).expect("migrate ok");
        assert_eq!(cfg.schema_version, SCHEMA_VERSION_V2);
        assert!(backup.is_some());
        assert_eq!(backup.as_ref().unwrap().file_name().unwrap(), "config.v1.bak.json");
        assert!(backup.unwrap().exists());
        assert!(!notes.is_empty());

        assert_eq!(cfg.llm.direct.api_key, "$MEAPET_SECRET_KEY");
        assert_eq!(cfg.llm.agent.auth_token, "${AGENT_LINK_TOKEN}");
        assert_eq!(cfg.tts.engine, "sherpa_onnx");
        assert_eq!(cfg.tts.api_key, "$MIMO_KEY");
        assert_eq!(cfg.audio.tts_volume_percent, 72);
        assert!(!cfg.onebot.enabled);
        assert_eq!(cfg.onebot.reply_mode, "pet");

        // Verify disk file preserves placeholders verbatim and does not contain resolved secrets
        let saved_text = fs::read_to_string(&cfg_path).unwrap();
        assert!(saved_text.contains("\"$MEAPET_SECRET_KEY\""));
        assert!(saved_text.contains("\"${AGENT_LINK_TOKEN}\""));
        assert!(saved_text.contains("\"schema_version\": 2"));

        // Re-loading v2 does NOT migrate again
        let (cfg2, backup2, notes2) = ConfigV2::load_or_migrate(&cfg_path).expect("reload v2");
        assert_eq!(cfg2, cfg);
        assert!(backup2.is_none());
        assert!(notes2.is_empty());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn migrates_legacy_http_agent_to_direct_and_hermes_8642_to_ws() {
        let http_agent = serde_json::json!({
            "llm": {
                "mode": "agent",
                "agent": {
                    "kind": "custom",
                    "base_url": "http://127.0.0.1:11434",
                    "model": "qwen2.5:7b"
                }
            }
        });
        let out = parse_or_migrate_value(http_agent).unwrap();
        assert_eq!(out.config.llm.mode, "direct");
        assert_eq!(out.config.llm.direct.protocol, "ollama_chat");
        assert_eq!(out.config.llm.direct.api_base, "http://127.0.0.1:11434");
        assert_eq!(out.config.llm.direct.model, "qwen2.5:7b");

        let hermes_old = serde_json::json!({
            "llm": {
                "mode": "agent",
                "agent": {
                    "kind": "hermes",
                    "base_url": "http://127.0.0.1:8642"
                }
            }
        });
        let out2 = parse_or_migrate_value(hermes_old).unwrap();
        assert_eq!(out2.config.llm.mode, "agent");
        assert_eq!(out2.config.llm.agent.base_url, "ws://127.0.0.1:9119/api/ws");
    }

    #[test]
    fn migrates_real_legacy_config_example_fixture() {
        let Ok(raw_path) = std::env::var("MEAPET_LEGACY_CONFIG_PATH") else {
            return;
        };
        let legacy_path = Path::new(&raw_path);
        if !legacy_path.exists() {
            return;
        }
        let text = fs::read_to_string(legacy_path).unwrap();
        let val: Value = serde_json::from_str(&text).unwrap();
        let out = parse_or_migrate_value(val).unwrap();
        assert!(out.migrated_from_v1);
        assert_eq!(out.config.schema_version, 2);
        assert_eq!(
            out.config.llm.agent.auth_token,
            "$MEA_PET_HERMES_DASHBOARD_SESSION_TOKEN"
        );
        assert_eq!(out.config.character.name, "梅尔");
        assert!(!out.config.onebot.enabled);
        assert_eq!(out.config.onebot.reverse_ws.port, 14321);
        assert_eq!(out.config.vision.mode, "disabled");
        assert!(!out.config.vision.allow_cloud);
        assert!(!out.config.voice_input.enabled);
        assert!(!out.config.voice_input.wake_word.enabled);
        assert_eq!(out.config.voice_input.echo_gate_tail_ms, 300);
    }

    #[test]
    fn phase2_redaction_masks_vision_and_all_onebot_tokens_preserving_env() {
        let mut cfg = ConfigV2::default();
        cfg.vision.api_key = "sk-plaintext-vision".to_string();
        cfg.onebot.forward_ws.access_token = "fwd-secret".to_string();
        cfg.onebot.reverse_ws.access_token = "rev-secret".to_string();
        cfg.onebot.http_api.access_token = "api-secret".to_string();
        cfg.onebot.http_post.access_token = "post-secret".to_string();
        cfg.onebot.hub.access_token = "hub-secret".to_string();
        cfg.onebot.hub.push_token = "push-secret".to_string();
        let red = cfg.redacted();
        assert_eq!(red.vision.api_key, "***");
        assert_eq!(red.onebot.forward_ws.access_token, "***");
        assert_eq!(red.onebot.reverse_ws.access_token, "***");
        assert_eq!(red.onebot.http_api.access_token, "***");
        assert_eq!(red.onebot.http_post.access_token, "***");
        assert_eq!(red.onebot.hub.access_token, "***");
        assert_eq!(red.onebot.hub.push_token, "***");

        cfg.vision.api_key = "$VISION_API_KEY".to_string();
        assert_eq!(cfg.redacted().vision.api_key, "$VISION_API_KEY");
    }

    #[test]
    fn v1_migration_does_not_duplicate_phase3_sections_into_extra() {
        let legacy = serde_json::json!({
            "click_feedback": {
                "enabled": true,
                "cooldown_ms": 2000,
                "weights": { "preset": 100, "crawler": 50, "poetry": 25 },
                "crawler_api_key": "legacy-ignored"
            },
            "watcher": {
                "enabled": false,
                "interval": { "min_ms": 90000, "max_ms": 180000 }
            },
            "update": {
                "include_prerelease": true,
                "release_api_url": "https://example.invalid/releases/latest"
            },
            "custom_future_section": { "flag": true }
        });
        let out = parse_or_migrate_value(legacy).unwrap();
        assert!(out.migrated_from_v1);
        assert_eq!(out.config.click_feedback.cooldown_ms, 2000);
        assert_eq!(out.config.watcher.min_interval_ms, 90000);
        assert!(out.config.update.include_prerelease);
        assert_eq!(
            out.config.update.release_api_url,
            "https://example.invalid/releases/latest"
        );
        assert!(!out.config.extra.contains_key("click_feedback"));
        assert!(!out.config.extra.contains_key("watcher"));
        assert!(!out.config.extra.contains_key("update"));
        assert!(out.config.extra.contains_key("custom_future_section"));

        // Serializing must not emit duplicate top-level keys.
        let serialized = serde_json::to_string(&out.config).unwrap();
        assert_eq!(serialized.matches("\"click_feedback\":").count(), 1);
        assert_eq!(serialized.matches("\"watcher\":").count(), 1);
        assert_eq!(serialized.matches("\"update\":").count(), 1);
    }

    #[test]
    fn redacted_and_restore_redacted_secrets_covers_all_14_secret_fields() {
        let mut original = ConfigV2::default();
        original.llm.direct.api_key = "secret-sentinel-01".into();
        original.llm.agent.auth_token = "secret-sentinel-02".into();
        original.agent_control.auth_token = "secret-sentinel-03".into();
        original.tts.api_key = "secret-sentinel-04".into();
        original.vision.api_key = "secret-sentinel-05".into();
        original.voice_input.asr.api_key = "secret-sentinel-06".into();
        original.onebot.forward_ws.access_token = "secret-sentinel-07".into();
        original.onebot.reverse_ws.access_token = "secret-sentinel-08".into();
        original.onebot.http_api.access_token = "secret-sentinel-09".into();
        original.onebot.http_post.access_token = "secret-sentinel-10".into();
        original.onebot.hub.access_token = "secret-sentinel-11".into();
        original.onebot.hub.push_token = "secret-sentinel-12".into();
        original.memory.sleep_consolidation.model_override.api_key = "secret-sentinel-13".into();
        original.memory.embedding.api_key = "secret-sentinel-14".into();

        let redacted = original.redacted();
        let red_json = serde_json::to_string(&redacted).unwrap();
        assert!(
            !red_json.contains("secret-sentinel-"),
            "redacted JSON leaked a plaintext secret: {red_json}"
        );
        assert_eq!(redacted.memory.sleep_consolidation.model_override.api_key, "***");
        assert_eq!(redacted.memory.embedding.api_key, "***");

        let mut roundtrip: ConfigV2 = serde_json::from_str(&red_json).unwrap();
        roundtrip.restore_redacted_secrets(&original);
        assert_eq!(roundtrip, original);
    }

    #[test]
    fn generate_hex_id_uses_csprng_and_formats_exact_length() {
        let a = generate_hex_id(24);
        let b = generate_hex_id(24);
        assert_eq!(a.len(), 48);
        assert_eq!(b.len(), 48);
        assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(a, b);
    }

    #[test]
    fn portable_data_dir_avoids_cargo_target_output_dirs() {
        let base = temp_dir("portable_target_guard");
        let target_release = base.join("target").join("release");
        let target_triple_debug = base
            .join("target")
            .join("x86_64-pc-windows-msvc")
            .join("debug");
        let portable_install = base.join("MeaPet-Portable");
        let fallback = base.join("appdata_fallback");
        fs::create_dir_all(&target_release).unwrap();
        fs::create_dir_all(&target_triple_debug).unwrap();
        fs::create_dir_all(&portable_install).unwrap();

        assert!(is_cargo_target_output_dir(&target_release));
        assert!(is_cargo_target_output_dir(&target_triple_debug));
        assert!(!is_cargo_target_output_dir(&portable_install));

        assert_eq!(
            resolve_portable_data_dir_with(Some(&target_release), fallback.clone()),
            fallback
        );
        assert_eq!(
            resolve_portable_data_dir_with(Some(&target_triple_debug), fallback.clone()),
            fallback
        );
        assert_eq!(
            resolve_portable_data_dir_with(Some(&portable_install), fallback.clone()),
            portable_install
        );

        let _ = fs::remove_dir_all(&base);
    }
}
