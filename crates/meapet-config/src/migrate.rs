//! Lossless v1 → v2 config migrator.
//!
//! Reads legacy Python `config.json` (no `schema_version` or `< 2`), preserves `$ENV_VAR`
//! / `${ENV_VAR}` placeholders verbatim, migrates legacy URLs (Hermes HTTP → WS, HTTP
//! endpoints mistakenly placed under `llm.agent` → `llm.direct`), and retains unknown
//! Phase 2 sections in `ConfigV2::extra`.

use std::collections::BTreeMap;

use serde_json::{Map, Value};
use url::Url;

use crate::{
    AgentConfig, AgentControlConfig, AudioConfig, BubbleDurationConfig, CharacterConfig,
    ClickFeedbackConfig, ConfigV2, DirectLlmConfig, DisplayConfig, Live2dConfig, LlmConfig,
    OneBotConfig, ReferenceAudioConfig, TlsConfig, TtsConfig, UiConfig, UpdateConfig, VisionConfig,
    VoiceInputConfig, WatcherConfig, SCHEMA_VERSION_V2,
};

/// Result of parsing or migrating a JSON config document.
#[derive(Clone, Debug)]
pub struct MigrationOutcome {
    pub config: ConfigV2,
    pub migrated_from_v1: bool,
    pub notes: Vec<String>,
}

/// Auto-detects the Direct LLM wire protocol from an API base URL.
pub fn infer_direct_protocol(api_base: &str) -> String {
    let lower = api_base.trim().to_ascii_lowercase();
    if lower.contains("anthropic") {
        return "anthropic_messages".to_string();
    }
    if let Ok(parsed) = Url::parse(&lower) {
        let port = parsed.port();
        let host = parsed.host_str().unwrap_or("");
        if port == Some(11434) || host.contains("ollama") {
            return "ollama_chat".to_string();
        }
    }
    "openai_chat".to_string()
}

fn str_field(obj: &Map<String, Value>, key: &str) -> Option<String> {
    obj.get(key)
        .and_then(Value::as_str)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn str_field_allow_empty(obj: &Map<String, Value>, key: &str) -> Option<String> {
    obj.get(key)
        .and_then(Value::as_str)
        .map(|s| s.trim().to_string())
}

fn bool_field(obj: &Map<String, Value>, key: &str) -> Option<bool> {
    obj.get(key).and_then(Value::as_bool)
}

fn u64_field(obj: &Map<String, Value>, key: &str) -> Option<u64> {
    obj.get(key).and_then(|v| {
        v.as_u64()
            .or_else(|| v.as_i64().and_then(|i| (i >= 0).then_some(i as u64)))
            .or_else(|| {
                v.as_f64()
                    .and_then(|f| (f >= 0.0).then_some(f.round() as u64))
            })
    })
}

fn f64_field(obj: &Map<String, Value>, key: &str) -> Option<f64> {
    obj.get(key).and_then(Value::as_f64)
}

fn normalize_gsv_ref_lang(raw: &str) -> String {
    let lowered = raw.trim().to_ascii_lowercase();
    match lowered.as_str() {
        "jp" | "ja" | "jpn" | "japanese" | "日文" | "日语" => "jp".to_string(),
        "zh" | "cn" | "zh-cn" | "zh_cn" | "chinese" | "中文" | "汉语" => "zh".to_string(),
        "en" | "eng" | "english" | "英文" | "英语" => "en".to_string(),
        other => other.to_string(),
    }
}

/// Parses a JSON value as either `ConfigV2` directly or migrates it losslessly from v1.
pub fn parse_or_migrate_value(value: Value) -> Result<MigrationOutcome, String> {
    let Some(root) = value.as_object() else {
        return Err("config root must be a JSON object".to_string());
    };

    let schema_version = root
        .get("schema_version")
        .and_then(Value::as_u64)
        .unwrap_or(1);

    if schema_version >= SCHEMA_VERSION_V2 as u64 {
        let mut config: ConfigV2 = serde_json::from_value(Value::Object(root.clone()))
            .map_err(|e| format!("failed to parse ConfigV2: {e}"))?;
        let direct = &mut config.llm.direct;
        if !direct.reply_limit_v2 && direct.max_tokens == 2048 {
            direct.max_tokens = crate::MODEL_REPLY_MAX_TOKENS;
        }
        direct.reply_limit_v2 = true;
        for model in &mut config.model_router.models {
            model.refresh_auto_context();
            if model.billing == crate::router::Billing::Unknown {
                model.billing = if crate::router::loopback(&model.api_base)
                    && !model.model.to_ascii_lowercase().contains("cloud")
                {
                    crate::router::Billing::Local
                } else {
                    crate::router::Billing::PayAsYouGo
                };
            }
        }
        config.onebot.normalize_limits();
        if matches!(config.tts.engine.as_str(), "vits" | "vits_subprocess") {
            config.tts.engine = "vits_onnx".into();
        }
        return Ok(MigrationOutcome {
            config,
            migrated_from_v1: false,
            notes: Vec::new(),
        });
    }

    let mut cfg = ConfigV2::default();
    let mut notes = Vec::new();
    notes.push(format!(
        "migrated config from schema v{schema_version} to v{SCHEMA_VERSION_V2}"
    ));

    // --- llm ---
    if let Some(llm_obj) = root.get("llm").and_then(Value::as_object) {
        let mut llm = LlmConfig {
            context_window: u64_field(llm_obj, "context_window")
                .or_else(|| u64_field(llm_obj, "max_context_tokens"))
                .and_then(|n| u32::try_from(n).ok()),
            ..Default::default()
        };
        if let Some(mode) = str_field(llm_obj, "mode") {
            let lower = mode.to_ascii_lowercase();
            llm.mode = if lower == "agent" {
                "agent".to_string()
            } else {
                "direct".to_string()
            };
        }

        // Legacy top-level direct fallbacks
        let mut direct = DirectLlmConfig::default();
        if let Some(base) = str_field(llm_obj, "api_base").or_else(|| str_field(llm_obj, "host")) {
            direct.api_base = base;
        }
        if let Some(model) = str_field(llm_obj, "model") {
            direct.model = model;
        }
        if let Some(key) = str_field_allow_empty(llm_obj, "api_key") {
            direct.api_key = key;
        }
        if let Some(temp) = f64_field(llm_obj, "temperature") {
            direct.temperature = temp.clamp(0.0, 2.0);
        }
        if let Some(max_tok) = u64_field(llm_obj, "max_tokens") {
            direct.max_tokens = max_tok.clamp(1, crate::MODEL_REPLY_MAX_TOKENS as u64) as u32;
        }

        if let Some(d_obj) = llm_obj.get("direct").and_then(Value::as_object) {
            if let Some(base) = str_field(d_obj, "api_base").or_else(|| str_field(d_obj, "host")) {
                direct.api_base = base;
            }
            if let Some(proto) = str_field(d_obj, "protocol") {
                direct.protocol = proto.to_ascii_lowercase();
            } else {
                direct.protocol = infer_direct_protocol(&direct.api_base);
            }
            if let Some(model) = str_field(d_obj, "model") {
                direct.model = model;
            }
            if let Some(key) = str_field_allow_empty(d_obj, "api_key") {
                direct.api_key = key;
            }
            if let Some(temp) = f64_field(d_obj, "temperature") {
                direct.temperature = temp.clamp(0.0, 2.0);
            }
            if let Some(max_tok) = u64_field(d_obj, "max_tokens") {
                direct.max_tokens = max_tok.clamp(1, crate::MODEL_REPLY_MAX_TOKENS as u64) as u32;
            }
            if let Some(timeout) = u64_field(d_obj, "timeout_seconds") {
                direct.timeout_seconds = timeout.clamp(1, crate::MODEL_REPLY_MAX_SECONDS);
            }
        } else {
            direct.protocol = infer_direct_protocol(&direct.api_base);
        }

        let mut agent = AgentConfig::default();
        if let Some(a_obj) = llm_obj.get("agent").and_then(Value::as_object) {
            if let Some(kind) = str_field(a_obj, "kind") {
                agent.kind = kind.to_ascii_lowercase();
            }
            if let Some(base_url) = str_field(a_obj, "base_url") {
                let lower = base_url.to_ascii_lowercase();
                if lower.starts_with("http://127.0.0.1:8642")
                    || lower.starts_with("http://localhost:8642")
                {
                    agent.base_url = "ws://127.0.0.1:9119/api/ws".to_string();
                    notes.push(
                        "migrated legacy Hermes HTTP 8642 URL to ws://127.0.0.1:9119/api/ws"
                            .to_string(),
                    );
                } else if lower.starts_with("http://") || lower.starts_with("https://") {
                    // HTTP model URL previously placed in llm.agent → move to llm.direct
                    direct.api_base = base_url;
                    direct.protocol = infer_direct_protocol(&direct.api_base);
                    if let Some(m) = str_field(a_obj, "model") {
                        direct.model = m;
                    }
                    if let Some(tok) = str_field(a_obj, "auth_token") {
                        if direct.api_key.is_empty() {
                            direct.api_key = tok;
                        }
                    }
                    llm.mode = "direct".to_string();
                    notes.push("migrated HTTP llm.agent endpoint into llm.direct".to_string());
                } else {
                    agent.base_url = base_url;
                }
            }
            if let Some(tok) = str_field_allow_empty(a_obj, "auth_token") {
                agent.auth_token = tok;
            }
            if let Some(model) = str_field_allow_empty(a_obj, "model") {
                agent.model = model;
            }
            if let Some(did) = str_field_allow_empty(a_obj, "device_id") {
                agent.device_id = did;
            }
            if let Some(sid) = str_field_allow_empty(a_obj, "session_id") {
                agent.session_id = sid;
            }
            if let Some(skey) = str_field_allow_empty(a_obj, "session_key") {
                agent.session_key = skey;
            }
            if let Some(rsid) = str_field_allow_empty(a_obj, "remote_session_id") {
                agent.remote_session_id = rsid;
            }
            if let Some(ipath) = str_field_allow_empty(a_obj, "identity_path") {
                agent.identity_path = ipath;
            }
            if let Some(turns) = u64_field(a_obj, "history_turns") {
                agent.history_turns = (turns as usize).min(100);
            }
            if let Some(timeout) = u64_field(a_obj, "timeout_seconds") {
                agent.timeout_seconds = timeout.clamp(5, 600);
            }
            if let Some(allow) = bool_field(a_obj, "allow_insecure_ws") {
                agent.allow_insecure_ws = allow;
            }
            if let Some(ext) = a_obj.get("extensions").and_then(Value::as_object) {
                agent.extensions = ext.clone();
            }
            if let Some(tls_obj) = a_obj.get("tls").and_then(Value::as_object) {
                agent.tls = TlsConfig {
                    verify: bool_field(tls_obj, "verify").unwrap_or(true),
                    ca_file: str_field_allow_empty(tls_obj, "ca_file").unwrap_or_default(),
                };
            }
        }

        llm.direct = direct;
        llm.agent = agent;
        cfg.llm = llm;
    }

    // --- agent_control (Companion MCP) ---
    if let Some(ac_obj) = root.get("agent_control").and_then(Value::as_object) {
        let mut ac = AgentControlConfig::default();
        if let Some(v) = bool_field(ac_obj, "enabled") {
            ac.enabled = v;
        }
        if let Some(v) = str_field(ac_obj, "listen_host") {
            ac.listen_host = v;
        }
        if let Some(v) = u64_field(ac_obj, "port") {
            ac.port = (v as u16).max(1);
        }
        if let Some(v) = str_field(ac_obj, "allowed_agent_ip") {
            ac.allowed_agent_ip = v;
        }
        if let Some(v) = str_field_allow_empty(ac_obj, "auth_token") {
            ac.auth_token = v;
        }
        if let Some(v) = bool_field(ac_obj, "allow_insecure_http") {
            ac.allow_insecure_http = v;
        }
        if let Some(v) = str_field_allow_empty(ac_obj, "cert_file") {
            ac.cert_file = v;
        }
        if let Some(v) = str_field_allow_empty(ac_obj, "key_file") {
            ac.key_file = v;
        }
        if let Some(v) = str_field_allow_empty(ac_obj, "ca_file") {
            ac.ca_file = v;
        }
        cfg.agent_control = ac;
    }

    // --- audio ---
    if let Some(audio_obj) = root.get("audio").and_then(Value::as_object) {
        let mut audio = AudioConfig::default();
        if let Some(v) = u64_field(audio_obj, "sfx_volume_percent") {
            audio.sfx_volume_percent = (v as u8).min(100);
        }
        if let Some(v) = u64_field(audio_obj, "tts_volume_percent") {
            audio.tts_volume_percent = (v as u8).min(100);
        }
        cfg.audio = audio;
    }
    if let Some(vi_obj) = root.get("voice_input").and_then(Value::as_object) {
        if let Some(tail) = u64_field(vi_obj, "echo_gate_tail_ms") {
            cfg.audio.echo_gate_tail_ms = tail.clamp(50, 2000);
        }
    }

    // --- ui ---
    if let Some(ui_obj) = root.get("ui").and_then(Value::as_object) {
        let mut ui = UiConfig::default();
        if let Some(v) = bool_field(ui_obj, "first_run_hint_shown") {
            ui.first_run_hint_shown = v;
        }
        if let Some(v) = u64_field(ui_obj, "timeline_turns") {
            ui.timeline_turns = (v as usize).min(100);
        }
        if let Some(v) = str_field(ui_obj, "theme") {
            ui.theme = v;
        }
        if let Some(v) = str_field(ui_obj, "text_color") {
            ui.text_color = v;
        }
        cfg.ui = ui;
    }

    // --- tts ---
    if let Some(tts_obj) = root.get("tts").and_then(Value::as_object) {
        let mut tts = TtsConfig::default();
        if let Some(v) = str_field(tts_obj, "engine") {
            let lowered = v.to_ascii_lowercase();
            tts.engine = match lowered.as_str() {
                "mimo" => "mimo".to_string(),
                "onnx" | "onnx_local" | "sherpa" | "sherpa_onnx" => "sherpa_onnx".to_string(),
                "gpt_sovits" | "gsv" => "gpt_sovits".to_string(),
                "vits" | "vits_subprocess" => "vits_onnx".to_string(),
                "disabled" | "none" | "off" => "disabled".to_string(),
                other => other.to_string(),
            };
        }
        if let Some(v) = bool_field(tts_obj, "enabled") {
            tts.enabled = v;
        }
        // meapet/config/store.py always normalizes this obsolete switch to
        // true. Importing a stale false value used to silence all TTS.
        tts.sync_with_audio = true;
        // Legacy desktop/chat_flow.py enabled sentence playback unless
        // explicitly disabled. Leave the native v2 default unchanged.
        tts.sentence_streaming = bool_field(tts_obj, "sentence_streaming").unwrap_or(true);
        if let Some(v) = str_field(tts_obj, "voice_lang") {
            tts.voice_lang = v;
        }
        if let Some(v) = str_field_allow_empty(tts_obj, "api_key") {
            tts.api_key = v;
        }
        if let Some(v) = str_field(tts_obj, "api_base") {
            tts.api_base = v;
        }
        if let Some(v) = str_field(tts_obj, "model") {
            tts.model = v;
        }
        if let Some(v) = str_field(tts_obj, "voice") {
            tts.voice = v;
        }
        if let Some(v) = str_field_allow_empty(tts_obj, "style") {
            tts.style = v;
        }
        if let Some(v) = bool_field(tts_obj, "voice_clone") {
            tts.voice_clone = v;
        }
        if let Some(v) = str_field_allow_empty(tts_obj, "clone_ref") {
            tts.clone_ref = v;
        }
        if let Some(v) = str_field_allow_empty(tts_obj, "clone_dir") {
            tts.clone_dir = v;
        }
        if let Some(v) = str_field_allow_empty(tts_obj, "onnx_model_dir") {
            tts.onnx_model_dir = v;
        }
        if let Some(v) = tts_obj.get("onnx_speaker") {
            tts.onnx_speaker = crate::read_onnx_speaker(v).map_err(|e| e.to_string())?;
        }
        if let Some(v) = tts_obj.get("onnx_speed") {
            tts.onnx_speed = crate::read_onnx_speed(v).map_err(|e| e.to_string())?;
        }
        if let Some(v) = tts_obj.get("onnx_num_threads") {
            tts.onnx_num_threads = crate::read_onnx_threads(v).map_err(|e| e.to_string())?;
        }
        if let Some(v) = str_field(tts_obj, "vits_model_dir") {
            tts.vits_model_dir = v;
        }
        if let Some(v) = str_field_allow_empty(tts_obj, "vits_model") {
            tts.vits_model = v;
        }
        if let Some(v) = str_field_allow_empty(tts_obj, "vits_config") {
            tts.vits_config = v;
        }
        if let Some(v) = str_field_allow_empty(tts_obj, "vits_speaker") {
            tts.vits_speaker = v;
        }
        if let Some(v) =
            u64_field(tts_obj, "gsv_timeout_seconds").or_else(|| u64_field(tts_obj, "timeout"))
        {
            tts.gsv_timeout_seconds = v.clamp(10, 600);
        }
        if let Some(v) = u64_field(tts_obj, "gsv_top_k").or_else(|| u64_field(tts_obj, "top_k")) {
            tts.gsv_top_k = v.clamp(1, 1024) as u32;
        }
        if let Some(v) = f64_field(tts_obj, "gsv_top_p").or_else(|| f64_field(tts_obj, "top_p")) {
            tts.gsv_top_p = v.clamp(0.01, 1.0) as f32;
        }
        if let Some(v) =
            f64_field(tts_obj, "gsv_temperature").or_else(|| f64_field(tts_obj, "temperature"))
        {
            tts.gsv_temperature = v.clamp(0.01, 2.0) as f32;
        }
        if let Some(v) = f64_field(tts_obj, "gsv_speed").or_else(|| f64_field(tts_obj, "speed")) {
            tts.gsv_speed = v.clamp(0.5, 2.0) as f32;
        }
        if let Some(v) = str_field_allow_empty(tts_obj, "gsv_root") {
            tts.gsv_root = v;
        }
        tts.gsv_ref_wav = str_field(tts_obj, "gsv_ref_wav").unwrap_or_default();
        tts.gsv_ref_lang = str_field(tts_obj, "gsv_ref_lang").unwrap_or_default();
        tts.gsv_ref_dir = str_field(tts_obj, "gsv_ref_dir")
            .or_else(|| str_field(tts_obj, "ref_dir"))
            .unwrap_or_default();
        let legacy_weight = |dir: &str, file: &str| {
            let name = str_field(tts_obj, file)?;
            let base = str_field(tts_obj, dir).unwrap_or_default();
            Some(std::path::Path::new(&base).join(name).display().to_string())
        };
        if let Some(v) = str_field_allow_empty(tts_obj, "gsv_gpt_path")
            .or_else(|| str_field_allow_empty(tts_obj, "gpt_path"))
            .or_else(|| legacy_weight("gpt_weights_dir", "gpt_model"))
        {
            tts.gsv_gpt_path = v;
        }
        if let Some(v) = str_field_allow_empty(tts_obj, "gsv_sovits_path")
            .or_else(|| str_field_allow_empty(tts_obj, "sovits_path"))
            .or_else(|| legacy_weight("sovits_weights_dir", "sovits_model"))
        {
            tts.gsv_sovits_path = v;
        }
        if let Some(v) = bool_field(tts_obj, "prefer_model_target_lang")
            .or_else(|| bool_field(tts_obj, "prefer_model_voice_translation"))
        {
            tts.translation.prefer_model_target_lang = v;
        }
        if let Some(v) = bool_field(tts_obj, "translate_when_unsupported") {
            tts.translation.translate_when_unsupported = v;
        }
        if let Some(refs) = tts_obj.get("reference_audios").and_then(Value::as_object) {
            let mut map = BTreeMap::new();
            for (lang, val) in refs {
                let norm_lang = normalize_gsv_ref_lang(lang);
                if let Some(path) = val.as_str() {
                    map.insert(
                        norm_lang,
                        ReferenceAudioConfig {
                            path: path.trim().to_string(),
                            text: String::new(),
                        },
                    );
                } else if let Some(obj) = val.as_object() {
                    map.insert(
                        norm_lang,
                        ReferenceAudioConfig {
                            path: str_field_allow_empty(obj, "path").unwrap_or_default(),
                            text: str_field_allow_empty(obj, "text").unwrap_or_default(),
                        },
                    );
                }
            }
            if !map.is_empty() {
                tts.reference_audios = map;
            }
        }
        cfg.tts = tts;
    }

    // --- display ---
    if let Some(disp_obj) = root.get("display").and_then(Value::as_object) {
        let mut disp = DisplayConfig::default();
        if let Some(v) = f64_field(disp_obj, "scale") {
            disp.scale = (v as f32).clamp(0.2, 3.0);
        }
        if let Some(v) = u64_field(disp_obj, "fps") {
            disp.fps = (v as u32).clamp(10, 120);
        }
        if let Some(v) = f64_field(disp_obj, "size_factor") {
            disp.size_factor = (v as f32).clamp(0.3, 3.0);
        }
        if let Some(v) = f64_field(disp_obj, "font_scale") {
            disp.font_scale = (v as f32).clamp(0.8, 1.5);
        }
        if let Some(v) = bool_field(disp_obj, "reduced_motion") {
            disp.reduced_motion = v;
        }
        cfg.display = disp;
    }

    // --- character & sprite_dir ---
    let mut character = CharacterConfig::default();
    if let Some(char_obj) = root.get("character").and_then(Value::as_object) {
        if let Some(v) = str_field(char_obj, "name") {
            character.name = v;
        }
        if let Some(v) = str_field(char_obj, "default_outfit") {
            character.default_outfit = v;
        }
        if let Some(v) = str_field(char_obj, "default_direction") {
            character.default_direction = v;
        }
    }
    if let Some(sd) = str_field(root, "sprite_dir") {
        character.sprite_dir = sd;
    }
    cfg.character = character;

    // --- live2d ---
    if let Some(l2d_obj) = root.get("live2d").and_then(Value::as_object) {
        let mut l2d = Live2dConfig {
            viewport: crate::Live2dViewport::parse(&root["live2d"], true),
            ..Default::default()
        };
        if let Some(v) = bool_field(l2d_obj, "enabled") {
            l2d.enabled = v;
        }
        if let Some(v) = str_field_allow_empty(l2d_obj, "model_dir") {
            l2d.model_dir = v;
        }
        if let Some(v) = f64_field(l2d_obj, "scale") {
            // Legacy scale is relative to the 7000px source canvas. The Rust
            // viewport already fits that canvas into the desktop window.
            l2d.scale = (v as f32 / 0.15).clamp(0.3, 3.0);
        }
        cfg.live2d = l2d;
    }

    // --- bubble_duration_ms ---
    if let Some(b_obj) = root.get("bubble_duration_ms").and_then(Value::as_object) {
        let mut bd = BubbleDurationConfig::default();
        if let Some(v) = u64_field(b_obj, "default") {
            bd.default = v;
        }
        if let Some(v) = u64_field(b_obj, "reply") {
            bd.reply = v;
        }
        if let Some(v) = u64_field(b_obj, "watch") {
            bd.watch = v;
        }
        if let Some(v) = u64_field(b_obj, "interaction") {
            bd.interaction = v;
        }
        if let Some(v) = u64_field(b_obj, "thinking") {
            bd.thinking = v;
        }
        cfg.bubble_duration_ms = bd;
    }

    // --- vision & watcher ---
    let mut vision = VisionConfig::default();
    if let Some(v_obj) = root.get("vision").and_then(Value::as_object) {
        if let Some(v) = bool_field(v_obj, "enabled") {
            vision.enabled = v;
        }
        if let Some(v) = str_field(v_obj, "mode") {
            let lower = v.to_ascii_lowercase();
            vision.mode = match lower.as_str() {
                "inherit" | "relay" => lower,
                _ => "disabled".to_string(),
            };
        }
        if let Some(v) = bool_field(v_obj, "main_model_supports_images") {
            vision.main_model_supports_images = v;
        }
        if let Some(v) = str_field_allow_empty(v_obj, "backend") {
            vision.backend = v.to_ascii_lowercase();
        }
        if let Some(v) = str_field_allow_empty(v_obj, "model") {
            vision.model = v;
        }
        if let Some(v) = str_field(v_obj, "api_base").or_else(|| str_field(v_obj, "host")) {
            vision.api_base = v;
        }
        if let Some(v) = str_field_allow_empty(v_obj, "api_key") {
            vision.api_key = v;
        }
        if let Some(v) = bool_field(v_obj, "allow_cloud") {
            vision.allow_cloud = v;
        }
        if let Some(v) = str_field(v_obj, "default_scope") {
            vision.default_scope = v.to_ascii_lowercase();
        }
    }
    let mut watcher = WatcherConfig::default();
    if let Some(w_obj) = root.get("watcher").and_then(Value::as_object) {
        if let Some(v) = bool_field(w_obj, "enabled") {
            watcher.enabled = v;
        }
        if let Some(interval) = w_obj.get("interval").and_then(Value::as_object) {
            if let Some(v) = u64_field(interval, "min_ms") {
                watcher.min_interval_ms = v.max(10_000);
            }
            if let Some(v) = u64_field(interval, "max_ms") {
                watcher.max_interval_ms = v.max(watcher.min_interval_ms);
            }
        }
        if let Some(v) = bool_field(w_obj, "allow_cloud") {
            vision.allow_cloud = v;
        }
        if let Some(cap) = w_obj.get("capture").and_then(Value::as_object) {
            if let Some(scope) = str_field(cap, "scope") {
                vision.default_scope = scope.to_ascii_lowercase();
            }
        }
    }
    cfg.vision = vision;
    cfg.watcher = watcher;

    if let Some(cf_val) = root.get("click_feedback") {
        if let Ok(cf) = serde_json::from_value::<ClickFeedbackConfig>(cf_val.clone()) {
            cfg.click_feedback = cf;
        }
    }

    if let Some(up_val) = root.get("update") {
        if let Ok(up) = serde_json::from_value::<UpdateConfig>(up_val.clone()) {
            cfg.update = up;
        }
    }

    // --- voice_input ---
    let mut voice_input = VoiceInputConfig::default();
    if let Some(vi_obj) = root.get("voice_input").and_then(Value::as_object) {
        if let Some(v) = bool_field(vi_obj, "enabled") {
            voice_input.enabled = v;
        }
        if let Some(v) = str_field(vi_obj, "language") {
            voice_input.language = v;
        }
        if let Some(v) = bool_field(vi_obj, "auto_send") {
            voice_input.auto_send = v;
        }
        if let Some(precision) = str_field(vi_obj, "precision") {
            voice_input.asr.precision = match precision.to_ascii_lowercase().as_str() {
                "fp32" => "fp32",
                _ => "int8",
            }
            .to_string();
        }
        if let Some(name) = str_field(vi_obj, "input_device_name") {
            voice_input.input_device_name = name;
        } else if let Some(index) = vi_obj.get("input_device_index").and_then(|v| {
            v.as_u64()
                .and_then(|n| u32::try_from(n).ok())
                .or_else(|| v.as_str()?.trim().parse::<u32>().ok())
        }) {
            voice_input.input_device_index = Some(index);
            notes.push(format!(
                "原版麦克风编号 {index} 需在语音设置中重新选择设备。"
            ));
        }
        if let Some(v) = str_field(vi_obj, "mode") {
            let lower = v.to_ascii_lowercase();
            voice_input.mode = if lower == "hands_free" {
                "hands_free".to_string()
            } else {
                "toggle".to_string()
            };
        }
        if let Some(v) = str_field_allow_empty(vi_obj, "ptt_hotkey") {
            voice_input.ptt_hotkey = v;
        }
        if let Some(v) = u64_field(vi_obj, "echo_gate_tail_ms") {
            voice_input.echo_gate_tail_ms = v.clamp(50, 2000);
        }
        if let Some(vad_obj) = vi_obj.get("vad").and_then(Value::as_object) {
            if let Some(v) = str_field_allow_empty(vad_obj, "model_path") {
                voice_input.vad.model_path = v;
            }
            if let Some(v) = f64_field(vad_obj, "threshold") {
                voice_input.vad.threshold = (v as f32).clamp(0.05, 0.99);
            }
            if let Some(v) = f64_field(vad_obj, "min_silence_duration") {
                voice_input.vad.min_silence_duration = (v as f32).clamp(0.05, 10.0);
            }
            if let Some(v) = f64_field(vad_obj, "min_speech_duration") {
                voice_input.vad.min_speech_duration = (v as f32).clamp(0.05, 10.0);
            }
            if let Some(v) = f64_field(vad_obj, "max_speech_duration") {
                voice_input.vad.max_speech_duration = (v as f32).clamp(1.0, 120.0);
            }
        }
        if let Some(ww_obj) = vi_obj.get("wake_word").and_then(Value::as_object) {
            if let Some(v) = bool_field(ww_obj, "enabled") {
                voice_input.wake_word.enabled = v;
            }
            if let Some(v) = str_field_allow_empty(ww_obj, "model_dir") {
                voice_input.wake_word.model_dir = v;
            }
            if let Some(v) = str_field_allow_empty(ww_obj, "keywords_file") {
                voice_input.wake_word.keywords_file = v;
            }
        }
    }
    cfg.voice_input = voice_input;

    // --- onebot ---
    if let Some(ob_val) = root.get("onebot") {
        if let Ok(mut ob) = serde_json::from_value::<OneBotConfig>(ob_val.clone()) {
            let mode = ob.reply_mode.trim().to_ascii_lowercase();
            ob.reply_mode = match mode.as_str() {
                "pet" | "hub" | "both" => mode,
                _ => "pet".to_string(),
            };
            ob.normalize_limits();
            ob.self_ids.sort_unstable();
            ob.self_ids.dedup();
            ob.allow.users.sort_unstable();
            ob.allow.users.dedup();
            ob.allow.group_ids.sort_unstable();
            ob.allow.group_ids.dedup();
            cfg.onebot = ob;
        }
    }

    // Preserve unknown/future top-level sections losslessly in `extra`.
    const CONSUMED_KEYS: &[&str] = &[
        "schema_version",
        "llm",
        "agent_control",
        "audio",
        "ui",
        "tts",
        "display",
        "character",
        "sprite_dir",
        "live2d",
        "bubble_duration_ms",
        "vision",
        "watcher",
        "click_feedback",
        "update",
        "voice_input",
        "onebot",
    ];
    for (k, v) in root {
        if !CONSUMED_KEYS.contains(&k.as_str()) {
            cfg.extra.insert(k.clone(), v.clone());
        }
    }

    for model in &mut cfg.model_router.models {
        model.refresh_auto_context();
        if model.billing == crate::router::Billing::Unknown {
            model.billing = if crate::router::loopback(&model.api_base)
                && !model.model.to_ascii_lowercase().contains("cloud")
            {
                crate::router::Billing::Local
            } else {
                crate::router::Billing::PayAsYouGo
            };
        }
    }

    Ok(MigrationOutcome {
        config: cfg,
        migrated_from_v1: true,
        notes,
    })
}
