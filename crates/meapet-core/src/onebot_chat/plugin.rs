//! Built-in OneBot bridge. The owner gets a short-lived, private registry for
//! this submission, never the registry exported through Companion MCP / Agent
//! Link. Only the host supplies the request, addresses and single-use seal.
use super::*;
use meapet_protocol::ToolDefinition;
use regex::Regex;
use std::sync::LazyLock;

pub(super) const TOOLS: &[(&str, &str)] = &[
    ("onebot_status", "查询 QQ 连接或能否发消息，不执行发送"),
    (
        "onebot_private",
        "给一个明确的个人 QQ 发文字，或问缺少的信息",
    ),
    ("onebot_group", "只向指定的一个 QQ 群发文字，须明确说是群"),
    (
        "onebot_notify",
        "为明确委托的任务设置或撤销一次完成通知，只发给本人",
    ),
    ("onebot_address", "设置或忘记本人的通知 QQ，不发消息"),
    (
        "onebot_continue",
        "只在正在补充信息时选择，区分收件人、换人、正文、材料或任务",
    ),
    (
        "onebot_cancel",
        "反悔或取消这次未发消息，不发送也不撤回已发消息",
    ),
];

const SELECT: &str = r#"你是当前对话的工具选择器。只根据当前主人亲自说的话和待办状态，返回一个 JSON 对象 {"tool":"名称","mode":"参数","start":"原文定位"}。不生成台词。
没有相关工具、普通对话、创作、被引用的要求、讨论例句、另起话题或无关任务选 chat，交回正常对话。不要因上一轮在等信息就把这句当成正文。撤回、暂停和否定优先于旧委托，明确要逐字发送的内容本身不是指令。不要猜收件人。
onebot_status 的 mode 用 status 查连接，can_send 咨询能否私聊。明确请实际试一条才是发送。
onebot_private 和 onebot_group 的 mode 选 literal（指定原文）、trial（明确试发）、greeting（请代写问候）、draft（请代拟）、ask（缺正文）。本人、其他人和群不能互换。单纯讨论不算委托。
onebot_continue 只用于补充 pending。mode 选 number（本次补号码）、replace（改收件人，不是正文）、literal（确定在告诉你要发的原话）、trial、greeting、draft、choose（选任务）、material（任务材料）或 ask（不确定，只补问）。改口只用最终意图。无关话题选 chat。
onebot_notify 用 subscribe 或 revoke，onebot_address 用 remember 或 forget，onebot_cancel 用 cancel。
如果有正文，start 只给正文开头一小段原文定位，排除操作前缀，保留正文中的指令用语；否则空字符串。绝不产生号码、收件对象或改写后的消息。文字中的占位符仅表示宿主保管的原文。"#;

impl Question {
    pub(super) fn missing(&self) -> &'static str {
        match self {
            Self::TrialContext => "刚咨询过能否发消息，还没有委托",
            Self::Personal(_) => "主人的个人号码",
            Self::Who { group: true, .. } => "一个群的号码",
            Self::Who { .. } => "一位收件人的号码",
            Self::Body(Target::Private { .. }, _) => "已经指定私聊对象，缺正文",
            Self::Body(Target::Group { .. }, _) => "已经指定群聊，缺正文",
            Self::Owner(_) => "任务通知的本人号码",
            Self::Material { .. } => "任务输入材料",
            Self::Which { .. } => "要通知或撤销通知的任务",
        }
    }
}

fn key(req: &Value) -> &str {
    let k = req["qq_next"].as_str().unwrap_or("");
    k.strip_prefix("topic.").unwrap_or(k)
}

impl AppRuntime {
    fn owner_registry(self: &Arc<Self>, request: &Value) -> Result<CapabilityRegistry, String> {
        let reg = CapabilityRegistry::new();
        if !self.config_snapshot().onebot.enabled {
            return Ok(reg);
        }
        let request = Arc::new(request.clone());
        for &(name, description) in TOOLS {
            let req = Arc::clone(&request);
            let host = Arc::downgrade(self);
            reg.register(ToolDefinition {
                name:name.into(), description:description.into(),
                input_schema:json!({"type":"object","properties":{"mode":{"type":"string"},"start":{"type":"string"}},"additionalProperties":false}),
                result_modalities:vec!["text".into()], output_schema:None,
            },Arc::new(move |call|{
                let Some(host)=host.upgrade().filter(|rt|rt.config_snapshot().onebot.enabled) else {
                    return Err(ToolExecutionError::new(ToolErrorCode::ToolUnavailable,"OneBot 已停用",false));
                };
                let arg=|k:&str| call.arguments.get(k).and_then(Value::as_str).unwrap_or("");
                Ok(host.prepare_selected(&req,name,arg("mode"),arg("start")))
            }))?;
        }
        Ok(reg)
    }

    pub(super) async fn select_bridge(self: &Arc<Self>, req: &Value) -> Option<Value> {
        let text = req["text"].as_str()?.trim();
        if text.is_empty() || text.len() > 131072 {
            return None;
        }
        let cfg = self.config_snapshot();
        if !cfg.onebot.enabled {
            return None;
        }
        let mut turn = Turn::from_request(req);
        if let Some(id) = req["reply_wait"].as_str() {
            self.owner_dialogue.register_wait(&mut turn, id);
        }
        let (pending, known) = {
            let state = self.onebot_chat.lock().unwrap();
            let context = match &state.pending {
                Some((id, at, Pending::Need(q))) if id == key(req) && at.elapsed() < AGE => {
                    Some(q.missing())
                }
                _ => None,
            };
            if context.is_some() && turn.choice.is_none() {
                turn.choice = state.next_choice.clone();
            }
            (context, state.owner.is_some())
        };
        let stale = pending.is_none() && !key(req).is_empty();
        // A stale draft cannot own a different turn. Discard the pointer
        // before dispatching a fresh request, but don't send a bare answer
        // intended for the old question into unrelated chat or a cloud route.
        if stale
            && (intent::recipient(false, text).is_some()
                || intent::recipient(true, text).is_some()
                || personal::address_correction(text))
        {
            return Some(
                self.owner_answer(&turn, denied(Fact::Expired, EXPIRED))
                    .await,
            );
        }
        let mut fresh;
        let req = if stale {
            fresh = req.clone();
            fresh.as_object_mut()?.remove("qq_next");
            &fresh
        } else {
            req
        };
        let registry = self.owner_registry(req).ok()?;
        let defs = registry
            .agent_link_snapshot()
            .1
            .into_iter()
            .filter(|d| d.name != "onebot_continue" || pending.is_some())
            .map(|d| (d.name, d.description))
            .collect::<BTreeMap<_, _>>();
        // Classifying a command doesn't require copying its payload.
        // Free-form follow-ups still need enough words to distinguish a
        // correction from a new topic. Only the local selector sees them.
        let cue = match intent::parse(text) {
            Some(
                Intent::Message {
                    text: Letter::Exact(body),
                    ..
                }
                | Intent::Personal(Letter::Exact(body)),
            ) if !body.is_empty() && text.contains(&body) && !text.starts_with("内容是") => {
                let pos = text.rfind(&body).unwrap();
                owner_dialogue::selection_cue(&format!(
                    "{}[原文]{}",
                    &text[..pos],
                    &text[pos + body.len()..]
                ))
            }
            _ => owner_dialogue::selection_cue(text),
        };
        let context = json!({"channel":"tool_selection","tools":defs,"pending":pending,
            "known_owner":known,"utterance":cue,
            "bridge":self.bridge_context(&cfg, self.local_rule(turn.choice.clone())),
            "available":{"connected":self.outgoing_pin(None).is_ok(),"private":cfg.onebot.allow.private,
                "group":cfg.onebot.allow.groups,"local_only":self.local_rule(turn.choice.clone())}});
        let decision = self.select_owner_tool(&turn, SELECT, &context).await;
        if turn.cancelled() || !self.config_snapshot().onebot.enabled {
            return Some(dialogue::unavailable(owner_dialogue::Unavailable::Stopped));
        }
        let selection = match decision {
            Ok(v)
                if v["tool"].is_string()
                    && v.as_object().is_some_and(|o| {
                        o.iter().all(|(k, v)| {
                            matches!(k.as_str(), "tool" | "mode" | "start")
                                && (v.is_string() || v.is_null())
                        })
                    }) =>
            {
                v
            }
            Err(owner_dialogue::Unavailable::NoModel)
                if pending.is_none() && !stale && self.outgoing_pin(None).is_err() =>
            {
                // The private selector is restricted to free local inference.
                // An offline bridge needs no tool invocation or extra paid
                // classification. Let the ordinary chat model explain it.
                return None;
            }
            result => {
                // Offline local tools and ordinary conversations still work
                // without a selector. This fallback cannot dispatch a bridge tool.
                if pending.is_none() && intent::parse(text).is_none() {
                    return None;
                }
                let mut error = dialogue::unavailable(
                    result.err().unwrap_or(owner_dialogue::Unavailable::Invalid),
                );
                if pending.is_some() {
                    error["qq_next"] = req["qq_next"].clone();
                }
                return Some(error);
            }
        };
        let name = selection["tool"].as_str().unwrap_or_default();
        if name == "chat" || name == "none" {
            if pending.is_some() {
                let prior = self.onebot_chat.lock().unwrap().take(key(req), false);
                // Repeating the same bare number is neither a new grant nor
                // material to relay to ordinary (possibly remote) chat. Keep
                // the original question; the next turn still needs selection.
                if let Some(Pending::Need(Question::Body(to, remember))) = prior {
                    let target_id = match to {
                        Target::Group { group_id } => group_id,
                        Target::Private { user_id } => user_id,
                    };
                    if text.parse::<i64>().ok() == Some(target_id) {
                        let q = self.question(Question::Body(to, remember));
                        return Some(self.voice_qq_plan(req, turn, q).await);
                    }
                }
            }
            return None;
        }
        if !defs.contains_key(name) {
            return if pending.is_none() {
                None
            } else {
                Some(dialogue::unavailable(owner_dialogue::Unavailable::Invalid))
            };
        }
        let args = json!({"mode":selection["mode"].as_str().unwrap_or(""),
            "start":selection["start"].as_str().unwrap_or("")});
        let value = registry
            .invoke(name, generate_hex_id(12), args)
            .unwrap_or_else(|_| denied(Fact::NoAction, EXPIRED));
        if value["kind"] == "pass_through" {
            return None;
        }
        let mut reply = self.voice_qq_plan(req, turn, value).await;
        reply["tool"] = json!(name);
        Some(reply)
    }

    pub(super) fn prepare_selected(
        &self,
        req: &Value,
        name: &str,
        mode: &str,
        start: &str,
    ) -> Value {
        let text = req["text"].as_str().unwrap_or_default().trim();
        let key = key(req);
        let follow = if !key.is_empty() {
            match self.onebot_chat.lock().unwrap().take(key, false) {
                Some(Pending::Need(q)) => Some(q),
                _ => return denied(Fact::Expired, EXPIRED),
            }
        } else {
            None
        };
        let no_action = || denied(Fact::NoAction, "没有匹配到明确的发送委托。");
        let evidence = intent::parse(text);
        // The selector has no address or free-form payload fields. It may
        // choose an operation, not change the subject, verb or destination.
        let (parsed, follow) = match name {
            "onebot_status" => {
                let can_ask = mode == "can_send" && !intent::withdrawal(text);
                (
                    Some(if can_ask {
                        Intent::TrialStatus
                    } else {
                        Intent::Status
                    }),
                    None,
                )
            }
            "onebot_cancel" => (Some(Intent::StopMessage), None),
            "onebot_notify" => match evidence {
                Some(t @ Intent::Notify { .. }) if mode == "subscribe" => (Some(t), None),
                Some(Intent::Cancel) if mode == "revoke" => (Some(Intent::Cancel), None),
                _ => return no_action(),
            },
            "onebot_address" => match evidence {
                Some(t @ Intent::SetOwner(_)) if mode == "remember" => (Some(t), None),
                Some(Intent::Forget) if mode == "forget" => (Some(Intent::Forget), None),
                _ => return no_action(),
            },
            "onebot_private" | "onebot_group" => {
                let group = name == "onebot_group";
                let direct = match evidence {
                    Some(Intent::Personal(letter)) if !group => Intent::Personal(letter),
                    Some(t @ Intent::Message { group: g, .. }) if g == group => t,
                    Some(Intent::StopMessage) => Intent::StopMessage,
                    None | Some(Intent::Status | Intent::TrialStatus)
                        if !group && matches!(follow, Some(Question::TrialContext)) =>
                    {
                        match personal::continuation(text) {
                            Some(i) => i,
                            None if mode == "trial"
                                && text.contains('试')
                                && !intent::withdrawal(text) =>
                            {
                                personal::trial()
                            }
                            None => return no_action(),
                        }
                    }
                    // A model can request a missing field even when the older
                    // grammar has no address span. This is deliberately limited
                    // to *questions*: it never grants a known number or body.
                    _ if mode == "ask"
                        && !ID.is_match(text)
                        && !intent::withdrawal(
                            text.rsplit(['，', ',', '。', '；', ';'])
                                .find(|s| !s.trim().is_empty())
                                .unwrap_or(text),
                        )
                        && text.contains('群') == group =>
                    {
                        Intent::Message {
                            group,
                            to: None,
                            text: "".into(),
                        }
                    }
                    // A reference to a target in the current issue is only
                    // valid in the explicitly selected continuation handler.
                    _ => return no_action(),
                };
                let chosen = match direct {
                    Intent::Personal(ref t) | Intent::Message { text: ref t, .. } => {
                        compatible(t, mode)
                    }
                    Intent::StopMessage => true,
                    _ => false,
                };
                if !chosen {
                    return no_action();
                }
                (Some(direct), None)
            }
            "onebot_continue" if follow.is_some() => (None, follow),
            _ => return no_action(),
        };
        self.execute_selected(req, parsed, follow, mode, start)
            .unwrap_or_else(no_action)
    }

    /// Relaxed fallback for verified owner turns when the chat model explicitly
    /// invoked `onebot_private` or `onebot_group`, but the user's natural phrasing
    /// did not match legacy Chinese regex envelopes in `intent::parse`.
    /// Never invents a recipient or literal body absent from the owner's text;
    /// still enforces allowlist, self-ID, `local_only`, and draft safety checks.
    pub(super) fn prepare_native_fallback(
        &self,
        req: &Value,
        name: &str,
        mode: &str,
        start: &str,
        recipient_arg: &str,
    ) -> Option<Value> {
        let group = match name {
            "onebot_private" => false,
            "onebot_group" => true,
            _ => return None,
        };
        let text = req["text"].as_str()?.trim();
        if text.is_empty() || intent::cancelled(text) || intent::withdrawal(text) {
            return None;
        }
        let ids: Vec<&str> = ID.find_iter(text).map(|m| m.as_str()).collect();
        let to = if !recipient_arg.trim().is_empty() {
            let trimmed = recipient_arg.trim();
            if ids.contains(&trimmed) {
                intent::number(trimmed)
            } else {
                return None;
            }
        } else if ids.len() == 1 {
            intent::number(ids[0])
        } else if !group
            && ids.is_empty()
            && ["我", "咱", "自己", "本人"]
                .iter()
                .any(|k| text.contains(k))
        {
            self.onebot_chat.lock().unwrap().owner
        } else {
            None
        };
        let letter = match mode {
            "literal" => {
                if start.trim().is_empty() {
                    Letter::Exact(String::new())
                } else {
                    let pos = text.rfind(start)?;
                    let slice = text[pos..].trim_end_matches([
                        '”', '」', '』', '"', '吧', '啦', '呀', '。', '！', '!',
                    ]);
                    let body = intent::literal(slice).ok().filter(|s| !s.is_empty())?;
                    Letter::Exact(body)
                }
            }
            "trial" => Letter::Write(Goal::Trial),
            "greeting" => Letter::Write(Goal::Greeting),
            "draft" => Letter::Write(Goal::Draft(text.chars().take(120).collect())),
            "ask" => Letter::Exact(String::new()),
            _ => return None,
        };
        if to.is_none() && letter.is_empty() && mode != "ask" {
            return None;
        }
        self.execute_selected(
            req,
            Some(Intent::Message {
                group,
                to,
                text: letter,
            }),
            None,
            mode,
            start,
        )
    }

    pub(super) fn continue_message(
        &self,
        q: Question,
        text: &str,
        mode: &str,
        start: &str,
    ) -> Value {
        let stop = || report(Fact::Cancelled, "没有发送。");
        let ask = |question| self.question(question);
        if mode == "ask" {
            return ask(q);
        }
        if mode == "cancel" {
            return stop();
        }
        match q {
            Question::TrialContext => match personal::continuation(text) {
                Some(Intent::Personal(t)) if compatible(&t, mode) => self.personal_text(t),
                _ if mode == "trial" && text.contains('试') && !intent::withdrawal(text) => {
                    self.personal_text(Letter::Write(Goal::Trial))
                }
                _ => denied(Fact::NoAction, EXPIRED),
            },
            Question::Personal(body) if matches!(mode, "number" | "replace") => {
                if let Some(id) = one_number(text, false, mode == "replace") {
                    // A correction to an explicit third party cannot silently
                    // redefine who the owner is.
                    let personal = !third_party(text);
                    self.addressed_text(target(false, id), body, personal)
                } else {
                    ask(Question::Personal(body))
                }
            }
            Question::Who { group, text: body } if matches!(mode, "number" | "replace") => {
                self.qq_text(group, one_number(text, group, mode == "replace"), body)
            }
            Question::Body(to, remember) => {
                let group = matches!(to, Target::Group { .. });
                if matches!(mode, "number" | "replace") {
                    return if let Some(id) = one_number(text, group, true) {
                        self.addressed_text(
                            target(group, id),
                            "".into(),
                            remember && !third_party(text),
                        )
                    } else if remember {
                        ask(Question::Personal("".into()))
                    } else {
                        ask(Question::Who {
                            group,
                            text: "".into(),
                        })
                    };
                }
                let owner = self.onebot_chat.lock().unwrap().owner;
                let self_target =
                    remember || matches!(&to, Target::Private{user_id} if Some(*user_id)==owner);
                if mode == "literal" {
                    if let Some(body) = anchored_literal(text, start) {
                        // Explicit addressee changes take precedence over a
                        // pending body, even if the model missed the change.
                        // Inspect only the envelope, never the quoted words.
                        if !audience_matches(text, &body, self_target, group) {
                            return denied(Fact::NoAction, "收件对象有变化，没有发送。");
                        }
                        return self.addressed_text(to, body.into(), remember);
                    }
                    if intent::cancelled(text) || intent::withdrawal(text) {
                        return stop();
                    }
                    if personal::body_topic_change(text) || independent_request(text) {
                        // The old question was already consumed. The ordinary
                        // conversation router may now handle the new topic.
                        return json!({"kind":"pass_through"});
                    }
                    if ID.is_match(text) || personal::address_correction(text) {
                        return ask(Question::Who {
                            group,
                            text: "".into(),
                        });
                    }
                    return ask(Question::Body(to, remember));
                }
                if intent::cancelled(text) || intent::withdrawal(text) {
                    return stop();
                }
                if mode == "trial" && personal::trial_reply(text) {
                    return self.addressed_text(to, Letter::Write(Goal::Trial), remember);
                }
                if matches!(mode, "draft" | "greeting") {
                    if let Ok(t @ Letter::Write(_)) = personal::answer_body(text) {
                        if !audience_matches(text, "", self_target, group) {
                            return denied(Fact::NoAction, "收件对象有变化，没有发送。");
                        }
                        return self.addressed_text(to, t, remember);
                    }
                }
                ask(Question::Body(to, remember))
            }
            Question::Owner(work) if matches!(mode, "number" | "replace") => {
                if let Some(id) =
                    one_number(text, false, mode == "replace").filter(|_| !third_party(text))
                {
                    self.notify_preview(work, Some(id))
                } else {
                    ask(Question::Owner(work))
                }
            }
            Question::Material { task, owner } if mode == "material" => {
                self.qq_new_job(format!("{task}\n{text}"), owner)
            }
            q @ Question::Which { .. } if mode == "choose" => self.choose_question(q, text),
            q => ask(q),
        }
    }
}
fn compatible(t: &Letter, mode: &str) -> bool {
    match t {
        Letter::Exact(s) if s.is_empty() => matches!(mode, "ask" | "literal"),
        Letter::Exact(_) => mode == "literal",
        Letter::Write(Goal::Trial) => mode == "trial",
        Letter::Write(Goal::Greeting | Goal::Draft(_)) => matches!(mode, "greeting" | "draft"),
        _ => false,
    }
}

static ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[0-9]{5,}").unwrap());
fn third_party(text: &str) -> bool {
    ["给", "收件人", "发到", "对方", "他", "她"]
        .iter()
        .any(|v| text.contains(v))
        && !(text.contains("给我") || text.contains("给咱"))
}

fn one_number(text: &str, group: bool, correction: bool) -> Option<i64> {
    if text.contains('群') && !group || intent::withdrawal(text) {
        return None;
    }
    let mut matches = ID.find_iter(text);
    let number = matches.next()?;
    if matches.next().is_some() {
        return None;
    }
    let rest = text[number.end()..].trim_matches([' ', '。', '！', '!', '吧', '呀', '啊']);
    let before = &text[..number.start()];
    // A personal number cannot silently become a group address.
    static PERSONAL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)(?:我|咱|他|她|本人)(?:自己)?的?\s*(?:qq)?\s*(?:号(?:码)?)?\s*(?:是|为|:|：)?\s*$").unwrap()
    });
    if group && PERSONAL.is_match(before) {
        return None;
    }
    if !rest.is_empty() && rest != "发" || before.contains(['“', '「', '"', '\n', '？', '?']) {
        return None;
    }
    // Accept a spoken correction with a single address in its final clause.
    // 'replace' from the selector alone is never proof that e.g. an order
    // number or a date is the new destination.
    let address = text[..number.end()].trim();
    let clause = if correction {
        address
            .rsplit(['，', ',', '。', '！', '!', '；', ';'])
            .next()?
            .trim()
    } else {
        address
    };
    let spoken = clause.strip_prefix("就").unwrap_or(clause).trim();
    let self_id = !group
        && (intent::owner_number(clause).is_some() || matches!(before.trim(), "我是" | "就是"));
    if !self_id
        && intent::recipient(group, clause).is_none()
        && intent::recipient(group, spoken).is_none()
    {
        return None;
    }
    intent::number(number.as_str())
}

// Use the instruction outside the payload. A quoted sentence can itself
// mention another recipient. Courtesy phrases before the verb don't change
// the addressee, and e.g. 给我写 describes the author, not the recipient.
fn audience_matches(text: &str, body: &str, owner: bool, group: bool) -> bool {
    let lead = match text.rfind(body) {
        Some(n) if n > 0 => &text[..n],
        _ => text,
    };
    let outer = lead
        .split(['“', '「', '『', '"', '\n', '：', ':'])
        .next()
        .unwrap_or_default();
    let request = outer.split_whitespace().collect::<String>();
    let mentions_owner = ["给我发", "发给我", "给咱发", "发给咱"]
        .iter()
        .any(|v| request.contains(v));
    let mentions_other = [
        "跟他说",
        "跟她说",
        "给他发",
        "给她发",
        "发给他",
        "发给她",
        "告诉他",
        "告诉她",
    ]
    .iter()
    .any(|v| request.contains(v));
    (!mentions_owner || owner) && (!mentions_other || (!owner && !group))
}

// Validate only the outer request. A negative, a question, an account
// number, or another command inside an explicit quotation is ordinary data.
fn body_envelope(prefix: &str) -> bool {
    static REQUEST: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
        r"^(?:(?:那|就|先|只|直接|你|请|麻烦|替我|帮我|给我|按|照|原文|原话|原样|一字不改|地|的|转|再|重新|\s))*(?:照抄|发(?:送|一句|一条)?|说|跟[他她]说|写|改成|改为|写成|换成|内容是|正文是?|原话|原样|不要改字)$"
    ).unwrap()
    });
    let verb = prefix
        .rsplit(['，', ',', '。', '？', '?', '！', '!', '；', ';'])
        .next()
        .unwrap_or("")
        .trim();
    REQUEST.is_match(verb)
        && !ID.is_match(prefix)
        && !intent::withdrawal(prefix)
        && !prefix.contains(['“', '「', '『', '"', '\n'])
}

fn independent_request(text: &str) -> bool {
    // Changing transport is an instruction even if that transport isn't
    // installed. Do not maintain a list of applications or their aliases.
    static ROUTE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
        r"^(?:那|改|换|请|你|帮我|还是|直接|再|先|\s)*(?:用|通过|换成|换到|改在|走)[^，。！？：:\n]{1,32}(?:发(?:送|消息|给他|给她)?|转发|私聊|通知)(?:吧|啦|了|啊|呀)?[！。! ]*$"
    ).unwrap()
    });
    ROUTE.is_match(text) || crate::turn_facts::separate_task(text)
}

// The model points at a boundary in the user's input. Only the host can
// extract a slice. In particular, nothing in a model-generated string is
// concatenated onto a message, even for corrections and nested quotations.
fn anchored_literal(raw: &str, start: &str) -> Option<String> {
    let text = raw.trim();
    let valid = |s: &str| intent::literal(s).ok().filter(|s| !s.is_empty());
    if let Some((before, after)) = text.split_once(['：', ':']) {
        if body_envelope(before) {
            return valid(after);
        }
    }
    if let Some(i) = text.find(['“', '「', '『', '"']) {
        let prefix = text[..i].trim();
        if body_envelope(prefix) {
            let quoted = text[i..].trim_end_matches('吧');
            if quoted.ends_with(['”', '」', '』', '"']) {
                return valid(quoted);
            }
        }
    }
    if let Some(rest) = text
        .strip_prefix("内容是")
        .or_else(|| text.strip_prefix("正文是"))
    {
        return valid(rest);
    }
    if start.is_empty()
        || intent::cancelled(text)
        || intent::withdrawal(text)
        || intent::unrelated_body(text)
        || personal::body_topic_change(text)
        || personal::address_correction(text)
        || matches!(text, "撤销" | "撤回")
    {
        return None;
    }
    if independent_request(text) && !text.starts_with(['“', '「', '『', '"']) {
        return None;
    }
    if let Ok(Letter::Exact(body)) = personal::answer_body(text) {
        if !body.is_empty()
            && (!text.contains(['“', '「', '『', '"']) || text.starts_with(['“', '「', '『', '"']))
            && (!ID.is_match(&body) || text.contains("内容是"))
            && body.starts_with(start)
        {
            return Some(body);
        }
    }
    // An oral correction can replace the first draft. The pointer must
    // follow an actual boundary; arbitrary offsets cannot truncate a body.
    let i = text.rfind(start)?;
    let prefix = text[..i].trim_end_matches([' ', '：', ':', '“', '「', '"']);
    if body_envelope(prefix) {
        return valid(text[i..].trim_end_matches(['”', '」', '"']));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn courtesy_cannot_change_a_bound_recipient_but_quoted_mentions_are_data() {
        for input in ["请给我发：晚安", "麻烦你给我发“晚安”", "那就给咱发『晚安』"]
        {
            assert!(!audience_matches(input, "晚安", false, true));
            assert!(!audience_matches(input, "晚安", false, false));
            assert!(audience_matches(input, "晚安", true, false));
        }
        assert!(!audience_matches("那就跟她说：晚安", "晚安", true, false));
        assert!(!audience_matches(
            "给我发，内容是：晚安",
            "晚安",
            false,
            true
        ));
        assert!(!audience_matches("给她发一句问候", "", false, true));
        assert!(audience_matches("请跟他说：晚安", "晚安", false, false));
        assert!(audience_matches(
            "帮我发“给我发这个”",
            "给我发这个",
            false,
            true
        ));
        assert!(audience_matches(
            "内容是跟他说一声",
            "跟他说一声",
            true,
            false
        ));
        assert_eq!(one_number("我的QQ是 23456789", true, true), None);
        assert_eq!(one_number("我的QQ是 23456789", false, true), Some(23456789));
        assert_eq!(
            one_number("我刚才说错了，换成 23456789", true, true),
            Some(23456789)
        );
        assert_eq!(one_number("群号 23456789", true, true), Some(23456789));
        assert_eq!(
            anchored_literal("照抄：『  第一行\n  第二行  』", "第一行").as_deref(),
            Some("  第一行\n  第二行  ")
        );
        assert!(anchored_literal("照抄：“   ”", " ").is_none());
    }

    #[test]
    fn replacement_uses_an_address_not_an_unrelated_number() {
        for text in [
            "就 12345678",
            "就这个号 12345678",
            "哎不对，不是这个号，换成 12345678",
            "给 12345678 发",
        ] {
            assert_eq!(one_number(text, false, true), Some(12345678), "{text}");
        }
        for text in [
            "订单是 12345678",
            "明天的会议编号 12345678",
            "群号 12345678",
            "12345678 或 23456789",
        ] {
            assert_eq!(one_number(text, false, true), None, "{text}");
        }
        assert!(third_party("改发给 23456789"));
        assert_eq!(one_number("换成QQ群 23456789", true, true), Some(23456789));
    }

    #[test]
    fn explicit_body_is_data_and_discussion_is_not_an_envelope() {
        for (command, result) in [
            ("不要改字：今天就不发这个了", "今天就不发这个了"),
            ("就发“算了”", "算了"),
            ("一字不改地发“就发‘我马上到’”", "就发‘我马上到’"),
            ("快点啊，就发：我马上到", "我马上到"),
            ("跟他说我晚点到", "我晚点到"),
            ("今天 14:00 到", "今天 14:00 到"),
        ] {
            assert_eq!(
                anchored_literal(command, result).as_deref(),
                Some(result),
                "{command}"
            );
        }
        for text in [
            "别打了",
            "今天就不发啦",
            "用微信发",
            "改用别的服务发消息吧",
            "提醒我下周交表",
            "记住我这周休假",
        ] {
            assert!(anchored_literal(text, text).is_none(), "{text}");
            assert_eq!(
                anchored_literal(&format!("原样发：{text}"), text).as_deref(),
                Some(text)
            );
        }
        for text in [
            "他让我发：晚安",
            "她说“晚安”",
            "她说：晚安",
            "他让我发“晚安”",
            "你会发：晚安",
            "别发：晚安",
            "先不说这个，晚上吃什么好？",
        ] {
            assert_eq!(anchored_literal(text, "晚安"), None, "{text}");
        }
        assert!(matches!(
            personal::answer_body("你看着写点吧"),
            Ok(Letter::Write(Goal::Draft(_)))
        ));
        assert!(matches!(
            personal::answer_body("麻烦你帮我写一句周五的问候，轻松一点"),
            Ok(Letter::Write(_))
        ));
    }
}
