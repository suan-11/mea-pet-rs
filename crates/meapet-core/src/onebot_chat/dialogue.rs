//! Finalize a host-owned intent before the UI checks its originating draft.
//! Model text is never treated as a command, an address or a receipt.
use super::*;
use owner_dialogue::Unavailable;
use sha2::{Digest, Sha256};

pub(super) fn unavailable(why: Unavailable) -> Value {
    if why == Unavailable::Stopped {
        return blocked("【系统状态】已停止生成，没有发送。");
    }
    let mut v = blocked(&format!(
        "【系统状态】{}，没有发送。请检查本机文字模型后再试。",
        why.label()
    ));
    v["status"] = json!("not_composed");
    v
}

pub(super) fn delivery_key(to: &Target, body: &Letter) -> [u8; 32] {
    Sha256::digest(format!("{}\n{body:?}", who(to))).into()
}

impl State {
    // The owner's reply window begins when the question is ready to show.
    // A slow completion must never revive a newer or cancelled question.
    fn question_ready(&mut self, key: &str, cancelled: bool) {
        let key = key.strip_prefix("topic.").unwrap_or(key);
        if let Some((seal, since, Pending::Need(_))) = self.pending.as_mut() {
            if seal != key {
                return;
            }
            if cancelled {
                self.pending = None;
            } else {
                *since = Instant::now();
            }
        }
    }

    pub(super) fn repeated(&self, digest: &[u8; 32]) -> bool {
        self.recent
            .as_ref()
            .is_some_and(|(when, key)| key == digest && when.elapsed() < Duration::from_secs(30))
    }
}

impl AppRuntime {
    pub(super) async fn owner_answer(&self, turn: &Turn, mut value: Value) -> Value {
        let Some(fields) = value.as_object_mut() else {
            return value;
        };
        let fact = fields
            .remove("_fact")
            .and_then(|f| serde_json::from_value::<Fact>(f).ok());
        let options = fields
            .remove("_choices")
            .and_then(|v| v.as_str().map(str::to_owned));
        let status = value["output"]
            .take()
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let Some(fact) = fact else {
            value["output"] = json!(format!("【系统状态】{status}"));
            return value;
        };
        match self.talk_to_owner(turn, fact).await {
            Ok(reply) => {
                if let Some(choices) = options {
                    value["choices_text"] = json!(choices);
                }
                value["output"] = json!(reply);
                value["source"] = json!("chat_model");
            }
            Err(why) => {
                // Preserve a real post-dispatch receipt. A failed model must
                // never turn a pending field into a pre-written character line.
                value["source"] = json!("system");
                value["output"] = if status.is_empty() {
                    json!(format!(
                        "【系统状态】{}，补问未生成，本次没有发送。",
                        why.label()
                    ))
                } else {
                    json!(format!("【系统状态】{} · {}", why.label(), status))
                };
            }
        }
        value
    }

    pub(super) async fn voice_qq_plan(
        &self,
        req: &Value,
        mut turn: Turn,
        mut value: Value,
    ) -> Value {
        if value["kind"] != "onebot_review" {
            if value["qq_next"].is_string() {
                self.onebot_chat.lock().unwrap().next_choice = turn.choice.clone();
            }
            if req["qq_next"].is_string() && value["qq_next"].is_string() {
                turn.without_material("主人正在补充这次委托的信息");
            }
            let answer = self.owner_answer(&turn, value).await;
            if let Some(key) = answer["qq_next"].as_str() {
                self.onebot_chat
                    .lock()
                    .unwrap()
                    .question_ready(key, turn.cancelled());
            }
            return answer;
        }

        // Suspend the capability while inference is running. The panel only
        // ever receives a single-use key for a fully materialized message.
        let key = value["seal"].as_str().unwrap_or_default();
        let Some(Pending::Review(mut item)) = self.onebot_chat.lock().unwrap().take(key, true)
        else {
            return blocked(EXPIRED);
        };
        match &item.action {
            Action::Direct { body, remember } => {
                if self
                    .onebot_chat
                    .lock()
                    .unwrap()
                    .repeated(&delivery_key(&item.to, body))
                {
                    turn.without_material("重复的同一次发送委托");
                    return self
                        .owner_answer(
                            &turn,
                            denied(Fact::Duplicate, "短时间内收到相同委托，未重发。"),
                        )
                        .await;
                }
                if let Letter::Write(goal) = body {
                    // Recipient and permission were checked in preview_qq.
                    // Revalidate the exact same connection again before commit.
                    let text = match self.write_qq(&turn, goal).await {
                        Ok(text) => text,
                        Err(why) => return unavailable(why),
                    };
                    value["body"] = json!(&text);
                    value["draft_source"] = json!("chat_model");
                    item.draft = Some(text);
                }
                turn.without_material(match (&item.to, body, remember) {
                    (Target::Group { .. }, _, _) => "主人委托在指定的群里说一句话",
                    (_, Letter::Write(Goal::Trial), true) => {
                        "主人刚补了自己的号码，要求给自己试发一条消息"
                    }
                    (_, Letter::Write(Goal::Trial), _) => "主人要求试发一条私聊",
                    (_, Letter::Write(_), _) => "主人委托代写并发一条私聊",
                    (_, Letter::Exact(_), _) => "主人委托按给出的文字发一条私聊",
                });
            }
            Action::Subscribe(_) => turn.without_material("主人委托任务完成后用 QQ 提醒"),
            Action::Remember => turn.without_material("主人提供了本人的通知目标"),
        }
        item.turn = turn;
        let mut state = self.onebot_chat.lock().unwrap();
        if state.closed || state.pending.is_some() {
            return blocked(EXPIRED);
        }
        value["seal"] = json!(state.save(Pending::Review(item)));
        value
    }

    pub(crate) async fn owner_private_probe(&self, number: i64) -> &'static str {
        if self.onebot_test_used.load(Ordering::Acquire) {
            return "already";
        }
        if self.local_rule(None) {
            return "local";
        }
        let Some(service) = self.onebot_service() else {
            return "disconnected";
        };
        service
            .private_test(number, &self.onebot_test_used, async {
                let mut turn = Turn::default();
                self.owner_dialogue
                    .register_wait(&mut turn, "private_probe");
                let text = self.write_qq(&turn, &Goal::Trial).await.map_err(|e| {
                    if e == Unavailable::Stopped {
                        "stopped"
                    } else {
                        "not_composed"
                    }
                })?;
                if turn.cancelled() {
                    return Err("stopped");
                }
                if self.local_rule(None) || self.onebot_chat.lock().unwrap().closed {
                    return Err("local");
                }
                Ok(text)
            })
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_reply_wait_does_not_use_up_the_owners_answer_time() {
        let mut state = State::default();
        let key = state.save(Pending::Need(Question::TrialContext));
        state.pending.as_mut().unwrap().1 = Instant::now() - Duration::from_secs(601);
        state.question_ready(&format!("topic.{key}"), false);
        assert!(state.take(&key, false).is_some());
        let new_key = state.save(Pending::Need(Question::TrialContext));
        state.question_ready(&key, true);
        assert!(state.pending.is_some());
        state.question_ready(&new_key, true);
        assert!(state.pending.is_none());
    }
}
