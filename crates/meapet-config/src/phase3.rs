//! Phase 3 strongly-typed configuration schemas, window-state persistence,
//! provider presets, paid-channel disclaimer, and fail-closed update policy.
//!
//! Strictly UI-free: zero window, graphics, or WebView dependencies.

use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::env::{redact_secret_for_display, resolve_env};

fn default_true() -> bool {
    true
}

// =========================================================================
// Phase 3A: Click Feedback & Body-Zone Interaction Config
// =========================================================================

fn default_click_cooldown_ms() -> u64 {
    1500
}

fn default_interaction_voices_dir() -> String {
    "./interaction_voices".to_string()
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClickFeedbackConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Cooldown in milliseconds between pet body-zone interactions (prevents spam).
    #[serde(default = "default_click_cooldown_ms")]
    pub cooldown_ms: u64,
    /// Directory containing `upper/`, `lower_left/`, `lower_right/` WAV voice clips.
    #[serde(default = "default_interaction_voices_dir")]
    pub interaction_voices_dir: String,
    /// Optional writable user override directory (`voice_cache/`).
    #[serde(default)]
    pub voice_cache_dir: String,
    /// Crawler, poetry and weights. Each network source requires separate opt-in and consent.
    #[serde(flatten)]
    pub extra: std::collections::BTreeMap<String, serde_json::Value>,
}

impl Default for ClickFeedbackConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            cooldown_ms: default_click_cooldown_ms(),
            interaction_voices_dir: default_interaction_voices_dir(),
            voice_cache_dir: String::new(),
            extra: Default::default(),
        }
    }
}

// =========================================================================
// Phase 3B: Voice ASR & Proactive Screen Watcher Config
// =========================================================================

fn default_asr_provider() -> String {
    "sherpa_onnx".to_string()
}

fn default_asr_precision() -> String {
    "int8".to_string()
}

fn default_asr_threads() -> i32 {
    4
}

fn default_asr_model() -> String {
    "whisper-1".to_string()
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VoiceAsrConfig {
    /// `"sherpa_onnx"` | `"openai_compatible"`
    #[serde(default = "default_asr_provider")]
    pub provider: String,
    /// Directory holding sherpa-onnx ASR model files (SenseVoice / Whisper / Zipformer).
    #[serde(default)]
    pub model_dir: String,
    /// `"int8"` | `"fp32"`
    #[serde(default = "default_asr_precision")]
    pub precision: String,
    #[serde(default = "default_asr_threads")]
    pub num_threads: i32,
    /// Base URL for OpenAI-compatible `/audio/transcriptions` endpoint.
    #[serde(default)]
    pub api_base: String,
    /// Optional API key (`$ENV_VAR` placeholder never expanded on save).
    #[serde(default)]
    pub api_key: String,
    #[serde(default = "default_asr_model")]
    pub model: String,
}

impl Default for VoiceAsrConfig {
    fn default() -> Self {
        Self {
            provider: default_asr_provider(),
            model_dir: String::new(),
            precision: default_asr_precision(),
            num_threads: default_asr_threads(),
            api_base: String::new(),
            api_key: String::new(),
            model: default_asr_model(),
        }
    }
}

impl VoiceAsrConfig {
    pub fn resolved_api_key(&self) -> String {
        resolve_env(&self.api_key)
    }

    pub fn redacted(&self) -> Self {
        let mut copy = self.clone();
        copy.api_key = redact_secret_for_display(&copy.api_key);
        copy
    }
}

fn default_watcher_min_ms() -> u64 {
    180_000
}

fn default_watcher_max_ms() -> u64 {
    420_000
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatcherConfig {
    /// Privacy default: `false` (proactive screen watching is OFF until explicitly enabled).
    #[serde(default)]
    pub enabled: bool,
    /// Minimum randomized interval between proactive observations (ms).
    #[serde(default = "default_watcher_min_ms")]
    pub min_interval_ms: u64,
    /// Maximum randomized interval between proactive observations (ms).
    #[serde(default = "default_watcher_max_ms")]
    pub max_interval_ms: u64,
    /// Only trigger proactive observation when idle (never interrupts active user turns).
    #[serde(default = "default_true")]
    pub idle_only: bool,
    /// Optional custom observation prompt hint.
    #[serde(default)]
    pub prompt_hint: String,
}

impl Default for WatcherConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            min_interval_ms: default_watcher_min_ms(),
            max_interval_ms: default_watcher_max_ms(),
            idle_only: true,
            prompt_hint: String::new(),
        }
    }
}

// =========================================================================
// Phase 3C: TTS Translation & Update Check Config
// =========================================================================

fn default_translation_max_attempts() -> usize {
    3
}

fn default_translation_providers() -> Vec<String> {
    vec!["mymemory".to_string(), "libretranslate".to_string()]
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TtsTranslationConfig {
    /// Prefer translating `voice_text` when its detected language differs from `tts.voice_lang`.
    #[serde(default)]
    pub prefer_model_target_lang: bool,
    /// Translate when the active TTS engine does not natively support `voice_language`.
    #[serde(default)]
    pub translate_when_unsupported: bool,
    /// Hard cap on translation attempts per segment (`1..=3`).
    #[serde(default = "default_translation_max_attempts")]
    pub max_attempts: usize,
    /// Ordered non-LLM provider pool (rotated on failure, remembers last working provider).
    #[serde(default = "default_translation_providers")]
    pub providers: Vec<String>,
    /// Optional custom LibreTranslate-compatible HTTP endpoint URL.
    #[serde(default)]
    pub custom_endpoint: String,
}

impl Default for TtsTranslationConfig {
    fn default() -> Self {
        Self {
            prefer_model_target_lang: false,
            translate_when_unsupported: false,
            max_attempts: default_translation_max_attempts(),
            providers: default_translation_providers(),
            custom_endpoint: String::new(),
        }
    }
}

fn default_update_api_url() -> String {
    "https://api.github.com/repos/suan-11/mea-pet-rs/releases/latest".to_string()
}

fn read_update_url<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let url = String::deserialize(d)?;
    // Older v2 configs also persisted the Python release feed. Keep custom feeds intact.
    if url.trim().trim_end_matches('/').eq_ignore_ascii_case(
        "https://api.github.com/repos/NekoHome-Studio/mea-pet-public/releases/latest",
    ) {
        return Ok(default_update_api_url());
    }
    Ok(url)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateConfig {
    #[serde(
        default = "default_update_api_url",
        deserialize_with = "read_update_url"
    )]
    pub release_api_url: String,
    #[serde(default)]
    pub include_prerelease: bool,
}

impl Default for UpdateConfig {
    fn default() -> Self {
        Self {
            release_api_url: default_update_api_url(),
            include_prerelease: false,
        }
    }
}

// =========================================================================
// Phase 3A: Window State Persistence (`pet_window_state.json` & `wizard_window_state.json`)
// =========================================================================

pub const PET_WINDOW_STATE_FILENAME: &str = "pet_window_state.json";
pub const WIZARD_WINDOW_STATE_FILENAME: &str = "wizard_window_state.json";

const COORD_LIMIT: u32 = 1_000_000;
const DIM_LIMIT: u32 = 32_768;

/// Axis-aligned screen rectangle (monitor work area or window bounds).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScreenRect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl ScreenRect {
    pub fn right(self) -> i32 {
        self.x.saturating_add(self.width as i32)
    }

    pub fn bottom(self) -> i32 {
        self.y.saturating_add(self.height as i32)
    }

    /// Computes intersection area in pixels with another rectangle.
    pub fn intersection_area(self, other: ScreenRect) -> u64 {
        let x1 = self.x.max(other.x);
        let y1 = self.y.max(other.y);
        let x2 = self.right().min(other.right());
        let y2 = self.bottom().min(other.bottom());
        if x2 <= x1 || y2 <= y1 {
            return 0;
        }
        ((x2 - x1) as u64).saturating_mul((y2 - y1) as u64)
    }
}

/// Persisted pet window state stored in `pet_window_state.json` (never mixed into `config.json`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PetWindowState {
    pub x: i32,
    pub y: i32,
    #[serde(default = "default_size_factor")]
    pub size_factor: f32,
    #[serde(default)]
    pub standby_click_through: bool,
}

fn default_size_factor() -> f32 {
    1.0
}

impl PetWindowState {
    pub fn sanitized(self) -> Option<Self> {
        if self.x.unsigned_abs() > COORD_LIMIT || self.y.unsigned_abs() > COORD_LIMIT {
            return None;
        }
        let sf = if self.size_factor.is_finite() {
            self.size_factor.clamp(0.3, 3.0)
        } else {
            1.0
        };
        Some(Self {
            x: self.x,
            y: self.y,
            size_factor: sf,
            standby_click_through: self.standby_click_through,
        })
    }
}

/// Persisted panel/wizard window geometry (`wizard_window_state.json`).
/// Maximized bounds must never overwrite normal `(x, y, width, height)`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WizardWindowState {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    #[serde(default)]
    pub maximized: bool,
}

impl WizardWindowState {
    pub fn sanitized(self) -> Option<Self> {
        if self.x.unsigned_abs() > COORD_LIMIT
            || self.y.unsigned_abs() > COORD_LIMIT
            || self.width == 0
            || self.height == 0
            || self.width > DIM_LIMIT
            || self.height > DIM_LIMIT
        {
            return None;
        }
        Some(self)
    }
}

/// Resolves a sibling state file path next to `config_path` (or CWD if none).
pub fn state_path_for_config(config_path: Option<&Path>, filename: &str) -> PathBuf {
    match config_path {
        Some(p) => p
            .parent()
            .filter(|dir| !dir.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."))
            .join(filename),
        None => PathBuf::from(filename),
    }
}

/// Checks whether `dir` exists (or can be created) and allows creating files.
fn is_dir_writable(dir: &Path) -> bool {
    if !dir.exists() && fs::create_dir_all(dir).is_err() {
        return false;
    }
    let probe = dir.join(format!(
        ".meapet_write_probe_{}_{}",
        std::process::id(),
        crate::generate_hex_id(4)
    ));
    match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
    {
        Ok(_) => {
            let _ = fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

/// Returns `true` when `dir` looks like a Cargo build output directory
/// (`.../target/debug`, `.../target/release`, `.../target/<triple>/release`, `.../target/debug/deps`, etc.)
/// so dev/test binaries never write persistent user config/DB into `target/`.
pub fn is_cargo_target_output_dir(dir: &Path) -> bool {
    let dir_name_is_profile = dir
        .file_name()
        .and_then(|n| n.to_str())
        .map(|n| {
            n.eq_ignore_ascii_case("debug")
                || n.eq_ignore_ascii_case("release")
                || n.eq_ignore_ascii_case("deps")
                || n.eq_ignore_ascii_case("examples")
        })
        .unwrap_or(false);

    let mut cur = Some(dir);
    for depth in 0..=4 {
        let Some(anc) = cur else {
            break;
        };
        if depth > 0
            && anc
                .file_name()
                .and_then(|n| n.to_str())
                .map(|n| n.eq_ignore_ascii_case("target"))
                .unwrap_or(false)
        {
            let has_cargo_toml = anc
                .parent()
                .map(|p| p.join("Cargo.toml").is_file())
                .unwrap_or(false);
            if has_cargo_toml || dir_name_is_profile {
                return true;
            }
        }
        cur = anc.parent();
    }
    false
}

/// Returns the platform-standard per-user persistent data directory for MeaPet.
pub fn platform_user_data_dir() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        if let Some(appdata) = std::env::var_os("APPDATA") {
            let p = PathBuf::from(appdata);
            if !p.as_os_str().is_empty() {
                return p.join("MeaPet");
            }
        }
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            let p = PathBuf::from(local);
            if !p.as_os_str().is_empty() {
                return p.join("MeaPet");
            }
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        if let Some(xdg) = std::env::var_os("XDG_DATA_HOME") {
            let p = PathBuf::from(xdg);
            if !p.as_os_str().is_empty() {
                return p.join("meapet");
            }
        }
        if let Some(home) = std::env::var_os("HOME") {
            let p = PathBuf::from(home);
            if !p.as_os_str().is_empty() {
                return p.join(".local").join("share").join("meapet");
            }
        }
    }
    std::env::temp_dir().join("meapet")
}

/// Resolves the default persistent data directory:
/// - Prefers the executable's directory for portable installs when writable AND NOT inside Cargo `target/`;
/// - Otherwise falls back to `fallback_dir` (`platform_user_data_dir()`).
pub fn resolve_portable_data_dir_with(exe_dir: Option<&Path>, fallback_dir: PathBuf) -> PathBuf {
    if let Some(dir) = exe_dir {
        if !is_cargo_target_output_dir(dir) && is_dir_writable(dir) {
            return dir.to_path_buf();
        }
    }
    let _ = fs::create_dir_all(&fallback_dir);
    fallback_dir
}

/// Resolves the shared default persistent data directory for `meapet-desktop` and `meapet-panel`.
pub fn resolve_default_data_dir() -> PathBuf {
    let exe_path = std::env::current_exe().ok();
    let exe_dir = exe_path.as_deref().and_then(Path::parent);
    resolve_portable_data_dir_with(exe_dir, platform_user_data_dir())
}

pub fn load_pet_window_state(path: &Path) -> Option<PetWindowState> {
    let text = fs::read_to_string(path).ok()?;
    let raw: PetWindowState = serde_json::from_str(&text).ok()?;
    raw.sanitized()
}

pub fn save_pet_window_state(path: &Path, state: &PetWindowState) -> Result<(), String> {
    let clean = state
        .clone()
        .sanitized()
        .ok_or_else(|| "invalid pet window state bounds".to_string())?;
    write_json_file(path, &clean)
}

pub fn load_wizard_window_state(path: &Path) -> Option<WizardWindowState> {
    let text = fs::read_to_string(path).ok()?;
    let raw: WizardWindowState = serde_json::from_str(&text).ok()?;
    raw.sanitized()
}

pub fn save_wizard_window_state(path: &Path, state: &WizardWindowState) -> Result<(), String> {
    let clean = state
        .clone()
        .sanitized()
        .ok_or_else(|| "invalid wizard window state bounds".to_string())?;
    write_json_file(path, &clean)
}

fn write_json_file<T: Serialize>(path: &Path, value: &T) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create dir '{}': {e}", parent.display()))?;
        }
    }
    let pretty = serde_json::to_string_pretty(value)
        .map_err(|e| format!("failed to serialize state JSON: {e}"))?;
    fs::write(path, format!("{pretty}\n"))
        .map_err(|e| format!("failed to write '{}': {e}", path.display()))
}

/// Clamps window `(x, y)` of size `(width, height)` into the nearest visible monitor work area.
///
/// Follows `docs/design-system/pages/desktop.md`:
/// - If at least half of the window area is already visible on some monitor, keeps `(x, y)` unchanged.
/// - Otherwise clamps cleanly into the nearest work area (aligning top-left if window > monitor).
pub fn clamp_position_to_work_areas(
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    work_areas: &[ScreenRect],
) -> (i32, i32) {
    if work_areas.is_empty() || width == 0 || height == 0 {
        return (x, y);
    }
    let win = ScreenRect {
        x,
        y,
        width,
        height,
    };
    let win_area = (width as u64).saturating_mul(height as u64);

    // Keep position if >= 50% of the window is already visible across any monitor.
    let total_visible: u64 = work_areas.iter().map(|wa| win.intersection_area(*wa)).sum();
    if win_area > 0 && total_visible.saturating_mul(2) >= win_area {
        return (x, y);
    }

    fit_resized_window(win, work_areas)
}

/// Fit newly selected art on screen. A sprite may be much larger than the
/// previous selection, so retaining a half-visible position can hide its face.
pub fn fit_resized_window(win: ScreenRect, work_areas: &[ScreenRect]) -> (i32, i32) {
    let ScreenRect {
        x,
        y,
        width,
        height,
    } = win;
    let Some(target) = work_area_for_window(win, work_areas) else {
        return (x, y);
    };
    let clamped_x = if width >= target.width {
        target.x
    } else {
        x.clamp(target.x, target.right().saturating_sub(width as i32))
    };
    let clamped_y = if height >= target.height {
        target.y
    } else {
        y.clamp(target.y, target.bottom().saturating_sub(height as i32))
    };
    (clamped_x, clamped_y)
}

/// Select the same work area for sizing the surface and fitting its position.
pub fn work_area_for_window(win: ScreenRect, work_areas: &[ScreenRect]) -> Option<ScreenRect> {
    let ScreenRect {
        x,
        y,
        width,
        height,
    } = win;
    // Pick monitor with largest intersection, or closest center distance when completely offscreen.
    let cx = (x as i64) + (width as i64) / 2;
    let cy = (y as i64) + (height as i64) / 2;
    work_areas
        .iter()
        .copied()
        .filter(|a| a.width > 0 && a.height > 0)
        .max_by(|a, b| {
            let ia = win.intersection_area(*a);
            let ib = win.intersection_area(*b);
            ia.cmp(&ib).then_with(|| {
                let da = dist2_to_center(cx, cy, *a);
                let db = dist2_to_center(cx, cy, *b);
                db.cmp(&da) // smaller distance wins
            })
        })
}

fn dist2_to_center(cx: i64, cy: i64, rect: ScreenRect) -> i128 {
    let rx = (rect.x as i64) + (rect.width as i64) / 2;
    let ry = (rect.y as i64) + (rect.height as i64) / 2;
    let dx = (cx - rx) as i128;
    let dy = (cy - ry) as i128;
    dx * dx + dy * dy
}

// =========================================================================
// Phase 3C: Provider Presets & Paid-Channel Disclaimer
// =========================================================================

/// Exact paid-channel disclaimer notice (single source of truth).
pub const PAID_CHANNEL_NOTICE: &str = "如果您在除了官方Q群、软件维护者或Github获取此软件且是付费获取，我们将不会解决您关于此软件的问题及因为此软件导致的任何问题";

/// Official acquisition channels.
pub const ACQUISITION_CHANNELS: &[(&str, &str)] = &[
    ("官方Q群（审核群）", "1128485088"),
    ("主干仓库", "https://github.com/suan-11/mea-pet-rs"),
    (
        "Linux、Wayland适配及其他测试功能",
        "https://github.com/FlexiAtom/met-pet-public-fix-linux-compat",
    ),
];

/// Built-in LLM provider preset for one-click setup in `meapet-panel`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderPreset {
    pub id: String,
    pub name: String,
    pub api_base: String,
    pub protocol: String,
    pub env_key: String,
    pub requires_key: bool,
    pub default_model: String,
    pub models: Vec<String>,
    pub url_signatures: Vec<String>,
    pub note: String,
}

/// Returns all 22 built-in Direct LLM provider presets.
pub fn builtin_provider_presets() -> Vec<ProviderPreset> {
    let mk = |id: &str,
              name: &str,
              api_base: &str,
              protocol: &str,
              env_key: &str,
              requires_key: bool,
              models: &[&str],
              sigs: &[&str],
              note: &str| ProviderPreset {
        id: id.to_string(),
        name: name.to_string(),
        api_base: api_base.to_string(),
        protocol: protocol.to_string(),
        env_key: env_key.to_string(),
        requires_key,
        default_model: models.first().copied().unwrap_or("").to_string(),
        models: models.iter().map(|s| (*s).to_string()).collect(),
        url_signatures: sigs.iter().map(|s| (*s).to_string()).collect(),
        note: note.to_string(),
    };

    vec![
        mk("openai", "OpenAI", "https://api.openai.com/v1", "openai_chat", "$MEA_PET_OPENAI_API_KEY", true, &["gpt-4o-mini", "gpt-4o", "gpt-4.1", "gpt-4.1-mini", "o3-mini"], &["api.openai.com"], ""),
        mk("deepseek", "DeepSeek 深度求索", "https://api.deepseek.com/v1", "openai_chat", "$MEA_PET_DEEPSEEK_API_KEY", true, &["deepseek-chat", "deepseek-reasoner"], &["deepseek.com"], ""),
        mk("anthropic", "Anthropic Claude", "https://api.anthropic.com/v1", "anthropic_messages", "$ANTHROPIC_API_KEY", true, &["claude-3-5-sonnet-latest", "claude-3-5-haiku-latest", "claude-3-opus-latest"], &["api.anthropic.com"], ""),
        mk("gemini", "Google Gemini（OpenAI 兼容）", "https://generativelanguage.googleapis.com/v1beta/openai/", "openai_chat", "$GEMINI_API_KEY", true, &["gemini-2.0-flash", "gemini-1.5-pro", "gemini-1.5-flash"], &["generativelanguage.googleapis.com"], ""),
        mk("qwen", "通义千问 Qwen（DashScope 兼容模式）", "https://dashscope.aliyuncs.com/compatible-mode/v1", "openai_chat", "$DASHSCOPE_API_KEY", true, &["qwen-plus", "qwen-turbo", "qwen-max"], &["dashscope.aliyuncs.com"], ""),
        mk("zhipu", "智谱 GLM", "https://open.bigmodel.cn/api/paas/v4", "openai_chat", "$ZHIPU_API_KEY", true, &["glm-4-plus", "glm-4-flash", "glm-4-air"], &["open.bigmodel.cn", "bigmodel.cn"], ""),
        mk("moonshot", "月之暗面 Kimi（Moonshot）", "https://api.moonshot.cn/v1", "openai_chat", "$MOONSHOT_API_KEY", true, &["moonshot-v1-8k", "moonshot-v1-32k", "moonshot-v1-128k"], &["moonshot.cn"], ""),
        mk("xai", "xAI Grok", "https://api.x.ai/v1", "openai_chat", "$XAI_API_KEY", true, &["grok-2-latest", "grok-2-vision-latest"], &["api.x.ai"], ""),
        mk("minimax", "MiniMax", "https://api.minimaxi.com/v1", "openai_chat", "$MINIMAX_API_KEY", true, &["MiniMax-Text-01", "abab6.5s-chat"], &["minimaxi.com"], ""),
        mk("mimo", "小米 MiMo", "https://api.xiaomimimo.com/v1", "openai_chat", "$MEA_PET_MIMO_API_KEY", true, &["mimo-v2-flash"], &["xiaomimimo", "mimo.mi.com"], ""),
        mk("siliconflow", "SiliconFlow 硅基流动", "https://api.siliconflow.cn/v1", "openai_chat", "$SILICONFLOW_API_KEY", true, &[], &["siliconflow.cn"], "聚合多家模型，手填模型 ID。"),
        mk("openrouter", "OpenRouter", "https://openrouter.ai/api/v1", "openai_chat", "$OPENROUTER_API_KEY", true, &[], &["openrouter.ai"], "聚合多家模型，模型 ID 形如 openai/gpt-4o。"),
        mk("groq", "Groq", "https://api.groq.com/openai/v1", "openai_chat", "$GROQ_API_KEY", true, &["llama-3.3-70b-versatile", "llama-3.1-8b-instant"], &["api.groq.com"], ""),
        mk("modelscope", "魔搭 ModelScope", "https://api-inference.modelscope.cn/v1", "openai_chat", "$MODELSCOPE_API_KEY", true, &[], &["modelscope.cn"], "聚合多家模型，手填模型 ID。"),
        mk("nvidia", "NVIDIA NIM", "https://integrate.api.nvidia.com/v1", "openai_chat", "$NVIDIA_API_KEY", true, &[], &["integrate.api.nvidia.com"], "模型 ID 形如 meta/llama-3.1-70b-instruct。"),
        mk("ai302", "302.AI", "https://api.302.ai/v1", "openai_chat", "$AI302_API_KEY", true, &[], &["api.302.ai"], "聚合多家模型，手填模型 ID。"),
        mk("ppio", "PPIO 派欧云", "https://api.ppinfra.com/v3/openai", "openai_chat", "$PPIO_API_KEY", true, &[], &["ppinfra.com"], "聚合多家模型，手填模型 ID。"),
        mk("aihubmix", "AIHubMix", "https://aihubmix.com/v1", "openai_chat", "$AIHUBMIX_API_KEY", true, &[], &["aihubmix.com"], "聚合多家模型，手填模型 ID。"),
        mk("longcat", "LongCat", "https://api.longcat.chat/openai", "openai_chat", "$LONGCAT_API_KEY", true, &[], &["api.longcat.chat"], ""),
        mk("ollama", "Ollama（本地）", "http://127.0.0.1:11434", "ollama_chat", "", false, &["qwen2.5:7b"], &["11434"], "本地运行的 Ollama，无需 API Key；模型 ID 即 ollama pull 的名字。"),
        mk("lmstudio", "LM Studio（本地）", "http://127.0.0.1:1234/v1", "openai_chat", "", false, &[], &["1234/v1"], "本地运行的 LM Studio（OpenAI 兼容），无需 API Key。"),
        mk("azure", "Azure OpenAI", "", "openai_chat", "$AZURE_MEA_PET_OPENAI_API_KEY", true, &[], &[], "填写你的 Azure 部署地址，形如 https://<资源名>.openai.azure.com/openai/deployments/<部署名>"),
    ]
}

pub fn preset_by_id(id: &str) -> Option<ProviderPreset> {
    let needle = id.trim().to_ascii_lowercase();
    builtin_provider_presets()
        .into_iter()
        .find(|p| p.id == needle)
}

pub fn detect_preset_by_url(url: &str) -> Option<ProviderPreset> {
    let lowered = url.trim().to_ascii_lowercase();
    if lowered.is_empty() {
        return None;
    }
    let mut ollama_hit = None;
    for preset in builtin_provider_presets() {
        for sig in &preset.url_signatures {
            if !sig.is_empty() && lowered.contains(sig.as_str()) {
                if preset.id == "ollama" {
                    if ollama_hit.is_none() {
                        ollama_hit = Some(preset.clone());
                    }
                } else {
                    return Some(preset);
                }
            }
        }
    }
    ollama_hit
}

// =========================================================================
// Phase 3C: Fail-Closed Update Protection Policy (`update_policy`)
// =========================================================================

pub const PROTECTED_FILES: &[&str] = &[
    "config.json",
    "config.v1.bak.json",
    PET_WINDOW_STATE_FILENAME,
    WIZARD_WINDOW_STATE_FILENAME,
];
pub const PROTECTED_FILE_PREFIXES: &[&str] = &["mea_memory.db"];
pub const PROTECTED_DIRS: &[&str] = &["logs", "voice_cache", "voice_asr", "addons", "audio_cache"];

pub const UPDATE_PROTECTED: &[&str] = &[
    "config.json",
    "config.v1.bak.json",
    PET_WINDOW_STATE_FILENAME,
    WIZARD_WINDOW_STATE_FILENAME,
    "mea_memory.db*",
    "logs/",
    "voice_cache/",
    "voice_asr/",
    "addons/",
    "audio_cache/",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateProtectedError {
    pub violations: Vec<String>,
}

impl fmt::Display for UpdateProtectedError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "更新覆盖清单触碰受保护的用户数据：{}",
            self.violations.join("、")
        )
    }
}

impl std::error::Error for UpdateProtectedError {}

fn normalize_relpath(raw: &str) -> String {
    let mut s = raw.trim().replace('\\', "/");
    while let Some(stripped) = s.strip_prefix("./") {
        s = stripped.to_string();
    }
    s
}

fn is_absolute_relpath(norm: &str) -> bool {
    if norm.starts_with('/') {
        return true;
    }
    let bytes = norm.as_bytes();
    bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

/// Returns `true` if `rel` touches any protected user-data file or directory.
pub fn is_protected_relpath(rel: &str) -> bool {
    let text = normalize_relpath(rel).to_ascii_lowercase();
    if text.is_empty() {
        return false;
    }
    let mut segments: Vec<&str> = text.split('/').filter(|s| !s.is_empty()).collect();
    if segments.is_empty() {
        return false;
    }
    if segments[0] == "_internal" {
        segments.remove(0);
        if segments.is_empty() {
            return false;
        }
    }
    let head = segments[0];
    if PROTECTED_DIRS.contains(&head) {
        return true;
    }
    if segments.len() == 1 {
        if PROTECTED_FILES.contains(&head) {
            return true;
        }
        if PROTECTED_FILE_PREFIXES
            .iter()
            .any(|prefix| head.starts_with(prefix))
        {
            return true;
        }
    }
    false
}

/// Fail-closed gate verifying an update overwrite manifest never touches protected user data,
/// absolute paths, `..` traversal, or empty entries.
pub fn assert_update_safe<'a, I>(relpaths: I) -> Result<(), UpdateProtectedError>
where
    I: IntoIterator<Item = &'a str>,
{
    let mut violations = Vec::new();
    for rel in relpaths {
        let norm = normalize_relpath(rel);
        if norm.is_empty() {
            violations.push("<空路径>".to_string());
            continue;
        }
        if is_absolute_relpath(&norm) {
            violations.push(format!("{rel}（绝对路径）"));
            continue;
        }
        if norm.split('/').any(|seg| seg == "..") {
            violations.push(format!("{rel}（含 .. 逃逸）"));
            continue;
        }
        if norm.contains([':', '\0']) || norm.split('/').any(|part| part.ends_with(['.', ' '])) {
            violations.push(format!("{rel}（路径含歧义）"));
            continue;
        }
        if is_protected_relpath(&norm) {
            violations.push(rel.to_string());
        }
    }
    if violations.is_empty() {
        Ok(())
    } else {
        Err(UpdateProtectedError { violations })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_saved_coordinates_are_ignored_without_signed_overflow() {
        let state = serde_json::json!({"x": i32::MIN, "y": 0, "width": 640, "height": 740});
        let panel: WizardWindowState = serde_json::from_value(state.clone()).unwrap();
        let pet: PetWindowState = serde_json::from_value(state).unwrap();
        assert!(panel.sanitized().is_none());
        assert!(pet.sanitized().is_none());
    }

    #[test]
    fn clamp_position_keeps_mostly_visible_and_clamps_offscreen_multi_monitor() {
        let monitors = vec![
            ScreenRect {
                x: 0,
                y: 0,
                width: 1920,
                height: 1040,
            },
            ScreenRect {
                x: 1920,
                y: 0,
                width: 1920,
                height: 1040,
            },
        ];

        // Partially touching taskbar (>50% visible: 220/320 = 68.75%) stays untouched
        assert_eq!(
            clamp_position_to_work_areas(1600, 820, 240, 320, &monitors),
            (1600, 820)
        );

        // Mostly below taskbar (<50% visible: 80/320 = 25%) clamps up into monitor 1
        assert_eq!(
            clamp_position_to_work_areas(1600, 960, 240, 320, &monitors),
            (1600, 1040 - 320)
        );

        // Completely offscreen (disconnected monitor at x=4500) clamps into monitor 2
        assert_eq!(
            clamp_position_to_work_areas(4500, 300, 240, 320, &monitors),
            (1920 + 1920 - 240, 300)
        );

        // Negative offscreen clamps into monitor 1
        assert_eq!(
            clamp_position_to_work_areas(-800, -400, 240, 320, &monitors),
            (0, 0)
        );
    }

    #[test]
    fn update_policy_blocks_protected_user_data_and_traversal() {
        for rel in [
            "config.v1.bak.json",
            "pet_window_state.json",
            "wizard_window_state.json",
            "_internal/./addons/x",
            "addons./x",
            "config.json:stream",
        ] {
            assert!(assert_update_safe([rel]).is_err(), "{rel}");
        }
        assert!(is_protected_relpath("config.json"));
        assert!(is_protected_relpath("_internal\\CONFIG.JSON"));
        assert!(is_protected_relpath("mea_memory.db-wal"));
        assert!(is_protected_relpath("voice_cache/upper/hi.wav"));
        assert!(is_protected_relpath("addons/custom/model.onnx"));
        assert!(!is_protected_relpath("meapet/assets/config.json"));
        assert!(!is_protected_relpath("meapet-desktop.exe"));

        assert!(assert_update_safe(["meapet-desktop.exe", "meapet-panel.exe"]).is_ok());
        assert!(assert_update_safe(["meapet-desktop.exe", "config.json"]).is_err());
        assert!(assert_update_safe(["../escape.txt"]).is_err());
        assert!(assert_update_safe(["C:\\Windows\\system32\\x.dll"]).is_err());
    }

    #[test]
    fn provider_presets_include_all_22_and_detect_urls() {
        let presets = builtin_provider_presets();
        assert_eq!(presets.len(), 22);
        assert_eq!(
            detect_preset_by_url("https://api.deepseek.com/v1")
                .unwrap()
                .id,
            "deepseek"
        );
        assert_eq!(
            detect_preset_by_url("http://127.0.0.1:11434").unwrap().id,
            "ollama"
        );
        assert!(PAID_CHANNEL_NOTICE.contains("官方Q群"));
        assert_eq!(ACQUISITION_CHANNELS[0].1, "1128485088");
        assert!(
            ACQUISITION_CHANNELS.contains(&("主干仓库", "https://github.com/suan-11/mea-pet-rs"))
        );
    }
}
