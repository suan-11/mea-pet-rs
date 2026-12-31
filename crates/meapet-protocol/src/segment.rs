//! Unified headless conversation & reply segment data types.
//!
//! Strictly UI-free and network-free; directly aligned with `docs/rewrite-plan.md` §4.3,
//! `docs/backend-and-control.md` §4, and legacy `meapet/conversation/types.py`.

use std::collections::BTreeSet;
use std::fmt;

use serde::{Deserialize, Serialize};

/// The five required fields of a [`ReplySegment`].
/// Note: an explicitly provided empty string `""` for `tts_style` is valid.
pub const REPLY_REQUIRED_FIELDS: [&str; 5] = [
    "display_text",
    "voice_text",
    "voice_language",
    "mood",
    "tts_style",
];

/// Normalizes common language aliases and casing into stable BCP-47 style tags.
///
/// Exact parity with legacy `meapet/conversation/types.py::normalize_voice_language`.
pub fn normalize_voice_language(raw: &str) -> String {
    let cleaned = raw.trim().replace('_', "-");
    if cleaned.is_empty() {
        return String::new();
    }
    let lowered = cleaned.to_ascii_lowercase();
    match lowered.as_str() {
        "cn" => return "zh-CN".to_string(),
        "chinese" => return "zh".to_string(),
        "eng" | "english" => return "en".to_string(),
        "ja-jp" => return "ja-JP".to_string(),
        "japanese" | "jp" | "jpn" => return "ja".to_string(),
        "zh-cn" => return "zh-CN".to_string(),
        "zh-hans" => return "zh-Hans".to_string(),
        "zh-tw" => return "zh-TW".to_string(),
        _ => {}
    }

    let parts: Vec<&str> = cleaned.split('-').filter(|p| !p.is_empty()).collect();
    if parts.is_empty() {
        return String::new();
    }

    let mut normalized = Vec::with_capacity(parts.len());
    normalized.push(parts[0].to_ascii_lowercase());
    for part in &parts[1..] {
        if part.len() == 2 && part.chars().all(|c| c.is_ascii_alphabetic()) {
            normalized.push(part.to_ascii_uppercase());
        } else if part.len() == 4 && part.chars().all(|c| c.is_ascii_alphabetic()) {
            let mut chars = part.chars();
            let mut title = String::with_capacity(4);
            if let Some(first) = chars.next() {
                title.push(first.to_ascii_uppercase());
            }
            for ch in chars {
                title.push(ch.to_ascii_lowercase());
            }
            normalized.push(title);
        } else {
            normalized.push((*part).to_string());
        }
    }
    normalized.join("-")
}

/// Compresses a BCP-47 or alias language tag to the primary TTS family key (`zh` / `jp` / `en`).
pub fn canonical_tts_language(raw: &str) -> String {
    let cleaned = raw.trim().to_ascii_lowercase().replace('_', "-");
    if cleaned.is_empty() {
        return String::new();
    }
    let primary = cleaned.split('-').next().unwrap_or("");
    if matches!(primary, "ja" | "jp")
        || matches!(cleaned.as_str(), "jpn" | "japanese" | "日文" | "日语")
    {
        return "jp".to_string();
    }
    if matches!(primary, "zh" | "cn") || matches!(cleaned.as_str(), "chinese" | "中文" | "汉语")
    {
        return "zh".to_string();
    }
    if primary == "en" || matches!(cleaned.as_str(), "eng" | "english" | "英文" | "英语") {
        return "en".to_string();
    }
    primary.to_string()
}

fn default_all_provided_fields() -> BTreeSet<String> {
    REPLY_REQUIRED_FIELDS
        .iter()
        .map(|s| (*s).to_string())
        .collect()
}

/// One independently displayable, synthesizable, and playable character reply segment.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplySegment {
    pub display_text: String,
    pub voice_text: String,
    pub voice_language: String,
    pub mood: String,
    pub tts_style: String,
    #[serde(default)]
    pub index: usize,
    #[serde(skip, default = "default_all_provided_fields")]
    provided_fields: BTreeSet<String>,
}

impl ReplySegment {
    /// Creates a normalized `ReplySegment` with all 5 fields marked as explicitly provided.
    pub fn new(
        display_text: impl Into<String>,
        voice_text: impl Into<String>,
        voice_language: impl Into<String>,
        mood: impl Into<String>,
        tts_style: impl Into<String>,
        index: usize,
    ) -> Self {
        Self::with_provided_fields(
            display_text,
            voice_text,
            voice_language,
            mood,
            tts_style,
            index,
            REPLY_REQUIRED_FIELDS.iter().copied(),
        )
    }

    /// Creates a normalized `ReplySegment` recording which fields were explicitly provided
    /// by the upstream model/parser (so omitted `tts_style` can be distinguished from `""`).
    pub fn with_provided_fields<'a>(
        display_text: impl Into<String>,
        voice_text: impl Into<String>,
        voice_language: impl Into<String>,
        mood: impl Into<String>,
        tts_style: impl Into<String>,
        index: usize,
        provided: impl IntoIterator<Item = &'a str>,
    ) -> Self {
        let provided_fields = provided
            .into_iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        Self {
            display_text: display_text.into().trim().to_string(),
            voice_text: voice_text.into().trim().to_string(),
            voice_language: normalize_voice_language(&voice_language.into()),
            mood: mood.into().trim().to_ascii_lowercase(),
            tts_style: tts_style.into().trim().to_string(),
            index,
            provided_fields,
        }
    }

    /// Returns sorted names of missing or invalid required fields.
    /// An explicitly provided empty `tts_style` (`""`) is valid.
    pub fn missing_required_fields(&self) -> Vec<&'static str> {
        let mut missing = BTreeSet::new();
        for &field in &REPLY_REQUIRED_FIELDS {
            if !self.provided_fields.contains(field) {
                missing.insert(field);
            }
        }
        if self.display_text.is_empty() {
            missing.insert("display_text");
        }
        if self.voice_text.is_empty() {
            missing.insert("voice_text");
        }
        if self.voice_language.is_empty() {
            missing.insert("voice_language");
        }
        if self.mood.is_empty() {
            missing.insert("mood");
        }
        missing.into_iter().collect()
    }

    /// Complete local speech without changing the displayed text or claiming
    /// the model supplied any other missing metadata.
    pub fn with_voice(&self, text: &str, language: &str) -> Self {
        let mut cloned = self.clone();
        cloned.voice_text = text.trim().to_owned();
        cloned.voice_language = normalize_voice_language(language);
        cloned.provided_fields.insert("voice_text".to_owned());
        cloned.provided_fields.insert("voice_language".to_owned());
        cloned
    }

    /// Returns a copy of this segment with its `mood` replaced.
    pub fn with_mood(&self, mood: impl Into<String>) -> Self {
        let mut cloned = self.clone();
        cloned.mood = mood.into().trim().to_ascii_lowercase();
        cloned.provided_fields.insert("mood".to_string());
        cloned
    }

    /// Returns a copy of this segment with its `index` replaced.
    pub fn with_index(&self, index: usize) -> Self {
        let mut cloned = self.clone();
        cloned.index = index;
        cloned
    }
}

fn unique_non_empty(values: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for raw in values {
        let item = raw.trim().to_string();
        if !item.is_empty() && seen.insert(item.clone()) {
            out.push(item);
        }
    }
    out
}

/// Redacted frontend capability summary exposed via `meapet_get_state` and Agent Link.
/// Contains zero paths, API keys, tokens, screenshots, memories, or chat transcripts.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrontendCapabilities {
    pub renderer: String,
    pub supported_moods: Vec<String>,
    pub supported_motions: Vec<String>,
    pub tts_enabled: bool,
    pub tts_languages: Vec<String>,
    pub streaming_text: bool,
    pub multi_segment: bool,
}

impl Default for FrontendCapabilities {
    fn default() -> Self {
        Self::new(
            "png",
            vec![
                "neutral",
                "happy",
                "curious",
                "surprised",
                "annoyed",
                "sad",
                "shy",
            ]
            .into_iter()
            .map(String::from)
            .collect(),
            vec!["Idle:0".to_string()],
            false,
            Vec::new(),
            true,
            true,
        )
    }
}

impl FrontendCapabilities {
    pub fn new(
        renderer: impl Into<String>,
        supported_moods: Vec<String>,
        supported_motions: Vec<String>,
        tts_enabled: bool,
        tts_languages: Vec<String>,
        streaming_text: bool,
        multi_segment: bool,
    ) -> Self {
        let r = renderer.into().trim().to_ascii_lowercase();
        Self {
            renderer: if r.is_empty() { "png".to_string() } else { r },
            supported_moods: unique_non_empty(
                supported_moods
                    .into_iter()
                    .map(|m| m.trim().to_ascii_lowercase()),
            ),
            supported_motions: unique_non_empty(supported_motions),
            tts_enabled,
            tts_languages: unique_non_empty(
                tts_languages
                    .into_iter()
                    .map(|l| normalize_voice_language(&l)),
            ),
            streaming_text,
            multi_segment,
        }
    }
}

/// Redacted companion state exposed via `meapet_get_state`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompanionState {
    pub affection_level: String,
    pub character_state: String,
    pub current_mood: String,
    pub busy: bool,
}

impl Default for CompanionState {
    fn default() -> Self {
        Self {
            affection_level: "陌生人".to_string(),
            character_state: "idle".to_string(),
            current_mood: "neutral".to_string(),
            busy: false,
        }
    }
}

/// Stable cross-backend error category per `docs/agent-link-v1.md` §7.4 & `docs/backend-and-control.md`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCategory {
    Authentication,
    Permission,
    RateLimit,
    BackendUnavailable,
    Connection,
    Timeout,
    Protocol,
    Cancelled,
    InternalError,
}

impl ErrorCategory {
    pub const fn as_str(self) -> &'static str {
        match self {
            ErrorCategory::Authentication => "authentication",
            ErrorCategory::Permission => "permission",
            ErrorCategory::RateLimit => "rate_limit",
            ErrorCategory::BackendUnavailable => "backend_unavailable",
            ErrorCategory::Connection => "connection",
            ErrorCategory::Timeout => "timeout",
            ErrorCategory::Protocol => "protocol",
            ErrorCategory::Cancelled => "cancelled",
            ErrorCategory::InternalError => "internal_error",
        }
    }
}

impl fmt::Display for ErrorCategory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Scopes isolated timelines by backend mode, profile, and session ID.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ConversationKey {
    pub mode: String,
    pub profile_id: String,
    pub session_id: String,
}

impl ConversationKey {
    pub fn new(
        mode: impl Into<String>,
        profile_id: impl Into<String>,
        session_id: impl Into<String>,
    ) -> Self {
        Self {
            mode: mode.into(),
            profile_id: profile_id.into(),
            session_id: session_id.into(),
        }
    }
}

/// Safe system/tool status entry recorded in a conversation turn timeline.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SystemTimelineEntry {
    pub state: String,
    pub safe_text: String,
    pub created_at: f64,
}

/// Privacy-safe file attachment metadata persisted in `conversation_turns.file_attachments`.
/// Never stores file contents.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileAttachmentMeta {
    pub file_name: String,
    pub sha256: String,
}

/// Terminal status of a persisted conversation turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnStatus {
    Complete,
    Error,
    Cancelled,
}

impl TurnStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            TurnStatus::Complete => "complete",
            TurnStatus::Error => "error",
            TurnStatus::Cancelled => "cancelled",
        }
    }

    pub fn from_db_str(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "complete" => TurnStatus::Complete,
            "cancelled" => TurnStatus::Cancelled,
            _ => TurnStatus::Error,
        }
    }
}

/// Complete terminal turn record persisted to SQLite `conversation_turns`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TurnTranscript {
    pub conversation_key: ConversationKey,
    pub turn_id: String,
    pub source: String,
    pub user_text: String,
    pub segments: Vec<ReplySegment>,
    pub system_entries: Vec<SystemTimelineEntry>,
    pub file_attachments: Vec<FileAttachmentMeta>,
    pub created_at: f64,
    pub updated_at: f64,
    pub status: TurnStatus,
    pub error_text: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_voice_language_matches_legacy_alias_table() {
        assert_eq!(normalize_voice_language("cn"), "zh-CN");
        assert_eq!(normalize_voice_language("CN"), "zh-CN");
        assert_eq!(normalize_voice_language("chinese"), "zh");
        assert_eq!(normalize_voice_language("eng"), "en");
        assert_eq!(normalize_voice_language("English"), "en");
        assert_eq!(normalize_voice_language("ja_jp"), "ja-JP");
        assert_eq!(normalize_voice_language("japanese"), "ja");
        assert_eq!(normalize_voice_language("jp"), "ja");
        assert_eq!(normalize_voice_language("jpn"), "ja");
        assert_eq!(normalize_voice_language("zh_cn"), "zh-CN");
        assert_eq!(normalize_voice_language("zh-hans"), "zh-Hans");
        assert_eq!(normalize_voice_language("zh_tw"), "zh-TW");
        assert_eq!(normalize_voice_language("en_us"), "en-US");
        assert_eq!(normalize_voice_language("zh-hant-hk"), "zh-Hant-HK");
        assert_eq!(normalize_voice_language("  "), "");
    }

    #[test]
    fn reply_segment_validates_five_fields_allowing_explicit_empty_tts_style() {
        let valid = ReplySegment::new("你好", "你好", "zh_cn", "Happy", "", 0);
        assert_eq!(valid.voice_language, "zh-CN");
        assert_eq!(valid.mood, "happy");
        assert!(valid.missing_required_fields().is_empty());

        let omitted_style = ReplySegment::with_provided_fields(
            "你好",
            "你好",
            "zh-CN",
            "happy",
            "",
            0,
            ["display_text", "voice_text", "voice_language", "mood"],
        );
        assert_eq!(omitted_style.missing_required_fields(), vec!["tts_style"]);

        let missing_voice = ReplySegment::new("你好", "", "jp", "neutral", "", 0);
        assert_eq!(missing_voice.missing_required_fields(), vec!["voice_text"]);
    }

    #[test]
    fn canonical_tts_language_maps_families() {
        assert_eq!(canonical_tts_language("zh-CN"), "zh");
        assert_eq!(canonical_tts_language("中文"), "zh");
        assert_eq!(canonical_tts_language("ja-JP"), "jp");
        assert_eq!(canonical_tts_language("日语"), "jp");
        assert_eq!(canonical_tts_language("en-US"), "en");
    }
}
