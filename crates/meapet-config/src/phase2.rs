//! Phase 2 strongly-typed configuration schemas:
//! - [`VisionConfig`] (memory-only screenshot routing & privacy defaults)
//! - [`VoiceInputConfig`] (Silero VAD, KWS wake word, global PTT, echo gate)
//! - [`OneBotConfig`] (OneBot v11 forward/reverse WS, HTTP API/POST, Hub, allowlist, queue)
//!
//! Strictly UI-free: zero window, graphics, or WebView dependencies.

use serde::{Deserialize, Serialize};

use crate::env::{redact_secret_for_display, resolve_env};
use crate::phase3::VoiceAsrConfig;

fn default_true() -> bool {
    true
}

// =========================================================================
// Vision Configuration (`docs/backend-and-control.md` §7)
// =========================================================================

fn default_vision_mode() -> String {
    "disabled".to_string()
}

fn default_capture_scope() -> String {
    "full_screen".to_string()
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct VisionConfig {
    #[serde(default)]
    pub enabled: bool,
    /// `"disabled"` | `"inherit"` | `"relay"`
    #[serde(default = "default_vision_mode")]
    pub mode: String,
    #[serde(default)]
    pub main_model_supports_images: bool,
    /// Relay backend (`"ollama"` or `"mimo"`). Only valid under `llm.mode = "direct"`.
    #[serde(default)]
    pub backend: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub api_base: String,
    /// May hold `$ENV_VAR` or `${ENV_VAR}` placeholder (never expanded when saved).
    #[serde(default)]
    pub api_key: String,
    /// Must be explicitly `true` before sending screenshots to any cloud endpoint.
    #[serde(default)]
    pub allow_cloud: bool,
    /// Suggested default capture scope (`"full_screen"` | `"region"` | `"application"`).
    #[serde(default = "default_capture_scope")]
    pub default_scope: String,
}

impl Default for VisionConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            mode: default_vision_mode(),
            main_model_supports_images: false,
            backend: String::new(),
            model: String::new(),
            api_base: String::new(),
            api_key: String::new(),
            allow_cloud: false,
            default_scope: default_capture_scope(),
        }
    }
}

impl VisionConfig {
    /// Resolves `api_key` in memory without mutating the stored placeholder.
    pub fn resolved_api_key(&self) -> String {
        resolve_env(&self.api_key)
    }

    pub fn redacted(&self) -> Self {
        let mut copy = self.clone();
        copy.api_key = redact_secret_for_display(&copy.api_key);
        copy
    }
}

// =========================================================================
// Voice Input Full-Duplex Configuration (`docs/voice-duplex.zh-CN.md`)
// =========================================================================

fn default_voice_language() -> String {
    "zh".to_string()
}

fn default_voice_mode() -> String {
    "toggle".to_string()
}

fn default_vad_threshold() -> f32 {
    0.5
}

fn default_vad_min_silence() -> f32 {
    0.5
}

fn default_vad_min_speech() -> f32 {
    0.25
}

fn default_vad_max_speech() -> f32 {
    20.0
}

fn default_voice_echo_tail_ms() -> u64 {
    300
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct VoiceVadConfig {
    #[serde(default)]
    pub model_path: String,
    #[serde(default = "default_vad_threshold")]
    pub threshold: f32,
    #[serde(default = "default_vad_min_silence")]
    pub min_silence_duration: f32,
    #[serde(default = "default_vad_min_speech")]
    pub min_speech_duration: f32,
    #[serde(default = "default_vad_max_speech")]
    pub max_speech_duration: f32,
}

impl Default for VoiceVadConfig {
    fn default() -> Self {
        Self {
            model_path: String::new(),
            threshold: default_vad_threshold(),
            min_silence_duration: default_vad_min_silence(),
            min_speech_duration: default_vad_min_speech(),
            max_speech_duration: default_vad_max_speech(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WakeWordConfig {
    /// Independent second privacy switch: never auto-enabled with `voice_input.enabled`.
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub model_dir: String,
    #[serde(default)]
    pub keywords_file: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct VoiceInputConfig {
    /// Privacy default: `false` (all always-on listening disabled by default).
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_voice_language")]
    pub language: String,
    #[serde(default)]
    pub auto_send: bool,
    /// `"toggle"` | `"hands_free"`
    #[serde(default = "default_voice_mode")]
    pub mode: String,
    /// Global push-to-talk hotkey (e.g. `"Ctrl+Shift+Space"`). Empty = disabled.
    #[serde(default)]
    pub ptt_hotkey: String,
    #[serde(default)]
    pub input_device_name: String,
    /// PortAudio indexes cannot be assumed to identify the same device in CPAL.
    /// Keep the old selection pending until a native device or the default is chosen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_device_index: Option<u32>,
    #[serde(default)]
    pub sherpa_library_path: String,
    #[serde(default)]
    pub vad: VoiceVadConfig,
    #[serde(default)]
    pub wake_word: WakeWordConfig,
    #[serde(default)]
    pub asr: VoiceAsrConfig,
    #[serde(default = "default_voice_echo_tail_ms")]
    pub echo_gate_tail_ms: u64,
}

impl Default for VoiceInputConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            language: default_voice_language(),
            auto_send: false,
            mode: default_voice_mode(),
            ptt_hotkey: String::new(),
            input_device_name: String::new(),
            input_device_index: None,
            sherpa_library_path: String::new(),
            vad: VoiceVadConfig::default(),
            wake_word: WakeWordConfig::default(),
            asr: VoiceAsrConfig::default(),
            echo_gate_tail_ms: default_voice_echo_tail_ms(),
        }
    }
}

impl VoiceInputConfig {
    pub fn redacted(&self) -> Self {
        let mut copy = self.clone();
        copy.asr = copy.asr.redacted();
        copy
    }
}

// =========================================================================
// OneBot v11 Channel & Hub Configuration (`docs/onebot-architecture.md`)
// =========================================================================

fn default_onebot_reply_mode() -> String {
    "pet".to_string()
}

fn default_onebot_forward_url() -> String {
    "ws://127.0.0.1:3001/".to_string()
}

fn default_onebot_reconnect_initial_ms() -> u64 {
    1000
}

fn default_onebot_reconnect_max_ms() -> u64 {
    30_000
}

fn default_onebot_host() -> String {
    "127.0.0.1".to_string()
}

fn default_onebot_port() -> u16 {
    14321
}

fn default_onebot_ws_path() -> String {
    "/onebot/v11/ws".to_string()
}

fn default_onebot_http_api_base() -> String {
    "http://127.0.0.1:3000".to_string()
}

fn default_onebot_http_timeout_s() -> f64 {
    10.0
}

fn default_onebot_http_post_path() -> String {
    "/onebot/v11/http".to_string()
}

fn default_onebot_hub_ws_path() -> String {
    "/onebot/v11/hub".to_string()
}

fn default_onebot_hub_http_path() -> String {
    "/onebot/v11/hub/http".to_string()
}

fn default_onebot_push_timeout_s() -> f64 {
    5.0
}

fn default_onebot_max_pending() -> usize {
    16
}

fn default_onebot_turn_timeout_s() -> f64 {
    180.0
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OneBotForwardWsConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_onebot_forward_url")]
    pub url: String,
    #[serde(default)]
    pub access_token: String,
    #[serde(default = "default_true")]
    pub reconnect: bool,
    #[serde(default = "default_onebot_reconnect_initial_ms")]
    pub reconnect_initial_ms: u64,
    #[serde(default = "default_onebot_reconnect_max_ms")]
    pub reconnect_max_ms: u64,
}

impl Default for OneBotForwardWsConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            url: default_onebot_forward_url(),
            access_token: String::new(),
            reconnect: true,
            reconnect_initial_ms: default_onebot_reconnect_initial_ms(),
            reconnect_max_ms: default_onebot_reconnect_max_ms(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OneBotReverseWsConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_onebot_host")]
    pub host: String,
    #[serde(default = "default_onebot_port")]
    pub port: u16,
    #[serde(default = "default_onebot_ws_path")]
    pub path: String,
    #[serde(default)]
    pub access_token: String,
    #[serde(default)]
    pub allow_insecure_remote: bool,
}

impl Default for OneBotReverseWsConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            host: default_onebot_host(),
            port: default_onebot_port(),
            path: default_onebot_ws_path(),
            access_token: String::new(),
            allow_insecure_remote: false,
        }
    }
}

impl OneBotReverseWsConfig {
    /// Bind addresses are literals, never service URLs or arbitrary DNS names.
    /// The OS determines whether the selected interface is available.
    pub fn bind_ip(host: &str) -> Option<std::net::IpAddr> {
        use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
        let host = host.trim();
        if host.eq_ignore_ascii_case("localhost") {
            return Some(IpAddr::V4(Ipv4Addr::LOCALHOST));
        }
        let ip = if let Some(v6) = host.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            IpAddr::V6(v6.parse::<Ipv6Addr>().ok()?)
        } else {
            host.parse::<IpAddr>().ok()?
        }
        .to_canonical();
        (!ip.is_multicast() && ip != IpAddr::V4(Ipv4Addr::BROADCAST)).then_some(ip)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OneBotHttpApiConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_onebot_http_api_base")]
    pub api_base: String,
    #[serde(default)]
    pub access_token: String,
    #[serde(default = "default_onebot_http_timeout_s")]
    pub timeout_s: f64,
}

impl Default for OneBotHttpApiConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            api_base: default_onebot_http_api_base(),
            access_token: String::new(),
            timeout_s: default_onebot_http_timeout_s(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OneBotHttpPostConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_onebot_host")]
    pub host: String,
    #[serde(default = "default_onebot_port")]
    pub port: u16,
    #[serde(default = "default_onebot_http_post_path")]
    pub path: String,
    #[serde(default)]
    pub access_token: String,
    #[serde(default)]
    pub allow_insecure_remote: bool,
}

impl Default for OneBotHttpPostConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            host: default_onebot_host(),
            port: default_onebot_port(),
            path: default_onebot_http_post_path(),
            access_token: String::new(),
            allow_insecure_remote: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OneBotHubConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_onebot_host")]
    pub host: String,
    #[serde(default = "default_onebot_port")]
    pub port: u16,
    #[serde(default = "default_onebot_hub_ws_path")]
    pub ws_path: String,
    #[serde(default = "default_onebot_hub_http_path")]
    pub http_path: String,
    #[serde(default)]
    pub access_token: String,
    #[serde(default = "default_true")]
    pub publish_events: bool,
    #[serde(default = "default_true")]
    pub allow_send: bool,
    #[serde(default)]
    pub allow_insecure_remote: bool,
    #[serde(default)]
    pub push_urls: Vec<String>,
    #[serde(default)]
    pub push_token: String,
    #[serde(default = "default_onebot_push_timeout_s")]
    pub push_timeout_s: f64,
}

impl Default for OneBotHubConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            host: default_onebot_host(),
            port: default_onebot_port(),
            ws_path: default_onebot_hub_ws_path(),
            http_path: default_onebot_hub_http_path(),
            access_token: String::new(),
            publish_events: true,
            allow_send: true,
            allow_insecure_remote: false,
            push_urls: Vec::new(),
            push_token: String::new(),
            push_timeout_s: default_onebot_push_timeout_s(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OneBotAllowConfig {
    #[serde(default = "default_true")]
    pub private: bool,
    #[serde(default = "default_true")]
    pub groups: bool,
    #[serde(default = "default_true")]
    pub require_at: bool,
    #[serde(default)]
    pub users: Vec<i64>,
    #[serde(default)]
    pub group_ids: Vec<i64>,
}

impl Default for OneBotAllowConfig {
    fn default() -> Self {
        Self {
            private: true,
            groups: true,
            require_at: true,
            users: Vec::new(),
            group_ids: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OneBotQueueConfig {
    #[serde(default = "default_onebot_max_pending")]
    pub max_pending: usize,
    #[serde(default = "default_onebot_turn_timeout_s")]
    pub turn_timeout_s: f64,
}

impl Default for OneBotQueueConfig {
    fn default() -> Self {
        Self {
            max_pending: default_onebot_max_pending(),
            turn_timeout_s: default_onebot_turn_timeout_s(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OneBotConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub self_ids: Vec<i64>,
    /// `"pet"` | `"hub"` | `"both"`
    #[serde(default = "default_onebot_reply_mode")]
    pub reply_mode: String,
    #[serde(default)]
    pub forward_ws: OneBotForwardWsConfig,
    #[serde(default)]
    pub reverse_ws: OneBotReverseWsConfig,
    #[serde(default)]
    pub http_api: OneBotHttpApiConfig,
    #[serde(default)]
    pub http_post: OneBotHttpPostConfig,
    #[serde(default)]
    pub hub: OneBotHubConfig,
    #[serde(default)]
    pub allow: OneBotAllowConfig,
    #[serde(default)]
    pub queue: OneBotQueueConfig,
}

impl Default for OneBotConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            self_ids: Vec::new(),
            reply_mode: default_onebot_reply_mode(),
            forward_ws: OneBotForwardWsConfig::default(),
            reverse_ws: OneBotReverseWsConfig::default(),
            http_api: OneBotHttpApiConfig::default(),
            http_post: OneBotHttpPostConfig::default(),
            hub: OneBotHubConfig::default(),
            allow: OneBotAllowConfig::default(),
            queue: OneBotQueueConfig::default(),
        }
    }
}

impl OneBotConfig {
    /// The master switch may stay on while every channel is idle.
    pub fn has_transport(&self) -> bool {
        self.forward_ws.enabled
            || self.reverse_ws.enabled
            || self.http_api.enabled
            || self.http_post.enabled
            || self.hub.enabled
    }

    /// Match the v1 OneBot settings page. Keep the same effective values in
    /// migrated files, the panel, and the live network transports.
    pub fn normalize_limits(&mut self) {
        fn seconds(value: f64, default: f64, lo: f64, hi: f64) -> f64 {
            if value.is_finite() {
                value.clamp(lo, hi)
            } else {
                default
            }
        }
        let fwd = &mut self.forward_ws;
        fwd.reconnect_initial_ms = fwd.reconnect_initial_ms.clamp(100, 600_000);
        fwd.reconnect_max_ms = fwd
            .reconnect_max_ms
            .clamp(fwd.reconnect_initial_ms, 3_600_000);
        self.http_api.timeout_s = seconds(self.http_api.timeout_s, 10.0, 0.5, 120.0);
        self.hub.push_timeout_s = seconds(self.hub.push_timeout_s, 5.0, 0.5, 60.0);
        self.queue.max_pending = self.queue.max_pending.clamp(1, 256);
        self.queue.turn_timeout_s = seconds(self.queue.turn_timeout_s, 180.0, 5.0, 3_600.0);
    }

    /// Masks all 6 OneBot access/push tokens for safe diagnostics/UI export.
    pub fn redacted(&self) -> Self {
        let mut copy = self.clone();
        copy.forward_ws.access_token = redact_secret_for_display(&copy.forward_ws.access_token);
        copy.reverse_ws.access_token = redact_secret_for_display(&copy.reverse_ws.access_token);
        copy.http_api.access_token = redact_secret_for_display(&copy.http_api.access_token);
        copy.http_post.access_token = redact_secret_for_display(&copy.http_post.access_token);
        copy.hub.access_token = redact_secret_for_display(&copy.hub.access_token);
        copy.hub.push_token = redact_secret_for_display(&copy.hub.push_token);
        copy
    }
}
