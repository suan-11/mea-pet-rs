//! The only writable automatic profile values are spans of real user turns.
//! This code never turns an assistant's summary, a tool result or model output
//! into a fact. The consolidator can select evidence, not invent a value.
mod extract;
#[cfg(test)]
mod tests;

use crate::{
    get_state_conn, load_core_profile_slots_conn, set_state_conn, CoreProfileSlot,
    PendingConsolidationBatch, ProfileSlotUpdate,
};
use extract::{canonical, facts, Change, Fact};
use rusqlite::{params, Connection};
use sha2::{Digest, Sha256};

pub(super) enum Recording {
    History,
    Observe(usize),
    Excluded,
    ContextOnly,
}

/// The same test is used by live extraction and by later consolidation.
/// A bare "这次" or "今天" is not a request to opt out.
pub fn context_only(text: &str) -> bool {
    // A last-minute withdrawal applies to the proposal in this utterance.
    // Check before extracting its first clause, including for a removal.
    let mut tail = text
        .rsplit(['。', '，', ',', '！', '!', '；', ';', '\n'])
        .map(str::trim)
        .filter(|clause| !clause.is_empty());
    if let Some(last) = tail.next() {
        let decision = last
            .trim_start_matches("还是")
            .trim_start_matches('先')
            .trim_end_matches('吧');
        if tail.next().is_some()
            && matches!(
                decision,
                "算了"
                    | "不用了"
                    | "当我没说"
                    | "别改了"
                    | "不改了"
                    | "别删了"
                    | "不删了"
                    | "不记了"
            )
        {
            return true;
        }
    }
    // Qualify scope or refusal at clause level. A request like “别忘记”
    // means the opposite, as does “这次请你长期记住”.
    text.split(['。', '，', ',', '！', '!', '；', ';', '\n'])
        .any(|clause| {
            let s = clause.trim();
            let local = ["只在", "仅在", "只限", "仅限", "只用在", "只记", "只用于"]
                .iter()
                .any(|p| {
                    s.split_once(p).is_some_and(|(_, tail)| {
                        [
                            "这次",
                            "这段对话",
                            "这轮",
                            "这一轮",
                            "本次",
                            "本轮",
                            "当前会话",
                            "当前对话",
                            "当前聊天",
                        ]
                        .iter()
                        .any(|scope| tail.starts_with(scope))
                    })
                });
            let decline = [
                "别",
                "不要",
                "不用",
                "不必",
                "无需",
                "不需要",
                "不想",
                "先不",
            ]
            .iter()
            .any(|p| {
                s.split_once(p).is_some_and(|(_, rest)| {
                    let tail = rest.trim_start_matches("再").trim_start_matches("帮我");
                    [
                        "记住",
                        "记下",
                        "记到",
                        "记进",
                        "保存",
                        "存档",
                        "存入",
                        "存进",
                        "存到",
                        "写入",
                        "写进",
                        "加入记忆",
                        "放进档案",
                        "放进记忆",
                        "长期记",
                        "永久记",
                        "长期存",
                    ]
                    .iter()
                    .any(|verb| tail.starts_with(verb))
                        || matches!(tail, "存" | "记" | "记了" | "存了")
                })
            });
            local
                || decline
                || ["临时叫我", "暂时叫我", "这次先叫我", "这轮叫我", "这次叫我"]
                    .iter()
                    .any(|prefix| s.starts_with(prefix))
        })
}

/// Evidence about a single, explicit personal fact, never about the entire chat.
/// The caller can compare before/after without copying any stored value to a model.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProfileState {
    Pending,
    Present,
    Removing,
    Absent,
    Locked,
}

impl crate::MemoryStore {
    pub fn chat_profile_state(
        &self,
        scope: &crate::MemoryScope,
        text: &str,
    ) -> Result<Option<ProfileState>, String> {
        let items = facts(text, false);
        let [item] = items.as_slice() else {
            return Ok(None);
        };
        let slots = self.list_core_profile_slots(scope)?;
        let mut matches = slots
            .iter()
            .filter(|s| canonical(&s.slot_key) == canonical(item.key));
        let slot = matches.next();
        if matches.next().is_some() {
            return Ok(None);
        }
        let old = slot.map_or("", |s| s.content.trim());
        let includes = |value: &str| old.split('、').any(|v| v.trim() == value.trim());
        let (remove, satisfied) = match item.change {
            Change::Set(v) => (false, old == v),
            Change::Add(v) => (false, v.split('、').all(includes)),
            Change::Forget(Some(v)) => (true, !includes(v)),
            Change::Forget(None) => (true, old.is_empty()),
        };
        Ok(Some(match (remove, satisfied) {
            (true, true) => ProfileState::Absent,
            (false, true) => ProfileState::Present,
            _ if slot.is_some_and(|s| s.locked) => ProfileState::Locked,
            (true, _) => ProfileState::Removing,
            (false, _) => ProfileState::Pending,
        }))
    }
}

pub(super) fn excluded_key(id: i64) -> String {
    format!("profile_excluded:{id}")
}

pub(super) fn clear_exclusion(conn: &Connection, id: i64) -> Result<(), String> {
    conn.execute("DELETE FROM mea_state WHERE key=?1", [excluded_key(id)])
        .map(|_| ())
        .map_err(|e| e.to_string())
}

fn valid_key(key: &str) -> bool {
    !key.is_empty()
        && key.chars().count() <= 32
        && key
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_'))
        && key.chars().any(char::is_alphanumeric)
}

/// Old free-form keys remain editable by exact name. Creating a second item
/// via a synonym must not silently replace an existing or locked field.
pub(super) fn check_manual_key(conn: &Connection, scope: &str, key: &str) -> Result<(), String> {
    let existing = load_core_profile_slots_conn(conn, scope)?;
    if existing.iter().any(|s| s.slot_key == key) {
        return Ok(());
    }
    if !valid_key(key) {
        return Err(
            "请用 1 至 32 个字填写档案项名称，可使用中文、字母、数字、空格、短横线或下划线。"
                .into(),
        );
    }
    if let Some(original) = existing
        .iter()
        .find(|s| canonical(&s.slot_key) == canonical(key))
    {
        return Err(format!(
            "已有「{}」，请直接编辑这一项。",
            crate::slot_label(&original.slot_key)
        ));
    }
    Ok(())
}

// A deletion must survive a slow consolidator reviewing earlier messages.
// Keep only a one-way field identifier and an integer cutoff in existing
// metadata. No forgotten text or additional copy of the source is retained.
fn deletion_key(scope: &str, key: &str) -> String {
    let digest = Sha256::digest(format!("{scope}\0{}", canonical(key)));
    format!("profile_deleted:{digest:x}")
}

pub(super) fn forget_before_now(conn: &Connection, scope: &str, key: &str) -> Result<(), String> {
    let last: i64 = conn
        .query_row(
            "SELECT COALESCE(MAX(id),0) FROM chat_history WHERE scope=?1",
            [scope],
            |row| row.get(0),
        )
        .map_err(|e| format!("read profile evidence boundary failed: {e}"))?;
    set_state_conn(conn, &deletion_key(scope, key), &last.to_string())
}

/// Used under the same connection lock that inserted exactly this user row.
pub(super) fn observe(
    conn: &Connection,
    scope: &str,
    id: i64,
    text: &str,
    now: f64,
    max_chars: usize,
) -> Result<(), String> {
    let evidence = facts(text, false);
    if evidence.is_empty() {
        return Ok(());
    }
    let mut profile = Profile::load(conn, scope, now, max_chars)?;
    for (index, fact) in evidence.iter().enumerate() {
        if !evidence[index + 1..]
            .iter()
            .any(|later| supersedes(later, fact))
        {
            profile.apply(fact, id, now)?;
        }
    }
    Ok(())
}

fn supersedes(later: &Fact<'_>, prior: &Fact<'_>) -> bool {
    canonical(later.key) == canonical(prior.key)
        && match later.change {
            Change::Set(_) | Change::Forget(None) => true,
            Change::Forget(Some(target)) => matches!(prior.change,
            Change::Set(value) | Change::Add(value) if target == value),
            Change::Add(_) => false,
        }
}

fn supported(proposal: &ProfileSlotUpdate, fact: &Fact<'_>, id: i64, text: &str) -> bool {
    if canonical(proposal.slot_key.trim()) != canonical(fact.key) {
        return false;
    }
    let value = proposal.content.trim();
    let legacy = proposal.action.is_empty()
        && proposal.evidence.is_empty()
        && proposal.source_chat_id.is_none();
    if !legacy
        && (proposal.source_chat_id != Some(id)
            || ![fact.quote, text.trim()].contains(&proposal.evidence.trim()))
    {
        return false;
    }
    match fact.change {
        Change::Forget(_) => !legacy && proposal.action == "delete" && value.is_empty(),
        Change::Set(original) | Change::Add(original) => {
            (proposal.action == "upsert" || legacy)
                && (value == original || value == fact.quote
                    // Older consolidators abbreviated the current activity.
                    // Still store only its verified, first-person source.
                    || (legacy && fact.key == "current_focus" && value.chars().count() <= 100
                        && crate::tokenize_for_fts(original).split_whitespace()
                            .any(|word| word.chars().count() >= 2 && value.to_lowercase().contains(word))))
        }
    }
}

/// The caller re-reads and matches the complete batch inside its savepoint.
pub(super) fn consolidate(
    conn: &Connection,
    batch: &PendingConsolidationBatch,
    updates: &[ProfileSlotUpdate],
    max_chars: usize,
    now: f64,
) -> Result<usize, String> {
    if updates.is_empty() {
        return Ok(0);
    }
    let mut profile = Profile::load(conn, &batch.scope, now, max_chars)?;
    let mut evidence = Vec::new();
    for row in batch.chats.iter().filter(|row| row.role == "user") {
        let excluded: bool = conn
            .query_row(
                "SELECT EXISTS (SELECT 1 FROM mea_state WHERE key=?1)",
                [excluded_key(row.id)],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        if !excluded {
            evidence.extend(
                facts(&row.content, true)
                    .into_iter()
                    .map(|fact| (row, fact)),
            );
        }
    }
    let mut count = 0;
    for (index, (row, fact)) in evidence.iter().enumerate() {
        // A proposed old value is invalid if a later correction or revocation
        // exists, even when the model omitted that newer message.
        if evidence[index + 1..]
            .iter()
            .any(|(_, next)| supersedes(next, fact))
        {
            continue;
        }
        if updates
            .iter()
            .take(100)
            .any(|p| supported(p, fact, row.id, &row.content))
        {
            count += usize::from(profile.apply(fact, row.id, row.timestamp)?);
        }
    }
    Ok(count)
}

struct Profile<'a> {
    conn: &'a Connection,
    scope: &'a str,
    slots: Vec<CoreProfileSlot>,
    now: f64,
    max_chars: usize,
}

impl<'a> Profile<'a> {
    fn load(
        conn: &'a Connection,
        scope: &'a str,
        now: f64,
        max_chars: usize,
    ) -> Result<Self, String> {
        let slots = load_core_profile_slots_conn(conn, scope)?;
        Ok(Self {
            conn,
            scope,
            slots,
            now,
            max_chars,
        })
    }

    fn apply(&mut self, fact: &Fact<'_>, id: i64, timestamp: f64) -> Result<bool, String> {
        let kind = canonical(fact.key);
        let mut matching = self.slots.iter().filter(|s| canonical(&s.slot_key) == kind);
        let existing = matching.next();
        // Do not overwrite ambiguous historical duplicates or a user's edit
        // made after the turn that supplied this evidence.
        if matching.next().is_some()
            || existing
                .is_some_and(|s| s.locked || (s.updated_at > timestamp && s.updated_at != self.now))
        {
            return Ok(false);
        }
        let key = existing.map_or(kind, |s| s.slot_key.as_str()).to_owned();
        let marker = deletion_key(self.scope, &key);
        let cutoff = get_state_conn(self.conn, &marker, "0")
            .parse::<i64>()
            .unwrap_or(i64::MAX);
        // A single live turn may explicitly retract one item and add another
        // in its next clause. Deferred appends may not replay that same ID.
        if cutoff > id || (cutoff == id && self.now != timestamp) {
            return Ok(false);
        }
        let old = existing.map_or("", |s| s.content.trim());
        let value = match fact.change {
            Change::Set(value) => value.to_string(),
            Change::Add(value) => {
                let mut joined = old.to_string();
                for item in value.split('、').map(str::trim).filter(|s| !s.is_empty()) {
                    if !joined.split('、').any(|v| v.trim() == item) {
                        if !joined.is_empty() {
                            joined.push('、');
                        }
                        joined.push_str(item);
                    }
                }
                joined
            }
            Change::Forget(Some(value)) => old
                .split('、')
                .filter(|v| v.trim() != value)
                .collect::<Vec<_>>()
                .join("、"),
            Change::Forget(None) => String::new(),
        };
        if value == old {
            if existing.is_none() && matches!(fact.change, Change::Forget(None)) {
                // Even an item still pending in an older batch may have been
                // revoked before its first write.
                set_state_conn(self.conn, &marker, &id.to_string())?;
            }
            return Ok(false);
        }
        if value.is_empty() {
            if !matches!(fact.change, Change::Forget(_)) {
                return Ok(false);
            }
            self.conn
                .execute(
                    "DELETE FROM core_profile_slots WHERE scope=?1 AND slot_key=?2 AND locked=0",
                    params![self.scope, key],
                )
                .map_err(|e| e.to_string())?;
            set_state_conn(self.conn, &marker, &id.to_string())?;
            self.slots.retain(|s| s.slot_key != key);
            return Ok(true);
        }
        // Never truncate a value into a different fact.
        let other_chars: usize = self
            .slots
            .iter()
            .filter(|s| s.slot_key != key)
            .map(|s| s.content.chars().count())
            .sum();
        if !matches!(fact.change, Change::Forget(_))
            && other_chars + value.chars().count() > self.max_chars
        {
            return Ok(false);
        }
        self.conn
            .execute(
                "INSERT INTO core_profile_slots (scope,slot_key,content,locked,updated_at)
             VALUES (?1,?2,?3,0,?4)
             ON CONFLICT(scope,slot_key) DO UPDATE SET
                content=excluded.content, updated_at=excluded.updated_at
             WHERE core_profile_slots.locked=0",
                params![self.scope, key, value, self.now],
            )
            .map_err(|e| e.to_string())?;
        self.slots.retain(|s| s.slot_key != key);
        self.slots.push(CoreProfileSlot {
            scope: self.scope.to_owned(),
            slot_key: key,
            content: value,
            locked: false,
            updated_at: self.now,
        });
        Ok(true)
    }
}
