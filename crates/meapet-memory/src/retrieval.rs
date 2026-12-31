//! Hybrid retrieval engine (Lorebook + SQLite FTS5 BM25 + optional dense vector RRF
//! + raw chat FTS5 fallback) and Prompt Cache-friendly Direct context builder.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Local, TimeZone};
use rusqlite::{params, Connection};

use crate::embedding::{build_fts5_match_query, cosine_similarity_dense, decode_dense_f32, jieba};
use crate::schema::is_fts5_available;
use crate::types::{
    slot_label, ChatRecord, CoreProfileSlot, DiaryEntry, DirectPromptBundle, ForesightItem,
    LorebookEntry, MemoryRecord, MemoryScope, RetrievalOptions,
};
use crate::{affection_tier_for, get_state_conn};

pub const SELECT_MEMORY_COLS: &str = "
    m.id, m.content, m.importance, m.source, m.created, m.last_recalled, m.tags, m.metadata,
    m.memory_type, m.decay_factor, m.updated, m.access_count, m.source_ids,
    COALESCE(m.scope, 'owner'), COALESCE(m.kind, COALESCE(m.memory_type, 'fact')),
    COALESCE(m.emotion, ''), COALESCE(m.entities, '[]'),
    COALESCE(m.pinned, 0), COALESCE(m.locked, 0),
    m.valid_from, m.valid_until, m.superseded_by,
    CASE WHEN m.dense_embedding IS NOT NULL AND length(m.dense_embedding) > 0 THEN 1 ELSE 0 END
";

pub fn row_to_memory(row: &rusqlite::Row<'_>) -> rusqlite::Result<MemoryRecord> {
    let tags_raw: String = row
        .get::<_, Option<String>>(6)?
        .unwrap_or_else(|| "[]".into());
    let meta_raw: String = row
        .get::<_, Option<String>>(7)?
        .unwrap_or_else(|| "{}".into());
    let src_raw: String = row
        .get::<_, Option<String>>(12)?
        .unwrap_or_else(|| "[]".into());
    let entities_raw: String = row
        .get::<_, Option<String>>(16)?
        .unwrap_or_else(|| "[]".into());
    let mtype = row
        .get::<_, Option<String>>(8)?
        .unwrap_or_else(|| "fact".to_string());
    let kind = row
        .get::<_, Option<String>>(14)?
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| mtype.clone());

    Ok(MemoryRecord {
        id: row.get(0)?,
        content: row.get(1)?,
        importance: row.get::<_, Option<i64>>(2)?.unwrap_or(1),
        source: row.get::<_, Option<String>>(3)?.unwrap_or_default(),
        created: row.get(4)?,
        last_recalled: row.get(5)?,
        tags: serde_json::from_str(&tags_raw).unwrap_or_default(),
        metadata: serde_json::from_str(&meta_raw).unwrap_or_else(|_| serde_json::json!({})),
        memory_type: mtype,
        decay_factor: row.get::<_, Option<f64>>(9)?.unwrap_or(1.0),
        updated: row.get::<_, Option<f64>>(10)?.unwrap_or(0.0),
        access_count: row.get::<_, Option<i64>>(11)?.unwrap_or(1),
        source_ids: serde_json::from_str(&src_raw).unwrap_or_default(),
        scope: row
            .get::<_, Option<String>>(13)?
            .unwrap_or_else(|| "owner".to_string()),
        kind,
        emotion: row.get::<_, Option<String>>(15)?.unwrap_or_default(),
        entities: serde_json::from_str(&entities_raw).unwrap_or_default(),
        pinned: row.get::<_, Option<i64>>(17)?.unwrap_or(0) != 0,
        locked: row.get::<_, Option<i64>>(18)?.unwrap_or(0) != 0,
        valid_from: row.get(19)?,
        valid_until: row.get(20)?,
        superseded_by: row.get(21)?,
        has_dense_embedding: row.get::<_, Option<i64>>(22)?.unwrap_or(0) != 0,
    })
}

pub fn load_core_profile_slots_conn(
    conn: &Connection,
    scope: &str,
) -> Result<Vec<CoreProfileSlot>, String> {
    let mut stmt = conn
        .prepare(
            "SELECT scope, slot_key, content, locked, updated_at
             FROM core_profile_slots
             WHERE scope = ?1
             ORDER BY slot_key ASC",
        )
        .map_err(|e| format!("prepare core_profile_slots failed: {e}"))?;
    let rows = stmt
        .query_map(params![scope], |r| {
            Ok(CoreProfileSlot {
                scope: r.get(0)?,
                slot_key: r.get(1)?,
                content: r.get(2)?,
                locked: r.get::<_, i64>(3)? != 0,
                updated_at: r.get(4)?,
            })
        })
        .map_err(|e| format!("query core_profile_slots failed: {e}"))?
        .filter_map(Result::ok)
        .collect();
    Ok(rows)
}

pub fn load_pinned_memories_conn(
    conn: &Connection,
    scope: &str,
    now: f64,
    limit: usize,
) -> Result<Vec<MemoryRecord>, String> {
    let sql = format!(
        "SELECT {SELECT_MEMORY_COLS}
         FROM memories m
         WHERE m.scope = ?1
           AND m.pinned = 1
           AND m.superseded_by IS NULL
           AND (m.valid_until IS NULL OR m.valid_until > ?2)
         ORDER BY m.importance DESC, m.updated DESC
         LIMIT ?3"
    );
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|e| format!("prepare pinned memories failed: {e}"))?;
    let rows = stmt
        .query_map(params![scope, now, limit as i64], row_to_memory)
        .map_err(|e| format!("query pinned memories failed: {e}"))?
        .filter_map(Result::ok)
        .collect();
    Ok(rows)
}

/// Deterministic Lorebook keyword matching (case-insensitive substring match against query + recent context).
pub fn match_lorebook_conn(
    conn: &Connection,
    scope: &str,
    query_text: &str,
    extra_context: &str,
    limit: usize,
) -> Result<Vec<LorebookEntry>, String> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    let haystack = format!("{} {}", query_text, extra_context).to_lowercase();
    if haystack.trim().is_empty() {
        return Ok(Vec::new());
    }

    let mut stmt = conn
        .prepare(
            "SELECT id, scope, title, keywords, content, priority, enabled, created_at, updated_at
             FROM memory_lorebook
             WHERE scope = ?1 AND enabled = 1
             ORDER BY priority DESC, id ASC",
        )
        .map_err(|e| format!("prepare match_lorebook failed: {e}"))?;

    let entries: Vec<LorebookEntry> = stmt
        .query_map(params![scope], |r| {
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
        .map_err(|e| format!("query match_lorebook failed: {e}"))?
        .filter_map(Result::ok)
        .collect();

    let mut matched = Vec::new();
    for entry in entries {
        let hit = entry.keywords.iter().any(|kw| {
            let k = kw.trim().to_lowercase();
            !k.is_empty() && haystack.contains(&k)
        });
        if hit {
            matched.push(entry);
            if matched.len() >= limit {
                break;
            }
        }
    }
    Ok(matched)
}

/// Marks active foresights past `expires_at` as `'expired'`.
pub fn expire_due_foresights_conn(conn: &Connection, now: f64) -> Result<usize, String> {
    conn.execute(
        "UPDATE memory_foresights SET status = 'expired', updated_at = ?1
         WHERE status IN ('active', 'mentioned') AND expires_at <= ?1",
        params![now],
    )
    .map_err(|e| format!("expire_due_foresights failed: {e}"))
}

pub fn load_active_foresights_conn(
    conn: &Connection,
    scope: &str,
    now: f64,
    limit: usize,
) -> Result<Vec<ForesightItem>, String> {
    let _ = expire_due_foresights_conn(conn, now);
    if limit == 0 {
        return Ok(Vec::new());
    }
    let mut stmt = conn
        .prepare(
            "SELECT id, scope, content, due_at, expires_at, status, source_chat_ids, created_at, updated_at
             FROM memory_foresights
             WHERE scope = ?1 AND status IN ('active', 'mentioned') AND expires_at > ?2
             ORDER BY COALESCE(due_at, expires_at) ASC, id DESC
             LIMIT ?3",
        )
        .map_err(|e| format!("prepare load_active_foresights failed: {e}"))?;
    let rows = stmt
        .query_map(params![scope, now, limit as i64], |r| {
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
        .map_err(|e| format!("query load_active_foresights failed: {e}"))?
        .filter_map(Result::ok)
        .collect();
    Ok(rows)
}

pub fn load_recent_diaries_conn(
    conn: &Connection,
    scope: &str,
    limit: usize,
) -> Result<Vec<DiaryEntry>, String> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    let mut stmt = conn
        .prepare(
            "SELECT id, scope, diary_date, mood, title, content, highlights, source_chat_ids,
                    user_edited, created_at, updated_at
             FROM memory_diaries
             WHERE scope = ?1
             ORDER BY diary_date DESC
             LIMIT ?2",
        )
        .map_err(|e| format!("prepare load_recent_diaries failed: {e}"))?;
    let rows = stmt
        .query_map(params![scope, limit as i64], |r| {
            let hl_raw: String = r
                .get::<_, Option<String>>(6)?
                .unwrap_or_else(|| "[]".into());
            let src_raw: String = r
                .get::<_, Option<String>>(7)?
                .unwrap_or_else(|| "[]".into());
            Ok(DiaryEntry {
                id: r.get(0)?,
                scope: r.get(1)?,
                diary_date: r.get(2)?,
                mood: r.get(3)?,
                title: r.get(4)?,
                content: r.get(5)?,
                highlights: serde_json::from_str(&hl_raw).unwrap_or_default(),
                source_chat_ids: serde_json::from_str(&src_raw).unwrap_or_default(),
                user_edited: r.get::<_, i64>(8)? != 0,
                created_at: r.get(9)?,
                updated_at: r.get(10)?,
            })
        })
        .map_err(|e| format!("query load_recent_diaries failed: {e}"))?
        .filter_map(Result::ok)
        .collect();
    Ok(rows)
}

/// Hybrid retrieval combining SQLite FTS5 BM25 + optional dense vector cosine similarity via RRF,
/// weighted by importance, recency, and access reinforcement. Strictly enforces `scope` and active validity.
#[allow(clippy::too_many_arguments)]
pub fn search_memories_hybrid_conn(
    conn: &Connection,
    scope: &str,
    query: &str,
    limit: usize,
    kind_filter: Option<&str>,
    exclude_pinned: bool,
    embedding_model: Option<&str>,
    query_embedding: Option<&[f32]>,
    now: f64,
    record_access: bool,
) -> Result<Vec<MemoryRecord>, String> {
    if limit == 0 {
        return Ok(Vec::new());
    }

    let kind_opt = kind_filter.filter(|s| !s.trim().is_empty());
    let fts_query = build_fts5_match_query(query);
    let has_dense = query_embedding.map(|v| !v.is_empty()).unwrap_or(false)
        && embedding_model
            .map(|s| !s.trim().is_empty())
            .unwrap_or(false);

    // If query is completely empty and no vector provided, return highest-priority active memories.
    if fts_query.is_none() && !has_dense {
        let mut sql = format!(
            "SELECT {SELECT_MEMORY_COLS}
             FROM memories m
             WHERE m.scope = ?1
               AND m.superseded_by IS NULL
               AND (m.valid_until IS NULL OR m.valid_until > ?2)"
        );
        if exclude_pinned {
            sql.push_str(" AND m.pinned = 0");
        }
        if kind_opt.is_some() {
            sql.push_str(" AND m.kind = ?3");
        }
        sql.push_str(" ORDER BY m.pinned DESC, m.importance DESC, m.updated DESC LIMIT ");
        sql.push_str(&(limit as i64).to_string());

        let mut stmt = conn
            .prepare(&sql)
            .map_err(|e| format!("prepare empty-query search failed: {e}"))?;
        let rows: Vec<MemoryRecord> = if let Some(k) = kind_opt {
            stmt.query_map(params![scope, now, k], row_to_memory)
                .map_err(|e| format!("query empty-query search failed: {e}"))?
                .filter_map(Result::ok)
                .collect()
        } else {
            stmt.query_map(params![scope, now], row_to_memory)
                .map_err(|e| format!("query empty-query search failed: {e}"))?
                .filter_map(Result::ok)
                .collect()
        };
        return Ok(rows);
    }

    let mut records_by_id: HashMap<i64, MemoryRecord> = HashMap::new();
    let mut rrf_scores: HashMap<i64, f64> = HashMap::new();
    const RRF_K: f64 = 60.0;

    // 1. SQLite FTS5 BM25 pass
    if let (Some(ref match_expr), true) = (&fts_query, is_fts5_available(conn)) {
        let mut sql = format!(
            "SELECT {SELECT_MEMORY_COLS}
             FROM memories_fts f
             JOIN memories m ON m.id = f.rowid
             WHERE memories_fts MATCH ?1
               AND m.scope = ?2
               AND m.superseded_by IS NULL
               AND (m.valid_until IS NULL OR m.valid_until > ?3)"
        );
        if exclude_pinned {
            sql.push_str(" AND m.pinned = 0");
        }
        if kind_opt.is_some() {
            sql.push_str(" AND m.kind = ?4");
        }
        sql.push_str(" ORDER BY bm25(memories_fts) ASC LIMIT 25");

        if let Ok(mut stmt) = conn.prepare(&sql) {
            let fts_hits: Vec<MemoryRecord> = if let Some(k) = kind_opt {
                stmt.query_map(params![match_expr, scope, now, k], row_to_memory)
                    .map(|it| it.filter_map(Result::ok).collect())
                    .unwrap_or_default()
            } else {
                stmt.query_map(params![match_expr, scope, now], row_to_memory)
                    .map(|it| it.filter_map(Result::ok).collect())
                    .unwrap_or_default()
            };
            for (rank, rec) in fts_hits.into_iter().enumerate() {
                let id = rec.id;
                *rrf_scores.entry(id).or_insert(0.0) += 1.0 / (RRF_K + rank as f64 + 1.0);
                records_by_id.insert(id, rec);
            }
        }
    }

    // 2. Optional dense vector pass (pure Rust scan over SQLite BLOBs in same scope)
    if let (Some(q_vec), Some(model_name)) = (query_embedding, embedding_model) {
        if !q_vec.is_empty() && !model_name.trim().is_empty() {
            let mut sql = String::from(
                "SELECT id, dense_embedding FROM memories
                 WHERE scope = ?1
                   AND superseded_by IS NULL
                   AND (valid_until IS NULL OR valid_until > ?2)
                   AND dense_embedding IS NOT NULL
                   AND embedding_model = ?3",
            );
            if exclude_pinned {
                sql.push_str(" AND pinned = 0");
            }
            if kind_opt.is_some() {
                sql.push_str(" AND kind = ?4");
            }
            if let Ok(mut stmt) = conn.prepare(&sql) {
                let mut vec_scored: Vec<(i64, f64)> = if let Some(k) = kind_opt {
                    stmt.query_map(params![scope, now, model_name, k], |r| {
                        Ok((r.get::<_, i64>(0)?, r.get::<_, Vec<u8>>(1)?))
                    })
                    .map(|it| {
                        it.filter_map(Result::ok)
                            .filter_map(|(id, blob)| {
                                let emb = decode_dense_f32(&blob);
                                let sim = cosine_similarity_dense(q_vec, &emb);
                                if sim > 0.18 {
                                    Some((id, sim))
                                } else {
                                    None
                                }
                            })
                            .collect()
                    })
                    .unwrap_or_default()
                } else {
                    stmt.query_map(params![scope, now, model_name], |r| {
                        Ok((r.get::<_, i64>(0)?, r.get::<_, Vec<u8>>(1)?))
                    })
                    .map(|it| {
                        it.filter_map(Result::ok)
                            .filter_map(|(id, blob)| {
                                let emb = decode_dense_f32(&blob);
                                let sim = cosine_similarity_dense(q_vec, &emb);
                                if sim > 0.18 {
                                    Some((id, sim))
                                } else {
                                    None
                                }
                            })
                            .collect()
                    })
                    .unwrap_or_default()
                };

                vec_scored.sort_by(|a, b| b.1.total_cmp(&a.1));
                for (rank, (id, _sim)) in vec_scored.into_iter().take(25).enumerate() {
                    // Slight semantic preference (1.2x) when dense embeddings are configured
                    *rrf_scores.entry(id).or_insert(0.0) += 1.2 / (RRF_K + rank as f64 + 1.0);
                    if let std::collections::hash_map::Entry::Vacant(e) = records_by_id.entry(id) {
                        let fetch_sql =
                            format!("SELECT {SELECT_MEMORY_COLS} FROM memories m WHERE m.id = ?1");
                        if let Ok(rec) = conn.query_row(&fetch_sql, params![id], row_to_memory) {
                            e.insert(rec);
                        }
                    }
                }
            }
        }
    }

    // 3. Lightweight token-overlap fallback if both FTS5 and dense vector returned zero hits
    if rrf_scores.is_empty() && !query.trim().is_empty() {
        let query_lower = query.trim().to_lowercase();
        let q_tokens: Vec<String> = jieba()
            .cut(&query_lower, false)
            .into_iter()
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
            .collect();
        if !q_tokens.is_empty() {
            let mut sql = format!(
                "SELECT {SELECT_MEMORY_COLS}
                 FROM memories m
                 WHERE m.scope = ?1
                   AND m.superseded_by IS NULL
                   AND (m.valid_until IS NULL OR m.valid_until > ?2)"
            );
            if exclude_pinned {
                sql.push_str(" AND m.pinned = 0");
            }
            if kind_opt.is_some() {
                sql.push_str(" AND m.kind = ?3");
            }
            sql.push_str(" ORDER BY m.updated DESC LIMIT 200");
            if let Ok(mut stmt) = conn.prepare(&sql) {
                let candidates: Vec<MemoryRecord> = if let Some(k) = kind_opt {
                    stmt.query_map(params![scope, now, k], row_to_memory)
                        .map(|it| it.filter_map(Result::ok).collect())
                        .unwrap_or_default()
                } else {
                    stmt.query_map(params![scope, now], row_to_memory)
                        .map(|it| it.filter_map(Result::ok).collect())
                        .unwrap_or_default()
                };
                for rec in candidates {
                    let hay = format!(
                        "{} {} {}",
                        rec.content,
                        rec.tags.join(" "),
                        rec.entities.join(" ")
                    )
                    .to_lowercase();
                    let hits = q_tokens.iter().filter(|t| hay.contains(t.as_str())).count();
                    if hits > 0 {
                        let ratio = hits as f64 / q_tokens.len() as f64;
                        rrf_scores.insert(rec.id, ratio * 0.01);
                        records_by_id.insert(rec.id, rec);
                    }
                }
            }
        }
    }

    // 4. Final re-ranking: RRF * (importance + recency + access reinforcement)
    let mut ranked: Vec<(f64, MemoryRecord)> = rrf_scores
        .into_iter()
        .filter_map(|(id, base_rrf)| {
            let rec = records_by_id.remove(&id)?;
            let ref_ts = rec.last_recalled.unwrap_or(rec.updated.max(rec.created));
            let days_since = ((now - ref_ts) / 86_400.0).max(0.0);
            let recency = (1.0 / (1.0 + days_since * 0.03)).clamp(0.35, 1.0);
            let imp_boost = 0.75 + (rec.importance.clamp(0, 10) as f64) * 0.05;
            let access_boost = 1.0 + ((1.0 + rec.access_count.max(0) as f64).ln() * 0.04);
            let decay_mult = if rec.pinned {
                1.15
            } else {
                rec.decay_factor.clamp(0.3, 1.5)
            };
            let final_score = base_rrf * imp_boost * recency * access_boost * decay_mult;
            Some((final_score, rec))
        })
        .collect();

    ranked.sort_by(|a, b| b.0.total_cmp(&a.0));
    let selected: Vec<MemoryRecord> = ranked.into_iter().take(limit).map(|(_, r)| r).collect();

    if record_access {
        for rec in &selected {
            let _ = conn.execute(
                "UPDATE memories SET last_recalled = ?1, access_count = access_count + 1 WHERE id = ?2",
                params![now, rec.id],
            );
        }
    }

    Ok(selected)
}

/// Raw `chat_history_fts` fallback search scoped to `scope`, excluding IDs already in sliding window.
pub fn search_raw_chats_fts_conn(
    conn: &Connection,
    scope: &str,
    query: &str,
    exclude_ids: &HashSet<i64>,
    limit: usize,
) -> Result<Vec<ChatRecord>, String> {
    if limit == 0 || !is_fts5_available(conn) {
        return Ok(Vec::new());
    }
    let Some(match_expr) = build_fts5_match_query(query) else {
        return Ok(Vec::new());
    };

    let mut stmt = conn
        .prepare(
            "SELECT c.id, c.role, c.content, COALESCE(c.mood, 'neutral'), c.timestamp,
                    COALESCE(c.scope, 'owner'), COALESCE(c.consolidated, 0)
             FROM chat_history_fts f
             JOIN chat_history c ON c.id = f.rowid
             WHERE chat_history_fts MATCH ?1
               AND COALESCE(c.scope, 'owner') = ?2
             ORDER BY bm25(chat_history_fts) ASC
             LIMIT 12",
        )
        .map_err(|e| format!("prepare search_raw_chats_fts failed: {e}"))?;

    let rows: Vec<ChatRecord> = stmt
        .query_map(params![match_expr, scope], |r| {
            Ok(ChatRecord {
                id: r.get(0)?,
                role: r.get(1)?,
                content: r.get(2)?,
                mood: r.get(3)?,
                timestamp: r.get(4)?,
                scope: r.get(5)?,
                consolidated: r.get::<_, i64>(6)? != 0,
            })
        })
        .map_err(|e| format!("query search_raw_chats_fts failed: {e}"))?
        .filter_map(Result::ok)
        .filter(|c| !exclude_ids.contains(&c.id))
        .take(limit)
        .collect();

    Ok(rows)
}

/// Loads recent sliding-window chats for a single `scope`.
pub fn load_recent_chats_for_scope_conn(
    conn: &Connection,
    scope: &str,
    limit: usize,
) -> Result<Vec<ChatRecord>, String> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    let mut stmt = conn
        .prepare(
            "SELECT id, role, content, COALESCE(mood, 'neutral'), timestamp,
                    COALESCE(scope, 'owner'), COALESCE(consolidated, 0)
             FROM chat_history
             WHERE COALESCE(scope, 'owner') = ?1
             ORDER BY id DESC
             LIMIT ?2",
        )
        .map_err(|e| format!("prepare recent_chats_for_scope failed: {e}"))?;

    let mut rows: Vec<ChatRecord> = stmt
        .query_map(params![scope, limit as i64], |r| {
            Ok(ChatRecord {
                id: r.get(0)?,
                role: r.get(1)?,
                content: r.get(2)?,
                mood: r.get(3)?,
                timestamp: r.get(4)?,
                scope: r.get(5)?,
                consolidated: r.get::<_, i64>(6)? != 0,
            })
        })
        .map_err(|e| format!("query recent_chats_for_scope failed: {e}"))?
        .filter_map(Result::ok)
        .collect();
    rows.reverse();
    Ok(rows)
}

/// Builds a Prompt Cache-friendly `DirectPromptBundle` with hard domain privacy isolation:
/// - `Owner` scope receives affection, core profile, pinned memories, diaries, foresights, lorebook, and memories.
/// - Non-owner scopes (`OneBotGroup` / `OneBotUser`) NEVER receive owner profile, affection, diaries, or owner memories.
pub fn build_direct_context_conn(
    conn: &Connection,
    scope: &MemoryScope,
    current_query: &str,
    opts: &RetrievalOptions,
    now: f64,
) -> Result<DirectPromptBundle, String> {
    let scope_str = scope.as_db_str();

    // 1. Stable Prefix (for `system` prompt — Prompt Prefix Cache friendly)
    let mut stable_lines: Vec<String> = Vec::new();
    if scope.is_owner() {
        let aff = get_state_conn(conn, "affection", "5")
            .parse::<i64>()
            .unwrap_or(5);
        let tier = affection_tier_for(aff);
        let mood = get_state_conn(conn, "mood", "平静");
        let total_chats = get_state_conn(conn, "total_chats", "0");
        let days = get_state_conn(conn, "total_days", "0");
        let nickname = get_state_conn(conn, "nickname", "");

        stable_lines.push("## 与主人的关系".to_string());
        stable_lines.push(format!("- 好感度：{aff}/100（{}）", tier.label));
        stable_lines.push(format!("- 关系描述：{}", tier.description));
        stable_lines.push(format!("- 当前心情：{mood}"));
        if !nickname.trim().is_empty() {
            stable_lines.push(format!("- 主人对你的昵称：{nickname}"));
        }
        stable_lines.push(format!("- 相识天数：{days}天，共对话{total_chats}次"));
    } else {
        let label = match scope {
            MemoryScope::OneBotGroup(gid) => format!("当前处于 QQ 群聊（群号 {gid}），这是多人公共场合，注意保护主人隐私，切勿泄露主人私下透露的个人信息。"),
            MemoryScope::OneBotUser(uid) => format!("当前处于非主人 QQ 私聊（对方账号 {uid}），注意保护主人隐私，切勿泄露主人私密信息。"),
            MemoryScope::Owner => String::new(),
        };
        if !label.is_empty() {
            stable_lines.push("## 当前对话域与隐私边界".to_string());
            stable_lines.push(format!("- {label}"));
        }
    }

    // Core Profile slots (strictly bounded by `core_profile_max_chars`)
    let slots = load_core_profile_slots_conn(conn, &scope_str)?;
    let mut profile_chars = 0usize;
    let mut slot_lines = Vec::new();
    for slot in &slots {
        let content = slot.content.trim();
        if content.is_empty() {
            continue;
        }
        let line = format!("- {}：{}", slot_label(&slot.slot_key), content);
        let len = line.chars().count();
        if opts.core_profile_max_chars > 0
            && profile_chars + len > opts.core_profile_max_chars
            && !slot_lines.is_empty()
        {
            break;
        }
        profile_chars += len;
        slot_lines.push(line);
    }
    if !slot_lines.is_empty() {
        if !stable_lines.is_empty() {
            stable_lines.push(String::new());
        }
        stable_lines.push(if scope.is_owner() {
            "## 主人核心档案".to_string()
        } else {
            "## 当前群/对象档案".to_string()
        });
        stable_lines.extend(slot_lines);
    }

    // Pinned memories in this scope (placed in stable prefix so cache stays warm)
    let pinned = load_pinned_memories_conn(conn, &scope_str, now, 12)?;
    if !pinned.is_empty() {
        if !stable_lines.is_empty() {
            stable_lines.push(String::new());
        }
        stable_lines.push("## 关键钉选记忆".to_string());
        for m in &pinned {
            stable_lines.push(format!("- {}", m.content.trim()));
        }
    }

    // 2. Real multi-turn sliding history for this scope
    let recent_rows =
        load_recent_chats_for_scope_conn(conn, &scope_str, opts.recent_turns.saturating_mul(2))?;
    let recent_ids: HashSet<i64> = recent_rows.iter().map(|c| c.id).collect();
    let latest_exchange_ids = match recent_rows.as_slice() {
        [.., user, reply]
            if user.role == "user"
                && reply.role == "mea"
                && !user.content.trim().is_empty()
                && !reply.content.trim().is_empty() =>
        {
            Some((user.id, reply.id))
        }
        _ => None,
    };
    let last_user_text = recent_rows
        .iter()
        .rev()
        .find(|c| c.role == "user")
        .map(|c| c.content.as_str())
        .unwrap_or("");
    let recent_messages: Vec<(String, String)> = recent_rows
        .iter()
        .filter_map(|c| {
            let text = c.content.trim();
            if text.is_empty() {
                return None;
            }
            let role = if c.role == "user" {
                "user".to_string()
            } else {
                "assistant".to_string()
            };
            let clipped: String = text.chars().take(1500).collect();
            Some((role, clipped))
        })
        .collect();

    // 3. Dynamic turn-specific context (placed right before current user message)
    let mut dynamic_lines: Vec<String> = Vec::new();

    // 3a. Lorebook deterministic keyword triggers
    let matched_lorebook = match_lorebook_conn(
        conn,
        &scope_str,
        current_query,
        last_user_text,
        opts.max_lorebook,
    )?;
    let matched_lorebook_ids: Vec<i64> = matched_lorebook.iter().map(|l| l.id).collect();
    if !matched_lorebook.is_empty() {
        dynamic_lines.push("### [世界书触发]".to_string());
        for entry in &matched_lorebook {
            dynamic_lines.push(format!(
                "- 【{}】{}",
                entry.title.trim(),
                entry.content.trim()
            ));
        }
    }

    // 3b. Active time-bound Foresights (惦记事项)
    let mut active_foresight_ids = Vec::new();
    if opts.include_foresights {
        let foresights = load_active_foresights_conn(conn, &scope_str, now, 5)?;
        if !foresights.is_empty() {
            if !dynamic_lines.is_empty() {
                dynamic_lines.push(String::new());
            }
            dynamic_lines.push("### [最近惦记着的事]".to_string());
            for item in &foresights {
                active_foresight_ids.push(item.id);
                let hint = format_due_hint(item.due_at, now);
                if hint.is_empty() {
                    dynamic_lines.push(format!("- {}", item.content.trim()));
                } else {
                    dynamic_lines.push(format!("- [{}] {}", hint, item.content.trim()));
                }
            }
        }
    }

    // 3c. Recent Diaries (today + yesterday — strictly owner scope only!)
    if scope.allows_diary() && opts.include_diaries {
        let diaries = load_recent_diaries_conn(conn, &scope_str, 2)?;
        if !diaries.is_empty() {
            if !dynamic_lines.is_empty() {
                dynamic_lines.push(String::new());
            }
            dynamic_lines.push("### [近两天你的小日记]".to_string());
            for d in diaries.into_iter().rev() {
                let snippet: String = d.content.trim().chars().take(260).collect();
                let title_part = if d.title.trim().is_empty() {
                    String::new()
                } else {
                    format!("《{}》", d.title.trim())
                };
                dynamic_lines.push(format!(
                    "- {}（心情：{}）{}：{}",
                    d.diary_date, d.mood, title_part, snippet
                ));
            }
        }
    }

    // 3d. Hybrid Recalled Memories (non-pinned active facts & episodes)
    let recalled = search_memories_hybrid_conn(
        conn,
        &scope_str,
        current_query,
        opts.max_memories,
        None,
        true,
        opts.embedding_model.as_deref(),
        opts.query_embedding.as_deref(),
        now,
        true,
    )?;
    let recalled_memory_ids: Vec<i64> = recalled.iter().map(|m| m.id).collect();
    if !recalled.is_empty() {
        if !dynamic_lines.is_empty() {
            dynamic_lines.push(String::new());
        }
        dynamic_lines.push("### [相关回忆]".to_string());
        for m in &recalled {
            let date_str = format_unix_date(m.valid_from.unwrap_or(m.created));
            let mut meta_parts = vec![date_str];
            if !m.emotion.trim().is_empty() {
                meta_parts.push(m.emotion.trim().to_string());
            }
            if !m.tags.is_empty() {
                meta_parts.push(m.tags.join("/"));
            }
            dynamic_lines.push(format!(
                "- [{}] {}",
                meta_parts.join(" · "),
                m.content.trim()
            ));
        }
    }

    // 3e. Raw chat_history_fts fallback when memory recall is sparse
    if opts.include_raw_chat_fallback && recalled.len() < 2 && !current_query.trim().is_empty() {
        let raw_hits = search_raw_chats_fts_conn(conn, &scope_str, current_query, &recent_ids, 2)?;
        if !raw_hits.is_empty() {
            if !dynamic_lines.is_empty() {
                dynamic_lines.push(String::new());
            }
            dynamic_lines.push("### [历史原话片段参考]".to_string());
            for hit in &raw_hits {
                let speaker = if hit.role == "user" { "对方" } else { "你" };
                let snippet: String = hit.content.trim().chars().take(160).collect();
                dynamic_lines.push(format!(
                    "- [{}] {}：{}",
                    format_unix_date(hit.timestamp),
                    speaker,
                    snippet
                ));
            }
        }
    }

    Ok(DirectPromptBundle {
        stable_prefix: stable_lines.join("\n"),
        recent_messages,
        latest_exchange_ids,
        dynamic_context: dynamic_lines.join("\n"),
        recalled_memory_ids,
        matched_lorebook_ids,
        active_foresight_ids,
    })
}

pub fn format_unix_date(ts: f64) -> String {
    if !ts.is_finite() || ts <= 0.0 {
        return "未知日期".to_string();
    }
    let secs = ts as i64;
    let dt: Option<DateTime<Local>> = Local.timestamp_opt(secs, 0).single();
    dt.map(|d| d.format("%Y-%m-%d").to_string())
        .unwrap_or_else(|| "未知日期".to_string())
}

fn format_due_hint(due_at: Option<f64>, now: f64) -> String {
    let Some(due) = due_at else {
        return String::new();
    };
    let diff_days = ((due - now) / 86_400.0).round() as i64;
    match diff_days {
        d if d < -1 => format!("{}天前({})", -d, format_unix_date(due)),
        -1 => "昨天刚过".to_string(),
        0 => "就是今天".to_string(),
        1 => "明天".to_string(),
        d => format!("{}天后({})", d, format_unix_date(due)),
    }
}
