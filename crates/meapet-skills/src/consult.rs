//! Text-only jobs share the skill host's running slot, cancellation, sandbox
//! and crash journal. Their results cannot enter Review, install, or export.
use super::*;

const KEEP: Duration = Duration::from_secs(15 * 60);
const MAX_REPLY: usize = 64 * 1024;

pub(super) struct TextResult {
    expires: Instant,
    value: Value,
}

impl State {
    pub(super) fn consult_result(&mut self, id: &str) -> Option<&Value> {
        if self
            .consult
            .as_ref()
            .is_some_and(|r| r.expires <= Instant::now())
        {
            self.consult = None;
        }
        self.consult
            .as_ref()
            .filter(|r| r.value["job_id"] == id)
            .map(|r| &r.value)
    }

    pub(super) fn forget_consult(&mut self, id: &str) -> bool {
        if !self
            .consult
            .as_ref()
            .is_some_and(|r| r.value["job_id"] == id)
        {
            return false;
        }
        self.consult = None;
        true
    }
}

impl SkillHost {
    /// Advisory only. consult() must still reserve the slot under the same lock.
    pub fn can_consult(&self) -> bool {
        let state = self.state.lock().unwrap();
        state.running.is_none() && state.review.is_none()
    }

    /// Only the trusted TaskService supplies the closure. The worker cannot
    /// request permissions or ask this host to replay/interpret its response.
    pub fn consult(
        self: &Arc<Self>,
        sha: &str,
        execute: impl FnOnce(&AtomicBool, Duration) -> Result<String> + Send + 'static,
    ) -> Result<String> {
        if sha.len() != 64 || !sha.bytes().all(|c| c.is_ascii_hexdigit()) {
            return Err("连接器版本无效".into());
        }
        let mut state = self.state.lock().unwrap();
        if state.running.is_some() || state.review.is_some() {
            return Err("请先处理当前任务".into());
        }
        let id = nonce()?;
        let stop = Arc::new(AtomicBool::new(false));
        self.db.lock().unwrap().reserve_consult(&id, sha)?;
        state.running = Some(Running {
            id: id.clone(),
            stop: stop.clone(),
            stage: "正在隔离环境中处理本次文本",
        });
        let host = self.clone();
        let job = id.clone();
        let spawn = std::thread::Builder::new()
            .name("meapet-consult".into())
            .spawn(move || {
                let budget = Duration::from_secs(120);
                let start = Instant::now();
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    if stop.load(Ordering::Acquire) {
                        return Err("已取消".into());
                    }
                    execute(&stop, budget)
                }));
                let mut state = host.state.lock().unwrap();
                if !state.running.as_ref().is_some_and(|r| r.id == job) {
                    return;
                }
                state.running = None;
                let (phase, mut card) = if stop.load(Ordering::Acquire) {
                    ("cancelled", json!({"state":"cancelled"}))
                } else if start.elapsed() >= budget {
                    (
                        "failed",
                        json!({"state":"error","message":"咨询超时，未重试。"}),
                    )
                } else {
                    match result {
                        Ok(Ok(text)) if valid_text(&text) => (
                            "completed",
                            json!({
                                "state":"completed", "output":text,
                                "message":"已收到外部工具的纯文本结果，请核对。"
                            }),
                        ),
                        // Never relay a program's stderr, invalid data or panic details.
                        _ => (
                            "failed",
                            json!({"state":"error","message":"工具未返回有效的文本结果，未重试。"}),
                        ),
                    }
                };
                if host.db.lock().unwrap().phase(&job, phase).is_err() {
                    card = json!({"state":"error","message":"任务状态写入失败，结果已丢弃。"});
                }
                card["job_id"] = json!(job);
                card["kind"] = json!("consult");
                card["trusted"] = json!(false);
                card["installable"] = json!(false);
                let outcome = if stop.load(Ordering::Acquire) {
                    "cancelled"
                } else if card["state"] == "completed" {
                    "completed"
                } else {
                    "failed"
                };
                state.consult = Some(TextResult {
                    expires: Instant::now() + KEEP,
                    value: card,
                });
                if let Some(done) = state.completion.take() {
                    done(outcome);
                }
            });
        if spawn.is_err() {
            state.running = None;
            self.db.lock().unwrap().phase(&id, "failed")?;
            return Err("无法启动咨询任务".into());
        }
        state.consult = None;
        Ok(id)
    }
}

fn valid_text(text: &str) -> bool {
    text.len() <= MAX_REPLY
        && !text.trim().is_empty()
        && !text.chars().any(|c| {
            (c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
                || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
}
