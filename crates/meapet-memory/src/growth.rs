//! Affection is the only public growth value. Legacy journals are never rewritten.
use super::{
    affection_tier_for, set_state_conn, unix_now_f64, MemoryStore, AFFECTION_DAILY_CAP,
    AFFECTION_MAX, AFFECTION_MIN,
};
use chrono::{DateTime, Local, NaiveDate};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};

const PET_REWARD_INTERVAL_MS: i64 = 30_000;
const GUARD_KEY: &str = "affection_guard_v1";

#[derive(Clone, Copy)]
pub struct Rewards {
    pub chat: u8,
    pub pet: u8,
}

impl Default for Rewards {
    fn default() -> Self {
        Self { chat: 1, pet: 1 }
    }
}

#[derive(Clone, Copy, Debug)]
pub enum GrowthEvent {
    Chat,
    Pet,
}

// These two fields have the same names in growth_v1. Ignore all retired fields.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct RewardGuard {
    last_active: Option<String>,
    last_pet_unix_ms: Option<i64>,
}

#[derive(Debug, Serialize)]
pub struct GrowthSnapshot {
    pub affection: i64,
    #[serde(skip)]
    pub gained: i64,
    #[serde(skip)]
    pub milestone: Option<&'static str>,
}

fn read(conn: &Connection, key: &str) -> Result<Option<String>, String> {
    conn.query_row("SELECT value FROM mea_state WHERE key=?1", [key], |r| {
        r.get(0)
    })
    .optional()
    .map_err(|e| e.to_string())
}

fn current_affection(conn: &Connection) -> Result<i64, String> {
    read(conn, "affection")?
        .as_deref()
        .unwrap_or("5")
        .parse::<i64>()
        .map(|v| v.clamp(AFFECTION_MIN, AFFECTION_MAX))
        .map_err(|_| "好感度存档无效".into())
}

impl MemoryStore {
    pub fn growth_snapshot(&self) -> Result<GrowthSnapshot, String> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        Ok(GrowthSnapshot {
            affection: current_affection(&inner.conn)?,
            gained: 0,
            milestone: None,
        })
    }

    pub fn record_growth(&self, event: GrowthEvent) -> Result<GrowthSnapshot, String> {
        self.record_with_rewards(event, Rewards::default())
    }

    pub fn record_with_rewards(
        &self,
        event: GrowthEvent,
        rewards: Rewards,
    ) -> Result<GrowthSnapshot, String> {
        let requested = match event {
            GrowthEvent::Chat => rewards.chat,
            GrowthEvent::Pet => rewards.pet,
        };
        self.credit_affection(
            i64::from(requested),
            matches!(event, GrowthEvent::Pet),
            Local::now(),
        )
    }

    pub(super) fn credit_affection(
        &self,
        requested: i64,
        pet: bool,
        now: DateTime<Local>,
    ) -> Result<GrowthSnapshot, String> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let tx = inner
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| e.to_string())?;
        let today = now.date_naive();
        let key = format!("affection_gained_{today}");
        let current = current_affection(&tx)?;
        let earned = read(&tx, &key)?
            .as_deref()
            .unwrap_or("0")
            .parse::<i64>()
            .map_err(|_| "今日好感度存档无效")?
            .clamp(0, AFFECTION_DAILY_CAP);
        let mut guard: RewardGuard = match read(&tx, GUARD_KEY)? {
            Some(data) => serde_json::from_str(&data).map_err(|_| "好感度时间记录无效")?,
            None => read(&tx, "growth_v1")?
                .and_then(|data| serde_json::from_str(&data).ok())
                .unwrap_or_default(),
        };
        if guard
            .last_active
            .as_deref()
            .map(str::parse::<NaiveDate>)
            .transpose()
            .map_err(|_| "好感度日期无效")?
            .is_some_and(|d| d > today)
        {
            return Err("设备日期早于上次互动日期，请检查系统时间".into());
        }
        let cooling_down = pet
            && guard.last_pet_unix_ms.is_some_and(|last| {
                now.timestamp_millis().saturating_sub(last) < PET_REWARD_INTERVAL_MS
            });
        let gained = if cooling_down {
            0
        } else {
            requested
                .max(0)
                .min(AFFECTION_DAILY_CAP - earned)
                .min(AFFECTION_MAX - current)
        };
        let affection = current + gained;
        let tier = affection_tier_for(affection);
        let milestone =
            (tier.threshold > affection_tier_for(current).threshold).then_some(tier.description);
        if gained > 0 {
            guard.last_active = Some(today.to_string());
            if pet {
                guard.last_pet_unix_ms = Some(now.timestamp_millis());
            }
            set_state_conn(
                &tx,
                GUARD_KEY,
                &serde_json::to_string(&guard).map_err(|e| e.to_string())?,
            )?;
            set_state_conn(&tx, "affection", &affection.to_string())?;
            set_state_conn(&tx, &key, &(earned + gained).to_string())?;
        }
        if milestone.is_some() {
            tx.execute("INSERT INTO events (event_type, description, data, timestamp) VALUES ('milestone',?1,'{}',?2)",
                params![format!("好感度升级：{}（{current}→{affection}）",tier.label),unix_now_f64()]).map_err(|e|e.to_string())?;
        }
        tx.commit().map_err(|e| e.to_string())?;
        Ok(GrowthSnapshot {
            affection,
            gained,
            milestone,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Duration, TimeZone};
    use serde_json::json;
    use std::sync::Arc;
    fn date(day: u32) -> DateTime<Local> {
        Local.with_ymd_and_hms(2026, 12, day, 0, 0, 0).unwrap()
    }

    #[test]
    fn only_affection_is_public_and_the_retired_journal_is_read_only() {
        let store = MemoryStore::open_in_memory().unwrap();
        let old =
            r#"{"last_active":"2026-12-01","companion_days":7,"pets":2,"completed":["feed"]}"#;
        store.set_state("growth_v1", old).unwrap();
        store.set_state("affection", "42").unwrap();
        assert_eq!(
            json!(store.growth_snapshot().unwrap()),
            json!({"affection":42})
        );
        assert_eq!(store.get_state(GUARD_KEY, ""), "");
        let state = store.credit_affection(1, true, date(1)).unwrap();
        assert_eq!(json!(state), json!({"affection":43}));
        assert_eq!(store.get_state("growth_v1", ""), old);
        let guard: serde_json::Value =
            serde_json::from_str(&store.get_state(GUARD_KEY, "")).unwrap();
        assert_eq!(
            guard,
            json!({"last_active":"2026-12-01","last_pet_unix_ms":date(1).timestamp_millis()})
        );
    }

    #[test]
    fn old_pat_cooldown_survives_midnight_and_does_not_slide_on_repeated_clicks() {
        let store = MemoryStore::open_in_memory().unwrap();
        let first = date(2) - Duration::seconds(10);
        store.set_state("growth_v1", &json!({
            "last_active":"2026-12-01", "last_pet_unix_ms":first.timestamp_millis(), "streak":3
        }).to_string()).unwrap();
        let pat = |at| store.credit_affection(1, true, at).unwrap().gained;
        assert_eq!(pat(first + Duration::seconds(2)), 0);
        assert_eq!(store.credit_affection(1, false, date(2)).unwrap().gained, 1);
        assert_eq!(pat(first + Duration::milliseconds(29_999)), 0);
        assert_eq!(pat(first + Duration::seconds(30)), 1);
        assert_eq!(pat(first + Duration::seconds(31)), 0);
        assert_eq!(store.get_state("affection_gained_2026-12-02", ""), "2");
    }

    #[test]
    fn corrupted_retired_data_does_not_hide_or_reset_affection() {
        let store = MemoryStore::open_in_memory().unwrap();
        store.set_state("growth_v1", "malformed").unwrap();
        store.set_state("affection", "54").unwrap();
        assert_eq!(store.growth_snapshot().unwrap().affection, 54);
        assert_eq!(
            store.record_growth(GrowthEvent::Chat).unwrap().affection,
            55
        );
        assert_eq!(store.get_state("growth_v1", ""), "malformed");
        store.set_state("affection", "broken").unwrap();
        assert!(store.record_growth(GrowthEvent::Chat).is_err());
        assert_eq!(store.get_state("affection", ""), "broken");
    }

    #[test]
    fn visible_scores_agree_without_rewriting_out_of_range_legacy_data() {
        let store = MemoryStore::open_in_memory().unwrap();
        for (stored, score) in [("-27", 0), ("49", 49), ("101", 100)] {
            store.set_state("affection", stored).unwrap();
            assert_eq!(store.get_affection(), score);
            assert_eq!(store.growth_snapshot().unwrap().affection, score);
            let report = json!(store.diagnostics());
            assert_eq!(report["affection"], score);
            assert!(report.get("affection_tier").is_none());
            assert_eq!(store.get_state("affection", ""), stored);
        }
    }

    #[test]
    fn legacy_cap_rollover_and_clock_rollback() {
        let store = MemoryStore::open_in_memory().unwrap();
        store.set_state("affection", "9").unwrap();
        store
            .set_state("affection_gained_2026-12-01", "14")
            .unwrap();
        let first = store.credit_affection(3, false, date(1)).unwrap();
        assert_eq!((first.gained, first.affection), (1, 10));
        assert!(first.milestone.is_some());
        assert_eq!(store.credit_affection(4, true, date(1)).unwrap().gained, 0);
        assert_eq!(
            store.credit_affection(1, true, date(2)).unwrap().affection,
            11
        );
        assert!(store.credit_affection(1, false, date(1)).is_err());
        assert_eq!(store.get_state("growth_v1", ""), "");
    }

    #[test]
    fn concurrent_pats_credit_once_and_max_only_credits_actual_gain() {
        let store = Arc::new(MemoryStore::open_in_memory().unwrap());
        for score in [5, 99] {
            store.set_state("affection", &score.to_string()).unwrap();
            let now = date(if score == 5 { 1 } else { 2 });
            let jobs: Vec<_> = (0..8)
                .map(|_| {
                    let db = store.clone();
                    std::thread::spawn(move || db.credit_affection(2, true, now).unwrap().gained)
                })
                .collect();
            let expected = if score == 5 { 2 } else { 1 };
            assert_eq!(
                jobs.into_iter().map(|h| h.join().unwrap()).sum::<i64>(),
                expected
            );
            assert_eq!(store.get_affection(), score + expected);
            assert_eq!(
                store.get_state(&format!("affection_gained_{}", now.date_naive()), ""),
                expected.to_string()
            );
        }
    }

    #[test]
    fn failed_milestone_insert_rolls_back_guard_and_points() {
        let store = MemoryStore::open_in_memory().unwrap();
        store.set_state("affection", "9").unwrap();
        store.inner.lock().unwrap().conn.execute_batch("CREATE TRIGGER block_upgrade BEFORE INSERT ON events BEGIN SELECT RAISE(ABORT, 'test'); END;").unwrap();
        assert!(store.record_growth(GrowthEvent::Pet).is_err());
        assert_eq!(store.get_affection(), 9);
        assert_eq!(store.get_state(GUARD_KEY, ""), "");
    }
}
