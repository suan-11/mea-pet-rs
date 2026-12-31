//! Only the authenticated owner conversation may offer outbound OneBot calls.
//! The owner's selected chat model chooses a private registered tool. The
//! host alone binds the authenticated submission and single-use transport seal.
mod native;
mod plugin;
pub(super) use native::Bridge;
mod dialogue;
mod intent;
use super::*;
use crate::owner_dialogue::{Fact, Goal, Turn};
use intent::{personal, Intent, Letter};
use meapet_agent::chat_tools::LocalJob;
use meapet_onebot::ConversationTarget as Target;
use std::collections::{BTreeMap, VecDeque};
use tokio::sync::oneshot;

type End = oneshot::Receiver<&'static str>;
const EXPIRED: &str = "这次请求已失效或已处理，没有再次发送。";
const BRIDGE_ENTRY: &str = "插件 → 平台桥接器 → OneBot";
const OFFLINE: &str = "QQ 未连接，请检查「插件 → 平台桥接器 → OneBot」。";
const LOCAL: &str = "当前仅限本机，不能向 QQ 发送。";
const NO_JOB: &str = "没有正在运行的任务。可以随任务说“做完用 QQ 告诉我”。";
const NO_NOTICE: &str = "没有可撤销的待发通知。已交给平台的消息不能撤回。";
const AGE: Duration = Duration::from_secs(300);

#[derive(Clone)]
struct Job {
    id: String,
    mcp: Option<String>,
}
impl Job {
    fn label(&self) -> String {
        format!(
            "{} · {}",
            self.mcp.as_deref().unwrap_or("技能或咨询任务"),
            self.id.chars().take(8).collect::<String>()
        )
    }
}
enum Work {
    New(LocalJob),
    Existing(Job),
}
enum Question {
    // A capabilities question can be followed by “那试试看”. This cue is
    // optional and is never a default target for an unrelated request.
    TrialContext,
    Personal(Letter),
    Who {
        group: bool,
        text: Letter,
    },
    Body(Target, bool),
    Owner(Work),
    Material {
        task: String,
        owner: Option<i64>,
    },
    Which {
        choices: Vec<Job>,
        owner: Option<i64>,
        revoke: bool,
    },
}
enum Action {
    Direct { body: Letter, remember: bool },
    Subscribe(Work),
    Remember,
}
struct Approval {
    to: Target,
    pin: String,
    action: Action,
    turn: Turn,
    draft: Option<String>,
}
enum Pending {
    Need(Question),
    Review(Approval),
}

#[derive(Default)]
pub(super) struct State {
    pending: Option<(String, Instant, Pending)>,
    next_choice: Option<Choice>,
    native_follow: Option<(String, String)>,
    // Only an explicit owner designation, including the answer to “你的哪个 QQ”.
    // Never derive it from a test address, chat history, bot or a group.
    owner: Option<i64>,
    subscriptions: BTreeMap<String, Job>,
    sending: usize,
    events: VecDeque<Value>,
    recent: Option<(Instant, [u8; 32])>,
    closed: bool,
}
impl State {
    pub(super) fn close(&mut self) {
        *self = Self {
            closed: true,
            ..Default::default()
        };
    }
    fn save(&mut self, pending: Pending) -> String {
        let seal = generate_hex_id(24);
        self.pending = Some((seal.clone(), Instant::now(), pending));
        seal
    }
    fn take(&mut self, key: &str, review: bool) -> Option<Pending> {
        if self
            .pending
            .as_ref()
            .is_some_and(|(_, created, _)| created.elapsed() >= AGE)
        {
            self.pending = None;
        }
        if !self.pending.as_ref().is_some_and(|(seal, at, p)| {
            key == seal && at.elapsed() < AGE && matches!(p, Pending::Review(_)) == review
        }) {
            return None;
        }
        self.pending.take().map(|p| p.2)
    }
    fn post(&mut self, id: String, text: String) {
        if self.closed {
            return;
        }
        if self.events.len() >= 24 {
            self.events.pop_front();
        }
        self.events.push_back(json!({"id":id,"text":text}));
    }
}

fn result(text: &str) -> Value {
    json!({"kind":"local","label":"","output":text,"source":"system"})
}
fn blocked(text: &str) -> Value {
    let mut v = result(text);
    v["failed"] = json!(true);
    v
}
fn report(fact: Fact, text: &str) -> Value {
    let mut v = result(text);
    v["_fact"] = json!(fact);
    v
}
fn denied(fact: Fact, text: &str) -> Value {
    let mut v = report(fact, text);
    v["failed"] = json!(true);
    v
}
fn transport_error(code: &str) -> Value {
    denied(Fact::receipt(code), problem(code))
}
fn problem(code: &str) -> &'static str {
    match code {
        "private_off" => "私聊已关闭。可在「插件 → 平台桥接器 → OneBot」的消息接入设置中查看。",
        "group_off" => "群聊已关闭。可在「插件 → 平台桥接器 → OneBot」的消息接入设置中查看。",
        "restricted" => "该收件人或群不在允许范围内。",
        "invalid" => "号码或正文不符合发送要求。",
        "self" => "收件人是机器人自己，请改用本人的个人 QQ 号。",
        "identity" | "ambiguous" => "有多个连接或机器人身份不匹配，无法确定由谁发送。",
        "unauthenticated" => "反向连接未启用令牌验证，不能主动发送。",
        "changed" => "机器人连接已改变，本次请求未发送。",
        "local" => LOCAL,
        _ => OFFLINE,
    }
}
fn receipt(code: &str) -> String {
    match code {
        "accepted" => "已发出，收件情况请在 QQ 查看。".into(),
        "rejected" => "发送未成功，请检查好友关系或发言权限。".into(),
        "unknown" => "发送结果不确定，请先查看 QQ，未重发。".into(),
        _ => format!("{} 未发送，未重试。", problem(code)),
    }
}
fn target(group: bool, n: i64) -> Target {
    if group {
        Target::Group { group_id: n }
    } else {
        Target::Private { user_id: n }
    }
}
fn who(to: &Target) -> String {
    match to {
        Target::Private { user_id } => format!("QQ 私聊 · {user_id}"),
        Target::Group { group_id } => format!("QQ 群 · {group_id}"),
    }
}

// The ordinary / unprivileged conversation path has no action receipt.
// Reuse exactly the same envelope check without granting tool access.
pub(super) fn direct_request(text: &str) -> bool {
    matches!(
        intent::parse(text),
        Some(Intent::Message { .. } | Intent::Personal(_) | Intent::Notify { .. })
    )
}

impl AppRuntime {
    fn local_rule(&self, once: Option<Choice>) -> bool {
        let cfg = self.config_snapshot();
        cfg.model_router.local_only
            || self
                .routes
                .lock()
                .unwrap()
                .choice(&cfg, &MemoryScope::Owner, once)
                .local_only
    }

    fn outgoing_pin(&self, to: Option<&Target>) -> Result<String, &'static str> {
        self.onebot_service()
            .ok_or("disconnected")?
            .owner_connection(to)
    }

    // Availability for the conversation model. This is a read-only snapshot,
    // never a callable tool, a sender ID, an address or a pending instruction.
    pub(super) fn bridge_context(&self, cfg: &ConfigV2, local_only: bool) -> Value {
        let ob = &cfg.onebot;
        let state = if !ob.enabled {
            "disabled"
        } else if !ob.reverse_ws.enabled {
            "channel_off"
        } else {
            match self.outgoing_pin(None) {
                Ok(_) => "connected",
                Err("ambiguous" | "identity") => "no_unique_sender",
                Err("unauthenticated") => "authentication_missing",
                Err(_) => "disconnected",
            }
        };
        let local_only = local_only || cfg.model_router.local_only;
        let available = state == "connected" && !local_only;
        json!({
            "plugin":"OneBot", "platform":"QQ", "enabled":ob.enabled, "state":state,
            "connected":state=="connected", "local_only":local_only,
            "private":available && ob.allow.private, "groups":available && ob.allow.groups,
            "sent":false, "queued":false, "entry":BRIDGE_ENTRY
        })
    }

    pub(super) fn describe_bridge(&self, system: &mut String, cfg: &ConfigV2, local_only: bool) {
        let state = self.bridge_context(cfg, local_only);
        system.push_str("\n本轮通信状态 ");
        system.push_str(&state.to_string());
        system.push_str("\n仅在主人确实委托 QQ 发信或问连接时使用这条状态。聊 QQ 本身、引用、看图或其他话题不要提开关。请求未发时自然说清当前原因，不能承诺排队或自动补发。");
        match state["state"].as_str() {
            Some("disabled") => system.push_str("OneBot 未启用。收到发信委托时，说明尚未发送，按 entry 给出启用路径，不索要号码或正文。"),
            Some("channel_off") => system.push_str("插件已启用但反向连接通道没开，可从 entry 检查消息接入，不重复要求启用插件或询问收件信息。"),
            Some("disconnected") => system.push_str("插件已启用，但机器人尚未连上。可按 entry 检查连接，不重复要求启用插件或询问收件信息。"),
            Some("authentication_missing" | "no_unique_sender") => system.push_str("插件已启用，发送端身份还不能确认。可按 entry 检查消息接入，不在聊天中收集密钥。"),
            _ => {}
        }
    }

    pub(super) fn qq_ability(&self) -> Value {
        let cfg = self.config_snapshot();
        let allow = &cfg.onebot.allow;
        let mut modes = Vec::new();
        if allow.private {
            modes.push("指定个人 QQ 发文字、本人任务通知");
        }
        if allow.groups {
            modes.push("指定群号发文字");
        }
        let (ready, hint) = if !cfg.onebot.enabled || !cfg.onebot.reverse_ws.enabled {
            (
                false,
                format!("未开启 OneBot 反向连接，可在「{BRIDGE_ENTRY}」查看。"),
            )
        } else if self.local_rule(None) {
            (false, LOCAL.into())
        } else if let Err(code) = self.outgoing_pin(None) {
            (false, problem(code).into())
        } else if modes.is_empty() {
            (false, "已连接，私聊和群聊均已关闭。".into())
        } else {
            (
                true,
                format!(
                    "已连接，可{}。{}说清收件人和正文即可直接发出。",
                    modes.join("，"),
                    if allow.users.is_empty() && allow.group_ids.is_empty() {
                        ""
                    } else {
                        "受名单限制。"
                    }
                ),
            )
        };
        json!({"ready":ready,"detail":hint,"enabled":cfg.onebot.enabled,
            "private":ready && allow.private,"groups":ready && allow.groups,
            "notification":ready && allow.private,"id":"builtin.onebot","category":"platform_bridge",
            "tools":if cfg.onebot.enabled {plugin::TOOLS.iter().map(|v|v.0).collect::<Vec<_>>()} else {vec![]}})
    }

    // Attachments belong to vision chat. A mention of QQ or an unfinished
    // text draft must not stop the owner asking about an image.
    pub fn qq_text_only_action(&self, text: &str) -> bool {
        self.config_snapshot().onebot.enabled && direct_request(text)
    }

    pub fn floating_qq_request(&self, text: &str) -> bool {
        if !self.config_snapshot().onebot.enabled {
            return false;
        }
        if intent::parse(text).is_some() || text.to_ascii_lowercase().contains("qq") {
            return true;
        }
        let state = self.onebot_chat.lock().unwrap();
        matches!(&state.pending, Some((_, at, Pending::Need(q))) if at.elapsed() < AGE &&
        match q {
            Question::TrialContext => !personal::other_topic(text),
            _ => true,
        })
    }

    fn question(&self, q: Question) -> Value {
        let fact = match &q {
            Question::Personal(_) | Question::Owner(_) => Fact::AskOwner,
            Question::Body(..) => Fact::AskBody,
            Question::Who { group: true, .. } => Fact::AskGroup,
            Question::Who { .. } => Fact::AskRecipient,
            Question::Which { revoke: true, .. } => Fact::ChooseRevoke,
            Question::Which { .. } => Fact::ChooseJob,
            Question::Material { .. } => Fact::AskMaterial,
            Question::TrialContext => Fact::CanSend,
        };
        let mut v = report(fact, "");
        if let Question::Which { choices, .. } = &q {
            v["_choices"] = json!(choices
                .iter()
                .enumerate()
                .map(|(i, j)| format!("{}. {}", i + 1, j.mcp.as_deref().unwrap_or("本机任务")))
                .collect::<Vec<_>>()
                .join("\n"));
        }
        v["qq_next"] = json!(self.onebot_chat.lock().unwrap().save(Pending::Need(q)));
        v
    }
    fn preview_qq(&self, to: Target, action: Action) -> Value {
        let pin = match self.outgoing_pin(Some(&to)) {
            Ok(pin) => pin,
            Err(code) => return transport_error(code),
        };
        let mut v = json!({"kind":"onebot_review","target":who(&to)});
        match &action {
            Action::Direct { body: text, .. } => {
                v["body"] = json!(text.text());
                v["mode"] = json!("send");
            }
            Action::Remember => {
                v["body"]=json!("将这个个人 QQ 记作本次运行的本人通知目标。现在不发消息，每项任务都需要明确委托。");
                v["mode"] = json!("remember");
            }
            Action::Subscribe(job) => {
                v["mode"] = json!("notify");
                v["task"] = json!(match job {
                    Work::Existing(job) => format!("仅此任务 · {}", job.label()),
                    Work::New(job) => {
                        let info = job.details();
                        format!(
                            "在本机运行「{}」并预览本次输入的结果（{} 字节）{}。",
                            info["name"].as_str().unwrap_or("已安装的技能"),
                            info["input_bytes"].as_u64().unwrap_or_default(),
                            info["only_module"]
                                .as_str()
                                .map(|s| format!("，仅限 {s}"))
                                .unwrap_or_default()
                        )
                    }
                });
                v["body"]=json!("完成或失败时，只私聊通知一次任务状态。不发送材料、结果原文或日志。取消任务不发。当前号码只在本次运行记作本人通知目标。");
            }
        }
        v["seal"] = json!(self
            .onebot_chat
            .lock()
            .unwrap()
            .save(Pending::Review(Approval {
                to,
                pin,
                action,
                turn: Turn::default(),
                draft: None
            })));
        v
    }

    fn qq_text(&self, group: bool, to: Option<i64>, text: Letter) -> Value {
        let Some(number) = to else {
            return self.question(Question::Who { group, text });
        };
        self.addressed_text(target(group, number), text, false)
    }

    fn personal_text(&self, text: Letter) -> Value {
        let owner = self.onebot_chat.lock().unwrap().owner;
        match owner {
            Some(id) => self.addressed_text(target(false, id), text, false),
            None => self.question(Question::Personal(text)),
        }
    }

    fn addressed_text(&self, address: Target, text: Letter, remember: bool) -> Value {
        if text.is_empty() {
            return self.question(Question::Body(address, remember));
        }
        self.preview_qq(
            address,
            Action::Direct {
                body: text,
                remember,
            },
        )
    }

    fn notify_preview(&self, work: Work, owner: Option<i64>) -> Value {
        if let Work::Existing(job) = &work {
            if self
                .onebot_chat
                .lock()
                .unwrap()
                .subscriptions
                .contains_key(&job.id)
            {
                return report(
                    Fact::AlreadyScheduled,
                    "这项任务已经登记了通知，没有重复添加。",
                );
            }
        }
        let id = owner.or_else(|| self.onebot_chat.lock().unwrap().owner);
        match id {
            Some(id) => self.preview_qq(target(false, id), Action::Subscribe(work)),
            None => self.question(Question::Owner(work)),
        }
    }
    fn existing_jobs(&self, revoke: bool) -> Vec<Job> {
        if revoke {
            return self
                .onebot_chat
                .lock()
                .unwrap()
                .subscriptions
                .values()
                .cloned()
                .collect();
        }
        let mut jobs = Vec::new();
        if let Some(id) = self
            .tasks
            .get()
            .and_then(|s| s.as_ref().ok())
            .and_then(|s| s.active_job())
        {
            jobs.push(Job { id, mcp: None });
        }
        if let Some(client) = self.outbound_mcp.get() {
            jobs.extend(client.running_jobs().into_iter().map(|(id, label)| Job {
                id,
                mcp: Some(label),
            }));
        }
        jobs
    }
    fn choose_qq_job(&self, job: Job, owner: Option<i64>, revoke: bool) -> Value {
        if revoke {
            if self
                .onebot_chat
                .lock()
                .unwrap()
                .subscriptions
                .remove(&job.id)
                .is_some()
            {
                self.owner_dialogue
                    .cancel_wait(&format!("notice:{}", job.id));
                return report(
                    Fact::Revoked,
                    "已撤销这项任务的 QQ 通知。任务本身继续运行。",
                );
            }
            return report(Fact::NoNotice, NO_NOTICE);
        }
        self.notify_preview(Work::Existing(job), owner)
    }
    fn qq_existing(&self, owner: Option<i64>, revoke: bool) -> Value {
        let mut choices = self.existing_jobs(revoke);
        if choices.is_empty() {
            return if revoke {
                report(Fact::NoNotice, NO_NOTICE)
            } else {
                report(Fact::NoJob, NO_JOB)
            };
        }
        if choices.len() == 1 {
            return self.choose_qq_job(choices.remove(0), owner, revoke);
        }
        self.question(Question::Which {
            choices,
            owner,
            revoke,
        })
    }
    fn qq_new_job(&self, task: String, owner: Option<i64>) -> Value {
        let (title, body) = task.split_once('\n').unwrap_or((&task, ""));
        if body.trim().is_empty() && !title.contains(['：', ':']) {
            return self.question(Question::Material { task, owner });
        }
        let Ok(tasks) = self.task_service() else {
            return blocked("本机任务服务不可用，未提交任务或登记通知。");
        };
        // Short requests for a change list need the same explicit module
        // contract as the normal skill review, never a new generated workflow.
        let normalized = if matches!(
            title.trim(),
            "整理这批变更" | "整理这些变更" | "整理这批改动" | "整理这些改动" | "整理变更"
        ) && !body.trim().is_empty()
        {
            format!("{title}，按模块生成回归清单\n{body}")
        } else {
            task
        };
        match tasks.plan_local_job(&normalized) {
            Ok(job) => self.notify_preview(Work::New(job), owner),
            Err(e) => blocked(&format!("未启动任务或登记通知。{e}")),
        }
    }
    fn choose_question(&self, q: Question, text: &str) -> Value {
        match q {
            Question::Which {
                choices,
                owner,
                revoke,
            } => {
                let token = text
                    .trim()
                    .trim_start_matches('第')
                    .trim_end_matches(['个', '项', '条']);
                let idx = match token {
                    "一" => Some(1),
                    "二" => Some(2),
                    "三" => Some(3),
                    _ => token.parse::<usize>().ok(),
                };
                let matched = choices
                    .iter()
                    .enumerate()
                    .filter(|(i, j)| {
                        idx == Some(i + 1) || (token.len() >= 8 && j.id.starts_with(token))
                    })
                    .collect::<Vec<_>>();
                if let [(_, job)] = matched.as_slice() {
                    return self.choose_qq_job((*job).clone(), owner, revoke);
                }
                self.question(Question::Which {
                    choices,
                    owner,
                    revoke,
                })
            }
            _ => blocked(EXPIRED),
        }
    }

    fn execute_selected(
        &self,
        req: &Value,
        parsed: Option<Intent>,
        follow: Option<Question>,
        mode: &str,
        start: &str,
    ) -> Option<Value> {
        let text = req["text"].as_str()?.trim();
        if let Some(Intent::Status | Intent::TrialStatus) = parsed {
            let ability = self.qq_ability();
            if matches!(parsed, Some(Intent::TrialStatus)) && ability["ready"] == true {
                if !self.config_snapshot().onebot.allow.private {
                    return Some(transport_error("private_off"));
                }
                let mut v = report(Fact::CanSend, "QQ 已连接，支持发送私聊。");
                let key = self
                    .onebot_chat
                    .lock()
                    .unwrap()
                    .save(Pending::Need(Question::TrialContext));
                v["qq_next"] = json!(format!("topic.{key}"));
                return Some(v);
            }
            return Some(if ability["ready"] == true {
                let mut value = report(Fact::Connected, "QQ 已连接。");
                if !intent::withdrawal(text) {
                    let key = self
                        .onebot_chat
                        .lock()
                        .unwrap()
                        .save(Pending::Need(Question::TrialContext));
                    value["qq_next"] = json!(format!("topic.{key}"));
                }
                value
            } else {
                report(
                    if self.local_rule(None) {
                        Fact::LocalOnly
                    } else if self.outgoing_pin(None).is_ok() {
                        // An authenticated, listen-only bridge is online, but
                        // must not offer a reply draft or a recipient prompt.
                        Fact::Passive
                    } else {
                        Fact::Offline
                    },
                    ability["detail"].as_str().unwrap_or(OFFLINE),
                )
            });
        }
        if let Some(Intent::StopMessage) = parsed {
            return Some(report(Fact::Cancelled, "已取消，未发送。"));
        }
        if let Some(Intent::Cancel) = parsed {
            return Some(self.qq_existing(None, true));
        }
        if let Some(Intent::Forget) = parsed {
            let mut state = self.onebot_chat.lock().unwrap();
            state.owner = None;
            state.recent = None;
            state.pending = None;
            state.subscriptions.clear();
            return Some(report(
                Fact::Forgotten,
                "已清除本人通知目标，并撤销所有待发通知。",
            ));
        }
        if let Some(Intent::Explain(why)) = parsed {
            return Some(if why == "没有发送。" {
                denied(Fact::Cancelled, why)
            } else {
                blocked(why)
            });
        }
        if let Some(q @ Question::Which { revoke: true, .. }) = follow {
            return Some(self.continue_message(q, text, mode, start));
        }
        let once = match serde_json::from_value::<Option<Choice>>(req["route"].clone()) {
            Ok(v) => v,
            Err(_) => return Some(blocked("本轮隐私设置无效，未发送。")),
        };
        if self.local_rule(once) {
            return Some(denied(Fact::LocalOnly, LOCAL));
        }
        // A complete request checks the exact destination in preview_qq.
        // Only a partial request needs a separate availability check before
        // asking the user to supply a number, body or task material.
        if !matches!(&parsed, Some(Intent::Message { to: Some(_), text, .. }) if !text.is_empty()) {
            if let Err(code) = self.outgoing_pin(None) {
                return Some(transport_error(code));
            }
        }
        // Don't collect a number or materials when this destination is off.
        let allow = self.config_snapshot().onebot.allow;
        match &parsed {
            Some(Intent::Message { group: true, .. }) if !allow.groups => {
                return Some(transport_error("group_off"))
            }
            Some(
                Intent::Personal(_)
                | Intent::Notify { .. }
                | Intent::Message { group: false, .. }
                | Intent::SetOwner(_),
            ) if !allow.private => return Some(transport_error("private_off")),
            _ => {}
        }
        Some(match (parsed, follow) {
            (Some(Intent::Personal(text)), _) => self.personal_text(text),
            (Some(Intent::Message { group, to, text }), _) => self.qq_text(group, to, text),
            (Some(Intent::SetOwner(Some(id))), _) => {
                self.preview_qq(target(false, id), Action::Remember)
            }
            (Some(Intent::Notify { task, owner }), _) => {
                if task.is_empty() {
                    self.qq_existing(owner, false)
                } else {
                    self.qq_new_job(task, owner)
                }
            }
            (None, Some(q)) => self.continue_message(q, text, mode, start),
            _ => return None,
        })
    }

    fn arm_qq(&self, work: Work) -> Result<(Job, End), String> {
        let (job, rx) = match work {
            Work::Existing(job) if job.mcp.is_some() => {
                let receiver = self.outbound_mcp.get().ok_or(NO_JOB)?.watch_job(&job.id)?;
                (job, receiver)
            }
            Work::Existing(job) => {
                let receiver = self.task_service()?.on_job_end(&job.id, false)?;
                (job, receiver)
            }
            Work::New(local) => {
                let service = self.task_service()?;
                let id = service.run_confirmed_local_job(local)?;
                let receiver = service
                    .on_job_end(&id, true)
                    .map_err(|_| "任务已提交，但未能登记通知。请在任务页查看，勿重复提交。")?;
                (Job { id, mcp: None }, receiver)
            }
        };
        Ok((job, rx))
    }

    async fn on_qq_completion(
        &self,
        job: Job,
        pin: String,
        to: Target,
        end: &str,
        choice: Option<Choice>,
    ) {
        let mut turn = Turn::default();
        turn.choice = choice.clone();
        let notice_id = format!("owner:notice:{}", generate_hex_id(12));
        self.owner_dialogue.register_wait(&mut turn, &notice_id);
        turn.without_material("已委托提醒的任务到达终态");
        let terminal = match end {
            "review" | "completed" => Some(true),
            "failed" => Some(false),
            _ => None,
        };
        {
            let state = self.onebot_chat.lock().unwrap();
            if state.closed || !state.subscriptions.contains_key(&job.id) {
                return;
            }
        }
        // A revoked reminder may be waiting for the model. Leave it revocable
        // until the instant we claim the one and only transport action.
        let draft = if let Some(ok) = terminal {
            if self.local_rule(choice.clone()) {
                Err("local")
            } else if self.outgoing_pin(Some(&to)).as_deref() != Ok(pin.as_str()) {
                Err("disconnected")
            } else {
                self.write_qq(&turn, &Goal::Task(ok))
                    .await
                    .map_err(|_| "not_composed")
            }
        } else {
            Err("cancelled")
        };
        {
            let mut state = self.onebot_chat.lock().unwrap();
            if state.closed || state.subscriptions.remove(&job.id).is_none() {
                return;
            }
            state.sending += 1;
        }
        let code = match draft {
            Ok(_) if !self.config_snapshot().onebot.enabled => "disconnected",
            Ok(_) if self.local_rule(choice) => "local",
            Ok(text) => match self.onebot_service() {
                Some(service) => service.send_confirmed_text(&pin, &to, &text).await,
                None => "disconnected",
            },
            Err(code) => code,
        };
        let mut v = if let Some(ok) = terminal {
            let task = if ok {
                "任务已完成"
            } else {
                "任务未成功"
            };
            if code == "not_composed" {
                blocked(&format!("{task}，本机模型没能写出合适的提醒，未发送 QQ。"))
            } else {
                report(
                    Fact::task(ok, code),
                    &format!("{task}。QQ 提醒 · {}", receipt(code)),
                )
            }
        } else if end == "cancelled" {
            report(Fact::JobCancelled, "任务已取消，未发送 QQ 提醒。")
        } else {
            report(Fact::JobLost, "没有取得任务结果，未发送 QQ 提醒。")
        };
        v = self.owner_answer(&turn, v).await;
        let mut state = self.onebot_chat.lock().unwrap();
        state.sending = state.sending.saturating_sub(1);
        if !state.closed {
            state.post(
                notice_id,
                v["output"].as_str().unwrap_or_default().to_owned(),
            );
        }
    }

    async fn confirm_qq(self: &Arc<Self>, approval: Approval) -> Value {
        let Approval {
            to,
            pin,
            action,
            turn,
            draft,
        } = approval;
        if turn.cancelled() || !self.config_snapshot().onebot.enabled {
            return blocked("已停止，没有发送或登记通知。");
        }
        if self.local_rule(turn.choice.clone()) {
            return denied(Fact::LocalOnly, LOCAL);
        }
        let Some(service) = self.onebot_service() else {
            return transport_error("disconnected");
        };
        // Direct sends check the pinned session and current permissions at
        // the transport immediately before writing. Other actions don't.
        if !matches!(&action, Action::Direct { .. }) {
            match service.owner_connection(Some(&to)) {
                Ok(current) if current == pin => {}
                Ok(_) => return transport_error("changed"),
                Err(code) => return transport_error(code),
            }
        }
        match action {
            Action::Direct { body, remember } => {
                let digest = dialogue::delivery_key(&to, &body);
                let body = match body {
                    Letter::Exact(body) => body,
                    Letter::Write(_) => match draft {
                        Some(body) => body,
                        None => return blocked(EXPIRED),
                    },
                };
                {
                    let mut state = self.onebot_chat.lock().unwrap();
                    if state.closed {
                        return blocked(EXPIRED);
                    }
                    if state.repeated(&digest) {
                        return denied(Fact::Duplicate, "短时间内收到相同的发送委托，未重复发送。");
                    }
                    state.recent = Some((Instant::now(), digest));
                }
                let code = service.send_confirmed_text(&pin, &to, &body).await;
                {
                    let mut state = self.onebot_chat.lock().unwrap();
                    if code == "rejected"
                        && state
                            .recent
                            .as_ref()
                            .is_some_and(|(_, last)| *last == digest)
                    {
                        // Only an explicit new owner request can try again. A
                        // missing receipt is never evidence that a retry is safe.
                        state.recent = None;
                    }
                    if remember
                        && matches!(code, "accepted" | "rejected")
                        && !state.closed
                        && state.owner.is_none()
                        && self.config_snapshot().onebot.enabled
                    {
                        if let Target::Private { user_id } = to {
                            state.owner = Some(user_id);
                        }
                    }
                }
                let mut out = if code == "accepted" {
                    report(Fact::Accepted, &receipt(code))
                } else {
                    denied(Fact::receipt(code), &receipt(code))
                };
                out["status"] = json!(code);
                out
            }
            Action::Remember => {
                let Target::Private { user_id } = to else {
                    return blocked(EXPIRED);
                };
                self.onebot_chat.lock().unwrap().owner = Some(user_id);
                report(
                    Fact::Remembered,
                    "本次运行已记住你的个人通知目标。未发送消息。",
                )
            }
            Action::Subscribe(work) => {
                let Target::Private { user_id } = to else {
                    return blocked(EXPIRED);
                };
                let (job, rx) = match self.arm_qq(work) {
                    Ok(pair) => pair,
                    Err(e) => return blocked(&e),
                };
                {
                    let mut state = self.onebot_chat.lock().unwrap();
                    if state.closed {
                        return blocked(EXPIRED);
                    }
                    state.owner = Some(user_id);
                    state.subscriptions.insert(job.id.clone(), job.clone());
                }
                let mut out = report(Fact::Scheduled, "已登记一次 QQ 通知。退出桌宠后不会补发。");
                out["job_id"] = json!(job.id);
                out["watch"] = json!(true);
                let app = Arc::downgrade(self);
                tokio::spawn(async move {
                    let end = rx.await.unwrap_or("lost");
                    if let Some(rt) = app.upgrade() {
                        rt.on_qq_completion(job, pin, to, end, turn.choice).await;
                    }
                });
                out
            }
        }
    }

    pub(super) async fn owner_qq_action(self: &Arc<Self>, req: &Value) -> Option<Value> {
        match req["action"].as_str()? {
            "onebot_stop_reply" => {
                if let Some(id) = req["reply_wait"].as_str() {
                    self.owner_dialogue.cancel_wait(id);
                }
                Some(json!({"kind":"stopping"}))
            }
            "match_chat" => self.select_bridge(req).await.or_else(|| {
                (req["qq_only"] == true).then(|| blocked("已有服务任务正在处理，已保留这条输入。"))
            }),
            "onebot_confirm" | "onebot_cancel" => {
                let seal = req["seal"].as_str().unwrap_or_default();
                if req.as_object()?.len() != 2 || seal.is_empty() {
                    return Some(blocked(EXPIRED));
                }
                let pending = self.onebot_chat.lock().unwrap().take(seal, true);
                let Some(Pending::Review(approval)) = pending else {
                    return Some(blocked(EXPIRED));
                };
                if req["action"] == "onebot_cancel" {
                    return Some(result("已取消，未发送或登记通知。"));
                }
                let turn = approval.turn.clone();
                let v = self.confirm_qq(approval).await;
                Some(self.owner_answer(&turn, v).await)
            }
            "onebot_news" => {
                let state = self.onebot_chat.lock().unwrap();
                Some(
                    json!({"events":state.events,"active":!state.subscriptions.is_empty()||state.sending>0}),
                )
            }
            _ => None,
        }
    }
}
