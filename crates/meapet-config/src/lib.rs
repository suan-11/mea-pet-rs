//! Clean `ConfigV2` schema, `$ENV_VAR` placeholder resolver, and lossless v1→v2 migrator.
//!
//! Strictly UI-free: zero window, graphics, or WebView dependencies.

pub mod boot;
pub mod env;
pub mod memory;
pub mod migrate;
pub mod phase2;
pub mod phase3;
mod provider_key;
pub mod providers;
pub mod router;
pub mod viewport;
pub use viewport::Live2dViewport;

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub use env::{
    is_env_placeholder, parse_env_var_name, redact_secret_for_display, resolve_env,
    resolve_env_with,
};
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
    detect_preset_by_url, fit_resized_window, is_cargo_target_output_dir, is_protected_relpath,
    load_pet_window_state, load_wizard_window_state, platform_user_data_dir, preset_by_id,
    resolve_default_data_dir, resolve_portable_data_dir_with, save_pet_window_state,
    save_wizard_window_state, state_path_for_config, ClickFeedbackConfig, PetWindowState,
    ProviderPreset, ScreenRect, TtsTranslationConfig, UpdateConfig, UpdateProtectedError,
    VoiceAsrConfig, WatcherConfig, WizardWindowState, ACQUISITION_CHANNELS, PAID_CHANNEL_NOTICE,
    PET_WINDOW_STATE_FILENAME, UPDATE_PROTECTED, WIZARD_WINDOW_STATE_FILENAME,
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
    pub model_router: router::RouterConfig,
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
            model_router: router::RouterConfig::default(),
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
    /// Context capacity used to estimate whether text attachments will fit.
    /// Does not change the backend's response length setting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u32>,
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
            context_window: None,
            direct: DirectLlmConfig::default(),
            agent: AgentConfig::default(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DirectLlmConfig {
    /// `openai_chat` | `openai_responses` | `anthropic_messages` | `ollama_chat`
    #[serde(default = "default_direct_protocol")]
    pub protocol: String,
    #[serde(default = "default_direct_api_base")]
    pub api_base: String,
    #[serde(default = "default_direct_model")]
    pub model: String,
    /// May hold `$ENV_VAR` or `${ENV_VAR}` placeholder (never expanded when saved).
    #[serde(default)]
    pub api_key: String,
    #[serde(default = "default_temperature")]
    pub temperature: f64,
    #[serde(default = "default_max_tokens")]
    pub max_tokens: u32,
    /// Distinguish a deliberately saved 2048 from the old, unmarked default.
    #[serde(default)]
    pub reply_limit_v2: bool,
    #[serde(default = "model_reply_default_seconds")]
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
fn default_direct_model() -> String {
    "gpt-4o-mini".to_string()
}
fn default_temperature() -> f64 {
    0.7
}
/// Same decimal 1M ceiling as the original desktop wizard.
pub const MODEL_REPLY_MAX_TOKENS: u32 = 1_000_000;
fn default_max_tokens() -> u32 {
    MODEL_REPLY_MAX_TOKENS
}
/// Direct model reply deadline. The Agent Link and OneBot transports
/// have independent clocks.
pub const MODEL_REPLY_MAX_SECONDS: u64 = 86_400;
pub const fn model_reply_default_seconds() -> u64 {
    60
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
            model: default_direct_model(),
            api_key: "$MEAPET_API_KEY".to_string(),
            temperature: default_temperature(),
            max_tokens: default_max_tokens(),
            reply_limit_v2: true,
            timeout_seconds: model_reply_default_seconds(),
            verify_tls: true,
            ca_file: String::new(),
            extra_headers: BTreeMap::new(),
        }
    }
}

impl DirectLlmConfig {
    /// Reserve room for a response before the model has reported its real
    /// limits. A maximum is not a minimum context requirement.
    pub fn reply_reserve(&self) -> u32 {
        self.max_tokens.clamp(1, 512)
    }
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
    fn credential_with(&self, lookup: impl Fn(&str) -> Option<String>) -> (String, bool) {
        if is_env_placeholder(&self.auth_token) {
            // An explicitly named secret must never be silently replaced.
            return (resolve_env_with(&self.auth_token, lookup), true);
        }
        for name in ["MEA_PET_CONTROL_TOKEN", "MEAPET_CONTROL_TOKEN"] {
            if let Some(value) = lookup(name).filter(|s| !s.trim().is_empty()) {
                return (value.trim().to_owned(), true);
            }
        }
        (self.auth_token.trim().to_owned(), false)
    }

    pub fn resolved_auth_token(&self) -> String {
        self.credential_with(|name| std::env::var(name).ok()).0
    }

    pub fn token_from_environment(&self) -> bool {
        self.credential_with(|name| std::env::var(name).ok()).1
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

fn read_reference_audios<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<BTreeMap<String, ReferenceAudioConfig>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Clip {
        Path(String),
        Settings(ReferenceAudioConfig),
    }
    let clips = BTreeMap::<String, Clip>::deserialize(deserializer)?;
    Ok(clips
        .into_iter()
        .map(|(lang, clip)| {
            let audio = match clip {
                Clip::Path(path) => ReferenceAudioConfig {
                    path,
                    text: String::new(),
                },
                Clip::Settings(value) => value,
            };
            (lang, audio)
        })
        .collect())
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TtsConfig {
    /// `"disabled"` | `"sherpa_onnx"` | `"vits_onnx"` | `"gpt_sovits"` | `"mimo"`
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
    #[serde(default, deserialize_with = "read_reference_audios")]
    pub reference_audios: BTreeMap<String, ReferenceAudioConfig>,
    // sherpa-onnx offline config
    #[serde(default)]
    pub sherpa_library_path: String,
    #[serde(default)]
    pub onnx_model_dir: String,
    #[serde(default, deserialize_with = "read_onnx_speaker")]
    pub onnx_speaker: i32,
    #[serde(default = "default_speed", deserialize_with = "read_onnx_speed")]
    pub onnx_speed: f32,
    #[serde(default = "default_threads", deserialize_with = "read_onnx_threads")]
    pub onnx_num_threads: i32,
    // Converted VITS bundle. Legacy checkpoint paths are retained only as migration metadata.
    #[serde(default)]
    pub vits_model_dir: String,
    #[serde(default)]
    pub vits_model: String,
    #[serde(default)]
    pub vits_config: String,
    #[serde(default = "default_vits_speaker")]
    pub vits_speaker: String,
    // Native GPT-SoVITS ONNX model directory
    #[serde(default)]
    pub gsv_root: String,
    // These old GPT-SoVITS sources are never shared with cloud TTS.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub gsv_ref_wav: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub gsv_ref_lang: String,
    #[serde(default, alias = "ref_dir", skip_serializing_if = "String::is_empty")]
    pub gsv_ref_dir: String,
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

// The upstream config accepts numeric strings and clamps these settings.
// Apply the same bounds before handing them to the native ONNX C API.
fn onnx_integer(value: &Value, default: i32, min: i32, max: i32) -> i32 {
    value
        .as_f64()
        .map(|n| n as i64)
        .or_else(|| value.as_str()?.trim().parse::<i64>().ok())
        .map_or(default, |n| n.clamp(i64::from(min), i64::from(max)) as i32)
}

fn read_onnx_speaker<'de, D: serde::Deserializer<'de>>(d: D) -> Result<i32, D::Error> {
    Ok(onnx_integer(&Value::deserialize(d)?, 0, 0, 1000))
}

fn read_onnx_threads<'de, D: serde::Deserializer<'de>>(d: D) -> Result<i32, D::Error> {
    Ok(onnx_integer(
        &Value::deserialize(d)?,
        default_threads(),
        1,
        16,
    ))
}

fn read_onnx_speed<'de, D: serde::Deserializer<'de>>(d: D) -> Result<f32, D::Error> {
    let v = Value::deserialize(d)?;
    let speed = v
        .as_f64()
        .or_else(|| v.as_str()?.trim().parse::<f64>().ok());
    Ok(speed
        .filter(|n| n.is_finite())
        .map_or_else(default_speed, |n| n.clamp(0.3, 3.0) as f32))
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
            vits_model_dir: String::new(),
            vits_model: String::new(),
            vits_config: String::new(),
            vits_speaker: default_vits_speaker(),
            gsv_root: String::new(),
            gsv_ref_wav: String::new(),
            gsv_ref_lang: String::new(),
            gsv_ref_dir: String::new(),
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
    #[serde(flatten)]
    pub viewport: Live2dViewport,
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
    1.0
}

impl Default for Live2dConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            model_dir: default_live2d_dir(),
            viewport: Live2dViewport::default(),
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
            // A new profile has no installed services. Keep the historical
            // deserialization defaults for older, partially specified files.
            let mut fresh = Self::default();
            fresh.model_router.models.clear();
            // Empty first-run profiles can only use endpoints added by the
            // owner. Existing files keep both their cost and privacy rules.
            fresh.model_router.free_mode = false;
            fresh.llm.direct.api_key.clear();
            fresh.llm.direct.api_base.clear();
            fresh.llm.direct.model.clear();
            return Ok((fresh, None, Vec::new()));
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
                .map_err(|e| {
                    format!("failed to write temp config '{}': {e}", tmp_path.display())
                })?;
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
            let src_w: Vec<u16> = tmp_path.as_os_str().encode_wide().chain(Some(0)).collect();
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
                return Err(format!(
                    "failed to atomically replace config '{}': {err}",
                    path.display()
                ));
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
        for provider in &mut copy.model_router.providers {
            provider.mask_key();
        }
        copy.llm.direct.api_key = redact_secret_for_display(&copy.llm.direct.api_key);
        for value in copy.llm.direct.extra_headers.values_mut() {
            *value = redact_secret_for_display(value);
        }
        copy.llm.agent.auth_token = redact_secret_for_display(&copy.llm.agent.auth_token);
        copy.llm.agent.session_key = redact_secret_for_display(&copy.llm.agent.session_key);
        copy.agent_control.auth_token = redact_secret_for_display(&copy.agent_control.auth_token);
        copy.tts.api_key = redact_secret_for_display(&copy.tts.api_key);
        if let Some(Value::String(key)) = copy
            .click_feedback
            .extra
            .get_mut("crawler")
            .and_then(|v| v.get_mut("api_key"))
        {
            *key = redact_secret_for_display(key);
        }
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
        self.restore_provider_secrets(existing);
        restore_if_masked(
            &mut self.llm.agent.auth_token,
            &existing.llm.agent.auth_token,
        );
        restore_if_masked(
            &mut self.llm.agent.session_key,
            &existing.llm.agent.session_key,
        );
        restore_if_masked(
            &mut self.agent_control.auth_token,
            &existing.agent_control.auth_token,
        );
        restore_if_masked(&mut self.tts.api_key, &existing.tts.api_key);
        if let Some(Value::String(key)) = self
            .click_feedback
            .extra
            .get_mut("crawler")
            .and_then(|v| v.get_mut("api_key"))
        {
            let prev = existing
                .click_feedback
                .extra
                .get("crawler")
                .and_then(|v| v.get("api_key"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            restore_if_masked(key, prev);
        }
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
            &mut self.memory.embedding.api_key,
            &existing.memory.embedding.api_key,
        );
    }

    /// Agent Link already carries the control tools over its chat connection.
    pub fn control_listener_enabled(&self) -> bool {
        self.agent_control.enabled
            && !(self.llm.mode == "agent" && self.llm.agent.kind.eq_ignore_ascii_case("agent_link"))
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
    fn old_reply_ceiling_only_changes_for_unmarked_default() {
        for (limit, marked, expected) in [
            (2048, false, 1_000_000),
            (4096, false, 4096),
            (2048, true, 2048),
        ] {
            let mut raw = serde_json::to_value(ConfigV2::default()).unwrap();
            let direct = raw["llm"]["direct"].as_object_mut().unwrap();
            direct.insert("max_tokens".into(), limit.into());
            if !marked {
                direct.remove("reply_limit_v2");
            }
            let cfg = parse_or_migrate_value(raw).unwrap().config;
            assert_eq!(cfg.llm.direct.max_tokens, expected);
            assert!(cfg.llm.direct.reply_limit_v2);
            assert!(cfg.llm.direct.reply_reserve() <= 512);
        }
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
        assert_eq!(
            backup.as_ref().unwrap().file_name().unwrap(),
            "config.v1.bak.json"
        );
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
    fn onnx_parameters_match_legacy_limits_on_import_and_panel_save() {
        for version in [1, 2] {
            for (values, expected) in [
                (serde_json::json!([1500, 99.0, 999]), (1000, 3.0, 16)),
                (serde_json::json!([-1, -0.5, -9]), (0, 0.3, 1)),
                (serde_json::json!(["5", "2.5", "3"]), (5, 2.5, 3)),
                (serde_json::json!([null, "NaN", "bad"]), (0, 1.0, 2)),
            ] {
                let data = serde_json::json!({
                    "schema_version": version,
                    "tts": {
                        "onnx_speaker": values[0],
                        "onnx_speed": values[1],
                        "onnx_num_threads": values[2]
                    }
                });
                let t = parse_or_migrate_value(data).unwrap().config.tts;
                assert_eq!((t.onnx_speaker, t.onnx_speed, t.onnx_num_threads), expected);
            }
        }
    }

    #[test]
    fn speech_chunking_preserves_explicit_choices_and_upstream_defaults() {
        for version in [1, 2] {
            for flag in [None, Some(true), Some(false)] {
                let mut data = serde_json::json!({"schema_version":version,"tts":{}});
                if let Some(value) = flag {
                    data["tts"]["sentence_streaming"] = value.into();
                }
                let cfg = parse_or_migrate_value(data).unwrap().config;
                assert_eq!(cfg.tts.sentence_streaming, flag.unwrap_or(version == 1));
                let saved = serde_json::to_value(&cfg).unwrap();
                assert_eq!(parse_or_migrate_value(saved).unwrap().config.tts, cfg.tts);
            }
        }
    }

    #[test]
    fn gsv_legacy_reference_settings_round_trip_separately_from_cloud_voices() {
        for version in [1, 2] {
            let data = serde_json::json!({
                "schema_version": version,
                "llm": {"context_window": 16384},
                "tts": {
                    "gsv_ref_wav": "old.wav", "gsv_ref_lang": "zh",
                    "ref_dir": "recordings", "reference_audios": {
                        "jp": "one.wav", "en": {"path":"two.wav","text":"Hello"}
                    }
                }
            });
            let cfg = parse_or_migrate_value(data).unwrap().config;
            assert_eq!(cfg.llm.context_window, Some(16384));
            assert_eq!(cfg.tts.gsv_ref_wav, "old.wav");
            assert_eq!(cfg.tts.gsv_ref_lang, "zh");
            assert_eq!(cfg.tts.gsv_ref_dir, "recordings");
            assert_eq!(cfg.tts.reference_audios["jp"].path, "one.wav");
            assert_eq!(cfg.tts.reference_audios["en"].text, "Hello");
            assert!(!cfg.tts.reference_audios.contains_key("zh"));
            let saved = serde_json::to_value(&cfg).unwrap();
            assert_eq!(parse_or_migrate_value(saved).unwrap().config.tts, cfg.tts);
        }
    }

    #[test]
    fn legacy_sync_switch_cannot_mute_voice_and_font_scale_matches_the_desktop() {
        for (scale, expected) in [(0.1, 0.8), (1.25, 1.25), (3.0, 1.5)] {
            let legacy = serde_json::json!({
                "tts": {"enabled": true, "engine": "gpt_sovits", "sync_with_audio": false},
                "display": {"font_scale": scale},
                "ui": {"theme": "light", "text_color": "#304050"}
            });
            let cfg = parse_or_migrate_value(legacy).unwrap().config;
            assert!(cfg.tts.enabled && cfg.tts.sync_with_audio);
            assert_eq!(cfg.display.font_scale, expected);
            assert_eq!(cfg.ui.theme, "light");
            assert_eq!(cfg.ui.text_color, "#304050");
        }
        let native = serde_json::json!({"schema_version": 2, "tts":{"sync_with_audio":false}});
        assert!(
            !parse_or_migrate_value(native)
                .unwrap()
                .config
                .tts
                .sync_with_audio
        );
    }

    #[test]
    fn onebot_preserves_legacy_limits_and_bounds_outliers() {
        let cfg = parse_or_migrate_value(serde_json::json!({
            "onebot": {
                "forward_ws": { "reconnect_initial_ms": 105, "reconnect_max_ms": 100 },
                "queue": { "turn_timeout_s": 3599.5, "max_pending": 257 },
                "http_api": { "timeout_s": 0.5 },
                "hub": { "push_timeout_s": 0.75 }
            }
        }))
        .unwrap()
        .config;
        let mut ob = cfg.onebot;
        assert_eq!(ob.forward_ws.reconnect_initial_ms, 105);
        assert_eq!(ob.forward_ws.reconnect_max_ms, 105);
        assert_eq!(ob.queue.turn_timeout_s, 3599.5);
        assert_eq!(ob.queue.max_pending, 256);
        assert_eq!(ob.http_api.timeout_s, 0.5);
        assert_eq!(ob.hub.push_timeout_s, 0.75);
        ob.forward_ws.reconnect_initial_ms = u64::MAX;
        ob.forward_ws.reconnect_max_ms = u64::MAX;
        ob.hub.push_timeout_s = f64::NAN;
        ob.queue.max_pending = 0;
        ob.normalize_limits();
        assert_eq!(ob.forward_ws.reconnect_initial_ms, 600_000);
        assert_eq!(ob.forward_ws.reconnect_max_ms, 3_600_000);
        assert_eq!(ob.hub.push_timeout_s, 5.0);
        assert_eq!(ob.queue.max_pending, 1);
    }

    #[test]
    fn legacy_asr_precision_and_explicit_device_survive_until_native_selection() {
        for (old, expected) in [
            (serde_json::json!(0), Some(0)),
            (serde_json::json!(" 7 "), Some(7)),
            (serde_json::json!(null), None),
            (serde_json::json!(-1), None),
        ] {
            let legacy = serde_json::json!({
                "voice_input": { "language": "ja", "precision": "FP32", "input_device_index": old }
            });
            let cfg = parse_or_migrate_value(legacy).unwrap().config;
            assert_eq!(cfg.voice_input.asr.precision, "fp32");
            assert_eq!(cfg.voice_input.language, "ja");
            assert_eq!(cfg.voice_input.input_device_index, expected);
            assert!(!cfg.voice_input.enabled);
            let saved = serde_json::to_value(&cfg).unwrap();
            assert_eq!(
                parse_or_migrate_value(saved).unwrap().config.voice_input,
                cfg.voice_input
            );
        }
        let legacy = serde_json::json!({
            "voice_input": { "precision": "bogus", "input_device_index": 3, "input_device_name": "USB" }
        });
        let voice = parse_or_migrate_value(legacy).unwrap().config.voice_input;
        assert_eq!(voice.asr.precision, "int8");
        assert_eq!(voice.input_device_name, "USB");
        assert_eq!(voice.input_device_index, None);
    }

    #[test]
    fn gsv_speed_and_timeout_survive_migration_and_native_config_round_trips() {
        for (tts, expected, seconds) in [
            (serde_json::json!({}), 1.0, 120),
            (serde_json::json!({"speed": 1.25, "timeout": 90}), 1.25, 90),
            (serde_json::json!({"speed": 2.5, "timeout": 800}), 2.0, 600),
            (
                serde_json::json!({"speed": 1.2, "gsv_speed": 0.75, "timeout": 60, "gsv_timeout_seconds": 75}),
                0.75,
                75,
            ),
        ] {
            let legacy = serde_json::json!({"schema_version": 1, "tts": tts});
            let cfg = parse_or_migrate_value(legacy).unwrap().config;
            assert_eq!(cfg.tts.gsv_speed, expected);
            assert_eq!(cfg.tts.gsv_timeout_seconds, seconds);
            let native = parse_or_migrate_value(serde_json::to_value(cfg).unwrap()).unwrap();
            assert_eq!(native.config.tts.gsv_speed, expected);
            assert_eq!(native.config.tts.gsv_timeout_seconds, seconds);
        }
    }

    #[test]
    fn local_speech_migration_keeps_models_and_discards_interpreter_paths() {
        for version in [1, 2] {
            let migrated = parse_or_migrate_value(serde_json::json!({
                "schema_version":version, "tts":{"engine":"vits_subprocess","vits_python":"obsolete.exe",
                    "gsv_python":"obsolete.exe","gpt_model":"mea.ckpt","sovits_model":"mea.pth",
                    "gsv_top_k":12,"vits_model_dir":"voice"}
            })).unwrap().config;
            assert_eq!(migrated.tts.engine, "vits_onnx");
            assert_eq!(migrated.tts.vits_model_dir, "voice");
            assert_eq!(migrated.tts.gsv_top_k, 12);
            if version == 1 {
                assert_eq!(migrated.tts.gsv_gpt_path, "mea.ckpt");
                assert_eq!(migrated.tts.gsv_sovits_path, "mea.pth");
            }
            assert!(!serde_json::to_string(&migrated)
                .unwrap()
                .contains("obsolete.exe"));
        }
    }

    #[test]
    fn migration_keeps_legacy_click_settings_and_switches_only_the_python_feed() {
        let legacy = serde_json::json!({
            "click_feedback": {"crawler":{"api_key":"secret"}, "weights":{"preset":100}},
            "update": {"release_api_url":"https://api.github.com/repos/NekoHome-Studio/mea-pet-public/releases/latest"}
        });
        let original = parse_or_migrate_value(legacy).unwrap().config;
        assert!(original
            .update
            .release_api_url
            .contains("/suan-11/mea-pet-rs/"));
        let mut panel = original.redacted();
        assert_eq!(panel.click_feedback.extra["crawler"]["api_key"], "***");
        panel.restore_redacted_secrets(&original);
        let mut val = serde_json::to_value(panel).unwrap();
        assert_eq!(val["click_feedback"]["crawler"]["api_key"], "secret");
        assert_eq!(val["click_feedback"]["weights"]["preset"], 100);
        val["update"]["release_api_url"] = "https://example.org/releases".into();
        let reloaded = parse_or_migrate_value(val).unwrap().config;
        assert_eq!(
            reloaded.update.release_api_url,
            "https://example.org/releases"
        );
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
        assert!(out.config.tts.sentence_streaming);
        assert_eq!(out.config.tts.gsv_top_k, 15);
        assert_eq!(out.config.tts.gsv_top_p, 0.8);
        assert_eq!(out.config.tts.gsv_temperature, 0.6);
        assert_eq!(out.config.tts.gsv_ref_dir, "./GPT-Sovits");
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
    fn mcp_resolves_upstream_environment_names_without_saving_them() {
        let mut control = AgentControlConfig {
            auth_token: "local-token".into(),
            ..Default::default()
        };
        for alias in ["MEA_PET_CONTROL_TOKEN", "MEAPET_CONTROL_TOKEN"] {
            let resolved =
                control.credential_with(|name| (name == alias).then(|| " example ".into()));
            assert_eq!(resolved, ("example".into(), true));
        }
        assert_eq!(control.auth_token, "local-token");
        assert_eq!(
            control.credential_with(|_| None),
            ("local-token".into(), false)
        );
        control.auth_token = "$MY_TEST_TOKEN".into();
        let unresolved = control
            .credential_with(|name| (name == "MEA_PET_CONTROL_TOKEN").then(|| "other".into()));
        assert_eq!(unresolved, (String::new(), true));
        assert_eq!(control.auth_token, "$MY_TEST_TOKEN");
    }

    #[test]
    fn redacted_and_restore_redacted_secrets_round_trip() {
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
        original.llm.agent.session_key = "secret-sentinel-15".into();

        let redacted = original.redacted();
        let red_json = serde_json::to_string(&redacted).unwrap();
        assert!(
            !red_json.contains("secret-sentinel-"),
            "redacted JSON leaked a plaintext secret: {red_json}"
        );
        assert_eq!(
            redacted.memory.sleep_consolidation.model_override.api_key,
            "***"
        );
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
