//! The same private OneBot operations, invoked by the selected conversation
//! model. No text parser runs for a plain chat. Every call is bound to this
//! owner's immutable submission and the connection offered to that model.
use super::*;
use meapet_direct::FunctionCall;

#[derive(Default)]
pub(crate) struct Bridge {
    pin: Option<String>,
    key: Option<String>,
    missing: Option<&'static str>,
    known: bool,
}
impl Bridge {
    pub(crate) fn definitions(&self, state: &Value) -> Vec<Value> {
        if !state["enabled"].as_bool().unwrap_or(false) {
            return vec![];
        }
        let mut defs = vec![];
        for &(name, desc) in plugin::TOOLS {
            let modes: &[&str] = match name {
                "onebot_status" => &["status", "can_send"],
                "onebot_continue" if self.key.is_some() => &[
                    "number", "replace", "literal", "trial", "greeting", "draft", "choose",
                    "material", "ask",
                ],
                "onebot_private" if state["private"] == true => {
                    &["literal", "trial", "greeting", "draft", "ask"]
                }
                "onebot_group" if state["groups"] == true => {
                    &["literal", "trial", "greeting", "draft", "ask"]
                }
                "onebot_notify" if state["private"] == true => &["subscribe", "revoke"],
                "onebot_address" if state["private"] == true => &["remember", "forget"],
                "onebot_cancel" if self.key.is_some() => &["cancel"],
                _ => continue,
            };
            let mut props = json!({"mode":{"type":"string","enum":modes}});
            let mut description = desc.to_string();
            if modes.contains(&"literal") {
                props["start"] = json!({"type":"string","description":"literal 时提供指定正文开头的原文定位，保留原话。不要填写收件人。"});
                props["draft"] = json!({"type":"string","description":"明确委托试发或代写，且目标完整时，由你拟的简短外发正文。不用于原文转发。"});
                if matches!(name, "onebot_private" | "onebot_group") {
                    props["recipient"] = json!({"type":"string","description":"可选：主人原话中给出的收件个人 QQ 号或群号，必须来自主人原话，绝不编造。"});
                }
                description.push_str(" 只按当前明确委托操作。literal 原话，trial 试发，greeting 问候，draft 代拟，ask 缺正文。改人、取消、换平台或无关话题绝不视作正文。");
            }
            if name == "onebot_continue" {
                description.push_str(&format!(
                    " 本轮只缺{}。number 补号码，replace 改收件人。",
                    self.missing.unwrap_or_default()
                ));
            }
            if name == "onebot_private" {
                description.push_str(if self.known {
                    " 主人已指定本人收件方式。"
                } else {
                    " 本人收件方式未指定。"
                });
            }
            defs.push(json!({"name":name,"description":description,"parameters":{"type":"object","properties":props,"required":["mode"],"additionalProperties":false}}));
        }
        defs
    }
}
impl AppRuntime {
    pub(crate) fn clear_native_follow(&self) {
        let mut state = self.onebot_chat.lock().unwrap();
        if let Some((key, _)) = state.native_follow.take() {
            let _ = state.take(&key, false);
        }
    }

    pub(crate) fn native_bridge(&self) -> Bridge {
        let pin = self.outgoing_pin(None).ok();
        let s = self.onebot_chat.lock().unwrap();
        let mut bridge = Bridge {
            known: s.owner.is_some(),
            pin,
            ..Default::default()
        };
        if let (Some((seal, prev)), Some((active, at, Pending::Need(q)))) =
            (&s.native_follow, &s.pending)
        {
            if seal == active && at.elapsed() < AGE && bridge.pin.as_ref() == Some(prev) {
                bridge.key = Some(active.clone());
                bridge.missing = Some(q.missing());
            }
        }
        bridge
    }

    pub(crate) async fn call_bridge(
        self: &Arc<Self>,
        bridge: &Bridge,
        call: &FunctionCall,
        text: &str,
        choice: &Choice,
        token: &TurnToken,
    ) -> Value {
        let inactive = || json!({"status":"not_executed","sent":false,"queued":false});
        let name = call.name.as_str();
        let args = &call.arguments;
        let mode = args["mode"].as_str().unwrap_or_default();
        let start = args["start"].as_str().unwrap_or_default();
        let follow = matches!(name, "onebot_continue" | "onebot_cancel");
        if !token.is_active() || !self.config_snapshot().onebot.enabled {
            return inactive();
        }
        if name != "onebot_status"
            && (bridge.pin.is_none() || self.outgoing_pin(None).ok() != bridge.pin)
        {
            self.clear_native_follow();
            return json!({"status":"connection_changed","sent":false,"queued":false});
        }
        if follow {
            if bridge.key.is_none() || self.native_bridge().key != bridge.key {
                return inactive();
            }
        } else {
            self.clear_native_follow();
        }
        let request = json!({"text":text,"route":choice,"qq_next":if follow{bridge.key.as_deref()}else{None}});
        let mut value = self.prepare_selected(&request, name, mode, start);
        if value["_fact"] == "no_action" && matches!(name, "onebot_private" | "onebot_group") {
            let recipient = args["recipient"].as_str().unwrap_or_default();
            if let Some(relaxed) =
                self.prepare_native_fallback(&request, name, mode, start, recipient)
            {
                value = relaxed;
            }
        }
        if value["kind"] == "onebot_review" {
            let key = value["seal"].as_str().unwrap_or_default();
            let Some(Pending::Review(mut item)) = self.onebot_chat.lock().unwrap().take(key, true)
            else {
                return inactive();
            };
            if Some(&item.pin) != bridge.pin.as_ref() {
                return inactive();
            }
            item.turn = Turn::for_call(choice.clone(), token.cancellation_token());
            if let Action::Direct {
                body: Letter::Write(goal),
                ..
            } = &item.action
            {
                // Never replace an explicit owner literal with a model field.
                // A bare number can complete an earlier draft request: a model
                // which did not supply a draft gets only the redacted goal.
                item.draft = match args["draft"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    Some(s)
                        if s.chars().count() <= 500
                            && !s.chars().any(char::is_control)
                            && goal.accepts(s) =>
                    {
                        Some(s.to_owned())
                    }
                    Some(_) => None,
                    None => self.write_qq(&item.turn, goal).await.ok(),
                };
                if item.draft.is_none() {
                    return json!({"status":"draft_failed","sent":false});
                }
            }
            if !token.is_active() {
                return inactive();
            }
            value = self.confirm_qq(item).await;
        }
        let key = value["qq_next"]
            .as_str()
            .map(|s| s.strip_prefix("topic.").unwrap_or(s));
        if let (Some(key), Some(pin)) = (key, bridge.pin.clone()) {
            let mut s = self.onebot_chat.lock().unwrap();
            if s.pending.as_ref().is_some_and(|(k, _, _)| k == key) {
                s.native_follow = Some((key.to_owned(), pin));
            }
        }
        let fact = &value["_fact"];
        let status = value["status"]
            .as_str()
            .or_else(|| fact.as_str())
            .unwrap_or("not_executed");
        json!({"status":status,"fact":fact,"sent":match status{"accepted"=>Some(true),"unknown"=>None,_=>Some(false)},
            "read_receipt":false,"queued":false,"needs_input":key.is_some(),
            "choices":value["_choices"].as_str().map(|s|s.lines().count()).unwrap_or(0)})
    }
}
