//! Strongly-typed Memory v2 (Schema v7) domain models, scopes, filters, and prompt bundles.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Default owner private scope identifier.
pub const SCOPE_OWNER: &str = "owner";

/// Strict domain isolation key separating owner private memory from QQ group/peer chats.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum MemoryScope {
    /// Desktop main session + explicitly whitelisted owner OneBot private chat(s).
    Owner,
    /// Isolated per-group memory for OneBot QQ group chats (never sees owner private profile/diary).
    OneBotGroup(String),
    /// Isolated per-user memory for non-owner OneBot QQ private chats.
    OneBotUser(String),
}

impl MemoryScope {
    pub fn as_db_str(&self) -> String {
        match self {
            MemoryScope::Owner => SCOPE_OWNER.to_string(),
            MemoryScope::OneBotGroup(id) => format!("onebot_group:{}", id.trim()),
            MemoryScope::OneBotUser(id) => format!("onebot_user:{}", id.trim()),
        }
    }

    pub fn parse(raw: &str) -> Self {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case(SCOPE_OWNER) {
            return MemoryScope::Owner;
        }
        if let Some(gid) = trimmed.strip_prefix("onebot_group:") {
            let gid = gid.trim();
            if !gid.is_empty() {
                return MemoryScope::OneBotGroup(gid.to_string());
            }
        }
        if let Some(uid) = trimmed.strip_prefix("onebot_user:") {
            let uid = uid.trim();
            if !uid.is_empty() {
                return MemoryScope::OneBotUser(uid.to_string());
            }
        }
        MemoryScope::Owner
    }

    /// Resolves a OneBot event into a strictly isolated `MemoryScope`.
    /// Only private messages from a user listed in `owner_onebot_user_ids` enter `MemoryScope::Owner`.
    pub fn for_onebot(
        is_group: bool,
        group_id: Option<&str>,
        user_id: &str,
        owner_onebot_user_ids: &[String],
    ) -> Self {
        if is_group {
            let gid = group_id.unwrap_or("unknown").trim();
            return MemoryScope::OneBotGroup(if gid.is_empty() {
                "unknown".to_string()
            } else {
                gid.to_string()
            });
        }
        let uid = user_id.trim();
        if !uid.is_empty() && owner_onebot_user_ids.iter().any(|o| o.trim() == uid) {
            MemoryScope::Owner
        } else {
            MemoryScope::OneBotUser(if uid.is_empty() {
                "unknown".to_string()
            } else {
                uid.to_string()
            })
        }
    }

    pub fn is_owner(&self) -> bool {
        matches!(self, MemoryScope::Owner)
    }

    pub fn allows_diary(&self) -> bool {
        self.is_owner()
    }
}

/// Display names for legacy databases only. New fields carry their own labels.
pub fn slot_label(slot_key: &str) -> &str {
    match slot_key {
        "identity" => "主人画像",
        "nicknames" => "称呼与昵称",
        "preferences" => "长期喜好与雷区",
        "relationships" => "重要人际与宠物",
        "current_focus" => "近期生活与关注",
        "boundaries" => "沟通习惯与边界",
        _ => slot_key,
    }
}

fn default_scope() -> String {
    SCOPE_OWNER.to_string()
}

fn default_kind() -> String {
    "fact".to_string()
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MemoryRecord {
    pub id: i64,
    pub content: String,
    pub importance: i64,
    pub source: String,
    pub created: f64,
    pub last_recalled: Option<f64>,
    pub tags: Vec<String>,
    pub metadata: Value,
    pub memory_type: String,
    pub decay_factor: f64,
    pub updated: f64,
    pub access_count: i64,
    pub source_ids: Vec<i64>,
    // --- Schema v7 extensions ---
    #[serde(default = "default_scope")]
    pub scope: String,
    #[serde(default = "default_kind")]
    pub kind: String,
    #[serde(default)]
    pub emotion: String,
    #[serde(default)]
    pub entities: Vec<String>,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub locked: bool,
    #[serde(default)]
    pub valid_from: Option<f64>,
    #[serde(default)]
    pub valid_until: Option<f64>,
    #[serde(default)]
    pub superseded_by: Option<i64>,
    #[serde(default)]
    pub has_dense_embedding: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct MemoryCreateInput {
    pub scope: String,
    pub content: String,
    pub importance: i64,
    pub kind: String,
    pub emotion: String,
    pub entities: Vec<String>,
    pub tags: Vec<String>,
    pub source: String,
    pub metadata: Value,
    pub source_ids: Vec<i64>,
    pub decay_factor: f64,
    pub pinned: bool,
    pub locked: bool,
    pub valid_from: Option<f64>,
    pub valid_until: Option<f64>,
}

impl MemoryCreateInput {
    pub fn new(scope: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            scope: scope.into(),
            content: content.into(),
            importance: 3,
            kind: "fact".to_string(),
            emotion: String::new(),
            entities: Vec::new(),
            tags: Vec::new(),
            source: "manual".to_string(),
            metadata: serde_json::json!({}),
            source_ids: Vec::new(),
            decay_factor: 1.0,
            pinned: false,
            locked: false,
            valid_from: None,
            valid_until: None,
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct MemoryUpdatePatch {
    pub content: Option<String>,
    pub importance: Option<i64>,
    pub kind: Option<String>,
    pub emotion: Option<String>,
    pub entities: Option<Vec<String>>,
    pub tags: Option<Vec<String>>,
    pub pinned: Option<bool>,
    pub locked: Option<bool>,
    pub valid_from: Option<Option<f64>>,
    pub valid_until: Option<Option<f64>>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct MemoryListFilter {
    pub scope: Option<String>,
    pub kind: Option<String>,
    pub pinned_only: bool,
    pub include_inactive: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CoreProfileSlot {
    pub scope: String,
    pub slot_key: String,
    pub content: String,
    pub locked: bool,
    pub updated_at: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DiaryEntry {
    pub id: i64,
    pub scope: String,
    pub diary_date: String,
    pub mood: String,
    pub title: String,
    pub content: String,
    pub highlights: Vec<String>,
    pub source_chat_ids: Vec<i64>,
    pub user_edited: bool,
    pub created_at: f64,
    pub updated_at: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LorebookEntry {
    pub id: i64,
    pub scope: String,
    pub title: String,
    pub keywords: Vec<String>,
    pub content: String,
    pub priority: i64,
    pub enabled: bool,
    pub created_at: f64,
    pub updated_at: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ForesightItem {
    pub id: i64,
    pub scope: String,
    pub content: String,
    pub due_at: Option<f64>,
    pub expires_at: f64,
    /// `"active"` | `"mentioned"` | `"done"` | `"expired"`
    pub status: String,
    pub source_chat_ids: Vec<i64>,
    pub created_at: f64,
    pub updated_at: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ConsolidationRun {
    pub id: i64,
    pub scope: String,
    pub started_at: f64,
    pub finished_at: f64,
    pub chat_id_start: i64,
    pub chat_id_end: i64,
    pub chat_count: i64,
    pub model: String,
    pub memories_added: i64,
    pub memories_superseded: i64,
    pub profile_updated: i64,
    pub diary_updated: bool,
    pub foresights_changed: i64,
    pub status: String,
    pub error_text: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ChatRecord {
    #[serde(default)]
    pub id: i64,
    pub role: String,
    pub content: String,
    pub mood: String,
    pub timestamp: f64,
    #[serde(default = "default_scope")]
    pub scope: String,
    #[serde(default)]
    pub consolidated: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MaintenanceReport {
    pub decayed: usize,
    pub deduplicated: usize,
    pub consolidated: usize,
    pub pruned_memories: usize,
    pub pruned_summarized_chats: usize,
    pub capped_memories: usize,
    #[serde(default)]
    pub expired_foresights: usize,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MemoryDiagnostics {
    pub path: String,
    pub schema_version: i64,
    pub memory_count: i64,
    pub turn_count: i64,
    pub affection: i64,
    pub backup_created: Option<String>,
    // --- Schema v7 diagnostics ---
    #[serde(default)]
    pub active_memory_count: i64,
    #[serde(default)]
    pub pinned_count: i64,
    #[serde(default)]
    pub diary_count: i64,
    #[serde(default)]
    pub lorebook_count: i64,
    #[serde(default)]
    pub active_foresight_count: i64,
    #[serde(default)]
    pub pending_consolidation_chats: i64,
    #[serde(default)]
    pub dense_embedded_count: i64,
    #[serde(default)]
    pub fts5_enabled: bool,
    #[serde(default)]
    pub last_consolidation_at: Option<f64>,
    #[serde(default)]
    pub last_consolidation_status: String,
}

#[derive(Clone, Debug)]
pub struct RetrievalOptions {
    pub max_memories: usize,
    pub max_lorebook: usize,
    pub core_profile_max_chars: usize,
    pub recent_turns: usize,
    pub include_diaries: bool,
    pub include_foresights: bool,
    pub include_raw_chat_fallback: bool,
    pub embedding_model: Option<String>,
    pub query_embedding: Option<Vec<f32>>,
}

impl Default for RetrievalOptions {
    fn default() -> Self {
        Self {
            max_memories: 6,
            max_lorebook: 3,
            core_profile_max_chars: 1000,
            recent_turns: 10,
            include_diaries: true,
            include_foresights: true,
            include_raw_chat_fallback: true,
            embedding_model: None,
            query_embedding: None,
        }
    }
}

/// Prompt Cache-friendly context bundle for Direct mode multi-turn requests.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirectPromptBundle {
    /// Stable prefix (Core Profile + pinned memories + affection for owner) placed inside `system`.
    pub stable_prefix: String,
    /// Real multi-turn sliding history `[(role, content)]` where role is `"user"` or `"assistant"`.
    pub recent_messages: Vec<(String, String)>,
    /// Local correlation only. Never include database identifiers in prompts or IPC.
    #[serde(skip)]
    pub latest_exchange_ids: Option<(i64, i64)>,
    /// Turn-specific dynamic recall (Lorebook + Foresights + Recent Diaries + Hybrid Memories + FTS fallback).
    /// Placed immediately before the current user turn so `system` prefix cache stays warm.
    pub dynamic_context: String,
    pub recalled_memory_ids: Vec<i64>,
    pub matched_lorebook_ids: Vec<i64>,
    pub active_foresight_ids: Vec<i64>,
}
