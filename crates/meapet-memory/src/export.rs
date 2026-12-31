//! Human-readable Markdown exporter for MeaPet's Memory v2 notebook.

use chrono::Local;
use rusqlite::{params, Connection};

use crate::retrieval::{
    format_unix_date, load_active_foresights_conn, load_core_profile_slots_conn,
    load_recent_diaries_conn, row_to_memory, SELECT_MEMORY_COLS,
};
use crate::types::{slot_label, LorebookEntry, MemoryRecord, MemoryScope};
use crate::{affection_tier_for, get_state_conn};

/// Renders a clean, human-readable Markdown notebook for a given `scope`.
pub fn export_scope_markdown_conn(
    conn: &Connection,
    scope: &MemoryScope,
    character_name: &str,
    now: f64,
) -> Result<String, String> {
    let scope_str = scope.as_db_str();
    let export_time = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
    let mut lines: Vec<String> = Vec::new();

    lines.push(format!("# {character_name} 的记忆本（{scope_str}）"));
    lines.push(String::new());
    lines.push(format!("> 导出时间：{export_time}"));

    if scope.is_owner() {
        let aff = get_state_conn(conn, "affection", "5")
            .parse::<i64>()
            .unwrap_or(5);
        let tier = affection_tier_for(aff);
        let mood = get_state_conn(conn, "mood", "平静");
        let days = get_state_conn(conn, "total_days", "0");
        let chats = get_state_conn(conn, "total_chats", "0");
        lines.push(format!(
            "> 关系状态：好感度 {aff}/100（{}） · 心情：{mood} · 相识 {days} 天 · 对话 {chats} 次",
            tier.label
        ));
    }
    lines.push(String::new());

    // 1. Core Profile
    let slots = load_core_profile_slots_conn(conn, &scope_str)?;
    lines.push("## 核心档案".to_string());
    if slots.iter().all(|s| s.content.trim().is_empty()) {
        lines.push("（暂无记录）".to_string());
    } else {
        for s in &slots {
            if s.content.trim().is_empty() {
                continue;
            }
            let lock = if s.locked { " 🔒" } else { "" };
            lines.push(format!(
                "- **{}**{}：{}",
                slot_label(&s.slot_key),
                lock,
                s.content.trim()
            ));
        }
    }
    lines.push(String::new());

    // 2. Active Memories (Pinned first, then by kind)
    let sql = format!(
        "SELECT {SELECT_MEMORY_COLS}
         FROM memories m
         WHERE m.scope = ?1
         ORDER BY m.pinned DESC, m.superseded_by IS NOT NULL ASC, m.updated DESC"
    );
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|e| format!("export memories prepare failed: {e}"))?;
    let all_memories: Vec<MemoryRecord> = stmt
        .query_map(params![&scope_str], row_to_memory)
        .map_err(|e| format!("export memories query failed: {e}"))?
        .filter_map(Result::ok)
        .collect();

    let pinned: Vec<&MemoryRecord> = all_memories
        .iter()
        .filter(|m| m.pinned && m.superseded_by.is_none())
        .collect();
    if !pinned.is_empty() {
        lines.push("## 钉选关键记忆".to_string());
        for m in pinned {
            lines.push(format!("- 📌 {}", m.content.trim()));
        }
        lines.push(String::new());
    }

    // 3. Active Foresights
    let foresights = load_active_foresights_conn(conn, &scope_str, now, 30)?;
    if !foresights.is_empty() {
        lines.push("## 近期惦记事项".to_string());
        for f in &foresights {
            let due = f
                .due_at
                .map(|t| format!("（目标日期：{}）", format_unix_date(t)))
                .unwrap_or_default();
            lines.push(format!("- {}{due}", f.content.trim()));
        }
        lines.push(String::new());
    }

    // 4. Lorebook
    let mut lb_stmt = conn
        .prepare(
            "SELECT id, scope, title, keywords, content, priority, enabled, created_at, updated_at
             FROM memory_lorebook
             WHERE scope = ?1
             ORDER BY priority DESC, id ASC",
        )
        .map_err(|e| format!("export lorebook prepare failed: {e}"))?;
    let lorebook: Vec<LorebookEntry> = lb_stmt
        .query_map(params![&scope_str], |r| {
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
        .map_err(|e| format!("export lorebook query failed: {e}"))?
        .filter_map(Result::ok)
        .collect();
    if !lorebook.is_empty() {
        lines.push("## 世界书（关键词触发）".to_string());
        for lb in &lorebook {
            let state = if lb.enabled { "" } else { "（已停用）" };
            lines.push(format!(
                "- **{}**{} [触发词：{}]：{}",
                lb.title.trim(),
                state,
                lb.keywords.join(" / "),
                lb.content.trim()
            ));
        }
        lines.push(String::new());
    }

    // 5. Active & Historical Memories
    let active: Vec<&MemoryRecord> = all_memories
        .iter()
        .filter(|m| !m.pinned && m.superseded_by.is_none())
        .collect();
    lines.push("## 长期记忆".to_string());
    if active.is_empty() {
        lines.push("（暂无记录）".to_string());
    } else {
        for m in active {
            let mut badges = vec![
                format_unix_date(m.valid_from.unwrap_or(m.created)),
                m.kind.clone(),
            ];
            if !m.emotion.trim().is_empty() {
                badges.push(m.emotion.trim().to_string());
            }
            if !m.tags.is_empty() {
                badges.push(m.tags.join(", "));
            }
            let lock = if m.locked { " 🔒" } else { "" };
            lines.push(format!(
                "- [{}]{} {}",
                badges.join(" · "),
                lock,
                m.content.trim()
            ));
        }
    }
    lines.push(String::new());

    let historical: Vec<&MemoryRecord> = all_memories
        .iter()
        .filter(|m| m.superseded_by.is_some())
        .collect();
    if !historical.is_empty() {
        lines.push("## 已更新的历史记忆（时间线归档）".to_string());
        for m in historical {
            let sup = m
                .superseded_by
                .map(|id| format!(" → 已被 #{id} 取代"))
                .unwrap_or_default();
            lines.push(format!(
                "- ~~{}~~（#{} · {}{}）",
                m.content.trim(),
                m.id,
                format_unix_date(m.created),
                sup
            ));
        }
        lines.push(String::new());
    }

    // 6. Diaries (owner only)
    if scope.allows_diary() {
        let diaries = load_recent_diaries_conn(conn, &scope_str, 90)?;
        if !diaries.is_empty() {
            lines.push("## 角色日记".to_string());
            for d in &diaries {
                let title = if d.title.trim().is_empty() {
                    String::new()
                } else {
                    format!(" · {}", d.title.trim())
                };
                lines.push(format!("### {}（心情：{}）{}", d.diary_date, d.mood, title));
                lines.push(d.content.trim().to_string());
                lines.push(String::new());
            }
        }
    }

    Ok(lines.join("\n"))
}
