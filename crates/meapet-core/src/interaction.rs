//! Headless Phase 3A body-zone pet interaction engine (`upper` / `lower_left` / `lower_right`).
//!
//! Strictly UI-free: resolves pre-recorded `interaction_voices/{zone}/*.wav` clips (preferring
//! writable `voice_cache_dir/{zone}` overrides), extracts bubble captions from filenames
//! (`jp_别摸了.wav` -> `"别摸了"`), enforces cooldown throttling, respects `EchoGate`, and falls
//! back cleanly to built-in zone reactions when no external WAV assets are installed.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use meapet_audio::{bubble_duration_ms, parse_wav_duration_ms};
use meapet_config::ClickFeedbackConfig;

/// Logical body zone hit on opaque pet pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BodyZone {
    Upper,
    LowerLeft,
    LowerRight,
}

impl BodyZone {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "upper" | "head" | "top" => BodyZone::Upper,
            "lower_left" | "left" => BodyZone::LowerLeft,
            "lower_right" | "right" => BodyZone::LowerRight,
            _ => BodyZone::Upper,
        }
    }

    pub const fn dir_name(self) -> &'static str {
        match self {
            BodyZone::Upper => "upper",
            BodyZone::LowerLeft => "lower_left",
            BodyZone::LowerRight => "lower_right",
        }
    }

    pub const fn motion_group(self) -> &'static str {
        match self {
            BodyZone::Upper => "Idle",
            BodyZone::LowerLeft | BodyZone::LowerRight => "Angry",
        }
    }
}

/// Extracts human-readable bubble text from an interaction clip filename (`jp_别摸了.wav` -> `"别摸了"`).
pub fn extract_text_from_filename(file_name: &str) -> String {
    let stem = file_name
        .rsplit_once('.')
        .map(|(s, _)| s)
        .unwrap_or(file_name);
    match stem.split_once('_') {
        Some((_, rest)) if !rest.trim().is_empty() => rest.trim().to_string(),
        _ => stem.trim().to_string(),
    }
}

/// Result produced by a body-zone click/pat interaction.
#[derive(Clone, Debug)]
pub struct InteractionOutcome {
    pub zone: BodyZone,
    pub display_text: String,
    pub mood: String,
    pub motion_group: String,
    pub motion_index: i32,
    pub wav_bytes: Option<Vec<u8>>,
    pub bubble_duration_ms: u64,
}

// A tap can animate immediately. Dialogue is generated separately by
// the host; an unavailable model must never substitute a recorded line.
const UPPER_MOODS: &[&str] = &["annoyed", "curious", "melancholy", "shy"];
const LOWER_LEFT_MOODS: &[&str] = &["annoyed", "shy", "curious"];
const LOWER_RIGHT_MOODS: &[&str] = &["annoyed", "angry", "curious"];

/// Stateful cooldown-protected body-zone interaction engine.
pub struct PetInteractionEngine {
    last_trigger: Mutex<Option<Instant>>,
    counter: AtomicU64,
}

impl Default for PetInteractionEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl PetInteractionEngine {
    pub fn new() -> Self {
        Self {
            last_trigger: Mutex::new(None),
            counter: AtomicU64::new(0),
        }
    }

    /// Evaluates a body-zone click. Returns `None` if disabled or within cooldown.
    pub fn trigger(
        &self,
        zone: BodyZone,
        cfg: &ClickFeedbackConfig,
        base_dir: Option<&Path>,
        interaction_bubble_ms: u64,
    ) -> Option<InteractionOutcome> {
        self.trigger_at(zone, cfg, base_dir, interaction_bubble_ms, Instant::now())
    }

    /// Deterministic testable variant taking an explicit `Instant`.
    pub fn trigger_at(
        &self,
        zone: BodyZone,
        cfg: &ClickFeedbackConfig,
        base_dir: Option<&Path>,
        interaction_bubble_ms: u64,
        now: Instant,
    ) -> Option<InteractionOutcome> {
        if !cfg.enabled {
            return None;
        }
        let cooldown = Duration::from_millis(cfg.cooldown_ms);
        {
            let mut last = self.last_trigger.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(prev) = *last {
                if now.saturating_duration_since(prev) < cooldown {
                    return None;
                }
            }
            *last = Some(now);
        }

        let seq = self.counter.fetch_add(1, Ordering::Relaxed) as usize;
        let min_bubble = interaction_bubble_ms.max(1500);

        let reaction =
            base_dir.and_then(|dir| meapet_addons::matching_reaction(dir, zone.dir_name(), seq));
        let preferred = matches!(reaction, Some((_, true)));
        let clip = if preferred {
            None
        } else {
            pick_zone_audio_clip(zone, cfg, base_dir, seq)
        };
        if let Some((clip_path, text)) = clip {
            if let Ok(wav_bytes) = fs::read(&clip_path) {
                let audio_ms = parse_wav_duration_ms(&wav_bytes).unwrap_or(0);
                let bubble_duration_ms = bubble_duration_ms(audio_ms, min_bubble);
                return Some(InteractionOutcome {
                    zone,
                    display_text: text,
                    mood: "neutral".to_string(),
                    motion_group: zone.motion_group().to_string(),
                    motion_index: 0,
                    wav_bytes: Some(wav_bytes),
                    bubble_duration_ms,
                });
            }
        }

        let pool = match zone {
            BodyZone::Upper => UPPER_MOODS,
            BodyZone::LowerLeft => LOWER_LEFT_MOODS,
            BodyZone::LowerRight => LOWER_RIGHT_MOODS,
        };
        let mood = pool[seq % pool.len()];
        // Never pair a plugin line with the recording of a different caption.
        let (display_text, mood) = match reaction {
            Some((r, _)) => (r.text, r.mood),
            None => (String::new(), mood.to_string()),
        };
        Some(InteractionOutcome {
            zone,
            display_text,
            mood,
            motion_group: zone.motion_group().to_string(),
            motion_index: 0,
            wav_bytes: None,
            bubble_duration_ms: min_bubble,
        })
    }
}

fn resolve_dir(raw: &str, base_dir: Option<&Path>) -> Option<PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let p = PathBuf::from(trimmed);
    if p.is_absolute() {
        Some(p)
    } else if let Some(base) = base_dir {
        Some(base.join(p))
    } else {
        Some(p)
    }
}

fn pick_zone_audio_clip(
    zone: BodyZone,
    cfg: &ClickFeedbackConfig,
    base_dir: Option<&Path>,
    seed: usize,
) -> Option<(PathBuf, String)> {
    let rel = zone.dir_name();
    let mut dirs = Vec::new();
    dirs.push(cache_root(cfg, base_dir).join(rel));
    if let Some(voices) = resolve_dir(&cfg.interaction_voices_dir, base_dir) {
        dirs.push(voices.join(rel));
    }

    if Path::new(&cfg.interaction_voices_dir) == Path::new("./interaction_voices") {
        if let Some(exe) = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(Path::to_owned))
        {
            dirs.push(exe.join("interaction_voices").join(rel));
        }
    }
    for dir in dirs {
        if !dir.is_dir() {
            continue;
        }
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        let mut wavs: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.is_file()
                    && p.extension()
                        .and_then(|ext| ext.to_str())
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("wav"))
            })
            .collect();
        wavs.sort();
        if !wavs.is_empty() {
            let chosen = &wavs[seed % wavs.len()];
            let fname = chosen
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("clip.wav");
            let caption = extract_text_from_filename(fname);
            return Some((chosen.clone(), caption));
        }
    }
    None
}

fn cache_root(cfg: &ClickFeedbackConfig, base: Option<&Path>) -> PathBuf {
    resolve_dir(&cfg.voice_cache_dir, base)
        .unwrap_or_else(|| base.unwrap_or(Path::new(".")).join("voice_cache"))
}

const REACTIONS: &[(&str, &str)] = &[
    ("……别摸我头发。", "……髪を触らないで。"),
    ("……有事吗？", "……何か用？"),
    ("哼。", "ふん。"),
    ("别摸了……", "もう触らないで……"),
    ("尾巴……不许碰喵！！", "しっぽ……触るなニャ！！"),
    ("……你想死一次吗？", "……一回死んでみる？"),
    ("变态。", "変態。"),
    (
        "……尾巴是很敏感的不知道吗。",
        "……しっぽは敏感なんだ、知らないのか。",
    ),
];

fn cache_name(lang: &str, caption: &str) -> String {
    use sha2::{Digest, Sha256};
    let key = format!("{:x}", Sha256::digest(caption.trim().as_bytes()));
    format!("{lang}_{}.wav", &key[..24])
}

pub(super) fn attach_cache(
    outcome: &mut InteractionOutcome,
    cfg: &meapet_config::ConfigV2,
    base: Option<&Path>,
) {
    if outcome.wav_bytes.is_some() {
        return;
    }
    let root = cache_root(&cfg.click_feedback, base);
    let lang = meapet_protocol::canonical_tts_language(&cfg.tts.voice_lang);
    let legacy = outcome
        .display_text
        .replace("……", "")
        .replace(['（', '）'], "")
        .replace(' ', "_");
    for prefix in [lang.as_str(), "jp"] {
        if !matches!(prefix, "zh" | "jp" | "en") {
            continue;
        }
        let mut names = vec![cache_name(prefix, &outcome.display_text)];
        if !legacy.is_empty() && !legacy.contains(['/', '\\', ':']) {
            names.push(format!("{prefix}_{legacy}.wav"));
        }
        for name in names {
            let Ok(wav) = fs::read(root.join(name)) else {
                continue;
            };
            if let Ok(ms) = parse_wav_duration_ms(&wav) {
                outcome.bubble_duration_ms = bubble_duration_ms(ms, outcome.bubble_duration_ms);
                outcome.wav_bytes = Some(wav);
                return;
            }
        }
    }
}

/// Pre-generate the original eight interaction prompts without network access.
pub async fn precache(mut cfg: meapet_config::ConfigV2, base: &Path) -> Result<usize, String> {
    use meapet_protocol::{canonical_tts_language, ReplySegment};
    use meapet_tts::TtsEngineKind;
    use std::io::Write;
    cfg.tts.translation.prefer_model_target_lang = false;
    cfg.tts.translation.translate_when_unsupported = false;
    let router = super::build_tts_router(&cfg, Some(base));
    let lang = canonical_tts_language(&cfg.tts.voice_lang);
    if !matches!(
        router.active_engine(),
        TtsEngineKind::VitsOnnx | TtsEngineKind::SherpaOnnx | TtsEngineKind::GptSovits
    ) || !matches!(lang.as_str(), "zh" | "jp")
        || !router.supports_language(&lang)
    {
        return Err("请启用支持目标语言（中文或日语）的本地 TTS 引擎".into());
    }
    let root = cache_root(&cfg.click_feedback, Some(base));
    fs::create_dir_all(&root).map_err(|e| e.to_string())?;
    let mut count = 0;
    for &(caption, jp) in REACTIONS {
        let path = root.join(cache_name(&lang, caption));
        if path.exists() {
            let bytes = fs::read(&path).map_err(|e| e.to_string())?;
            parse_wav_duration_ms(&bytes)
                .map_err(|_| format!("缓存损坏，保留原文件 {}", path.display()))?;
            continue;
        }
        let spoken = if lang == "jp" { jp } else { caption };
        let segment = ReplySegment::new(caption, spoken, &lang, "neutral", "", 0);
        let audio = router
            .synthesize_segment(&segment)
            .await?
            .ok_or("未生成语音")?;
        let mut file = fs::File::create_new(&path).map_err(|e| e.to_string())?;
        if let Err(e) = file.write_all(&audio.wav_bytes) {
            drop(file);
            let _ = fs::remove_file(&path);
            return Err(e.to_string());
        }
        count += 1;
    }
    Ok(count)
}

#[cfg(test)]
mod tests {
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::*;

    #[test]
    fn extracts_caption_from_prefixed_and_bare_wav_filenames() {
        assert_eq!(extract_text_from_filename("jp_别摸了.wav"), "别摸了");
        assert_eq!(
            extract_text_from_filename("zh_哼_不要碰我.WAV"),
            "哼_不要碰我"
        );
        assert_eq!(extract_text_from_filename("摸头.wav"), "摸头");
    }

    #[test]
    fn plugin_updates_and_rollback_are_visible_without_restarting() {
        let root = std::env::temp_dir().join(format!("mea-click-{}", std::process::id()));
        let mut registry = meapet_addons::Registry::open(&root).unwrap();
        let v1 = include_bytes!("../../../examples/plugins/greeting-1.json");
        let v2 = include_bytes!("../../../examples/plugins/greeting-2.json");
        let engine = PetInteractionEngine::new();
        let cfg = ClickFeedbackConfig::default();
        let start = Instant::now();
        let click = |s| {
            engine.trigger_at(
                BodyZone::Upper,
                &cfg,
                Some(&root),
                3000,
                start + Duration::from_secs(s),
            )
        };
        registry.apply(v1, None, None).unwrap();
        assert_eq!(click(0).unwrap().display_text, "欢迎回来！");
        registry.apply(v2, Some("greeting"), None).unwrap();
        assert!(click(1).is_none());
        assert_eq!(click(2).unwrap().display_text, "欢迎回来！今天过得怎么样？");
        registry.rollback("greeting").unwrap();
        assert_eq!(click(4).unwrap().display_text, "欢迎回来！");
        registry.set_enabled("greeting", false).unwrap();
        assert_ne!(click(6).unwrap().display_text, "欢迎回来！");
        drop(registry);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn zone_interaction_enforces_cooldown_and_prefers_voice_cache_override() {
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("meapet_interact_{ts}"));
        let default_upper = root.join("interaction_voices").join("upper");
        let override_upper = root.join("voice_cache").join("upper");
        fs::create_dir_all(&default_upper).unwrap();
        fs::create_dir_all(&override_upper).unwrap();

        let wav = meapet_audio::generate_sine_wav(440.0, 200, 16_000, 0.2);
        fs::write(default_upper.join("jp_默认摸头.wav"), &wav).unwrap();
        fs::write(override_upper.join("zh_自定义摸头.wav"), &wav).unwrap();

        let cfg = ClickFeedbackConfig {
            enabled: true,
            cooldown_ms: 1500,
            interaction_voices_dir: root.join("interaction_voices").display().to_string(),
            voice_cache_dir: root.join("voice_cache").display().to_string(),
            ..Default::default()
        };

        let engine = PetInteractionEngine::new();
        let t0 = Instant::now();
        let first = engine
            .trigger_at(BodyZone::Upper, &cfg, None, 3000, t0)
            .expect("first trigger succeeds");
        assert_eq!(first.display_text, "自定义摸头");
        assert!(first.wav_bytes.is_some());
        assert!(first.bubble_duration_ms >= 3000);

        // Within cooldown -> suppressed
        assert!(engine
            .trigger_at(
                BodyZone::Upper,
                &cfg,
                None,
                3000,
                t0 + Duration::from_millis(400)
            )
            .is_none());

        // After cooldown -> allowed, fallback on lower_right (no files there)
        let second = engine
            .trigger_at(
                BodyZone::LowerRight,
                &cfg,
                None,
                3000,
                t0 + Duration::from_millis(2000),
            )
            .expect("second trigger after cooldown");
        assert!(second.wav_bytes.is_none());
        assert!(second.display_text.is_empty()); // no canned fallback

        let mut reg = meapet_addons::Registry::open(&root).unwrap();
        reg.apply(
            include_bytes!("../../../examples/plugins/greeting-1.json"),
            None,
            None,
        )
        .unwrap();
        let click = |s| {
            engine
                .trigger_at(
                    BodyZone::Upper,
                    &cfg,
                    Some(&root),
                    3000,
                    t0 + Duration::from_secs(s),
                )
                .unwrap()
        };
        assert_eq!(click(4).display_text, "自定义摸头");
        reg.set_preferred("greeting", true).unwrap();
        let line = click(6);
        assert_eq!(line.display_text, "欢迎回来！");
        assert!(line.wav_bytes.is_none());
        reg.set_enabled("greeting", false).unwrap();
        assert_eq!(click(8).display_text, "自定义摸头");
        drop(reg);

        let _ = fs::remove_dir_all(&root);
    }
}
