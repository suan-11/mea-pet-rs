//! SQLite Schema v7 DDL, lossless v1..v7 migration, and FTS5 index synchronization.

use rusqlite::{params, Connection};

use crate::embedding::{compute_embedding, tokenize_for_fts};
use crate::types::SCOPE_OWNER;

/// Current SQLite schema version (v7 = Memory v2: scoped bi-temporal memories,
/// core profile slots, diaries, lorebook, foresights, consolidation runs, and FTS5).
pub const SCHEMA_VERSION: i64 = 7;

pub fn read_existing_schema_version(conn: &Connection) -> i64 {
    conn.query_row(
        "SELECT version FROM memory_schema_version ORDER BY version DESC LIMIT 1",
        [],
        |r| r.get(0),
    )
    .unwrap_or(0)
}

/// Checks whether SQLite FTS5 virtual tables are available in this build.
pub fn is_fts5_available(conn: &Connection) -> bool {
    conn.query_row(
        "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'memories_fts'",
        [],
        |r| r.get::<_, i64>(0),
    )
    .is_ok()
}

pub fn init_tables(conn: &Connection) -> Result<(), String> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS memory_schema_version (
            version INTEGER PRIMARY KEY,
            applied_at REAL NOT NULL
        );
        CREATE TABLE IF NOT EXISTS chat_history (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            role TEXT NOT NULL,
            content TEXT NOT NULL,
            mood TEXT DEFAULT 'neutral',
            timestamp REAL NOT NULL,
            summarized INTEGER DEFAULT 0,
            scope TEXT NOT NULL DEFAULT 'owner',
            fts_tokens TEXT NOT NULL DEFAULT '',
            consolidated INTEGER NOT NULL DEFAULT 0
        );
        CREATE TABLE IF NOT EXISTS mea_state (
            key TEXT PRIMARY KEY,
            value TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS master_info (
            key TEXT PRIMARY KEY,
            value TEXT NOT NULL,
            updated REAL NOT NULL
        );
        CREATE TABLE IF NOT EXISTS events (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            event_type TEXT NOT NULL,
            description TEXT NOT NULL,
            data TEXT DEFAULT '{}',
            timestamp REAL NOT NULL
        );
        CREATE TABLE IF NOT EXISTS memories (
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
            last_decay REAL DEFAULT 0,
            scope TEXT NOT NULL DEFAULT 'owner',
            kind TEXT NOT NULL DEFAULT 'fact',
            emotion TEXT NOT NULL DEFAULT '',
            entities TEXT NOT NULL DEFAULT '[]',
            pinned INTEGER NOT NULL DEFAULT 0,
            locked INTEGER NOT NULL DEFAULT 0,
            valid_from REAL,
            valid_until REAL,
            superseded_by INTEGER,
            fts_tokens TEXT NOT NULL DEFAULT '',
            dense_embedding BLOB,
            embedding_model TEXT NOT NULL DEFAULT ''
        );
        CREATE TABLE IF NOT EXISTS conversation_turns (
            mode TEXT NOT NULL,
            profile_id TEXT NOT NULL,
            session_id TEXT NOT NULL,
            turn_id TEXT NOT NULL,
            source TEXT NOT NULL,
            user_text TEXT NOT NULL DEFAULT '',
            segments TEXT NOT NULL DEFAULT '[]',
            system_entries TEXT NOT NULL DEFAULT '[]',
            file_attachments TEXT NOT NULL DEFAULT '[]',
            created_at REAL NOT NULL,
            updated_at REAL NOT NULL,
            status TEXT NOT NULL,
            error_text TEXT NOT NULL DEFAULT '',
            PRIMARY KEY (mode, profile_id, session_id, turn_id)
        );
        CREATE INDEX IF NOT EXISTS idx_conversation_turns_recent
        ON conversation_turns (mode, profile_id, session_id, updated_at DESC);

        -- Schema v7: Core Profile Slots (frozen prefix snapshot)
        CREATE TABLE IF NOT EXISTS core_profile_slots (
            scope TEXT NOT NULL,
            slot_key TEXT NOT NULL,
            content TEXT NOT NULL DEFAULT '',
            locked INTEGER NOT NULL DEFAULT 0,
            updated_at REAL NOT NULL,
            PRIMARY KEY (scope, slot_key)
        );

        -- Schema v7: Role Daily Diaries (owner scope)
        CREATE TABLE IF NOT EXISTS memory_diaries (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            scope TEXT NOT NULL DEFAULT 'owner',
            diary_date TEXT NOT NULL,
            mood TEXT NOT NULL DEFAULT '平静',
            title TEXT NOT NULL DEFAULT '',
            content TEXT NOT NULL DEFAULT '',
            highlights TEXT NOT NULL DEFAULT '[]',
            source_chat_ids TEXT NOT NULL DEFAULT '[]',
            user_edited INTEGER NOT NULL DEFAULT 0,
            created_at REAL NOT NULL,
            updated_at REAL NOT NULL,
            UNIQUE(scope, diary_date)
        );

        -- Schema v7: Keyword Lorebook
        CREATE TABLE IF NOT EXISTS memory_lorebook (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            scope TEXT NOT NULL DEFAULT 'owner',
            title TEXT NOT NULL,
            keywords TEXT NOT NULL DEFAULT '[]',
            content TEXT NOT NULL,
            priority INTEGER NOT NULL DEFAULT 5,
            enabled INTEGER NOT NULL DEFAULT 1,
            created_at REAL NOT NULL,
            updated_at REAL NOT NULL
        );

        -- Schema v7: Time-bound Foresights (惦记事项)
        CREATE TABLE IF NOT EXISTS memory_foresights (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            scope TEXT NOT NULL DEFAULT 'owner',
            content TEXT NOT NULL,
            due_at REAL,
            expires_at REAL NOT NULL,
            status TEXT NOT NULL DEFAULT 'active',
            source_chat_ids TEXT NOT NULL DEFAULT '[]',
            created_at REAL NOT NULL,
            updated_at REAL NOT NULL
        );

        -- Schema v7: Sleep-time Consolidation Audit Runs
        CREATE TABLE IF NOT EXISTS consolidation_runs (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            scope TEXT NOT NULL,
            started_at REAL NOT NULL,
            finished_at REAL NOT NULL,
            chat_id_start INTEGER NOT NULL DEFAULT 0,
            chat_id_end INTEGER NOT NULL DEFAULT 0,
            chat_count INTEGER NOT NULL DEFAULT 0,
            model TEXT NOT NULL DEFAULT '',
            memories_added INTEGER NOT NULL DEFAULT 0,
            memories_superseded INTEGER NOT NULL DEFAULT 0,
            profile_updated INTEGER NOT NULL DEFAULT 0,
            diary_updated INTEGER NOT NULL DEFAULT 0,
            foresights_changed INTEGER NOT NULL DEFAULT 0,
            status TEXT NOT NULL DEFAULT 'ok',
            error_text TEXT NOT NULL DEFAULT ''
        );",
    )
    .map_err(|e| format!("init_tables failed: {e}"))?;

    // Ensure FTS5 virtual tables exist (SQLite bundled in rusqlite compiles FTS5 by default).
    let _ = conn.execute_batch(
        "CREATE VIRTUAL TABLE IF NOT EXISTS memories_fts USING fts5(
            fts_tokens,
            tokenize='unicode61'
        );
        CREATE VIRTUAL TABLE IF NOT EXISTS chat_history_fts USING fts5(
            fts_tokens,
            tokenize='unicode61'
        );",
    );

    Ok(())
}

/// Composes the FTS5 token string for a memory record (content + tags + entities + emotion).
pub fn compose_memory_fts_tokens(
    content: &str,
    tags: &[String],
    entities: &[String],
    emotion: &str,
) -> String {
    let mut parts = Vec::new();
    let c = tokenize_for_fts(content);
    if !c.is_empty() {
        parts.push(c);
    }
    if !tags.is_empty() {
        let t = tokenize_for_fts(&tags.join(" "));
        if !t.is_empty() {
            parts.push(t);
        }
    }
    if !entities.is_empty() {
        let e = tokenize_for_fts(&entities.join(" "));
        if !e.is_empty() {
            parts.push(e);
        }
    }
    if !emotion.trim().is_empty() {
        let em = tokenize_for_fts(emotion);
        if !em.is_empty() {
            parts.push(em);
        }
    }
    parts.join(" ")
}

/// Synchronizes a single row in `memories_fts` (delete old + insert new).
pub fn sync_memory_fts(conn: &Connection, id: i64, fts_tokens: &str) {
    let _ = conn.execute("DELETE FROM memories_fts WHERE rowid = ?1", params![id]);
    if !fts_tokens.trim().is_empty() {
        let _ = conn.execute(
            "INSERT INTO memories_fts(rowid, fts_tokens) VALUES (?1, ?2)",
            params![id, fts_tokens],
        );
    }
}

pub fn delete_memory_fts(conn: &Connection, id: i64) {
    let _ = conn.execute("DELETE FROM memories_fts WHERE rowid = ?1", params![id]);
}

/// Synchronizes a single row in `chat_history_fts`.
pub fn sync_chat_fts(conn: &Connection, id: i64, fts_tokens: &str) {
    let _ = conn.execute("DELETE FROM chat_history_fts WHERE rowid = ?1", params![id]);
    if !fts_tokens.trim().is_empty() {
        let _ = conn.execute(
            "INSERT INTO chat_history_fts(rowid, fts_tokens) VALUES (?1, ?2)",
            params![id, fts_tokens],
        );
    }
}

pub fn delete_chat_fts(conn: &Connection, id: i64) {
    let _ = conn.execute("DELETE FROM chat_history_fts WHERE rowid = ?1", params![id]);
}

pub fn migrate_schema(conn: &Connection, now: f64) -> Result<(), String> {
    let current = read_existing_schema_version(conn);
    if current >= SCHEMA_VERSION {
        ensure_v7_indexes(conn);
        return Ok(());
    }

    if current < 1 {
        let cols = [
            ("tags", "TEXT DEFAULT '[]'"),
            ("metadata", "TEXT DEFAULT '{}'"),
            ("memory_type", "TEXT DEFAULT 'fact'"),
            ("embedding", "TEXT DEFAULT ''"),
            ("decay_factor", "REAL DEFAULT 1.0"),
            ("updated", "REAL DEFAULT 0"),
            ("access_count", "INTEGER DEFAULT 1"),
            ("source_ids", "TEXT DEFAULT '[]'"),
        ];
        for (col, ty) in cols {
            let _ = conn.execute(&format!("ALTER TABLE memories ADD COLUMN {col} {ty}"), []);
        }
    }
    if current < 2 {
        let _ = conn.execute(
            "ALTER TABLE chat_history ADD COLUMN summarized INTEGER DEFAULT 0",
            [],
        );
    }
    if current < 3 {
        let _ = conn.execute(
            "ALTER TABLE memories ADD COLUMN last_decay REAL DEFAULT 0",
            [],
        );
        let _ = conn.execute(
            "UPDATE memories SET last_decay = COALESCE(last_recalled, created) WHERE last_decay IS NULL OR last_decay = 0",
            [],
        );
    }
    if current < 5 {
        let rows: Vec<(i64, String)> = {
            let mut stmt = conn
                .prepare("SELECT id, content FROM memories")
                .map_err(|e| format!("v5 migration query failed: {e}"))?;
            let res = stmt
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
                .map_err(|e| format!("v5 migration map failed: {e}"))?
                .filter_map(Result::ok)
                .collect();
            res
        };
        for (id, content) in rows {
            let emb_json =
                serde_json::to_string(&compute_embedding(&content)).unwrap_or_else(|_| "[]".into());
            let _ = conn.execute(
                "UPDATE memories SET embedding = ?1 WHERE id = ?2",
                params![emb_json, id],
            );
        }
    }
    if current < 6 {
        let _ = conn.execute(
            "ALTER TABLE conversation_turns ADD COLUMN file_attachments TEXT NOT NULL DEFAULT '[]'",
            [],
        );
    }
    if current < 7 {
        let mem_v7_cols = [
            ("scope", "TEXT NOT NULL DEFAULT 'owner'"),
            ("kind", "TEXT NOT NULL DEFAULT 'fact'"),
            ("emotion", "TEXT NOT NULL DEFAULT ''"),
            ("entities", "TEXT NOT NULL DEFAULT '[]'"),
            ("pinned", "INTEGER NOT NULL DEFAULT 0"),
            ("locked", "INTEGER NOT NULL DEFAULT 0"),
            ("valid_from", "REAL"),
            ("valid_until", "REAL"),
            ("superseded_by", "INTEGER"),
            ("fts_tokens", "TEXT NOT NULL DEFAULT ''"),
            ("dense_embedding", "BLOB"),
            ("embedding_model", "TEXT NOT NULL DEFAULT ''"),
        ];
        for (col, ty) in mem_v7_cols {
            let _ = conn.execute(&format!("ALTER TABLE memories ADD COLUMN {col} {ty}"), []);
        }

        let chat_v7_cols = [
            ("scope", "TEXT NOT NULL DEFAULT 'owner'"),
            ("fts_tokens", "TEXT NOT NULL DEFAULT ''"),
            ("consolidated", "INTEGER NOT NULL DEFAULT 0"),
        ];
        for (col, ty) in chat_v7_cols {
            let _ = conn.execute(
                &format!("ALTER TABLE chat_history ADD COLUMN {col} {ty}"),
                [],
            );
        }

        // Preserve already-summarized legacy chat rows as consolidated so they won't be re-extracted.
        let _ = conn.execute(
            "UPDATE chat_history SET consolidated = 1 WHERE summarized = 1 AND consolidated = 0",
            [],
        );

        // Normalize legacy `kind` from `memory_type` and backfill `scope` + `fts_tokens`.
        let mem_rows: Vec<(i64, String, String, String, String, String)> = {
            let mut stmt = conn
                .prepare(
                    "SELECT id, content, COALESCE(tags, '[]'), COALESCE(entities, '[]'),
                            COALESCE(emotion, ''), COALESCE(memory_type, 'fact')
                     FROM memories",
                )
                .map_err(|e| format!("v7 memories backfill query failed: {e}"))?;
            let res = stmt
                .query_map([], |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                    ))
                })
                .map_err(|e| format!("v7 memories backfill map failed: {e}"))?
                .filter_map(Result::ok)
                .collect();
            res
        };
        for (id, content, tags_raw, entities_raw, emotion, mtype) in mem_rows {
            let tags: Vec<String> = serde_json::from_str(&tags_raw).unwrap_or_default();
            let entities: Vec<String> = serde_json::from_str(&entities_raw).unwrap_or_default();
            let kind = if mtype.trim().is_empty() {
                "fact".to_string()
            } else {
                mtype
            };
            let fts = compose_memory_fts_tokens(&content, &tags, &entities, &emotion);
            let _ = conn.execute(
                "UPDATE memories SET scope = COALESCE(NULLIF(scope, ''), 'owner'),
                                     kind = COALESCE(NULLIF(kind, ''), ?1),
                                     fts_tokens = ?2
                 WHERE id = ?3",
                params![kind, fts, id],
            );
            sync_memory_fts(conn, id, &fts);
        }

        // Backfill chat_history FTS tokens.
        let chat_rows: Vec<(i64, String)> = {
            let mut stmt = conn
                .prepare("SELECT id, content FROM chat_history")
                .map_err(|e| format!("v7 chat backfill query failed: {e}"))?;
            let res = stmt
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
                .map_err(|e| format!("v7 chat backfill map failed: {e}"))?
                .filter_map(Result::ok)
                .collect();
            res
        };
        for (id, content) in chat_rows {
            let fts = tokenize_for_fts(&content);
            let _ = conn.execute(
                "UPDATE chat_history SET scope = COALESCE(NULLIF(scope, ''), 'owner'), fts_tokens = ?1 WHERE id = ?2",
                params![fts, id],
            );
            sync_chat_fts(conn, id, &fts);
        }

        // Migrate any legacy `master_info` entries into `core_profile_slots` (owner scope).
        let legacy_master: Vec<(String, String)> = conn
            .prepare("SELECT key, value FROM master_info")
            .and_then(|mut s| {
                let rows = s
                    .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
                    .filter_map(Result::ok)
                    .collect();
                Ok(rows)
            })
            .unwrap_or_default();
        if !legacy_master.is_empty() {
            let merged = legacy_master
                .into_iter()
                .filter(|(_, v)| !v.trim().is_empty())
                .map(|(k, v)| format!("{k}：{v}"))
                .collect::<Vec<_>>()
                .join("；");
            if !merged.is_empty() {
                let _ = conn.execute(
                    "INSERT OR IGNORE INTO core_profile_slots (scope, slot_key, content, locked, updated_at)
                     VALUES (?1, 'identity', ?2, 0, ?3)",
                    params![SCOPE_OWNER, merged, now],
                );
            }
        }
    }

    ensure_v7_indexes(conn);

    // Backfill any missing legacy sparse embeddings (keeps v6 compatibility tests green)
    let missing: Vec<(i64, String)> = {
        let mut stmt = conn
            .prepare("SELECT id, content FROM memories WHERE embedding IS NULL OR embedding = ''")
            .map_err(|e| format!("backfill query failed: {e}"))?;
        let res = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(|e| format!("backfill map failed: {e}"))?
            .filter_map(Result::ok)
            .collect();
        res
    };
    for (id, content) in missing {
        let emb_json =
            serde_json::to_string(&compute_embedding(&content)).unwrap_or_else(|_| "[]".into());
        let _ = conn.execute(
            "UPDATE memories SET embedding = ?1 WHERE id = ?2",
            params![emb_json, id],
        );
    }

    conn.execute(
        "INSERT OR REPLACE INTO memory_schema_version (version, applied_at) VALUES (?1, ?2)",
        params![SCHEMA_VERSION, now],
    )
    .map_err(|e| format!("record schema version failed: {e}"))?;

    Ok(())
}

fn ensure_v7_indexes(conn: &Connection) {
    let _ = conn.execute_batch(
        "CREATE INDEX IF NOT EXISTS idx_memories_scope_active
         ON memories (scope, superseded_by, pinned, importance DESC, updated DESC);
         CREATE INDEX IF NOT EXISTS idx_chat_history_scope_cons
         ON chat_history (scope, consolidated, id DESC);
         CREATE INDEX IF NOT EXISTS idx_foresights_scope_status
         ON memory_foresights (scope, status, expires_at);
         CREATE INDEX IF NOT EXISTS idx_lorebook_scope_enabled
         ON memory_lorebook (scope, enabled, priority DESC);
         CREATE INDEX IF NOT EXISTS idx_diaries_scope_date
         ON memory_diaries (scope, diary_date DESC);",
    );
}
