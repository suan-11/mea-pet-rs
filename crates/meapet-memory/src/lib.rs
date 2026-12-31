//! Headless SQLite Schema v7 (Memory v2) local-first companion memory store:
//! - Lossless Schema v6 -> v7 upgrade with pre-upgrade physical backup (`mea_memory.db.bak.<ts>`)
//! - Strict multi-channel domain isolation (`owner` vs `onebot_group:<id>` vs `onebot_user:<id>`)
//! - Hybrid retrieval: Lorebook deterministic trigger + SQLite FTS5 (`jieba-rs`) + optional dense vector RRF
//! - Prompt Cache-friendly `DirectPromptBundle` (frozen Core Profile prefix + real multi-turn + dynamic tail)
//! - Bi-temporal soft invalidation (`valid_from` / `valid_until` / `superseded_by`)
//! - Companion modules: Core Profile slots, Role Daily Diaries, Lorebook, Time-bound Foresights
//! - Pure Sleep-time Consolidation engine + human-readable Markdown export
//! - 7-tier affection system & privacy-locked `conversation_turns` timeline
//!
//! Strictly UI-free and HTTP-free: zero window, graphics, WebView, or network dependencies.

pub mod consolidation;
pub mod embedding;
pub mod export;
pub mod growth;
mod profile;
pub use growth::{GrowthEvent, GrowthSnapshot};
pub use profile::{context_only, ProfileState};
pub mod retrieval;
pub mod schema;
pub mod types;

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

#[cfg(test)]
use chrono::Local;
use meapet_protocol::{
    ConversationKey, FileAttachmentMeta, ReplySegment, SystemTimelineEntry, TurnStatus,
    TurnTranscript,
};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

pub use consolidation::{
    parse_consolidation_output, ConsolidationApplyReport, ConsolidationOutput, DiaryDraft,
    ExtractedMemoryOp, ForesightOp, PendingConsolidationBatch, ProfileSlotUpdate,
};
pub use embedding::{
    build_fts5_match_query, compute_embedding, cosine_similarity_dense, cosine_similarity_sparse,
    decode_dense_f32, encode_dense_f32, has_contradiction, hybrid_score, token_hash,
    tokenize_for_fts, VECTOR_DIM,
};
pub use schema::SCHEMA_VERSION;
pub use types::{
    slot_label, ChatRecord, ConsolidationRun, CoreProfileSlot, DiaryEntry, DirectPromptBundle,
    ForesightItem, LorebookEntry, MaintenanceReport, MemoryCreateInput, MemoryDiagnostics,
    MemoryListFilter, MemoryRecord, MemoryScope, MemoryUpdatePatch, RetrievalOptions, SCOPE_OWNER,
};

use consolidation::{
    apply_consolidation_output_conn, build_consolidation_prompts as build_cons_prompts_conn,
    find_ready_consolidation_scopes_conn, load_pending_batch_conn,
    record_consolidation_failure_conn,
};
use export::export_scope_markdown_conn;
use retrieval::{
    build_direct_context_conn, expire_due_foresights_conn, load_core_profile_slots_conn,
    load_recent_diaries_conn, match_lorebook_conn, row_to_memory, search_memories_hybrid_conn,
    SELECT_MEMORY_COLS,
};
use schema::{
    compose_memory_fts_tokens, delete_chat_fts, delete_memory_fts, init_tables, is_fts5_available,
    migrate_schema, read_existing_schema_version, sync_chat_fts, sync_memory_fts,
};

pub const MAX_MEMORIES: usize = 2000;
pub const AFFECTION_MIN: i64 = 0;
pub const AFFECTION_MAX: i64 = 100;
pub const AFFECTION_DAILY_CAP: i64 = 15;

pub const DECAY_DAYS: f64 = 7.0;
pub const DECAY_FLOOR_FACT: i64 = 1;
pub const DECAY_FLOOR_SUMMARY: i64 = 2;
pub const CONSOLIDATION_SIMILARITY: f64 = 0.85;
pub const PRUNE_DAYS: f64 = 30.0;
pub const PRUNE_IMPORTANCE_FLOOR: i64 = 1;
pub const SUMMARIZED_CHAT_RETENTION_DAYS: f64 = 30.0;
pub const MAX_CONSOLIDATION_MEMORIES: usize = 200;

/// One tier in the 7-tier affection ladder (`HANDOFF.md` §4 & `db.py`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AffectionTier {
    pub threshold: i64,
    pub label: &'static str,
    pub description: &'static str,
}

pub const AFFECTION_TIERS: [AffectionTier; 7] = [
    AffectionTier {
        threshold: 0,
        label: "陌生人",
        description: "……你是谁？别靠近我喵。",
    },
    AffectionTier {
        threshold: 10,
        label: "认识",
        description: "嗯，记得你。有事快说喵。",
    },
    AffectionTier {
        threshold: 30,
        label: "熟人",
        description: "又来啦。真是闲得慌喵。",
    },
    AffectionTier {
        threshold: 50,
        label: "朋友",
        description: "哼，才不是特意等你的喵。",
    },
    AffectionTier {
        threshold: 70,
        label: "好朋友",
        description: "……其实，和你聊天也不算太讨厌喵。",
    },
    AffectionTier {
        threshold: 85,
        label: "亲密",
        description: "你来的话，我……稍微有点开心喵。",
    },
    AffectionTier {
        threshold: 95,
        label: "挚友",
        description: "你是我少数不讨厌的人类喵。",
    },
];

pub fn affection_tier_for(affection: i64) -> AffectionTier {
    let mut tier = AFFECTION_TIERS[0];
    for candidate in AFFECTION_TIERS {
        if affection >= candidate.threshold {
            tier = candidate;
        }
    }
    tier
}

struct DbInner {
    conn: Connection,
    emb_cache: HashMap<i64, Vec<(usize, f64)>>,
    emb_cache_loaded: bool,
}

/// Thread-safe SQLite Memory v2 (Schema v7) store with lossless v6 compatibility.
pub struct MemoryStore {
    path: Option<PathBuf>,
    backup_created: Option<PathBuf>,
    inner: Mutex<DbInner>,
}

pub fn unix_now_f64() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

fn insert_foresight(
    conn: &Connection,
    scope: &MemoryScope,
    content: &str,
    due_at: Option<f64>,
    expires_at: f64,
    now: f64,
) -> Result<i64, String> {
    conn.execute(
        "INSERT INTO memory_foresights
         (scope, content, due_at, expires_at, status, source_chat_ids, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, 'active', '[]', ?5, ?5)",
        params![scope.as_db_str(), content, due_at, expires_at, now],
    )
    .map_err(|e| format!("insert foresight failed: {e}"))?;
    Ok(conn.last_insert_rowid())
}

fn content_sha256_hex(text: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(text.as_bytes());
    let digest = hasher.finalize();
    let mut out = String::with_capacity(digest.len() * 2);
    for b in digest {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

impl MemoryStore {
    pub fn persistent(&self) -> bool {
        self.path.is_some()
    }

    /// Opens an on-disk SQLite memory database, backing up as `mea_memory.db.bak.<timestamp>`
    /// if an existing database requires a schema upgrade.
    pub fn open(path: &Path) -> Result<Self, String> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("failed to create memory dir: {e}"))?;
            }
        }
        let existed_non_empty = path
            .metadata()
            .map(|m| m.is_file() && m.len() > 0)
            .unwrap_or(false);

        let conn = Connection::open(path)
            .map_err(|e| format!("failed to open sqlite db '{}': {e}", path.display()))?;
        Self::init_from_connection(conn, Some(path.to_path_buf()), existed_non_empty)
    }

    /// Opens an isolated in-memory SQLite database (ideal for headless unit tests).
    pub fn open_in_memory() -> Result<Self, String> {
        let conn = Connection::open_in_memory()
            .map_err(|e| format!("open in-memory sqlite failed: {e}"))?;
        Self::init_from_connection(conn, None, false)
    }

    fn init_from_connection(
        conn: Connection,
        path: Option<PathBuf>,
        existed_non_empty: bool,
    ) -> Result<Self, String> {
        let _ = conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA busy_timeout=3000;");

        // Check existing schema version BEFORE running any migration so we can back up first.
        let mut backup_created = None;
        if existed_non_empty {
            if let Some(ref db_path) = path {
                let existing_ver = read_existing_schema_version(&conn);
                if existing_ver < SCHEMA_VERSION {
                    let ts = SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .map(|d| d.as_secs())
                        .unwrap_or(0);
                    let file_name = db_path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("mea_memory.db");
                    let backup_path = db_path
                        .parent()
                        .unwrap_or_else(|| Path::new("."))
                        .join(format!("{file_name}.bak.{ts}"));
                    fs::copy(db_path, &backup_path).map_err(|e| {
                        format!(
                            "failed to back up database before schema upgrade to '{}': {e}",
                            backup_path.display()
                        )
                    })?;
                    backup_created = Some(backup_path);
                }
            }
        }

        let now = unix_now_f64();
        init_tables(&conn)?;
        migrate_schema(&conn, now)?;
        ensure_defaults(&conn)?;

        Ok(Self {
            path,
            backup_created,
            inner: Mutex::new(DbInner {
                conn,
                emb_cache: HashMap::new(),
                emb_cache_loaded: false,
            }),
        })
    }

    pub fn backup_created(&self) -> Option<&Path> {
        self.backup_created.as_deref()
    }

    pub fn schema_version(&self) -> i64 {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        read_existing_schema_version(&guard.conn)
    }

    /// Produces a safe diagnostics snapshot for `--doctor --doctor-format json` and panel stats.
    pub fn diagnostics(&self) -> MemoryDiagnostics {
        let now = unix_now_f64();
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let conn = &guard.conn;
        let schema_version = read_existing_schema_version(conn);
        let memory_count: i64 = conn
            .query_row("SELECT COUNT(*) FROM memories", [], |r| r.get(0))
            .unwrap_or(0);
        let active_memory_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM memories WHERE superseded_by IS NULL AND (valid_until IS NULL OR valid_until > ?1)",
                params![now],
                |r| r.get(0),
            )
            .unwrap_or(memory_count);
        let pinned_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM memories WHERE pinned = 1 AND superseded_by IS NULL",
                [],
                |r| r.get(0),
            )
            .unwrap_or(0);
        let turn_count: i64 = conn
            .query_row("SELECT COUNT(*) FROM conversation_turns", [], |r| r.get(0))
            .unwrap_or(0);
        let diary_count: i64 = conn
            .query_row("SELECT COUNT(*) FROM memory_diaries", [], |r| r.get(0))
            .unwrap_or(0);
        let lorebook_count: i64 = conn
            .query_row("SELECT COUNT(*) FROM memory_lorebook", [], |r| r.get(0))
            .unwrap_or(0);
        let active_foresight_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM memory_foresights WHERE status IN ('active', 'mentioned') AND expires_at > ?1",
                params![now],
                |r| r.get(0),
            )
            .unwrap_or(0);
        let pending_consolidation_chats: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM chat_history WHERE COALESCE(consolidated, 0) = 0",
                [],
                |r| r.get(0),
            )
            .unwrap_or(0);
        let dense_embedded_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM memories WHERE dense_embedding IS NOT NULL AND length(dense_embedding) > 0",
                [],
                |r| r.get(0),
            )
            .unwrap_or(0);
        let (last_consolidation_at, last_consolidation_status): (Option<f64>, String) = conn
            .query_row(
                "SELECT finished_at, status FROM consolidation_runs ORDER BY id DESC LIMIT 1",
                [],
                |r| Ok((Some(r.get::<_, f64>(0)?), r.get::<_, String>(1)?)),
            )
            .unwrap_or((None, "never".to_string()));
        let affection = get_state_conn(conn, "affection", "5")
            .parse::<i64>()
            .unwrap_or(5)
            .clamp(AFFECTION_MIN, AFFECTION_MAX);
        MemoryDiagnostics {
            path: self
                .path
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| ":memory:".to_string()),
            schema_version,
            memory_count,
            turn_count,
            affection,
            backup_created: self
                .backup_created
                .as_ref()
                .map(|p| p.display().to_string()),
            active_memory_count,
            pinned_count,
            diary_count,
            lorebook_count,
            active_foresight_count,
            pending_consolidation_chats,
            dense_embedded_count,
            fts5_enabled: is_fts5_available(conn),
            last_consolidation_at,
            last_consolidation_status,
        }
    }

    // ========================
    // State & Affection
    // ========================

    pub fn get_state(&self, key: &str, default: &str) -> String {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        get_state_conn(&guard.conn, key, default)
    }

    pub fn set_state(&self, key: &str, value: &str) -> Result<(), String> {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        set_state_conn(&guard.conn, key, value)
    }

    pub fn get_affection(&self) -> i64 {
        self.get_state("affection", "5")
            .parse::<i64>()
            .unwrap_or(5)
            .clamp(AFFECTION_MIN, AFFECTION_MAX)
    }

    pub fn get_affection_tier(&self) -> AffectionTier {
        affection_tier_for(self.get_affection())
    }

    pub fn add_affection(&self, delta: i64) -> Result<Option<&'static str>, String> {
        if delta <= 0 {
            return Ok(None);
        }
        Ok(self
            .credit_affection(delta, false, chrono::Local::now())?
            .milestone)
    }

    pub fn get_mood(&self) -> String {
        self.get_state("mood", "平静")
    }

    pub fn set_mood(&self, mood: &str) -> Result<(), String> {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        set_state_conn(&guard.conn, "mood", mood)?;
        set_state_conn(&guard.conn, "mood_updated", &unix_now_f64().to_string())?;
        Ok(())
    }

    pub fn add_event(
        &self,
        event_type: &str,
        description: &str,
        data: &Value,
    ) -> Result<(), String> {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let data_json = serde_json::to_string(data).unwrap_or_else(|_| "{}".to_string());
        guard
            .conn
            .execute(
                "INSERT INTO events (event_type, description, data, timestamp) VALUES (?1, ?2, ?3, ?4)",
                params![event_type, description, data_json, unix_now_f64()],
            )
            .map_err(|e| format!("insert event failed: {e}"))?;
        Ok(())
    }

    // ========================
    // Chat History (Scoped + FTS5)
    // ========================

    /// Appends a chat message into the default `owner` scope.
    pub fn add_chat(&self, role: &str, content: &str, mood: &str) -> Result<i64, String> {
        self.add_chat_in_scope(&MemoryScope::Owner, role, content, mood)
    }

    /// Appends a chat message into a specific `MemoryScope` and indexes it into `chat_history_fts`.
    pub fn add_chat_in_scope(
        &self,
        scope: &MemoryScope,
        role: &str,
        content: &str,
        mood: &str,
    ) -> Result<i64, String> {
        self.append_chat(scope, role, content, mood, profile::Recording::History)
    }

    /// Called only for completed, memory-enabled user turns. Imports, tool
    /// replies, screenshots and assistant messages do not use this entry point.
    pub fn add_user_chat_with_profile(
        &self,
        scope: &MemoryScope,
        content: &str,
        mood: &str,
        max_chars: usize,
    ) -> Result<i64, String> {
        if context_only(content) {
            return self.add_context_chat(scope, "user", content, mood);
        }
        self.append_chat(
            scope,
            "user",
            content,
            mood,
            profile::Recording::Observe(max_chars),
        )
    }

    /// Keep recent turns usable, without indexing the user's temporary constraint
    /// or a model echo of it for deferred profile extraction or consolidation.
    pub fn add_context_chat(
        &self,
        scope: &MemoryScope,
        role: &str,
        content: &str,
        mood: &str,
    ) -> Result<i64, String> {
        self.append_chat(scope, role, content, mood, profile::Recording::ContextOnly)
    }

    /// Keep a user caption in chat history, excluding it from profile evidence
    /// even when a later consolidation run has no access to the attachment.
    pub fn add_user_chat_without_profile(
        &self,
        scope: &MemoryScope,
        content: &str,
        mood: &str,
    ) -> Result<i64, String> {
        self.append_chat(scope, "user", content, mood, profile::Recording::Excluded)
    }

    fn append_chat(
        &self,
        scope: &MemoryScope,
        role: &str,
        content: &str,
        mood: &str,
        recording: profile::Recording,
    ) -> Result<i64, String> {
        let now = unix_now_f64();
        let scope_str = scope.as_db_str();
        let recent_only = matches!(recording, profile::Recording::ContextOnly);
        let fts_tokens = if recent_only {
            String::new()
        } else {
            tokenize_for_fts(content)
        };
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let tx = guard
            .conn
            .unchecked_transaction()
            .map_err(|e| e.to_string())?;
        tx.execute(
                "INSERT INTO chat_history (role, content, mood, timestamp, summarized, scope, fts_tokens, consolidated)
                 VALUES (?1, ?2, ?3, ?4, 0, ?5, ?6, ?7)",
                params![role, content, mood, now, &scope_str, &fts_tokens, recent_only],
            )
            .map_err(|e| format!("insert chat_history failed: {e}"))?;
        let row_id = guard.conn.last_insert_rowid();
        if !recent_only {
            sync_chat_fts(&guard.conn, row_id, &fts_tokens);
        }

        if scope.is_owner() {
            set_state_conn(&guard.conn, "last_chat", &now.to_string())?;
            if role == "mea" || role == "assistant" {
                let total = get_state_conn(&guard.conn, "total_chats", "0")
                    .parse::<i64>()
                    .unwrap_or(0);
                set_state_conn(&guard.conn, "total_chats", &(total + 1).to_string())?;
            }
            let first_met = get_state_conn(&guard.conn, "first_met", &now.to_string())
                .parse::<f64>()
                .unwrap_or(now);
            let days = ((now - first_met).max(0.0) / 86_400.0) as i64 + 1;
            let old_days = get_state_conn(&guard.conn, "total_days", "0")
                .parse::<i64>()
                .unwrap_or(0);
            if days > old_days {
                set_state_conn(&guard.conn, "total_days", &days.to_string())?;
            }
        }
        match recording {
            profile::Recording::Observe(budget) => {
                profile::observe(&tx, &scope_str, row_id, content, now, budget)?;
            }
            profile::Recording::Excluded => {
                set_state_conn(&tx, &profile::excluded_key(row_id), "1")?
            }
            profile::Recording::History | profile::Recording::ContextOnly => {}
        }
        tx.commit().map_err(|e| e.to_string())?;
        Ok(row_id)
    }

    /// Count only the history in this request's own scope. No attachment
    /// contents or messages from other conversations enter the estimate.
    pub fn recent_chat_chars(&self, scope: &MemoryScope, limit: usize) -> Result<usize, String> {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .conn
            .query_row(
                "SELECT COALESCE(sum(length(content)), 0) FROM (
                 SELECT content FROM chat_history WHERE COALESCE(scope, 'owner') = ?1
                 ORDER BY id DESC LIMIT ?2
             )",
                params![scope.as_db_str(), limit as i64],
                |row| row.get::<_, usize>(0),
            )
            .map_err(|e| format!("count recent chat characters failed: {e}"))
    }

    pub fn get_recent_chats(
        &self,
        limit: usize,
        exclude_summarized: bool,
    ) -> Result<Vec<ChatRecord>, String> {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let sql = if exclude_summarized {
            "SELECT id, role, content, mood, timestamp, COALESCE(scope, 'owner'), COALESCE(consolidated, 0)
             FROM chat_history WHERE summarized = 0 ORDER BY id DESC LIMIT ?1"
        } else {
            "SELECT id, role, content, mood, timestamp, COALESCE(scope, 'owner'), COALESCE(consolidated, 0)
             FROM chat_history ORDER BY id DESC LIMIT ?1"
        };
        let mut stmt = guard
            .conn
            .prepare(sql)
            .map_err(|e| format!("prepare get_recent_chats failed: {e}"))?;
        let mut rows: Vec<ChatRecord> = stmt
            .query_map(params![limit as i64], |row| {
                Ok(ChatRecord {
                    id: row.get(0)?,
                    role: row.get(1)?,
                    content: row.get(2)?,
                    mood: row
                        .get::<_, Option<String>>(3)?
                        .unwrap_or_else(|| "neutral".to_string()),
                    timestamp: row.get(4)?,
                    scope: row.get(5)?,
                    consolidated: row.get::<_, i64>(6)? != 0,
                })
            })
            .map_err(|e| format!("query get_recent_chats failed: {e}"))?
            .filter_map(Result::ok)
            .collect();
        rows.reverse();
        Ok(rows)
    }

    pub fn mark_chats_summarized(&self, ids: &[i64]) -> Result<(), String> {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        for &id in ids {
            guard
                .conn
                .execute(
                    "UPDATE chat_history SET summarized = 1, consolidated = 1 WHERE id = ?1",
                    params![id],
                )
                .map_err(|e| format!("mark_chats_summarized failed: {e}"))?;
        }
        Ok(())
    }

    // ========================
    // Isolated Conversation Timeline (`conversation_turns`)
    // ========================

    /// Persists a terminal turn and trims per `ConversationKey` to `max_turns` (0..=100).
    /// Privacy invariant: `file_attachments` stores ONLY `[{file_name, sha256}]`.
    pub fn save_conversation_turn(
        &self,
        turn: &TurnTranscript,
        max_turns: usize,
    ) -> Result<(), String> {
        let limit = max_turns.min(100);
        let key = &turn.conversation_key;
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());

        if limit == 0 {
            guard
                .conn
                .execute(
                    "DELETE FROM conversation_turns WHERE mode = ?1 AND profile_id = ?2 AND session_id = ?3",
                    params![key.mode, key.profile_id, key.session_id],
                )
                .map_err(|e| format!("clear conversation_turns failed: {e}"))?;
            return Ok(());
        }

        let segments_json = serde_json::to_string(&turn.segments)
            .map_err(|e| format!("serialize segments failed: {e}"))?;
        let system_json = serde_json::to_string(&turn.system_entries)
            .map_err(|e| format!("serialize system_entries failed: {e}"))?;
        let sanitized_attachments: Vec<FileAttachmentMeta> = turn
            .file_attachments
            .iter()
            .filter(|a| !a.file_name.is_empty() && !a.sha256.is_empty())
            .cloned()
            .collect();
        let attachments_json = serde_json::to_string(&sanitized_attachments)
            .map_err(|e| format!("serialize file_attachments failed: {e}"))?;

        guard
            .conn
            .execute(
                "INSERT INTO conversation_turns (
                    mode, profile_id, session_id, turn_id, source, user_text,
                    segments, system_entries, file_attachments, created_at, updated_at,
                    status, error_text
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
                 ON CONFLICT(mode, profile_id, session_id, turn_id) DO UPDATE SET
                    source = excluded.source,
                    user_text = excluded.user_text,
                    segments = excluded.segments,
                    system_entries = excluded.system_entries,
                    file_attachments = excluded.file_attachments,
                    created_at = excluded.created_at,
                    updated_at = excluded.updated_at,
                    status = excluded.status,
                    error_text = excluded.error_text",
                params![
                    key.mode,
                    key.profile_id,
                    key.session_id,
                    turn.turn_id,
                    turn.source,
                    turn.user_text,
                    segments_json,
                    system_json,
                    attachments_json,
                    turn.created_at,
                    turn.updated_at,
                    turn.status.as_str(),
                    turn.error_text,
                ],
            )
            .map_err(|e| format!("upsert conversation_turns failed: {e}"))?;

        guard
            .conn
            .execute(
                "DELETE FROM conversation_turns
                 WHERE mode = ?1 AND profile_id = ?2 AND session_id = ?3
                   AND turn_id NOT IN (
                     SELECT turn_id FROM conversation_turns
                     WHERE mode = ?1 AND profile_id = ?2 AND session_id = ?3
                     ORDER BY updated_at DESC, turn_id DESC
                     LIMIT ?4
                   )",
                params![key.mode, key.profile_id, key.session_id, limit as i64],
            )
            .map_err(|e| format!("trim conversation_turns failed: {e}"))?;

        Ok(())
    }

    pub fn load_conversation_turns(
        &self,
        filter_key: Option<&ConversationKey>,
        max_total: usize,
    ) -> Result<Vec<TurnTranscript>, String> {
        let limit = max_total.min(5000);
        if limit == 0 {
            return Ok(Vec::new());
        }
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut turns = Vec::new();

        let map_row = |row: &rusqlite::Row<'_>| -> rusqlite::Result<Option<TurnTranscript>> {
            let mode: String = row.get(0)?;
            let profile_id: String = row.get(1)?;
            let session_id: String = row.get(2)?;
            let turn_id: String = row.get(3)?;
            let source: String = row.get(4)?;
            let user_text: String = row.get(5)?;
            let raw_segments: String = row.get(6)?;
            let raw_entries: String = row.get(7)?;
            let raw_attachments: String = row
                .get::<_, Option<String>>(8)?
                .unwrap_or_else(|| "[]".to_string());
            let created_at: f64 = row.get(9)?;
            let updated_at: f64 = row.get(10)?;
            let status_str: String = row.get(11)?;
            let error_text: String = row.get(12)?;

            let segments: Vec<ReplySegment> = match serde_json::from_str(&raw_segments) {
                Ok(v) => v,
                Err(_) => return Ok(None),
            };
            let system_entries: Vec<SystemTimelineEntry> =
                serde_json::from_str(&raw_entries).unwrap_or_default();
            let file_attachments: Vec<FileAttachmentMeta> =
                serde_json::from_str(&raw_attachments).unwrap_or_default();

            Ok(Some(TurnTranscript {
                conversation_key: ConversationKey::new(mode, profile_id, session_id),
                turn_id,
                source,
                user_text,
                segments,
                system_entries,
                file_attachments,
                created_at,
                updated_at,
                status: TurnStatus::from_db_str(&status_str),
                error_text,
            }))
        };

        if let Some(key) = filter_key {
            let mut stmt = guard
                .conn
                .prepare(
                    "SELECT mode, profile_id, session_id, turn_id, source, user_text,
                            segments, system_entries, file_attachments, created_at, updated_at,
                            status, error_text
                     FROM conversation_turns
                     WHERE mode = ?1 AND profile_id = ?2 AND session_id = ?3
                     ORDER BY updated_at DESC, turn_id DESC
                     LIMIT ?4",
                )
                .map_err(|e| format!("prepare load_conversation_turns failed: {e}"))?;
            let iter = stmt
                .query_map(
                    params![key.mode, key.profile_id, key.session_id, limit as i64],
                    map_row,
                )
                .map_err(|e| format!("query load_conversation_turns failed: {e}"))?;
            for item in iter.flatten().flatten() {
                turns.push(item);
            }
        } else {
            let mut stmt = guard
                .conn
                .prepare(
                    "SELECT mode, profile_id, session_id, turn_id, source, user_text,
                            segments, system_entries, file_attachments, created_at, updated_at,
                            status, error_text
                     FROM conversation_turns
                     ORDER BY updated_at DESC, turn_id DESC
                     LIMIT ?1",
                )
                .map_err(|e| format!("prepare load_conversation_turns failed: {e}"))?;
            let iter = stmt
                .query_map(params![limit as i64], map_row)
                .map_err(|e| format!("query load_conversation_turns failed: {e}"))?;
            for item in iter.flatten().flatten() {
                turns.push(item);
            }
        }

        turns.reverse();
        Ok(turns)
    }

    // ========================
    // Memory CRUD (v6 compatible + v7 Scoped & Bi-temporal)
    // ========================

    #[allow(clippy::too_many_arguments)]
    pub fn create_memory(
        &self,
        content: &str,
        importance: i64,
        memory_type: &str,
        tags: &[String],
        metadata: &Value,
        source_ids: &[i64],
        decay_factor: f64,
    ) -> Result<i64, String> {
        let input = MemoryCreateInput {
            scope: SCOPE_OWNER.to_string(),
            content: content.to_string(),
            importance,
            kind: memory_type.to_string(),
            emotion: String::new(),
            entities: Vec::new(),
            tags: tags.to_vec(),
            source: "manual".to_string(),
            metadata: metadata.clone(),
            source_ids: source_ids.to_vec(),
            decay_factor,
            pinned: false,
            locked: false,
            valid_from: None,
            valid_until: None,
        };
        self.create_memory_v2(&input)
    }

    pub fn create_memory_v2(&self, input: &MemoryCreateInput) -> Result<i64, String> {
        let scope = MemoryScope::parse(&input.scope).as_db_str();
        let kind = if input.kind.trim().is_empty() {
            "fact"
        } else {
            input.kind.trim()
        };
        let emb = compute_embedding(&input.content);
        let emb_json =
            serde_json::to_string(&emb).map_err(|e| format!("serialize embedding failed: {e}"))?;
        let tags_json = serde_json::to_string(&input.tags).unwrap_or_else(|_| "[]".to_string());
        let entities_json =
            serde_json::to_string(&input.entities).unwrap_or_else(|_| "[]".to_string());
        let meta_json = serde_json::to_string(&input.metadata).unwrap_or_else(|_| "{}".to_string());
        let src_json =
            serde_json::to_string(&input.source_ids).unwrap_or_else(|_| "[]".to_string());
        let fts_tokens =
            compose_memory_fts_tokens(&input.content, &input.tags, &input.entities, &input.emotion);
        let now = unix_now_f64();
        let valid_from = input.valid_from.or(Some(now));

        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .conn
            .execute(
                "INSERT INTO memories (
                    content, importance, source, created, last_recalled, tags, metadata,
                    memory_type, embedding, decay_factor, updated, access_count, source_ids,
                    last_decay, scope, kind, emotion, entities, pinned, locked,
                    valid_from, valid_until, superseded_by, fts_tokens, embedding_model
                 ) VALUES (
                    ?1, ?2, ?3, ?4, ?4, ?5, ?6,
                    ?7, ?8, ?9, ?4, 1, ?10,
                    ?4, ?11, ?7, ?12, ?13, ?14, ?15,
                    ?16, ?17, NULL, ?18, ''
                 )",
                params![
                    input.content,
                    input.importance.clamp(0, 10),
                    input.source,
                    now,
                    tags_json,
                    meta_json,
                    kind,
                    emb_json,
                    input.decay_factor,
                    src_json,
                    scope,
                    input.emotion,
                    entities_json,
                    if input.pinned { 1i64 } else { 0i64 },
                    if input.locked { 1i64 } else { 0i64 },
                    valid_from,
                    input.valid_until,
                    fts_tokens,
                ],
            )
            .map_err(|e| format!("create_memory_v2 failed: {e}"))?;
        let mid = guard.conn.last_insert_rowid();
        sync_memory_fts(&guard.conn, mid, &fts_tokens);
        guard.emb_cache.insert(mid, emb);
        let _ = enforce_memory_cap_inner(&mut guard, &["milestone"]);
        Ok(mid)
    }

    pub fn get_memory(&self, id: i64) -> Result<Option<MemoryRecord>, String> {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let sql = format!("SELECT {SELECT_MEMORY_COLS} FROM memories m WHERE m.id = ?1");
        guard
            .conn
            .query_row(&sql, params![id], row_to_memory)
            .optional()
            .map_err(|e| format!("get_memory failed: {e}"))
    }

    pub fn update_memory(
        &self,
        id: i64,
        content: Option<&str>,
        importance: Option<i64>,
        memory_type: Option<&str>,
        tags: Option<&[String]>,
    ) -> Result<bool, String> {
        let patch = MemoryUpdatePatch {
            content: content.map(ToString::to_string),
            importance,
            kind: memory_type.map(ToString::to_string),
            tags: tags.map(|t| t.to_vec()),
            ..Default::default()
        };
        self.update_memory_v2(id, &patch)
    }

    pub fn update_memory_v2(&self, id: i64, patch: &MemoryUpdatePatch) -> Result<bool, String> {
        let existing = match self.get_memory(id)? {
            Some(m) => m,
            None => return Ok(false),
        };

        let new_content = patch.content.as_deref().unwrap_or(&existing.content);
        let new_importance = patch.importance.unwrap_or(existing.importance).clamp(0, 10);
        let new_kind = patch.kind.as_deref().unwrap_or(&existing.kind);
        let new_emotion = patch.emotion.as_deref().unwrap_or(&existing.emotion);
        let new_entities = patch.entities.as_ref().unwrap_or(&existing.entities);
        let new_tags = patch.tags.as_ref().unwrap_or(&existing.tags);
        let new_pinned = patch.pinned.unwrap_or(existing.pinned);
        let new_locked = patch.locked.unwrap_or(existing.locked);
        let new_valid_from = patch.valid_from.unwrap_or(existing.valid_from);
        let new_valid_until = patch.valid_until.unwrap_or(existing.valid_until);

        let tags_json = serde_json::to_string(new_tags).unwrap_or_else(|_| "[]".to_string());
        let entities_json =
            serde_json::to_string(new_entities).unwrap_or_else(|_| "[]".to_string());
        let fts_tokens =
            compose_memory_fts_tokens(new_content, new_tags, new_entities, new_emotion);
        let now = unix_now_f64();

        let content_changed = patch
            .content
            .as_deref()
            .map(|c| c != existing.content)
            .unwrap_or(false);
        let new_emb = content_changed.then(|| compute_embedding(new_content));

        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let rows = if let Some(ref emb) = new_emb {
            let emb_json = serde_json::to_string(emb).unwrap_or_else(|_| "[]".to_string());
            guard
                .conn
                .execute(
                    "UPDATE memories SET
                        content = ?1, importance = ?2, memory_type = ?3, kind = ?3,
                        emotion = ?4, entities = ?5, tags = ?6, pinned = ?7, locked = ?8,
                        valid_from = ?9, valid_until = ?10, embedding = ?11, fts_tokens = ?12,
                        dense_embedding = NULL, embedding_model = '', updated = ?13
                     WHERE id = ?14",
                    params![
                        new_content,
                        new_importance,
                        new_kind,
                        new_emotion,
                        entities_json,
                        tags_json,
                        if new_pinned { 1i64 } else { 0i64 },
                        if new_locked { 1i64 } else { 0i64 },
                        new_valid_from,
                        new_valid_until,
                        emb_json,
                        fts_tokens,
                        now,
                        id,
                    ],
                )
                .map_err(|e| format!("update_memory_v2 failed: {e}"))?
        } else {
            guard
                .conn
                .execute(
                    "UPDATE memories SET
                        importance = ?1, memory_type = ?2, kind = ?2,
                        emotion = ?3, entities = ?4, tags = ?5, pinned = ?6, locked = ?7,
                        valid_from = ?8, valid_until = ?9, fts_tokens = ?10, updated = ?11
                     WHERE id = ?12",
                    params![
                        new_importance,
                        new_kind,
                        new_emotion,
                        entities_json,
                        tags_json,
                        if new_pinned { 1i64 } else { 0i64 },
                        if new_locked { 1i64 } else { 0i64 },
                        new_valid_from,
                        new_valid_until,
                        fts_tokens,
                        now,
                        id,
                    ],
                )
                .map_err(|e| format!("update_memory_v2 failed: {e}"))?
        };

        if rows > 0 {
            sync_memory_fts(&guard.conn, id, &fts_tokens);
            if let Some(emb) = new_emb {
                guard.emb_cache.insert(id, emb);
            }
            Ok(true)
        } else {
            Ok(false)
        }
    }

    /// Restores a previously superseded / soft-invalidated memory back to active state.
    pub fn restore_superseded_memory(&self, id: i64) -> Result<bool, String> {
        let now = unix_now_f64();
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let rows = guard
            .conn
            .execute(
                "UPDATE memories SET superseded_by = NULL, valid_until = NULL, updated = ?1 WHERE id = ?2",
                params![now, id],
            )
            .map_err(|e| format!("restore_superseded_memory failed: {e}"))?;
        Ok(rows > 0)
    }

    pub fn delete_memory(&self, id: i64) -> Result<bool, String> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let rows = guard
            .conn
            .execute("DELETE FROM memories WHERE id = ?1", params![id])
            .map_err(|e| format!("delete_memory failed: {e}"))?;
        if rows > 0 {
            delete_memory_fts(&guard.conn, id);
            guard.emb_cache.remove(&id);
            Ok(true)
        } else {
            Ok(false)
        }
    }

    /// Stores a dense `f32` embedding for a memory row (called after optional Embedding API request).
    pub fn set_memory_dense_embedding(
        &self,
        id: i64,
        model_name: &str,
        vector: &[f32],
    ) -> Result<bool, String> {
        let blob = encode_dense_f32(vector);
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let rows = guard
            .conn
            .execute(
                "UPDATE memories SET dense_embedding = ?1, embedding_model = ?2 WHERE id = ?3",
                params![blob, model_name, id],
            )
            .map_err(|e| format!("set_memory_dense_embedding failed: {e}"))?;
        Ok(rows > 0)
    }

    /// Lists active memories that do not yet have a dense embedding for `model_name`.
    pub fn list_memories_needing_embedding(
        &self,
        model_name: &str,
        limit: usize,
    ) -> Result<Vec<(i64, String)>, String> {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut stmt = guard
            .conn
            .prepare(
                "SELECT id, content FROM memories
                 WHERE superseded_by IS NULL
                   AND (dense_embedding IS NULL OR embedding_model != ?1)
                 ORDER BY updated DESC
                 LIMIT ?2",
            )
            .map_err(|e| format!("prepare list_memories_needing_embedding failed: {e}"))?;
        let rows = stmt
            .query_map(params![model_name, limit.clamp(1, 200) as i64], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
            })
            .map_err(|e| format!("query list_memories_needing_embedding failed: {e}"))?
            .filter_map(Result::ok)
            .collect();
        Ok(rows)
    }

    pub fn list_memories(
        &self,
        page: usize,
        page_size: usize,
        memory_type: Option<&str>,
    ) -> Result<(Vec<MemoryRecord>, usize), String> {
        let filter = MemoryListFilter {
            scope: None,
            kind: memory_type.map(ToString::to_string),
            pinned_only: false,
            include_inactive: false,
        };
        self.list_memories_v2(page, page_size, &filter)
    }

    pub fn list_memories_v2(
        &self,
        page: usize,
        page_size: usize,
        filter: &MemoryListFilter,
    ) -> Result<(Vec<MemoryRecord>, usize), String> {
        let page = page.max(1);
        let page_size = page_size.clamp(1, 200);
        let offset = (page - 1) * page_size;
        let now = unix_now_f64();

        let mut where_parts: Vec<String> = Vec::new();
        let mut bind_strings: Vec<String> = Vec::new();

        if let Some(ref sc) = filter.scope {
            if !sc.trim().is_empty() {
                let norm = MemoryScope::parse(sc).as_db_str();
                bind_strings.push(norm);
                where_parts.push(format!(
                    "COALESCE(m.scope, 'owner') = ?{}",
                    bind_strings.len()
                ));
            }
        }
        if let Some(ref k) = filter.kind {
            if !k.trim().is_empty() {
                bind_strings.push(k.trim().to_string());
                where_parts.push(format!(
                    "COALESCE(m.kind, COALESCE(m.memory_type, 'fact')) = ?{}",
                    bind_strings.len()
                ));
            }
        }
        if filter.pinned_only {
            where_parts.push("COALESCE(m.pinned, 0) = 1".to_string());
        }
        if !filter.include_inactive {
            where_parts.push(format!(
                "m.superseded_by IS NULL AND (m.valid_until IS NULL OR m.valid_until > {now})"
            ));
        }

        let where_clause = if where_parts.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", where_parts.join(" AND "))
        };

        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());

        let count_sql = format!("SELECT COUNT(*) FROM memories m {where_clause}");
        let total: i64 = {
            let mut stmt = guard
                .conn
                .prepare(&count_sql)
                .map_err(|e| format!("prepare list_memories_v2 count failed: {e}"))?;
            let refs: Vec<&dyn rusqlite::ToSql> = bind_strings
                .iter()
                .map(|s| s as &dyn rusqlite::ToSql)
                .collect();
            stmt.query_row(refs.as_slice(), |r| r.get(0))
                .map_err(|e| format!("query list_memories_v2 count failed: {e}"))?
        };

        let list_sql = format!(
            "SELECT {SELECT_MEMORY_COLS}
             FROM memories m
             {where_clause}
             ORDER BY COALESCE(m.pinned, 0) DESC, m.superseded_by IS NOT NULL ASC, m.updated DESC, m.id DESC
             LIMIT {} OFFSET {}",
            page_size, offset
        );
        let mut stmt = guard
            .conn
            .prepare(&list_sql)
            .map_err(|e| format!("prepare list_memories_v2 failed: {e}"))?;
        let refs: Vec<&dyn rusqlite::ToSql> = bind_strings
            .iter()
            .map(|s| s as &dyn rusqlite::ToSql)
            .collect();
        let records: Vec<MemoryRecord> = stmt
            .query_map(refs.as_slice(), row_to_memory)
            .map_err(|e| format!("query list_memories_v2 failed: {e}"))?
            .filter_map(Result::ok)
            .collect();

        Ok((records, total as usize))
    }

    /// Backwards-compatible owner-scoped hybrid search.
    pub fn search_memories(
        &self,
        query: &str,
        limit: usize,
        memory_type: Option<&str>,
    ) -> Result<Vec<MemoryRecord>, String> {
        self.search_memories_hybrid(&MemoryScope::Owner, query, limit, memory_type, None, None)
    }

    /// Hybrid FTS5 + optional dense vector RRF retrieval scoped to `scope`.
    pub fn search_memories_hybrid(
        &self,
        scope: &MemoryScope,
        query: &str,
        limit: usize,
        kind_filter: Option<&str>,
        embedding_model: Option<&str>,
        query_embedding: Option<&[f32]>,
    ) -> Result<Vec<MemoryRecord>, String> {
        let now = unix_now_f64();
        let scope_str = scope.as_db_str();
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        search_memories_hybrid_conn(
            &guard.conn,
            &scope_str,
            query,
            limit,
            kind_filter,
            false,
            embedding_model,
            query_embedding,
            now,
            true,
        )
    }

    /// Lists all distinct memory scopes present in the database (always includes `"owner"` first).
    pub fn list_scopes(&self) -> Result<Vec<String>, String> {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut set: HashSet<String> = HashSet::new();
        set.insert(SCOPE_OWNER.to_string());
        for sql in [
            "SELECT DISTINCT COALESCE(scope, 'owner') FROM memories",
            "SELECT DISTINCT COALESCE(scope, 'owner') FROM core_profile_slots",
            "SELECT DISTINCT COALESCE(scope, 'owner') FROM memory_lorebook",
            "SELECT DISTINCT COALESCE(scope, 'owner') FROM memory_foresights",
            "SELECT DISTINCT COALESCE(scope, 'owner') FROM chat_history",
        ] {
            if let Ok(mut stmt) = guard.conn.prepare(sql) {
                if let Ok(rows) = stmt.query_map([], |r| r.get::<_, String>(0)) {
                    for s in rows.flatten() {
                        if !s.trim().is_empty() {
                            set.insert(s);
                        }
                    }
                }
            }
        }
        let mut out: Vec<String> = set.into_iter().collect();
        out.sort_by(|a, b| match (a == SCOPE_OWNER, b == SCOPE_OWNER) {
            (true, false) => std::cmp::Ordering::Less,
            (false, true) => std::cmp::Ordering::Greater,
            _ => a.cmp(b),
        });
        Ok(out)
    }

    // ========================
    // Core Profile Slots
    // ========================

    pub fn list_core_profile_slots(
        &self,
        scope: &MemoryScope,
    ) -> Result<Vec<CoreProfileSlot>, String> {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        load_core_profile_slots_conn(&guard.conn, &scope.as_db_str())
    }

    pub fn upsert_core_profile_slot(
        &self,
        scope: &MemoryScope,
        slot_key: &str,
        content: &str,
        locked: bool,
    ) -> Result<(), String> {
        let key = slot_key.trim();
        let now = unix_now_f64();
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        profile::check_manual_key(&guard.conn, &scope.as_db_str(), key)?;
        guard
            .conn
            .execute(
                "INSERT INTO core_profile_slots (scope, slot_key, content, locked, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(scope, slot_key) DO UPDATE SET
                    content = excluded.content,
                    locked = excluded.locked,
                    updated_at = excluded.updated_at",
                params![
                    scope.as_db_str(),
                    key,
                    content.trim(),
                    if locked { 1i64 } else { 0i64 },
                    now
                ],
            )
            .map_err(|e| format!("upsert_core_profile_slot failed: {e}"))?;
        Ok(())
    }

    pub fn delete_core_profile_slot(
        &self,
        scope: &MemoryScope,
        slot_key: &str,
    ) -> Result<bool, String> {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let tx = guard
            .conn
            .unchecked_transaction()
            .map_err(|e| e.to_string())?;
        let rows = tx
            .execute(
                "DELETE FROM core_profile_slots WHERE scope = ?1 AND slot_key = ?2",
                params![scope.as_db_str(), slot_key.trim()],
            )
            .map_err(|e| format!("delete_core_profile_slot failed: {e}"))?;
        if rows > 0 {
            profile::forget_before_now(&tx, &scope.as_db_str(), slot_key.trim())?;
        }
        tx.commit().map_err(|e| e.to_string())?;
        Ok(rows > 0)
    }

    // ========================
    // Role Daily Diaries (Owner Scope)
    // ========================

    pub fn list_diaries(
        &self,
        scope: &MemoryScope,
        limit: usize,
    ) -> Result<Vec<DiaryEntry>, String> {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        load_recent_diaries_conn(&guard.conn, &scope.as_db_str(), limit.clamp(1, 365))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn upsert_diary(
        &self,
        scope: &MemoryScope,
        diary_date: &str,
        mood: &str,
        title: &str,
        content: &str,
        highlights: &[String],
        user_edited: bool,
    ) -> Result<i64, String> {
        if !scope.allows_diary() {
            return Err("diaries are only allowed in owner scope".to_string());
        }
        let date = diary_date.trim();
        if date.is_empty() {
            return Err("diary_date cannot be empty".to_string());
        }
        let now = unix_now_f64();
        let hl_json = serde_json::to_string(highlights).unwrap_or_else(|_| "[]".into());
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .conn
            .execute(
                "INSERT INTO memory_diaries
                 (scope, diary_date, mood, title, content, highlights, source_chat_ids, user_edited, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, '[]', ?7, ?8, ?8)
                 ON CONFLICT(scope, diary_date) DO UPDATE SET
                    mood = excluded.mood,
                    title = excluded.title,
                    content = excluded.content,
                    highlights = excluded.highlights,
                    user_edited = excluded.user_edited,
                    updated_at = excluded.updated_at",
                params![
                    scope.as_db_str(),
                    date,
                    mood.trim(),
                    title.trim(),
                    content.trim(),
                    hl_json,
                    if user_edited { 1i64 } else { 0i64 },
                    now
                ],
            )
            .map_err(|e| format!("upsert_diary failed: {e}"))?;
        let id: i64 = guard
            .conn
            .query_row(
                "SELECT id FROM memory_diaries WHERE scope = ?1 AND diary_date = ?2",
                params![scope.as_db_str(), date],
                |r| r.get(0),
            )
            .unwrap_or(0);
        Ok(id)
    }

    pub fn delete_diary(&self, id: i64) -> Result<bool, String> {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let rows = guard
            .conn
            .execute("DELETE FROM memory_diaries WHERE id = ?1", params![id])
            .map_err(|e| format!("delete_diary failed: {e}"))?;
        Ok(rows > 0)
    }

    // ========================
    // Keyword Lorebook
    // ========================

    pub fn list_lorebook(&self, scope: &MemoryScope) -> Result<Vec<LorebookEntry>, String> {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut stmt = guard
            .conn
            .prepare(
                "SELECT id, scope, title, keywords, content, priority, enabled, created_at, updated_at
                 FROM memory_lorebook
                 WHERE scope = ?1
                 ORDER BY priority DESC, id ASC",
            )
            .map_err(|e| format!("prepare list_lorebook failed: {e}"))?;
        let rows = stmt
            .query_map(params![scope.as_db_str()], |r| {
                let kw_raw: String = r.get(3)?;
                Ok(LorebookEntry {
                    id: r.get(0)?,
                    scope: r.get(1)?,
                    title: r.get(2)?,
                    keywords: serde_json::from_str(&kw_raw).unwrap_or_default(),
                    content: r.get(4)?,
                    priority: r.get(5)?,
                    enabled: r.get::<_, i64>(6)? != 0,
                    created_at: r.get(7)?,
                    updated_at: r.get(8)?,
                })
            })
            .map_err(|e| format!("query list_lorebook failed: {e}"))?
            .filter_map(Result::ok)
            .collect();
        Ok(rows)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn upsert_lorebook_entry(
        &self,
        id: Option<i64>,
        scope: &MemoryScope,
        title: &str,
        keywords: &[String],
        content: &str,
        priority: i64,
        enabled: bool,
    ) -> Result<i64, String> {
        let title = title.trim();
        let content = content.trim();
        if title.is_empty() || content.is_empty() {
            return Err("lorebook title and content cannot be empty".to_string());
        }
        let clean_kws: Vec<String> = keywords
            .iter()
            .map(|k| k.trim().to_string())
            .filter(|k| !k.is_empty())
            .collect();
        let kw_json = serde_json::to_string(&clean_kws).unwrap_or_else(|_| "[]".into());
        let now = unix_now_f64();
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());

        if let Some(eid) = id.filter(|&x| x > 0) {
            guard
                .conn
                .execute(
                    "UPDATE memory_lorebook
                     SET title = ?1, keywords = ?2, content = ?3, priority = ?4, enabled = ?5, updated_at = ?6
                     WHERE id = ?7",
                    params![
                        title,
                        kw_json,
                        content,
                        priority.clamp(1, 10),
                        if enabled { 1i64 } else { 0i64 },
                        now,
                        eid
                    ],
                )
                .map_err(|e| format!("update lorebook failed: {e}"))?;
            Ok(eid)
        } else {
            guard
                .conn
                .execute(
                    "INSERT INTO memory_lorebook
                     (scope, title, keywords, content, priority, enabled, created_at, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7)",
                    params![
                        scope.as_db_str(),
                        title,
                        kw_json,
                        content,
                        priority.clamp(1, 10),
                        if enabled { 1i64 } else { 0i64 },
                        now
                    ],
                )
                .map_err(|e| format!("insert lorebook failed: {e}"))?;
            Ok(guard.conn.last_insert_rowid())
        }
    }

    pub fn delete_lorebook_entry(&self, id: i64) -> Result<bool, String> {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let rows = guard
            .conn
            .execute("DELETE FROM memory_lorebook WHERE id = ?1", params![id])
            .map_err(|e| format!("delete_lorebook_entry failed: {e}"))?;
        Ok(rows > 0)
    }

    pub fn match_lorebook(
        &self,
        scope: &MemoryScope,
        query_text: &str,
        extra_context: &str,
        limit: usize,
    ) -> Result<Vec<LorebookEntry>, String> {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        match_lorebook_conn(
            &guard.conn,
            &scope.as_db_str(),
            query_text,
            extra_context,
            limit,
        )
    }

    // ========================
    // Time-bound Foresights (惦记事项)
    // ========================

    /// Only an explicit personal list edit reaches here. A note has no alarm or
    /// background job. A withdrawal archives one exact active match, never a
    /// guessed index, another scope's note or all items with a shared prefix.
    pub fn edit_chat_note(
        &self,
        scope: &MemoryScope,
        text: &str,
        withdraw: bool,
    ) -> Result<bool, String> {
        let content = text.trim();
        if content.is_empty() {
            return Ok(false);
        }
        let now = unix_now_f64();
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let tx = guard
            .conn
            .unchecked_transaction()
            .map_err(|e| e.to_string())?;
        let key = scope.as_db_str();
        let (id, count): (Option<i64>, i64) = tx
            .query_row(
                "SELECT MIN(id), COUNT(*) FROM memory_foresights
             WHERE scope=?1 AND content=?2 AND status IN ('active','mentioned') AND expires_at>?3",
                params![key, content, now],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .map_err(|e| e.to_string())?;
        if withdraw {
            if count != 1 {
                return Ok(false);
            }
            let n = tx.execute("UPDATE memory_foresights SET status='expired', updated_at=?1 WHERE id=?2 AND scope=?3",
                params![now,id,key]).map_err(|e|e.to_string())?;
            if n != 1 {
                return Ok(false);
            }
        } else if count == 0 {
            insert_foresight(&tx, scope, content, None, now + 7.0 * 86_400.0, now)?;
        }
        tx.commit().map_err(|e| e.to_string())?;
        Ok(true)
    }

    pub fn list_foresights(
        &self,
        scope: &MemoryScope,
        include_closed: bool,
    ) -> Result<Vec<ForesightItem>, String> {
        let now = unix_now_f64();
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let _ = expire_due_foresights_conn(&guard.conn, now);

        let sql = if include_closed {
            "SELECT id, scope, content, due_at, expires_at, status, source_chat_ids, created_at, updated_at
             FROM memory_foresights
             WHERE scope = ?1
             ORDER BY CASE status WHEN 'active' THEN 0 WHEN 'mentioned' THEN 1 ELSE 2 END,
                      COALESCE(due_at, expires_at) ASC, id DESC
             LIMIT 100"
        } else {
            "SELECT id, scope, content, due_at, expires_at, status, source_chat_ids, created_at, updated_at
             FROM memory_foresights
             WHERE scope = ?1 AND status IN ('active', 'mentioned')
             ORDER BY COALESCE(due_at, expires_at) ASC, id DESC
             LIMIT 100"
        };
        let mut stmt = guard
            .conn
            .prepare(sql)
            .map_err(|e| format!("prepare list_foresights failed: {e}"))?;
        let rows = stmt
            .query_map(params![scope.as_db_str()], |r| {
                let src_raw: String = r
                    .get::<_, Option<String>>(6)?
                    .unwrap_or_else(|| "[]".into());
                Ok(ForesightItem {
                    id: r.get(0)?,
                    scope: r.get(1)?,
                    content: r.get(2)?,
                    due_at: r.get(3)?,
                    expires_at: r.get(4)?,
                    status: r.get(5)?,
                    source_chat_ids: serde_json::from_str(&src_raw).unwrap_or_default(),
                    created_at: r.get(7)?,
                    updated_at: r.get(8)?,
                })
            })
            .map_err(|e| format!("query list_foresights failed: {e}"))?
            .filter_map(Result::ok)
            .collect();
        Ok(rows)
    }

    pub fn upsert_foresight(
        &self,
        id: Option<i64>,
        scope: &MemoryScope,
        content: &str,
        due_at: Option<f64>,
        expires_at: Option<f64>,
    ) -> Result<i64, String> {
        let content = content.trim();
        if content.is_empty() {
            return Err("foresight content cannot be empty".to_string());
        }
        let now = unix_now_f64();
        let eff_expires = expires_at.unwrap_or_else(|| {
            due_at
                .map(|d| (d + 2.0 * 86_400.0).max(now + 86_400.0))
                .unwrap_or(now + 7.0 * 86_400.0)
        });
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(fid) = id.filter(|&x| x > 0) {
            guard
                .conn
                .execute(
                    "UPDATE memory_foresights SET content = ?1, due_at = ?2, expires_at = ?3, updated_at = ?4 WHERE id = ?5",
                    params![content, due_at, eff_expires, now, fid],
                )
                .map_err(|e| format!("update foresight failed: {e}"))?;
            Ok(fid)
        } else {
            insert_foresight(&guard.conn, scope, content, due_at, eff_expires, now)
        }
    }

    pub fn set_foresight_status(&self, id: i64, status: &str) -> Result<bool, String> {
        let norm = match status.trim().to_ascii_lowercase().as_str() {
            "active" => "active",
            "mentioned" => "mentioned",
            "done" => "done",
            "expired" => "expired",
            _ => return Err(format!("invalid foresight status: {status}")),
        };
        let now = unix_now_f64();
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let rows = guard
            .conn
            .execute(
                "UPDATE memory_foresights SET status = ?1, updated_at = ?2 WHERE id = ?3",
                params![norm, now, id],
            )
            .map_err(|e| format!("set_foresight_status failed: {e}"))?;
        Ok(rows > 0)
    }

    pub fn delete_foresight(&self, id: i64) -> Result<bool, String> {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let rows = guard
            .conn
            .execute("DELETE FROM memory_foresights WHERE id = ?1", params![id])
            .map_err(|e| format!("delete_foresight failed: {e}"))?;
        Ok(rows > 0)
    }

    // ========================
    // Sleep-time Consolidation Support
    // ========================

    pub fn find_ready_consolidation_scopes(
        &self,
        idle_seconds: f64,
        min_messages: usize,
        batch_trigger_messages: usize,
    ) -> Result<Vec<String>, String> {
        let now = unix_now_f64();
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        find_ready_consolidation_scopes_conn(
            &guard.conn,
            idle_seconds,
            min_messages,
            batch_trigger_messages,
            now,
        )
    }

    pub fn load_pending_consolidation_batch(
        &self,
        scope: &MemoryScope,
        max_batch_messages: usize,
    ) -> Result<Option<PendingConsolidationBatch>, String> {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        load_pending_batch_conn(&guard.conn, &scope.as_db_str(), max_batch_messages)
    }

    pub fn build_consolidation_prompts(
        &self,
        batch: &PendingConsolidationBatch,
        character_name: &str,
    ) -> Result<(String, String), String> {
        let now = unix_now_f64();
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        build_cons_prompts_conn(&guard.conn, batch, character_name, now)
    }

    pub fn apply_consolidation_output(
        &self,
        batch: &PendingConsolidationBatch,
        output: &ConsolidationOutput,
        model_name: &str,
        core_profile_max_chars: usize,
        started_at: f64,
    ) -> Result<(ConsolidationApplyReport, Vec<(i64, String)>), String> {
        let finished_at = unix_now_f64();
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let res = apply_consolidation_output_conn(
            &guard.conn,
            batch,
            output,
            model_name,
            core_profile_max_chars,
            started_at,
            finished_at,
        )?;
        // Invalidate sparse cache so legacy paths stay coherent
        guard.emb_cache_loaded = false;
        guard.emb_cache.clear();
        Ok(res)
    }

    pub fn record_consolidation_failure(
        &self,
        batch: &PendingConsolidationBatch,
        model_name: &str,
        started_at: f64,
        error_text: &str,
    ) {
        let finished_at = unix_now_f64();
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        record_consolidation_failure_conn(
            &guard.conn,
            batch,
            model_name,
            started_at,
            finished_at,
            error_text,
        );
    }

    pub fn list_consolidation_runs(&self, limit: usize) -> Result<Vec<ConsolidationRun>, String> {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut stmt = guard
            .conn
            .prepare(
                "SELECT id, scope, started_at, finished_at, chat_id_start, chat_id_end, chat_count,
                        model, memories_added, memories_superseded, profile_updated, diary_updated,
                        foresights_changed, status, error_text
                 FROM consolidation_runs
                 ORDER BY id DESC
                 LIMIT ?1",
            )
            .map_err(|e| format!("prepare list_consolidation_runs failed: {e}"))?;
        let rows = stmt
            .query_map(params![limit.clamp(1, 100) as i64], |r| {
                Ok(ConsolidationRun {
                    id: r.get(0)?,
                    scope: r.get(1)?,
                    started_at: r.get(2)?,
                    finished_at: r.get(3)?,
                    chat_id_start: r.get(4)?,
                    chat_id_end: r.get(5)?,
                    chat_count: r.get(6)?,
                    model: r.get(7)?,
                    memories_added: r.get(8)?,
                    memories_superseded: r.get(9)?,
                    profile_updated: r.get(10)?,
                    diary_updated: r.get::<_, i64>(11)? != 0,
                    foresights_changed: r.get(12)?,
                    status: r.get(13)?,
                    error_text: r.get(14)?,
                })
            })
            .map_err(|e| format!("query list_consolidation_runs failed: {e}"))?
            .filter_map(Result::ok)
            .collect();
        Ok(rows)
    }

    // ========================
    // Context Builders & Markdown Export
    // ========================

    /// Builds a Prompt Cache-friendly `DirectPromptBundle` for Direct mode multi-turn requests.
    pub fn build_direct_context(
        &self,
        scope: &MemoryScope,
        current_query: &str,
        opts: &RetrievalOptions,
    ) -> Result<DirectPromptBundle, String> {
        let now = unix_now_f64();
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        build_direct_context_conn(&guard.conn, scope, current_query, opts, now)
    }

    /// Backwards-compatible single-string context prompt builder (delegates to owner-scoped v2 engine).
    pub fn build_context_prompt(&self, current_query: &str) -> Result<String, String> {
        let bundle = self.build_direct_context(
            &MemoryScope::Owner,
            current_query,
            &RetrievalOptions::default(),
        )?;
        let mut parts = Vec::new();
        if !bundle.stable_prefix.trim().is_empty() {
            parts.push(bundle.stable_prefix);
        }
        if !bundle.dynamic_context.trim().is_empty() {
            parts.push(bundle.dynamic_context);
        }
        Ok(parts.join("\n\n"))
    }

    /// Exports a human-readable Markdown notebook for `scope`.
    pub fn export_scope_markdown(
        &self,
        scope: &MemoryScope,
        character_name: &str,
    ) -> Result<String, String> {
        let now = unix_now_f64();
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        export_scope_markdown_conn(&guard.conn, scope, character_name, now)
    }

    // ========================
    // Lifecycle Maintenance
    // ========================

    /// Runs full lifecycle maintenance:
    /// 1. Expire due time-bound foresights
    /// 2. Idempotent importance decay (skips `pinned = 1` and `locked = 1`)
    /// 3. Exact content deduplication within same `scope` (skips `locked = 1`)
    /// 4. High-similarity consolidation within same `scope` (guarded against contradictions & locks)
    /// 5. Prune low-importance expired unpinned/unlocked memories
    /// 6. Prune `chat_history` rows with `summarized = 1` / `consolidated = 1` older than retention days
    /// 7. Total memory cap enforcement (`MAX_MEMORIES = 2000`, protecting pinned/locked/milestone)
    pub fn lifecycle_maintenance(
        &self,
        summarized_retention_days: f64,
    ) -> Result<MaintenanceReport, String> {
        let now = unix_now_f64();
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        ensure_emb_cache(&mut guard);

        let expired_foresights = expire_due_foresights_conn(&guard.conn, now).unwrap_or(0);

        let mut report = MaintenanceReport {
            decayed: 0,
            deduplicated: 0,
            consolidated: 0,
            pruned_memories: 0,
            pruned_summarized_chats: 0,
            capped_memories: 0,
            expired_foresights,
        };

        // 1. Decay (never decay pinned, locked, or superseded memories)
        {
            let mut stmt = guard
                .conn
                .prepare(
                    "SELECT id, importance, COALESCE(kind, COALESCE(memory_type, 'fact')),
                            last_recalled, last_decay, decay_factor
                     FROM memories
                     WHERE COALESCE(pinned, 0) = 0
                       AND COALESCE(locked, 0) = 0
                       AND superseded_by IS NULL",
                )
                .map_err(|e| format!("decay query failed: {e}"))?;
            let rows: Vec<(i64, i64, String, f64, f64, f64)> = stmt
                .query_map([], |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get::<_, Option<String>>(2)?
                            .unwrap_or_else(|| "fact".to_string()),
                        r.get::<_, Option<f64>>(3)?.unwrap_or(0.0),
                        r.get::<_, Option<f64>>(4)?.unwrap_or(0.0),
                        r.get::<_, Option<f64>>(5)?.unwrap_or(1.0),
                    ))
                })
                .map_err(|e| format!("decay map failed: {e}"))?
                .filter_map(Result::ok)
                .collect();

            for (id, imp, mtype, lr, ld, df) in rows {
                let reference = lr.max(ld);
                let days = (now - reference) / 86_400.0;
                if days >= DECAY_DAYS && df > 0.0 {
                    let ticks = (days / DECAY_DAYS) as i64;
                    if ticks > 0 {
                        let floor = if mtype == "summary" || mtype == "milestone" {
                            DECAY_FLOOR_SUMMARY
                        } else {
                            DECAY_FLOOR_FACT
                        };
                        let new_imp = (imp - ticks).max(floor);
                        if new_imp != imp {
                            let _ = guard.conn.execute(
                                "UPDATE memories SET importance = ?1, last_decay = ?2 WHERE id = ?3",
                                params![new_imp, now, id],
                            );
                            report.decayed += 1;
                        }
                    }
                }
            }
        }

        // 2. Exact deduplication within same scope (respects pinned/locked)
        let mut dup_ids = HashSet::new();
        {
            let rows: Vec<(i64, String, String, i64, i64)> = {
                let mut stmt = guard
                    .conn
                    .prepare(
                        "SELECT id, COALESCE(scope, 'owner'), content, COALESCE(pinned, 0), COALESCE(locked, 0)
                         FROM memories
                         WHERE superseded_by IS NULL
                         ORDER BY COALESCE(pinned, 0) DESC, COALESCE(locked, 0) DESC, id ASC",
                    )
                    .map_err(|e| format!("dedup query failed: {e}"))?;
                let res = stmt
                    .query_map([], |r| {
                        Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
                    })
                    .map_err(|e| format!("dedup map failed: {e}"))?
                    .filter_map(Result::ok)
                    .collect();
                res
            };
            let mut seen = HashSet::new();
            for (id, scope, content, pinned, locked) in rows {
                let key = format!("{scope}:{}", content_sha256_hex(&content));
                if !seen.insert(key) && pinned == 0 && locked == 0 {
                    dup_ids.insert(id);
                }
            }
            for &did in &dup_ids {
                let _ = guard
                    .conn
                    .execute("DELETE FROM memories WHERE id = ?1", params![did]);
                delete_memory_fts(&guard.conn, did);
                guard.emb_cache.remove(&did);
            }
            report.deduplicated = dup_ids.len();
        }

        // 3. Similarity consolidation within same scope (guarded against contradictions & locks)
        {
            let sql = format!(
                "SELECT {SELECT_MEMORY_COLS}
                 FROM memories m
                 WHERE m.superseded_by IS NULL
                   AND COALESCE(m.pinned, 0) = 0
                   AND COALESCE(m.locked, 0) = 0
                 ORDER BY m.importance DESC
                 LIMIT ?1"
            );
            let all_mems: Vec<MemoryRecord> = {
                let mut stmt = guard
                    .conn
                    .prepare(&sql)
                    .map_err(|e| format!("consolidation query failed: {e}"))?;
                let res = stmt
                    .query_map(params![MAX_CONSOLIDATION_MEMORIES as i64], row_to_memory)
                    .map_err(|e| format!("consolidation map failed: {e}"))?
                    .filter_map(Result::ok)
                    .collect();
                res
            };

            let mut merged_ids = HashSet::new();
            for i in 0..all_mems.len() {
                if merged_ids.contains(&all_mems[i].id) {
                    continue;
                }
                for j in (i + 1)..all_mems.len() {
                    if merged_ids.contains(&all_mems[j].id) {
                        continue;
                    }
                    let (a, b) = (&all_mems[i], &all_mems[j]);
                    if a.scope != b.scope || a.kind != b.kind {
                        continue;
                    }
                    let (Some(ea), Some(eb)) =
                        (guard.emb_cache.get(&a.id), guard.emb_cache.get(&b.id))
                    else {
                        continue;
                    };
                    if cosine_similarity_sparse(ea, eb) < CONSOLIDATION_SIMILARITY {
                        continue;
                    }
                    if has_contradiction(&a.content, &b.content) {
                        continue;
                    }
                    let (target, victim) = if a.created >= b.created {
                        (a, b)
                    } else {
                        (b, a)
                    };
                    let mut tags: Vec<String> = target.tags.clone();
                    for t in &victim.tags {
                        if !tags.contains(t) {
                            tags.push(t.clone());
                        }
                    }
                    let merged_imp = target.importance.max(victim.importance);
                    let merged_access = target.access_count + victim.access_count;
                    let tags_json =
                        serde_json::to_string(&tags).unwrap_or_else(|_| "[]".to_string());
                    let _ = guard.conn.execute(
                        "UPDATE memories SET tags = ?1, importance = ?2, access_count = ?3, updated = ?4 WHERE id = ?5",
                        params![tags_json, merged_imp, merged_access, now, target.id],
                    );
                    let _ = guard.conn.execute(
                        "UPDATE memories SET importance = 0, valid_until = ?1, superseded_by = ?2, updated = ?1 WHERE id = ?3",
                        params![now, target.id, victim.id],
                    );
                    guard.emb_cache.remove(&victim.id);
                    merged_ids.insert(victim.id);
                    report.consolidated += 1;
                }
            }
        }

        // 4. Prune low-importance expired unpinned/unlocked memories
        {
            let ids: Vec<i64> = {
                let mut stmt = guard
                    .conn
                    .prepare(
                        "SELECT id FROM memories
                         WHERE importance <= ?1
                           AND COALESCE(pinned, 0) = 0
                           AND COALESCE(locked, 0) = 0
                           AND memory_type NOT IN ('summary', 'milestone')
                           AND (last_recalled IS NULL OR ?2 - last_recalled >= ?3)",
                    )
                    .map_err(|e| format!("prune query failed: {e}"))?;
                let res = stmt
                    .query_map(
                        params![PRUNE_IMPORTANCE_FLOOR, now, PRUNE_DAYS * 86_400.0],
                        |r| r.get(0),
                    )
                    .map_err(|e| format!("prune map failed: {e}"))?
                    .filter_map(Result::ok)
                    .collect();
                res
            };
            for id in ids {
                let _ = guard
                    .conn
                    .execute("DELETE FROM memories WHERE id = ?1", params![id]);
                delete_memory_fts(&guard.conn, id);
                guard.emb_cache.remove(&id);
                report.pruned_memories += 1;
            }
        }

        // 5. Prune old summarized/consolidated `chat_history` rows (also cleans `chat_history_fts`)
        let cutoff = now - summarized_retention_days.max(0.0) * 86_400.0;
        let old_chat_ids: Vec<i64> = {
            let mut stmt = guard
                .conn
                .prepare(
                    "SELECT id FROM chat_history
                     WHERE (summarized = 1 OR COALESCE(consolidated, 0) = 1)
                       AND timestamp < ?1",
                )
                .map_err(|e| format!("select old chat_history failed: {e}"))?;
            let res = stmt
                .query_map(params![cutoff], |r| r.get(0))
                .map_err(|e| format!("map old chat_history failed: {e}"))?
                .filter_map(Result::ok)
                .collect();
            res
        };
        for cid in &old_chat_ids {
            let _ = guard
                .conn
                .execute("DELETE FROM chat_history WHERE id = ?1", params![cid]);
            delete_chat_fts(&guard.conn, *cid);
            let _ = profile::clear_exclusion(&guard.conn, *cid);
        }
        report.pruned_summarized_chats = old_chat_ids.len();

        // 6. Enforce MAX_MEMORIES cap (protects pinned, locked, summary, milestone)
        report.capped_memories = enforce_memory_cap_inner(&mut guard, &["summary", "milestone"]);

        Ok(report)
    }

    /// Clears all local memories, diaries, lorebook, foresights, core profile, chat history, events, and timelines.
    pub fn reset_all(&self) -> Result<(), String> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .conn
            .execute_batch(
                "DELETE FROM chat_history;
                 DELETE FROM mea_state;
                 DELETE FROM events;
                 DELETE FROM memories;
                 DELETE FROM conversation_turns;
                 DELETE FROM core_profile_slots;
                 DELETE FROM memory_diaries;
                 DELETE FROM memory_lorebook;
                 DELETE FROM memory_foresights;
                 DELETE FROM consolidation_runs;",
            )
            .map_err(|e| format!("reset_all failed: {e}"))?;
        let _ = guard
            .conn
            .execute_batch("DELETE FROM memories_fts; DELETE FROM chat_history_fts;");
        guard.emb_cache.clear();
        guard.emb_cache_loaded = true;
        ensure_defaults(&guard.conn)?;
        Ok(())
    }
}

fn ensure_defaults(conn: &Connection) -> Result<(), String> {
    let now = unix_now_f64().to_string();
    let defaults = [
        ("affection", "5"),
        ("mood", "平静"),
        ("mood_updated", now.as_str()),
        ("last_chat", now.as_str()),
        ("total_chats", "0"),
        ("total_days", "0"),
        ("first_met", now.as_str()),
        ("nickname", ""),
        ("master_name", "主人"),
        ("messages_since_summary", "0"),
    ];
    for (k, v) in defaults {
        conn.execute(
            "INSERT OR IGNORE INTO mea_state (key, value) VALUES (?1, ?2)",
            params![k, v],
        )
        .map_err(|e| format!("ensure_defaults failed: {e}"))?;
    }
    Ok(())
}

pub(crate) fn get_state_conn(conn: &Connection, key: &str, default: &str) -> String {
    conn.query_row(
        "SELECT value FROM mea_state WHERE key = ?1",
        params![key],
        |r| r.get::<_, String>(0),
    )
    .unwrap_or_else(|_| default.to_string())
}

fn set_state_conn(conn: &Connection, key: &str, value: &str) -> Result<(), String> {
    conn.execute(
        "INSERT OR REPLACE INTO mea_state (key, value) VALUES (?1, ?2)",
        params![key, value],
    )
    .map_err(|e| format!("set_state failed: {e}"))?;
    Ok(())
}

fn ensure_emb_cache(inner: &mut DbInner) {
    if inner.emb_cache_loaded {
        return;
    }
    if let Ok(mut stmt) = inner.conn.prepare("SELECT id, embedding FROM memories") {
        if let Ok(rows) = stmt.query_map([], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, Option<String>>(1)?))
        }) {
            for (id, emb_opt) in rows.flatten() {
                if let Some(emb_str) = emb_opt.filter(|s| !s.is_empty()) {
                    if let Ok(parsed) = serde_json::from_str::<Vec<(usize, f64)>>(&emb_str) {
                        inner.emb_cache.insert(id, parsed);
                    }
                }
            }
        }
    }
    inner.emb_cache_loaded = true;
}

fn enforce_memory_cap_inner(inner: &mut DbInner, avoid_types: &[&str]) -> usize {
    let total: i64 = inner
        .conn
        .query_row("SELECT COUNT(*) FROM memories", [], |r| r.get(0))
        .unwrap_or(0);
    if (total as usize) <= MAX_MEMORIES {
        return 0;
    }
    let excess = (total as usize - MAX_MEMORIES) as i64;
    let avoid_clause = if avoid_types.is_empty() {
        String::new()
    } else {
        let quoted: Vec<String> = avoid_types.iter().map(|t| format!("'{t}'")).collect();
        format!("AND memory_type NOT IN ({})", quoted.join(", "))
    };
    let sql = format!(
        "SELECT id FROM memories
         WHERE importance <= 2
           AND COALESCE(pinned, 0) = 0
           AND COALESCE(locked, 0) = 0
           {avoid_clause}
         ORDER BY importance ASC, last_recalled ASC, id ASC
         LIMIT ?1"
    );
    let ids: Vec<i64> = inner
        .conn
        .prepare(&sql)
        .and_then(|mut stmt| {
            let rows = stmt
                .query_map(params![excess], |r| r.get(0))?
                .filter_map(Result::ok)
                .collect();
            Ok(rows)
        })
        .unwrap_or_default();

    for &mid in &ids {
        let _ = inner
            .conn
            .execute("DELETE FROM memories WHERE id = ?1", params![mid]);
        delete_memory_fts(&inner.conn, mid);
        inner.emb_cache.remove(&mid);
    }
    ids.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_db_path(name: &str) -> PathBuf {
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("meapet_mem_test_{name}_{ts}"));
        fs::create_dir_all(&dir).unwrap();
        dir.join("mea_memory.db")
    }

    #[test]
    fn schema_v6_to_v7_backup_before_upgrade_and_fts_backfill() {
        let db_path = temp_db_path("upgrade_v6_to_v7");
        {
            let conn = Connection::open(&db_path).unwrap();
            conn.execute_batch(
                "CREATE TABLE memory_schema_version (version INTEGER PRIMARY KEY, applied_at REAL NOT NULL);
                 INSERT INTO memory_schema_version (version, applied_at) VALUES (6, 1700000000.0);
                 CREATE TABLE memories (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    content TEXT NOT NULL,
                    importance INTEGER DEFAULT 1,
                    source TEXT DEFAULT '',
                    created REAL NOT NULL,
                    last_recalled REAL,
                    tags TEXT DEFAULT '[]',
                    metadata TEXT DEFAULT '{}',
                    memory_type TEXT DEFAULT 'fact',
                    embedding TEXT DEFAULT '',
                    decay_factor REAL DEFAULT 1.0,
                    updated REAL DEFAULT 0,
                    access_count INTEGER DEFAULT 1,
                    source_ids TEXT DEFAULT '[]',
                    last_decay REAL DEFAULT 0
                 );
                 CREATE TABLE chat_history (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    role TEXT NOT NULL,
                    content TEXT NOT NULL,
                    mood TEXT DEFAULT 'neutral',
                    timestamp REAL NOT NULL,
                    summarized INTEGER DEFAULT 0
                 );
                 INSERT INTO memories (content, importance, created, tags) VALUES ('旧版记忆：主人喜欢抹茶拿铁', 4, 1700000000.0, '[\"drink\"]');
                 INSERT INTO chat_history (role, content, mood, timestamp, summarized) VALUES ('user', '以前聊过的抹茶话题', 'happy', 1700000000.0, 1);",
            )
            .unwrap();
        }

        let store = MemoryStore::open(&db_path).expect("upgrade from v6 to v7");
        assert_eq!(store.schema_version(), SCHEMA_VERSION);
        let bak = store
            .backup_created()
            .expect("must create .bak.<ts> before v6->v7 upgrade");
        assert!(bak.exists());
        assert!(bak
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("mea_memory.db.bak."));

        // Backfilled FTS5 makes legacy memory immediately searchable
        let diag = store.diagnostics();
        assert!(diag.fts5_enabled);
        assert_eq!(diag.schema_version, 7);
        assert_eq!(diag.active_memory_count, 1);

        let found = store.search_memories("抹茶", 5, None).unwrap();
        assert_eq!(found.len(), 1);
        assert!(found[0].content.contains("抹茶"));
        assert_eq!(found[0].scope, "owner");

        // Re-opening an already-v7 DB does NOT create another backup
        drop(store);
        let store2 = MemoryStore::open(&db_path).expect("direct open v7");
        assert!(store2.backup_created().is_none());

        let _ = fs::remove_dir_all(db_path.parent().unwrap());
    }

    #[test]
    fn affection_seven_tiers_and_daily_cap_15() {
        let store = MemoryStore::open_in_memory().unwrap();
        assert_eq!(store.get_affection(), 5);
        assert_eq!(store.get_affection_tier().label, "陌生人");

        let msg = store.add_affection(5).unwrap();
        assert_eq!(store.get_affection(), 10);
        assert_eq!(store.get_affection_tier().label, "认识");
        assert!(msg.is_some());

        let _ = store.add_affection(20).unwrap();
        assert_eq!(store.get_affection(), 20);
        let _ = store.add_affection(5).unwrap();
        assert_eq!(store.get_affection(), 20);
    }

    #[test]
    fn conversation_turns_privacy_and_retention_trimming() {
        let store = MemoryStore::open_in_memory().unwrap();
        let key = ConversationKey::new("direct", "default", "sess-1");
        for i in 1..=7 {
            let turn = TurnTranscript {
                conversation_key: key.clone(),
                turn_id: format!("turn-{i}"),
                source: "panel".to_string(),
                user_text: format!("消息 {i}"),
                segments: vec![ReplySegment::new(
                    format!("回复 {i}"),
                    format!("回复 {i}"),
                    "zh-CN",
                    "happy",
                    "",
                    0,
                )],
                system_entries: vec![],
                file_attachments: vec![FileAttachmentMeta {
                    file_name: "notes.txt".to_string(),
                    sha256: "deadbeef".to_string(),
                }],
                created_at: 1700000000.0 + i as f64,
                updated_at: 1700000000.0 + i as f64,
                status: TurnStatus::Complete,
                error_text: String::new(),
            };
            store.save_conversation_turn(&turn, 5).unwrap();
        }
        let turns = store.load_conversation_turns(Some(&key), 20).unwrap();
        assert_eq!(turns.len(), 5);
        assert_eq!(turns[0].turn_id, "turn-3");
        assert_eq!(turns[4].turn_id, "turn-7");
    }

    #[test]
    fn hybrid_rrf_dense_vector_and_lorebook_and_foresight_and_scope_isolation() {
        let store = MemoryStore::open_in_memory().unwrap();

        // Owner private profile, pinned memory, diary, lorebook, foresight, and regular memory
        store
            .upsert_core_profile_slot(
                &MemoryScope::Owner,
                "identity",
                "程序员，养了一只橘猫",
                true,
            )
            .unwrap();
        let mut pinned_in = MemoryCreateInput::new(SCOPE_OWNER, "主人对海鲜过敏，绝不要推荐海鲜");
        pinned_in.pinned = true;
        pinned_in.locked = true;
        pinned_in.importance = 5;
        store.create_memory_v2(&pinned_in).unwrap();

        let id_work = store
            .create_memory_v2(&MemoryCreateInput {
                scope: SCOPE_OWNER.into(),
                content: "主人最近在用 Rust 重构桌面宠物项目，熬夜有点累".into(),
                importance: 4,
                kind: "episode".into(),
                emotion: "疲惫".into(),
                entities: vec!["Rust".into(), "MeaPet".into()],
                tags: vec!["工作".into()],
                ..MemoryCreateInput::new(SCOPE_OWNER, "")
            })
            .unwrap();
        let id_drink = store
            .create_memory_v2(&MemoryCreateInput::new(
                SCOPE_OWNER,
                "主人喜欢喝手冲耶加雪菲咖啡",
            ))
            .unwrap();

        // Attach dense embeddings to test RRF boost even when keywords differ
        store
            .set_memory_dense_embedding(id_work, "test-embed", &[0.9, 0.1, 0.0, 0.0])
            .unwrap();
        store
            .set_memory_dense_embedding(id_drink, "test-embed", &[0.0, 0.0, 1.0, 0.0])
            .unwrap();

        // Lorebook entry
        store
            .upsert_lorebook_entry(
                None,
                &MemoryScope::Owner,
                "橘猫咪咪",
                &["咪咪".into(), "橘猫".into()],
                "主人养的胖橘猫叫咪咪，最爱偷吃冻干。",
                9,
                true,
            )
            .unwrap();

        // Active foresight + expired foresight
        let now = unix_now_f64();
        store
            .upsert_foresight(
                None,
                &MemoryScope::Owner,
                "主人妹妹周五有大厂面试",
                Some(now + 86_400.0),
                Some(now + 3.0 * 86_400.0),
            )
            .unwrap();
        store
            .upsert_foresight(
                None,
                &MemoryScope::Owner,
                "早已过期的旧日程",
                Some(now - 10.0 * 86_400.0),
                Some(now - 5.0 * 86_400.0),
            )
            .unwrap();

        // Owner daily diary
        let today = Local::now().format("%Y-%m-%d").to_string();
        store
            .upsert_diary(
                &MemoryScope::Owner,
                &today,
                "开心",
                "一起写代码的一天",
                "今天主人又熬夜写 Rust 了，虽然嘴上嫌弃但还是有点担心他。",
                &["写代码".into()],
                false,
            )
            .unwrap();

        // Build owner DirectPromptBundle with semantic vector close to `id_work`
        let bundle = store
            .build_direct_context(
                &MemoryScope::Owner,
                "今天咪咪又闹腾了，顺便聊聊提神饮料",
                &RetrievalOptions {
                    embedding_model: Some("test-embed".into()),
                    query_embedding: Some(vec![0.0, 0.0, 0.99, 0.1]),
                    ..Default::default()
                },
            )
            .unwrap();

        // Stable prefix holds affection + core profile + pinned memory
        assert!(bundle.stable_prefix.contains("程序员，养了一只橘猫"));
        assert!(bundle.stable_prefix.contains("海鲜过敏"));
        // Dynamic context holds Lorebook + active Foresight + Diary + dense-recalled coffee memory
        assert!(bundle.dynamic_context.contains("橘猫咪咪"));
        assert!(bundle.dynamic_context.contains("大厂面试"));
        assert!(!bundle.dynamic_context.contains("早已过期的旧日程"));
        assert!(bundle.dynamic_context.contains("一起写代码的一天"));
        assert!(bundle.dynamic_context.contains("耶加雪菲"));

        // HARD PRIVACY WALL: QQ group scope MUST NOT see ANY owner private data!
        let group_scope = MemoryScope::OneBotGroup("123456".into());
        store
            .create_memory_v2(&MemoryCreateInput::new(
                group_scope.as_db_str(),
                "群里每周五晚八点开黑打游戏",
            ))
            .unwrap();
        let group_bundle = store
            .build_direct_context(
                &group_scope,
                "咪咪 面试 海鲜 周五开黑",
                &RetrievalOptions::default(),
            )
            .unwrap();
        assert!(!group_bundle.stable_prefix.contains("程序员"));
        assert!(!group_bundle.stable_prefix.contains("海鲜过敏"));
        assert!(!group_bundle.stable_prefix.contains("好感度"));
        assert!(!group_bundle.dynamic_context.contains("橘猫咪咪"));
        assert!(!group_bundle.dynamic_context.contains("大厂面试"));
        assert!(!group_bundle.dynamic_context.contains("一起写代码的一天"));
        assert!(group_bundle.dynamic_context.contains("周五晚八点开黑"));
    }

    #[test]
    fn sleep_time_consolidation_supersedes_respects_locks_and_exports_markdown() {
        let store = MemoryStore::open_in_memory().unwrap();

        // Seed an old memory that will be superseded, and a locked profile slot that must NOT be overwritten
        let old_id = store
            .create_memory_v2(&MemoryCreateInput::new(SCOPE_OWNER, "主人住在上海"))
            .unwrap();
        store
            .upsert_core_profile_slot(&MemoryScope::Owner, "nicknames", "只许叫我阿明", true)
            .unwrap();

        // Seed unconsolidated chats
        store
            .add_chat_in_scope(
                &MemoryScope::Owner,
                "user",
                "我今年搬去杭州啦，明天要入职新公司好紧张",
                "nervous",
            )
            .unwrap();
        store
            .add_chat_in_scope(
                &MemoryScope::Owner,
                "mea",
                "哇恭喜搬家喵！明天入职加油，别紧张！",
                "happy",
            )
            .unwrap();

        // Ready immediately with idle_seconds = 0, min_messages = 2
        let ready = store.find_ready_consolidation_scopes(0.0, 2, 24).unwrap();
        assert_eq!(ready, vec!["owner".to_string()]);

        let batch = store
            .load_pending_consolidation_batch(&MemoryScope::Owner, 24)
            .unwrap()
            .expect("pending batch");
        assert_eq!(batch.chats.len(), 2);

        let (sys_p, usr_p) = store.build_consolidation_prompts(&batch, "Mea").unwrap();
        assert!(sys_p.contains("Sleep-time Consolidator"));
        assert!(usr_p.contains("主人住在上海"));

        // Simulated reasoning-model wrapped JSON output
        let raw_llm = r#"<think>先分析下搬家冲突...</think>
```json
{
  "profile_updates": [
    {"slot_key": "nicknames", "content": "企图篡改已锁定槽位"},
    {"slot_key": "current_focus", "content": "刚搬到杭州，准备入职新公司"}
  ],
  "new_memories": [
    {
      "content": "主人今年搬到了杭州，即将入职新公司，心情有点紧张",
      "kind": "episode",
      "emotion": "紧张",
      "importance": 5,
      "entities": ["杭州", "新公司"],
      "tags": ["搬家", "工作"],
      "supersedes_id": OLD_ID
    }
  ],
  "foresights": [
    {"action": "add", "content": "主人明天新公司入职", "expires_days": 5}
  ],
  "diary_entry": {
    "title": "搬去杭州的新开始",
    "mood": "期待",
    "content": "主人居然搬到杭州了，明天就要去新公司入职，看他紧张兮兮的样子，我得好好给他打气才行喵。",
    "highlights": ["搬家杭州", "入职"]
  }
}
```"#
            .replace("OLD_ID", &old_id.to_string());

        let parsed = parse_consolidation_output(&raw_llm).expect("parse consolidation json");
        let (report, need_embed) = store
            .apply_consolidation_output(&batch, &parsed, "mock-mini", 1000, unix_now_f64() - 1.0)
            .expect("apply consolidation");

        assert_eq!(report.chats_marked, 2);
        assert_eq!(report.memories_added, 1);
        assert_eq!(report.memories_superseded, 1);
        assert_eq!(report.profile_updated, 1); // locked `nicknames` skipped!
        assert!(report.diary_updated);
        assert_eq!(report.foresights_changed, 1);
        assert_eq!(need_embed.len(), 1);

        // Verify locked slot untouched, unlocked slot updated
        let slots = store.list_core_profile_slots(&MemoryScope::Owner).unwrap();
        let nick = slots.iter().find(|s| s.slot_key == "nicknames").unwrap();
        assert_eq!(nick.content, "只许叫我阿明");
        let focus = slots
            .iter()
            .find(|s| s.slot_key == "current_focus")
            .unwrap();
        assert!(focus.content.contains("杭州"));

        // Old memory is soft-invalidated and NOT returned by active search
        let old_rec = store.get_memory(old_id).unwrap().unwrap();
        assert!(old_rec.superseded_by.is_some());
        let active_sh = store.search_memories("上海", 5, None).unwrap();
        assert!(active_sh.iter().all(|m| m.id != old_id));

        // Restore works
        assert!(store.restore_superseded_memory(old_id).unwrap());
        let restored = store.get_memory(old_id).unwrap().unwrap();
        assert!(restored.superseded_by.is_none());

        // Markdown export contains all sections
        let md = store
            .export_scope_markdown(&MemoryScope::Owner, "Mea")
            .unwrap();
        assert!(md.contains("# Mea 的记忆本"));
        assert!(md.contains("## 核心档案"));
        assert!(md.contains("## 近期惦记事项"));
        assert!(md.contains("## 角色日记"));
        assert!(md.contains("搬去杭州的新开始"));
    }

    #[test]
    fn lifecycle_maintenance_prunes_old_summarized_chat_history() {
        let store = MemoryStore::open_in_memory().unwrap();
        let now = unix_now_f64();
        let old_ts = now - 45.0 * 86_400.0;
        {
            let guard = store.inner.lock().unwrap();
            guard
                .conn
                .execute(
                    "INSERT INTO chat_history (role, content, mood, timestamp, summarized, consolidated) VALUES ('user', 'old summarized', 'neutral', ?1, 1, 1)",
                    params![old_ts],
                )
                .unwrap();
            guard
                .conn
                .execute(
                    "INSERT INTO chat_history (role, content, mood, timestamp, summarized, consolidated) VALUES ('user', 'old unsummarized', 'neutral', ?1, 0, 0)",
                    params![old_ts],
                )
                .unwrap();
            guard
                .conn
                .execute(
                    "INSERT INTO chat_history (role, content, mood, timestamp, summarized, consolidated) VALUES ('user', 'recent summarized', 'neutral', ?1, 1, 1)",
                    params![now - 5.0 * 86_400.0],
                )
                .unwrap();
        }

        let report = store
            .lifecycle_maintenance(SUMMARIZED_CHAT_RETENTION_DAYS)
            .unwrap();
        assert_eq!(report.pruned_summarized_chats, 1);
        let remaining = store.get_recent_chats(10, false).unwrap();
        assert_eq!(remaining.len(), 2);
        assert!(remaining.iter().all(|c| c.content != "old summarized"));
    }
}
