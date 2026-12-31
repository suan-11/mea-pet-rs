//! A view over TaskService's single worker slot and chat review queue. Never
//! executes text supplied by the model. All execution requests use host tokens
//! and the exact immutable input that was reviewed.
use crate::ui::{Ctx, Event, Page, Ui};
use serde_json::{json, Value};
use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

fn s(v: &Value) -> &str {
    v.as_str().unwrap_or_default()
}
fn has(v: &Value) -> bool {
    !s(v).is_empty()
}
fn label(p: &Value) -> &str {
    p["label"]
        .as_str()
        .or(p["adapter"].as_str())
        .unwrap_or("本机")
}

// Use only the host's accounting. Text returned by a tool can never supply
// this attribution, and an imported, unmetered result must not imply a call.
fn execution_note(detail: &Value) -> String {
    if detail["state"] != "review" || detail["verified"] != true {
        return String::new();
    }
    match detail["generation_calls"].as_u64() {
        Some(1) if detail["external_submitted"] == true && detail["local_requests"] == 1 => {
            let tool = match s(&detail["generator"]) {
                "deepseek" => "DeepSeek Harness",
                "claude-code" => "Claude Code",
                "hermes" => "Hermes",
                _ => "外部工具",
            };
            format!("{tool} · 调用本机模型 1 次。")
        }
        Some(n @ 1..=2) => format!("生成 {n} 次。"),
        None if detail["external"] == "无" && has(&detail["worker_sha256"]) => "本机运行。".into(),
        _ => String::new(),
    }
}
fn output(detail: &Value) -> String {
    let out = &detail["output"];
    let result = match out {
        Value::String(text) => text.clone(),
        Value::Number(n) => n.to_string(),
        Value::Array(a) => a
            .iter()
            .filter_map(|v| match v {
                Value::String(t) => Some(t.clone()),
                Value::Number(n) => Some(n.to_string()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    };
    if !result.trim().is_empty() {
        return result;
    }
    if detail["skill"]["contract"] == "module_checklist" {
        return "没有匹配的模块。请每行贴一个仓库相对路径，例如 crates/meapet-core/src/lib.rs。构建产物会被跳过。".into();
    }
    "本次没有返回内容，请检查输入格式和筛选条件。".into()
}

pub(crate) fn connection_note(c: &Value) -> &'static str {
    match s(&c["state"]) {
        "checking" => "正在核对本机程序，尚未启动。",
        "running" => "正在检查程序或临时会话，尚未提交任务。",
        "confirm_cli_connection" => "已找到程序。启动检查不会发送聊天或任务。",
        "cli_ready" => "程序版本已核对，登录、计费和实际回复尚未验证。",
        "session_ready" => "临时会话测试通过，已断开。账号与费用尚未核实。",
        "authentication_required" => "请在对应工具中登录后再试，勿把密钥发到聊天。",
        "cancelled" => "连接检查已取消。",
        "expired" => "上一次核对已过期，可以重新检查。",
        "timeout" => "连接检查超时，没有发送任务。",
        "permission_denied" => "无法访问程序，请检查该工具的安装。",
        "installation_changed" => "程序版本发生变化，请重新核对。",
        "invalid_installation" | "not_found" | "unreadable_installation" => {
            "未找到可用的本机程序，请先检查安装。"
        }
        _ => "没有建立可用连接，请检查工具版本和登录状态。",
    }
}
fn ready(c: &Value) -> bool {
    c["supports_local_handoff"] == true
        && matches!(
            (s(&c["protocol"]), s(&c["state"])),
            ("claude_print", "cli_ready") | ("acp", "session_ready")
        )
}
fn same_target(route: &Value, c: &Value) -> bool {
    has(&route["adapter"])
        && has(&route["sha256"])
        && route["adapter"] == c["adapter"]
        && route["sha256"] == c["sha256"]
}
fn can_handoff(preview: &Value, proposal: &Value) -> bool {
    preview["state"] == "confirm_author"
        && preview["allow_rhai"] == false
        && preview["route"]["mode"] == "manual"
        && preview["route"]["supports_handoff"] == true
        && proposal["kind"] == "skill"
        && proposal["supports_handoff"] == true
        && same_target(proposal, &preview["route"])
}
fn model_options<'a>(route: &Value, status: &'a Value) -> Vec<&'a Value> {
    if route["handoff_blocked"] == true
        || status["rules"]["local_only"] == true
        || status["local_only"] == true
    {
        return vec![];
    }
    status["handoff_models"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|m| {
            has(&m["id"])
                && has(&m["model"])
                && m["billing"] == "local"
                && matches!(s(&m["provider"]), "strata" | "ollama")
                && (!has(&route["handoff_model_id"]) || route["handoff_model_id"] == m["id"])
        })
        .collect()
}

#[derive(Default)]
struct Review {
    proposal: Value,
    input: String,
    data: Value,
    run: bool,
    from_chat: bool,
    selected: String,
}

struct Dispatch {
    model: Value,
    job: String,
    started: Instant,
    approved: bool,
    scope_shown: bool,
    owned: bool,
}

#[derive(Default)]
pub struct Screen {
    seq: u64,
    pending: String,
    state: Value,
    models: Value,
    job: String,
    detail: Value,
    answered: String,
    hidden_result: String,
    inline_decision: bool,
    dismissed_failure: String,
    materials: VecDeque<Value>,
    // Only an acknowledged owner send can arm a chat shortcut. Reopening
    // Tasks, viewing history or polling a proposal must never start a job.
    fresh_turn: Option<String>,
    review: Review,
    flow: Option<Dispatch>,
    confirmation: String,
    note: String,
    error: String,
    folded: bool,
    show_manual: bool,
    show_prompt: bool,
    reading: bool,
    polling: bool,
    tick: u8,
}

impl Screen {
    fn next(&mut self) {
        self.seq += 1;
        self.reading = false;
        self.polling = false;
    }
    fn state(&mut self, cx: &mut Ctx) {
        if !self.reading {
            self.reading = true;
            cx.skill(
                &format!("state_{}", self.seq),
                json!({"action":"chat_tool_state"}),
            );
        }
    }
    fn poll(&mut self, cx: &mut Ctx) {
        if self.job.is_empty() || self.polling {
            return;
        }
        self.polling = true;
        cx.skill(
            &format!("job_{}", self.seq),
            json!({"action":"status","job_id":self.job}),
        );
    }
    fn refresh(&mut self, cx: &mut Ctx) {
        if !self.pending.is_empty() || !self.confirmation.is_empty() {
            return;
        }
        self.next();
        self.state(cx);
        cx.skill(&format!("list_{}", self.seq), json!({"action":"list"}));
        cx.route(&format!("models_{}", self.seq), json!({"action":"status"}));
        if !self.job.is_empty() {
            self.poll(cx);
        }
    }
    fn follow(&mut self, cx: &mut Ctx, id: &str) {
        if id.is_empty() {
            return;
        }
        if self.job != id {
            self.job = id.into();
            self.detail = Value::Null;
            self.polling = false;
            cx.reset("preset");
        }
        self.poll(cx);
    }
    fn action(&mut self, cx: &mut Ctx, name: &str, data: Value) {
        if !self.pending.is_empty() {
            return;
        }
        self.next();
        self.error.clear();
        self.note.clear();
        self.pending = format!("{name}:{}", self.seq);
        if matches!(name, "check_model" | "chat_models") {
            cx.route(&self.pending, data);
        } else {
            cx.skill(&self.pending, data);
        }
        cx.redraw();
    }
    fn ask(&mut self, cx: &mut Ctx, kind: &str, title: &str, text: &str) {
        self.confirmation = format!("{kind}:{}", self.seq);
        cx.confirm(&self.confirmation, title, text);
    }
    fn remember(&mut self, v: &Value) {
        if !has(&v["turn_id"]) || !v["body"].is_string() {
            return;
        }
        self.materials.retain(|m| m["turn_id"] != v["turn_id"]);
        self.materials.push_back(v.clone());
        while self.materials.len() > 6 {
            self.materials.pop_front();
        }
    }
    fn material(&self, p: &Value) -> Option<&Value> {
        self.materials
            .iter()
            .find(|m| has(&p["turn_id"]) && m["turn_id"] == p["turn_id"])
    }
    fn clear_review(&mut self, cx: &mut Ctx) {
        let turn = &self.review.proposal["turn_id"];
        if has(turn) {
            self.materials.retain(|m| &m["turn_id"] != turn);
            cx.reset(&format!("body_{}", s(turn)));
        }
        self.review = Review::default();
        self.flow = None;
        self.show_prompt = false;
        self.show_manual = false;
        cx.reset("receipt");
        cx.reset("generator");
    }
    fn back(&self, cx: &mut Ctx) {
        let p = if self.review.proposal.is_object() {
            &self.review.proposal
        } else {
            &self.state["proposal"]
        };
        if let Some(request) = self
            .material(p)
            .and_then(|m| m["request"].as_str())
            .filter(|r| !r.is_empty())
        {
            cx.draft(request);
        } else if !self.review.input.is_empty() {
            cx.draft(&self.review.input);
        } else {
            cx.go("chat", "");
        }
    }

    fn process_chat_turn(&mut self, cx: &mut Ctx) -> bool {
        let Some(turn) = self.fresh_turn.take() else {
            return false;
        };
        let p = &self.state["proposal"];
        if !has(&p["token"])
            || p["turn_id"] != turn
            || !self.pending.is_empty()
            || self.flow.is_some()
            || self.review.data.is_object()
            || !self.confirmation.is_empty()
            || !self.job.is_empty()
            || self.folded
        {
            return false;
        }
        let Some(m) = self.material(p) else {
            return false;
        };
        let body = s(&m["body"]);
        let edited = cx.get(&format!("body_{turn}"));
        if body.trim().is_empty() || (!edited.is_empty() && edited != body) {
            return false;
        }
        // Local reuse and local generation already have an immutable input
        // binding. For an external generator we only prepare the one prompt.
        let local = p["mode"] == "local"
            && p["input_bound"] == true
            && (p["kind"] == "reuse" || p["kind"] == "generate");
        let external = p["kind"] == "skill"
            && p["mode"] == "manual"
            && p["supports_handoff"] == true
            && p["handoff_blocked"] != true;
        if !local && !external {
            return false;
        }
        self.prepare(cx, true, true);
        true
    }

    fn prepare(&mut self, cx: &mut Ctx, run: bool, from_chat: bool) {
        let p = &self.state["proposal"];
        if !has(&p["token"]) || !matches!(s(&p["kind"]), "reuse" | "generate" | "skill" | "consult")
        {
            return;
        }
        let input = if p["input_bound"] == true || from_chat {
            self.material(p)
                .map(|m| s(&m["body"]).to_owned())
                .unwrap_or_default()
        } else {
            cx.get(&format!("body_{}", s(&p["turn_id"])))
        };
        if input.trim().is_empty() {
            self.error = if p["input_bound"] == true {
                "这次材料只保存在原面板会话中，当前无法取回。请重新发起。"
            } else {
                "请先填入本次要处理的材料。"
            }
            .into();
            return;
        }
        if p["kind"] == "consult" && input.len() > 8192 {
            self.error = "请将本次咨询内容缩短至 8192 字节以内。".into();
            return;
        }
        let request = json!({"action":"preview_chat_proposal","token":p["token"],"input":input});
        self.review = Review {
            proposal: p.clone(),
            input,
            run,
            from_chat,
            selected: if from_chat {
                String::new()
            } else {
                cx.get("generator")
            },
            ..Review::default()
        };
        self.action(cx, "preview", request);
    }

    fn start_review(&mut self, cx: &mut Ctx, scope_shown: bool) {
        let d = &self.review.data;
        let route = &d["route"];
        if !has(&d["seal"]) {
            self.error = "这次审核已失效，请刷新。".into();
            return;
        }
        if can_handoff(d, &self.review.proposal) {
            let choices = model_options(route, &self.models);
            let chosen = if self.review.selected.is_empty() {
                choices.first().copied()
            } else {
                choices
                    .into_iter()
                    .find(|m| m["id"] == self.review.selected)
            };
            let Some(model) = chosen else {
                self.error = "请先检查本机模型的工具调用开关和隐私规则。材料已保留。".into();
                return;
            };
            self.flow = Some(Dispatch {
                model: model.clone(),
                job: String::new(),
                started: Instant::now(),
                approved: false,
                scope_shown,
                owned: false,
            });
            self.action(
                cx,
                "check_model",
                json!({"action":"check_handoff","model_id":model["id"]}),
            );
            return;
        }
        match (s(&d["state"]), s(&route["mode"])) {
            ("confirm_reuse", _) => self.submit_review(cx, None),
            ("confirm_author", "strata" | "ollama") if d["allow_rhai"] == false => {
                self.submit_review(cx, None)
            }
            ("confirm_author" | "confirm_consult", "offline") => self.submit_review(cx, None),
            (_, "manual") => self.show_manual = true,
            _ => self.error = "当前通道没有对应的执行能力，未提交任务。".into(),
        }
    }

    fn submit_review(&mut self, cx: &mut Ctx, reply: Option<String>) {
        let d = &self.review.data;
        let action = match s(&d["state"]) {
            "confirm_author" => "confirm_author",
            "confirm_consult" => "confirm_consult",
            "confirm_reuse" => "confirm_chat_reuse",
            _ => return,
        };
        let mut request =
            json!({"action":action,"approved":true,"seal":d["seal"],"input":self.review.input});
        if let Some(data) = reply {
            if d["route"]["mode"] != "manual" || data.trim().is_empty() {
                self.error = "没有可导入的回复，任务尚未提交。".into();
                return;
            }
            request["reply"] = json!(data);
        }
        self.action(cx, "start", request);
    }

    fn check_connection(&mut self, cx: &mut Ctx) {
        let Some(f) = self.flow.as_mut() else {
            return;
        };
        let d = &self.review.data;
        if !has(&d["review_id"]) || self.state["pending_review"]["review_id"] != d["review_id"] {
            self.fail("审核已变化，任务没有派发。请返回聊天重新发起。");
            return;
        }
        // The owner already clicked the scoped action next to its data
        // range, model and potential cost. Dispatch in one step with no extra modal.
        if !f.approved && f.scope_shown {
            self.commit_handoff(cx);
            return;
        }
        if !f.approved {
            let name = label(&self.review.proposal);
            let warm = if f.model["allow_load"] == true {
                "必要时会加载模型。"
            } else {
                ""
            };
            let msg=format!("交给 {name}，由本机 {} 生成技能。{warm}\n只发规则和合成示例，{} 行材料留在本机。会临时启动程序，最多调用一次本机模型。第三方工具可能联网，费用未知。",s(&f.model["model"]),self.review.input.lines().count());
            self.ask(
                cx,
                if self.review.from_chat {
                    "chat_handoff"
                } else {
                    "handoff"
                },
                "允许本次交接？",
                &msg,
            );
            return;
        }
        self.send_handoff(cx);
    }

    fn send_handoff(&mut self, cx: &mut Ctx) {
        let Some(f) = self.flow.as_ref().filter(|f| f.approved) else {
            return;
        };
        let m = &f.model;
        let d = &self.review.data;
        let c = &self.state["connection"];
        if !has(&d["review_id"]) || self.state["pending_review"]["review_id"] != d["review_id"] {
            self.fail("本次确认与审核不符，请重新核对。");
            return;
        }
        let mut request = json!({
            "action": "start_cli_handoff",
            "seal": d["seal"],
            "model_id": m["id"],
            "input": self.review.input,
        });
        if ready(c) && same_target(&d["route"], c) && has(&c["job_id"]) {
            request["connection_job_id"] = c["job_id"].clone();
        }
        self.flow = None;
        self.action(cx, "start", request);
    }

    fn fail(&mut self, message: &str) {
        self.flow = None;
        self.error = message.into();
    }

    fn stop_handoff(&mut self, cx: &mut Ctx) {
        if let Some(f) = self.flow.take() {
            if f.owned && !f.job.is_empty() && self.state["connection"]["job_id"] == f.job {
                self.action(
                    cx,
                    "cancel_conn",
                    json!({"action":"cancel_cli_connection","job_id":f.job}),
                );
            }
        }
        self.note = "已停止这次交接，材料已保留。".into();
        if self.review.from_chat {
            cx.answer(
                &format!("stopped:{}", s(&self.review.proposal["turn_id"])),
                "工具",
                &self.note,
            );
            self.review.from_chat = false;
        }
    }

    fn confirm(&mut self, k: &str, yes: bool, cx: &mut Ctx) {
        if self.confirmation != k || k.is_empty() {
            return;
        }
        self.confirmation.clear();
        if !yes {
            if k.starts_with("handoff:") || k.starts_with("chat_handoff:") {
                self.stop_handoff(cx);
            } else {
                self.note = "已取消本次操作。".into();
            }
            return;
        }
        if k.starts_with("handoff:") || k.starts_with("chat_handoff:") {
            self.commit_handoff(cx);
        }
    }

    fn commit_handoff(&mut self, cx: &mut Ctx) {
        let Some(f) = self.flow.as_mut() else {
            return;
        };
        f.approved = true;
        self.send_handoff(cx);
    }

    fn accept_state(&mut self, cx: &mut Ctx, v: &Value) {
        self.reading = false;
        let old = &self.state["proposal"];
        let p = &v["proposal"];
        let changed = old["token"] != p["token"];
        if changed {
            self.folded = false;
            self.show_manual = false;
            self.show_prompt = false;
            if self.flow.is_none() && !self.review.data.is_object() {
                cx.reset("generator");
            }
        }
        let old_conn = &self.state["connection"];
        let redraw = changed
            || old_conn["state"] != v["connection"]["state"]
            || old_conn["job_id"] != v["connection"]["job_id"]
            || self.state["pending_review"]["review_id"] != v["pending_review"]["review_id"];
        self.state = v.clone();
        if self.process_chat_turn(cx) {
            return;
        }
        if self.flow.is_some() {
            self.check_connection(cx);
            if redraw || !self.error.is_empty() {
                cx.redraw();
            }
            return;
        }
        if self.review.data.is_object() {
            let d = &self.review.data;
            let valid = if d["state"] == "confirm_reuse" {
                self.review.proposal["token"] == p["token"]
            } else {
                has(&d["review_id"]) && v["pending_review"]["review_id"] == d["review_id"]
            };
            if !valid {
                self.error = "审核已结束或过期。原材料可取回后重新发送。".into();
                self.review.data = Value::Null;
                cx.redraw();
            }
        }
        let ptr = ["skill_job", "consultation"]
            .iter()
            .map(|k| &v[*k])
            .find(|j| {
                has(&j["job_id"])
                    && j["job_id"] != self.dismissed_failure
                    && (self.job.is_empty() || j["job_id"] == self.job)
            });
        if let Some(id) = ptr.map(|j| s(&j["job_id"])) {
            self.follow(cx, id);
        }
        if redraw {
            cx.redraw();
        }
    }

    fn accept_job(&mut self, cx: &mut Ctx, v: &Value) {
        self.polling = false;
        if v["job_id"] != self.job {
            return;
        }
        if self.detail == *v {
            return;
        }
        self.detail = v.clone();
        let skill = v["state"] == "review" && v["verified"] == true && has(&v["seal"]);
        if self.answered != self.job && matches!(s(&v["state"]), "failed" | "error") {
            cx.answer(
                &self.job,
                "任务",
                "处理未通过检查，未安装或替换技能。可在任务页查看。",
            );
            self.answered = self.job.clone();
        } else if self.answered != self.job && (skill || v["state"] == "completed") {
            let title = if skill {
                v["skill"]["name"].as_str().unwrap_or("运行结果")
            } else {
                "外部工具的回复，未经验证"
            };
            cx.answer(&self.job, title, &output(v));
            self.answered = self.job.clone();
            if skill
                && v["local_reuse"] == true
                && v["installable"] == false
                && v["can_preset"] == false
                && self.pending.is_empty()
            {
                // Release the completed read-only run. The user did not rate
                // the output, approve an installation or elect to save data.
                self.action(
                    cx,
                    "displayed",
                    json!({"action":"decide","job_id":self.job,
                    "seal":v["seal"],"decision":"once","accepted":false}),
                );
            }
        }
        cx.redraw();
    }

    fn reply(&mut self, cx: &mut Ctx, tag: &str, result: &Result<Value, String>) {
        if tag == format!("state_{}", self.seq) {
            match result {
                Ok(v) => self.accept_state(cx, v),
                Err(_) => {
                    self.reading = false;
                    self.fail("未能读取工具状态，请检查桌宠连接后刷新。");
                    cx.redraw();
                }
            }
            return;
        }
        if tag == format!("models_{}", self.seq) {
            self.models = result.as_ref().ok().cloned().unwrap_or_default();
            cx.redraw();
            return;
        }
        if tag == format!("list_{}", self.seq) {
            if let Ok(v) = result {
                let id = s(&v["current"]);
                if !id.is_empty() && (self.job.is_empty() || self.detail["state"] != "running") {
                    self.follow(cx, id);
                }
            }
            return;
        }
        if tag == format!("job_{}", self.seq) {
            if let Ok(v) = result {
                self.accept_job(cx, v);
            } else {
                self.polling = false;
                self.job.clear();
                self.detail = Value::Null;
                self.error = "暂时读不到任务。请刷新，已结束的任务也可能已清理。".into();
                cx.redraw();
            }
            return;
        }
        if tag != self.pending || tag.is_empty() {
            return;
        }
        self.pending.clear();
        let op = tag.split(':').next().unwrap_or_default();
        let Ok(v) = result else {
            if op == "decide" && std::mem::take(&mut self.inline_decision) {
                cx.answer(
                    &format!("choice_error:{}", self.job),
                    "技能",
                    "上次结果已变化，未安装。可到任务页查看。",
                );
            }
            if op == "select" {
                self.fresh_turn = None;
            }
            let err = result
                .as_ref()
                .err()
                .map(String::as_str)
                .unwrap_or_default();
            self.fail(if err.contains("仅本机") {
                "本轮使用仅本机规则，未启动外部工具。"
            } else if err.contains("过期") || err.contains("失效") {
                "审核已失效，请取回材料后重新发起。"
            } else {
                match op {
                    "check_model" => "本机模型尚未就绪。请先加载模型并确认工具调用已打开。",
                    "preview" => "未能生成预览。请核对材料格式、工具状态和任务是否已过期。",
                    "connect" | "inspect" => "暂时无法核对程序，请检查安装和连接器设置。",
                    "start" => "未能开始任务，请检查可用模型、连接和材料。不会自动重试。",
                    "decide" => "结果或程序版本已变化，未确认安装，请重新核对。",
                    _ => "操作未完成，请刷新后核对任务状态。",
                }
            });
            self.refresh(cx);
            cx.redraw();
            return;
        };
        match op {
            "preview" if v["state"] == "reuse" => {
                self.note = "已有对应的本机技能，可以直接使用。".into();
                if let Some(id) = v["id"].as_str().or(v["draft"].as_str()) {
                    cx.go("skills", id);
                }
                self.refresh(cx);
            }
            "preview" if has(&v["seal"]) && v["turn_id"] == self.review.proposal["turn_id"] => {
                self.review.data = v.clone();
                if self.review.from_chat && can_handoff(v, &self.review.proposal) {
                    self.action(cx, "chat_models", json!({"action":"status"}));
                } else if self.review.from_chat
                    && !matches!(
                        (
                            s(&self.review.proposal["kind"]),
                            s(&v["state"]),
                            s(&v["route"]["mode"])
                        ),
                        ("reuse", "confirm_reuse", "local")
                            | ("generate", "confirm_author", "strata" | "ollama")
                    )
                {
                    self.fail("处理方式发生变化，未运行。可在任务页查看。");
                } else if self.review.run {
                    self.start_review(cx, !self.review.from_chat);
                } else {
                    self.state(cx);
                }
            }
            "chat_models" => {
                self.models = v.clone();
                self.start_review(cx, false);
            }
            "preview" => self.fail("本次预览无效，未执行。"),
            "check_model" => {
                let ok = self.flow.as_ref().is_some_and(|f| {
                    v["ready"] == true && f.model["id"] == v["id"] && f.model["model"] == v["model"]
                });
                if ok {
                    self.state(cx);
                } else {
                    self.fail("本机模型没有就绪，请先加载后再试。");
                }
            }
            "inspect" => {
                if has(&v["job_id"]) && same_target(&self.review.data["route"], v) {
                    if let Some(f) = self.flow.as_mut() {
                        f.job = s(&v["job_id"]).into();
                        f.owned = true;
                    }
                    self.state(cx);
                } else {
                    self.fail("本机程序核对失败，请检查安装。");
                }
            }
            "connect" => self.state(cx),
            "start" if has(&v["job_id"]) => {
                self.clear_review(cx);
                self.state["proposal"] = Value::Null;
                self.state["pending_review"] = Value::Null;
                self.follow(cx, s(&v["job_id"]));
                self.state(cx);
            }
            "start" => self.fail("没有收到任务编号，暂时无法跟踪结果。请刷新查看，不会自动重试。"),
            "cancel" => {
                self.note = "已请求结束任务。".into();
                if v["state"] == "cancelling" {
                    self.poll(cx);
                } else {
                    self.job.clear();
                    self.detail = Value::Null;
                    self.state(cx);
                }
            }
            "displayed" if v["job_id"] == self.job && v["state"] == "delivered" => {
                self.detail["state"] = json!("displayed");
                self.job.clear();
                self.state(cx);
            }
            "displayed" => self.fail("结果仍保留在聊天里，未能结束本次任务。"),
            "decide" => {
                self.note = if v["installed"] == true {
                    "已安装并启用，可在工具页找到。"
                } else if v["state"] == "discarded" {
                    "已结束审核。"
                } else if v["recommend"] == true {
                    "已保留结果。这个流程经常用到，可以考虑安装。"
                } else {
                    "已处理，答案仍在聊天中。"
                }
                .into();
                if std::mem::take(&mut self.inline_decision) {
                    cx.answer(&format!("choice:{}", self.job), "技能", &self.note);
                }
                self.detail = Value::Null;
                self.job.clear();
                self.refresh(cx);
            }
            "release" => {
                self.back(cx);
                self.clear_review(cx);
                self.refresh(cx);
            }
            "dismiss" => {
                self.clear_review(cx);
                self.refresh(cx);
            }
            "allow" => {
                self.note = match s(&v["state"]) {
                    "detected" => "发现本机入口，尚未验证登录。",
                    "not_found" => "未发现本机入口，请先检查安装。",
                    _ => "已更新本次请求，尚未发送材料。",
                }
                .into();
                self.refresh(cx);
            }
            _ => self.refresh(cx),
        }
        cx.redraw();
    }

    fn ready_for_install(&self) -> bool {
        let d = &self.detail;
        !self.job.is_empty()
            && self.answered == self.job
            && self.hidden_result != self.job
            && d["job_id"] == self.job
            && d["state"] == "review"
            && d["verified"] == true
            && d["installable"] == true
            && has(&d["seal"])
    }

    fn handle(&mut self, k: &str, cx: &mut Ctx) {
        let p = &self.state["proposal"];
        let c = &self.state["connection"];
        match k {
            "chat" => {
                cx.go("chat", "");
                return;
            }
            "models" => {
                cx.go("models", "");
                return;
            }
            "plugins" => {
                cx.go("plugins", s(&p["adapter"]));
                return;
            }
            "permissions" => {
                cx.go("permissions", s(&p["adapter"]));
                return;
            }
            "skills" => {
                cx.go("skills", "");
                return;
            }
            _ => {}
        }
        if !self.pending.is_empty() || !self.confirmation.is_empty() {
            return;
        }
        if self.flow.is_some() {
            if k == "stop" {
                self.stop_handoff(cx);
            }
            return;
        }
        if let Some(op) = k.strip_prefix("task_inline.") {
            if let Some((cmd, job)) = op.split_once('.') {
                if self.ready_for_install() && job == self.job {
                    if cmd == "hide" {
                        self.hidden_result = self.job.clone();
                    } else if matches!(cmd, "install" | "once") {
                        self.inline_decision = true;
                        self.handle(&format!("decide_{cmd}"), cx);
                    }
                    return;
                }
                if let Some(idx) = cmd.strip_prefix("choose_") {
                    if p["kind"] == "choose"
                        && p["turn_id"] == job
                        && self.material(p).is_some()
                        && idx
                            .parse::<usize>()
                            .ok()
                            .and_then(|i| p["choices"].get(i))
                            .is_some()
                    {
                        self.fresh_turn = Some(job.to_owned());
                        self.handle(cmd, cx);
                    }
                }
            }
            return;
        }
        match k {
            "refresh" => {
                self.error.clear();
                self.refresh(cx);
            }
            "fold" => self.folded = !self.folded,
            "details" => self.show_prompt = !self.show_prompt,
            "manual" => self.show_manual = !self.show_manual,
            "restore" => self.back(cx),
            "generator" => self.review.selected = cx.get("generator"),
            "inspect" if p["kind"] == "access" && p["step"] != "setup" => {
                self.action(
                    cx,
                    "allow",
                    json!({"action":"allow_chat_request","id":p["adapter"],
                    "token":p["token"],"sha256":p["sha256"],"approved":true}),
                );
            }
            "discard" | "edit" => {
                let d = &self.review.data;
                let op = if k == "edit" { "release" } else { "dismiss" };
                if !d.is_object() && p.is_object() {
                    // An expired preview can still have restorable material. A
                    // new proposal must never restore the previous turn instead.
                    self.review.proposal = p.clone();
                    self.review.input = cx.get(&format!("body_{}", s(&p["turn_id"])));
                }
                let data = match s(&d["state"]) {
                    "confirm_consult" => json!({"action":"drop_consult","seal":d["seal"]}),
                    "confirm_author" => json!({"action":"drop_author","seal":d["seal"]}),
                    _ => json!({"action":"discard_chat_proposal","token":p["token"]}),
                };
                self.action(cx, op, data);
            }
            "orphan" => {
                let pending = &self.state["pending_review"];
                self.review.proposal = pending.clone();
                self.action(
                    cx,
                    "release",
                    json!({"action":"discard_chat_review","review_id":pending["review_id"]}),
                );
            }
            "preview" | "execute" => self.prepare(cx, k == "execute", false),
            "run_review" => self.start_review(cx, true),
            "import" if self.show_manual => self.submit_review(cx, Some(cx.get("receipt"))),
            "cancel_job" => self.action(cx, "cancel", json!({"action":"cancel","job_id":self.job})),
            "clear_result" => {
                self.dismissed_failure = std::mem::take(&mut self.job);
                self.detail = Value::Null;
            }
            "cancel_conn" if has(&c["job_id"]) => self.action(
                cx,
                "cancel_conn",
                json!({"action":"cancel_cli_connection","job_id":c["job_id"]}),
            ),
            "connect"
                if c["state"] == "confirm_cli_connection"
                    && has(&c["job_id"])
                    && has(&c["seal"]) =>
            {
                // The scoped start button is the user's decision, not a
                // request to open a second modal for the same temporary job.
                self.action(cx,"connect",json!({"action":"confirm_cli_connection","seal":c["seal"],"job_id":c["job_id"],"approved":true}));
            }
            _ if k.starts_with("choose_") && p["kind"] == "choose" => {
                let Some(choice) = k[7..]
                    .parse::<usize>()
                    .ok()
                    .and_then(|i| p["choices"].get(i))
                else {
                    return;
                };
                self.action(
                    cx,
                    "select",
                    json!({"action":"select_chat_tool","token":p["token"],"id":choice["id"]}),
                );
            }
            _ if k.starts_with("decide_") && has(&self.detail["seal"]) => {
                let pick = &k[7..];
                if !matches!(pick, "once" | "later" | "install" | "preset" | "discard") {
                    return;
                }
                let mut data = json!({"action":"decide","job_id":self.job,"seal":self.detail["seal"],
                    "decision":pick,"accepted":pick!="discard"});
                if pick == "preset" {
                    let label = cx.get("preset");
                    if label.trim().is_empty() {
                        self.error = "请为预设取个名字。".into();
                        return;
                    }
                    data["preset"] = json!(label.trim());
                }
                self.action(cx, "decide", data);
            }
            _ => {}
        }
    }

    fn generator(&self, ui: &mut Ui, route: &Value) -> bool {
        let options = model_options(route, &self.models);
        if options.is_empty() {
            if route["handoff_blocked"] == true
                || self.models["local_only"] == true
                || self.models["rules"]["local_only"] == true
            {
                ui.warn("仅本机规则不允许启动第三方程序。可以保留材料或改用已学的本机技能。");
            } else {
                ui.warn(
                    "没有可用于生成技能的本机模型。请检查本机模型是否已启用、工具调用是否打开。",
                );
            }
            ui.button("models", "查看模型");
            return false;
        }
        let opts = options
            .iter()
            .map(|m| (s(&m["id"]), s(&m["model"])))
            .collect::<Vec<_>>();
        if options.iter().any(|m| m["allow_load"] == true) {
            ui.muted("选择允许加载的模型后，需要时会在本机加载。");
        }
        if opts.len() == 1 {
            ui.pair("本机生成模型", opts[0].1);
        } else {
            ui.select("generator", "本机生成模型", opts[0].0, &opts);
        }
        true
    }
    fn render_proposal(&self, ui: &mut Ui, p: &Value) {
        match s(&p["kind"]) {
            "choose" => {
                ui.heading("想交给谁处理？");
                ui.muted("选择后会显示本次可用的处理方式，材料还没有发出。");
                for (i, c) in p["choices"].as_array().into_iter().flatten().enumerate() {
                    ui.button(&format!("choose_{i}"), s(&c["label"]));
                }
            }
            "access" => {
                ui.heading(label(p));
                match s(&p["step"]) {
                    "setup" => {
                        ui.text("需要先在插件页安装并启用连接器。");
                        ui.button("plugins", "查看连接器");
                    }
                    "inspect" => {
                        ui.muted("只检测本机入口，不启动程序。");
                        ui.primary("inspect", "检查是否安装");
                    }
                    "connect" => {
                        ui.muted("先核对入口和版本，启动程序前会再征求同意。");
                        ui.primary("inspect", "核对本机程序");
                    }
                    "allow" => {
                        ui.muted("仅允许准备这次提议，不发送材料。");
                        ui.primary("inspect", "准备本次请求");
                    }
                    _ => ui.warn("需要先核对聊天权限。"),
                }
            }
            "reuse" | "generate" | "skill" | "consult" => {
                ui.heading(match s(&p["kind"]) {
                    "reuse" => p["skill"]["name"].as_str().unwrap_or("再做一次"),
                    "generate" => "在本机生成技能并验收",
                    "consult" => "请外部工具查看文字",
                    _ => "请外部工具生成技能",
                });
                ui.pair("处理方", label(p));
                let body = self.material(p).map(|m| s(&m["body"])).unwrap_or_default();
                if p["input_bound"] == true {
                    if body.is_empty() {
                        ui.warn("没有取回这次材料，请回到聊天重新发起。");
                    } else {
                        ui.text(body);
                    }
                } else {
                    let hint = if p["contract"] == "module_checklist" {
                        "本次材料，每行一条 Git 变更路径"
                    } else {
                        "本次要处理的文字"
                    };
                    ui.area(&format!("body_{}", s(&p["turn_id"])), hint, body, 5);
                }
                if p["kind"] == "reuse" {
                    ui.primary("execute", "本机运行并显示结果");
                } else if p["kind"] == "generate" {
                    ui.muted("只给本机模型固定规则和合成示例，最多修复一次。");
                    ui.primary("execute", "生成并验收");
                } else if p["mode"] == "offline" {
                    ui.muted("在已绑定的本机隔离程序中处理，不联网、不调用付费服务。");
                    ui.primary("execute", "在本机处理");
                } else if p["kind"] == "skill"
                    && p["mode"] == "manual"
                    && p["supports_handoff"] == true
                {
                    ui.muted("只交给程序规则和合成示例，材料留在本机。外部程序可能联网或计费。");
                    if self.generator(ui, p) {
                        ui.primary("execute", &format!("交给 {} 处理", label(p)));
                    }
                } else if p["mode"] == "manual" {
                    ui.muted("这个通道不能自行发送该类任务。可以先查看请求或返回聊天。");
                }
                ui.button("preview", "先预览");
            }
            _ => ui.warn("当前提议不可用，请刷新。"),
        }
        ui.actions(&[("edit", "返回修改"), ("discard", "放弃这项提议")]);
    }

    fn render_review(&self, ui: &mut Ui) {
        let d = &self.review.data;
        let r = &d["route"];
        ui.heading("核对这次任务");
        ui.pair("处理方", label(&self.review.proposal));
        ui.text(&self.review.input);
        if has(&d["prompt"]) {
            ui.button(
                "details",
                if self.show_prompt {
                    "收起请求"
                } else {
                    "查看准备发出的内容"
                },
            );
            if self.show_prompt {
                ui.text(s(&d["prompt"]));
            }
        }
        if can_handoff(d, &self.review.proposal) {
            ui.muted("只发规则和合成示例，原材料留在本机验收。外部程序可能联网，费用未知。");
            if self.generator(ui, r) {
                ui.primary("run_review", "交给工具处理");
            }
        } else if r["mode"] == "manual" {
            ui.warn("这个通道只支持手动交接，尚未发送。费用和账号状态由外部工具决定。");
        } else if r["mode"] == "offline" {
            ui.muted("使用已绑定的本机隔离程序，不联网。");
            ui.primary("run_review", "在本机处理");
        } else {
            ui.primary(
                "run_review",
                if d["state"] == "confirm_reuse" {
                    "在本机运行"
                } else if d["state"] == "confirm_consult" {
                    "请工具查看"
                } else {
                    "开始生成并验收"
                },
            );
        }
        if r["mode"] == "manual" {
            ui.button(
                "manual",
                if self.show_manual {
                    "收起手动导入"
                } else {
                    "手动导入已有回复"
                },
            );
            if self.show_manual {
                ui.area("receipt", "外部回复仅作数据处理", "", 4);
                ui.button("import", "导入并检查");
            }
        }
        ui.actions(&[("edit", "返回修改"), ("discard", "放弃本次审核")]);
    }

    fn render_job(&self, ui: &mut Ui) {
        let d = &self.detail;
        if self.job.is_empty() && d["state"] != "displayed" {
            return;
        }
        ui.divider();
        ui.heading(d["skill"]["name"].as_str().unwrap_or("任务进度"));
        match s(&d["state"]) {
            "displayed" => {
                ui.text(&output(d));
                ui.button("clear_result", "关闭结果");
            }
            "running" | "" => {
                ui.progress(d["stage"].as_str().unwrap_or("正在读取任务进度…"));
                ui.button("cancel_job", "取消任务");
            }
            "completed" => {
                ui.muted("外部回复，仅作为未经验证的文字展示。");
                ui.text(&output(d));
                ui.button("cancel_job", "清除任务回执");
            }
            "review" | "failed" if has(&d["seal"]) => {
                if d["state"] == "review" {
                    if d["verified"] != true {
                        ui.warn("仅可查看本次结果，未通过全部验收。");
                    }
                    ui.text(&output(d));
                } else {
                    ui.warn("本次验收失败，没有可安装的结果。");
                }
                let report = &d["report"];
                ui.muted(&format!(
                    "验收通过 {} 项，失败 {} 项，跳过 {} 项。{}",
                    report["passed"].as_u64().unwrap_or(0),
                    report["failed"].as_u64().unwrap_or(0),
                    report["skipped"].as_u64().unwrap_or(0),
                    execution_note(d)
                ));
                if d["state"] == "review" {
                    ui.primary("decide_once", "仅用一次");
                    if d["verified"] == true && d["installable"] == true {
                        ui.muted("安装后可以在本机重复使用，只能读取本次提供的输入并展示结果。");
                        ui.actions(&[
                            (
                                "decide_install",
                                if d["previous"].is_null() {
                                    "确认安装"
                                } else {
                                    "替换当前版本"
                                },
                            ),
                            ("decide_later", "保留草稿 7 天"),
                        ]);
                    }
                    if d["can_preset"] == true {
                        ui.input("preset", "命名这组参数", "");
                        ui.button("decide_preset", "保存预设");
                    }
                }
                ui.button("decide_discard", "结束并丢弃任务");
            }
            _ => {
                if d["state"] == "cancelled" {
                    ui.text("任务已取消。");
                } else {
                    ui.warn("任务未完成，请核对输入和工具状态。没有自动重试。");
                }
                ui.button("clear_result", "关闭结果");
            }
        }
    }
}

impl Page for Screen {
    fn task_reply(&self, text: &str) -> Option<String> {
        if !self.pending.is_empty() || !self.confirmation.is_empty() || self.flow.is_some() {
            return None;
        }
        if self.ready_for_install() {
            let replacing = !self.detail["previous"].is_null();
            let key = match crate::spoken::short_reply(text) {
                "装上"
                | "安装"
                | "安装这个"
                | "装上这个技能"
                | "安装这个技能"
                | "把这个技能装上"
                | "帮我安装"
                    if !replacing =>
                {
                    "install"
                }
                "替换当前版本" | "更新这个技能" | "替换这个技能" if replacing => {
                    "install"
                }
                "这次就好" | "只用这次" | "只用一次" | "仅用一次" | "就用这一次" => {
                    "once"
                }
                "等等再说" | "稍后再说" | "先不装" | "先不安装" | "稍后处理" | "先放着" => {
                    "hide"
                }
                _ => return None,
            };
            return Some(format!("task_inline.{key}.{}", self.job));
        }
        let p = &self.state["proposal"];
        if p["kind"] != "choose" || self.folded || !has(&p["turn_id"]) || self.material(p).is_none()
        {
            return None;
        }
        if crate::spoken::cancelled(text) {
            return Some("discard".into());
        }
        let i = crate::spoken::choice(
            text,
            p["choices"].as_array()?.iter().map(|v| s(&v["label"])),
        )?;
        Some(format!("task_inline.choose_{i}.{}", s(&p["turn_id"])))
    }

    fn chat_actions(&self, ui: &mut Ui) {
        if !self.pending.is_empty() || !self.confirmation.is_empty() || self.flow.is_some() {
            return;
        }
        if self.ready_for_install() {
            let name = self.detail["skill"]["name"].as_str().unwrap_or("这项技能");
            let install = if self.detail["previous"].is_null() {
                "安装"
            } else {
                "替换当前版本"
            };
            ui.muted(&format!("「{name}」已通过测试。安装后可在本机重复使用。"));
            ui.actions(&[
                (&format!("task_inline.install.{}", self.job), install),
                (&format!("task_inline.once.{}", self.job), "只用这次"),
                (&format!("task_inline.hide.{}", self.job), "稍后再说"),
            ]);
            return;
        }
        let p = &self.state["proposal"];
        if p["kind"] == "choose" && has(&p["turn_id"]) && self.material(p).is_some() && !self.folded
        {
            ui.muted("想让谁来做？可以直接说名字或第几个。");
            let choices: Vec<_> = p["choices"]
                .as_array()
                .into_iter()
                .flatten()
                .enumerate()
                .map(|(i, c)| {
                    (
                        format!("task_inline.choose_{i}.{}", s(&p["turn_id"])),
                        s(&c["label"]),
                    )
                })
                .collect();
            ui.actions(
                &choices
                    .iter()
                    .map(|(k, label)| (k.as_str(), *label))
                    .collect::<Vec<_>>(),
            );
        }
    }

    fn render(&self, ui: &mut Ui) {
        ui.toolbar(
            &[("refresh", "刷新")],
            &[("skills", "使用技能"), ("permissions", "聊天工具")],
        );
        if !self.error.is_empty() {
            ui.warn(&self.error);
            ui.button("restore", "取回材料");
        }
        if !self.note.is_empty() {
            ui.muted(&self.note);
        }
        if self.flow.is_some() {
            ui.progress(if self.flow.as_ref().is_some_and(|f| f.approved) {
                "正在检查临时会话，成功后只派发一次…"
            } else {
                "正在核对模型和本机程序，尚未派发…"
            });
            if self.pending.is_empty() {
                ui.button("stop", "停止这次交接");
            }
            return;
        }
        if !self.pending.is_empty() {
            ui.progress("正在处理本次操作…");
            return;
        }
        let p = &self.state["proposal"];
        let review = &self.state["pending_review"];
        let conn = &self.state["connection"];
        let waiting = self.review.data.is_object() || p.is_object() || review.is_object();
        if waiting {
            ui.button(
                "fold",
                if self.folded {
                    "查看待处理请求"
                } else {
                    "收起待处理请求"
                },
            );
            if !self.folded {
                if self.review.data.is_object() {
                    self.render_review(ui);
                } else if p.is_object() {
                    self.render_proposal(ui, p);
                } else if has(&review["review_id"]) {
                    ui.text("有一项之前的审核等待处理，原预览没有保存在这里。");
                    ui.button("orphan", "释放审核并返回聊天");
                }
            }
        }
        if self.job.is_empty() && !waiting {
            if self.reading {
                ui.progress("正在读取任务…");
            } else {
                ui.muted("目前没有进行中或待审核的任务。可以直接在聊天里说出目标。");
            }
        }
        self.render_job(ui);
        if conn.is_object() {
            ui.divider();
            ui.pair("程序检查", s(&conn["adapter"]));
            ui.text(connection_note(conn));
            match s(&conn["state"]) {
                "confirm_cli_connection" => {
                    ui.muted(if conn["loopback_listener"] == true {
                        "会临时启动本机服务检查会话。第三方程序可能联网，费用未知。"
                    } else {
                        "会临时启动程序检查版本或会话。第三方程序可能联网，费用未知。"
                    });
                    ui.actions(&[("connect", "启动并检查一次"), ("cancel_conn", "取消检查")])
                }
                "running" | "checking" => ui.button("cancel_conn", "取消检查"),
                _ => {}
            }
        }
        ui.button("chat", "回到聊天");
    }
    fn on(&mut self, event: &Event, cx: &mut Ctx) {
        let prior_error = self.error.clone();
        match event {
            Event::Open(arg) => {
                if let Ok(v) = serde_json::from_str::<Value>(arg) {
                    self.remember(&v);
                    if has(&v["job_id"]) && self.job != v["job_id"] {
                        self.job = s(&v["job_id"]).into();
                        self.detail = Value::Null;
                    }
                }
                self.refresh(cx);
            }
            Event::Push(k, v) if k == "chat_material" => {
                // The host may answer a state refresh before the chat page
                // receives its matching completion. Seed an already rendered
                // but empty field once, never replacing an in-progress edit.
                let p = &self.state["proposal"];
                if has(&v["turn_id"])
                    && v["turn_id"] == p["turn_id"]
                    && p["input_bound"] != true
                    && self.material(v).is_none()
                {
                    let key = format!("body_{}", s(&v["turn_id"]));
                    if cx.get(&key).is_empty() && has(&v["body"]) {
                        cx.set(&key, s(&v["body"]));
                    }
                }
                let fresh = has(&v["turn_id"]) && has(&v["body"]) && self.material(v).is_none();
                self.remember(v);
                if self.pending.is_empty() && self.flow.is_none() && self.confirmation.is_empty() {
                    if fresh {
                        self.fresh_turn = Some(s(&v["turn_id"]).to_owned());
                        // Discard any status query sent before this turn finished.
                        if self.reading {
                            self.next();
                        }
                    }
                    self.state(cx);
                }
                cx.redraw();
            }
            Event::Push(k, v)
                if matches!(
                    k.as_str(),
                    "turn_finished" | "turn_failed" | "turn_cancelled"
                ) =>
            {
                if self.material(v).is_some()
                    && self.pending.is_empty()
                    && self.flow.is_none()
                    && self.confirmation.is_empty()
                {
                    self.state(cx);
                }
            }
            Event::Tick if self.pending.is_empty() && self.confirmation.is_empty() => {
                self.tick = self.tick.wrapping_add(1);
                if self
                    .flow
                    .as_ref()
                    .is_some_and(|f| f.started.elapsed() > Duration::from_secs(150))
                {
                    self.stop_handoff(cx);
                    self.error = "临时检查已超时，未派发任务。".into();
                    cx.redraw();
                } else if self.flow.is_some()
                    || matches!(
                        s(&self.state["connection"]["state"]),
                        "checking" | "running"
                    )
                {
                    self.state(cx);
                }
                if self.tick.is_multiple_of(2)
                    && !self.job.is_empty()
                    && (self.detail.is_null() || self.detail["state"] == "running")
                {
                    self.poll(cx);
                }
            }
            Event::Action(k) => {
                self.handle(k, cx);
                cx.redraw();
            }
            Event::Confirm(k, answer) => {
                self.confirm(k, *answer, cx);
                cx.redraw();
            }
            Event::Reply(tag, r) => self.reply(cx, tag, r),
            _ => {}
        }
        if self.review.from_chat && !self.error.is_empty() && self.error != prior_error {
            cx.answer(
                &format!("blocked:{}", s(&self.review.proposal["turn_id"])),
                "任务",
                &self.error,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::Effect;

    #[test]
    fn receipt_uses_verified_host_accounting_only() {
        let mut d = json!({"state":"review","verified":true,"output":"Claude Code 生成 2 次"});
        assert_eq!(execution_note(&d), "");
        d["external"] = json!("无");
        d["worker_sha256"] = json!("synthetic");
        assert_eq!(execution_note(&d), "本机运行。");
        d["generation_calls"] = json!(0);
        assert_eq!(execution_note(&d), "");
        d["generation_calls"] = json!(1);
        d["generator"] = json!("deepseek");
        assert_eq!(execution_note(&d), "生成 1 次。");
        d["external_submitted"] = json!(true);
        d["local_requests"] = json!(1);
        assert_eq!(execution_note(&d), "DeepSeek Harness · 调用本机模型 1 次。");
        d["verified"] = json!(false);
        assert_eq!(execution_note(&d), "");
    }
    use meapet_protocol::PanelCommand;

    fn take(cx: &mut Ctx, action: &str) -> (String, Value) {
        assert_eq!(cx.effects.len(), 1, "expected one effect for {action}");
        let Effect::Request(
            tag,
            PanelCommand::SkillTask { request } | PanelCommand::ModelRoute { request },
        ) = cx.effects.pop().unwrap()
        else {
            panic!("expected request")
        };
        assert_eq!(request["action"], action);
        (tag, request)
    }

    #[test]
    fn typed_follow_up_only_acts_on_visible_choices() {
        let mut page = Screen {
            state: json!({"proposal":{"kind":"choose","turn_id":"new","token":"proposal",
                "choices":[{"id":"a","label":"甲"},{"id":"b","label":"Claude Code"}]}}),
            ..Default::default()
        };
        assert_eq!(page.task_reply("用第二个"), None);
        page.remember(&json!({"turn_id":"new","request":"帮我处理","body":"合成输入"}));
        assert_eq!(page.task_reply("不要用第二个"), None);
        assert_eq!(
            page.task_reply("用第二个").as_deref(),
            Some("task_inline.choose_1.new")
        );
        assert_eq!(
            page.task_reply("就用 Claude Code").as_deref(),
            Some("task_inline.choose_1.new")
        );
        assert_eq!(page.task_reply("算了").as_deref(), Some("discard"));
        page.folded = true;
        assert_eq!(page.task_reply("用第二个"), None);
    }

    #[test]
    fn inline_choices_are_bound_to_one_verified_job_and_never_install_on_refresh() {
        let (mut page, mut cx) = (Screen::default(), Ctx::default());
        page.job = "fresh".into();
        let detail = json!({"job_id":"fresh","state":"review","installable":true,"verified":true,
            "skill":{"name":"清单"},"output":"本次答案","seal":"verified"});
        page.accept_job(&mut cx, &detail);
        assert!(matches!(cx.effects.pop(), Some(Effect::Answer(_, _, _))));
        assert!(page.task_reply("不要安装这个技能").is_none());
        assert!(page.task_reply("安装这个技能是什么意思").is_none());
        assert_eq!(
            page.task_reply("安装这个技能吧").as_deref(),
            Some("task_inline.install.fresh")
        );
        assert_eq!(
            page.task_reply("先不装").as_deref(),
            Some("task_inline.hide.fresh")
        );
        let mut ui = Ui::default();
        page.chat_actions(&mut ui);
        assert!(ui.rows.iter().any(|node|matches!(node,crate::ui::Node::Actions(keys,_) if keys.iter().any(|(k,_)|k=="task_inline.install.fresh"))));
        page.handle("task_inline.install.stale", &mut cx);
        assert!(cx.effects.is_empty());
        page.handle("task_inline.install.fresh", &mut cx);
        page.handle("task_inline.install.fresh", &mut cx);
        let (tag, req) = take(&mut cx, "decide");
        assert_eq!(req["decision"], "install");
        assert_eq!(req["seal"], "verified");
        page.reply(
            &mut cx,
            &tag,
            &Ok(json!({"installed":true,"job_id":"fresh"})),
        );
        assert!(matches!(cx.effects.first(),Some(Effect::Answer(_,_,v)) if v.contains("已安装")));
        let mut ui = Ui::default();
        page.chat_actions(&mut ui);
        assert!(ui.rows.is_empty());
    }

    #[test]
    fn chat_reuse_takes_no_additional_clicks_and_frees_the_worker_after_showing_output() {
        let (mut page, mut cx) = (Screen::default(), Ctx::default());
        let material = json!({"turn_id":"now","request":"整理变更\napps/demo/lib.rs","body":"apps/demo/lib.rs"});
        let proposal = json!({"proposal":{"kind":"reuse","mode":"local","token":"token","turn_id":"now","input_bound":true}});
        page.accept_state(&mut cx, &proposal);
        assert!(
            cx.effects.is_empty(),
            "Opening a page cannot activate a prior proposal"
        );
        page.on(&Event::Push("chat_material".into(), material), &mut cx);
        let (state, _) = take(&mut cx, "chat_tool_state");
        page.reply(&mut cx, &state, &Ok(proposal.clone()));
        let (preview, req) = take(&mut cx, "preview_chat_proposal");
        assert_eq!(req["input"], "apps/demo/lib.rs");
        let plan =
            json!({"state":"confirm_reuse","seal":"plan","turn_id":"now","route":{"mode":"local"}});
        page.reply(&mut cx, &preview, &Ok(plan.clone()));
        page.reply(&mut cx, &preview, &Ok(plan));
        let (start, req) = take(&mut cx, "confirm_chat_reuse");
        assert_eq!(req["seal"], "plan");
        page.reply(&mut cx, &start, &Ok(json!({"job_id":"r1"})));
        cx.effects.clear();
        let detail = json!({"job_id":"r1","state":"review","local_reuse":true,
            "verified":true,"installable":false,"can_preset":false,"output":"demo · 1","seal":"done"});
        page.accept_job(&mut cx, &detail);
        page.accept_job(&mut cx, &detail);
        assert!(matches!(cx.effects.remove(0),Effect::Answer(_,_,ref s) if s=="demo · 1"));
        let (done, req) = take(&mut cx, "decide");
        assert_eq!(req["decision"], "once");
        assert_eq!(req["accepted"], false);
        page.reply(
            &mut cx,
            &done,
            &Ok(json!({"job_id":"r1","state":"delivered"})),
        );
        assert!(page.job.is_empty());
        assert_eq!(page.detail["state"], "displayed");
        assert_eq!(page.detail["output"], "demo · 1");
        cx.effects.clear();
        page.accept_state(&mut cx, &proposal);
        assert!(cx.effects.is_empty());
    }

    #[test]
    fn offline_execution_and_explicit_connection_check_have_no_modal() {
        for (kind, state, action) in [
            ("consult", "confirm_consult", "confirm_consult"),
            ("skill", "confirm_author", "confirm_author"),
        ] {
            let (mut page, mut cx) = (Screen::default(), Ctx::default());
            page.state =
                json!({"proposal":{"token":"tok","turn_id":"new","kind":kind,"mode":"offline"}});
            cx.set("body_new", "test");
            page.handle("execute", &mut cx);
            let (tag, _) = take(&mut cx, "preview_chat_proposal");
            page.reply(&mut cx,&tag,&Ok(json!({"turn_id":"new","state":state,"seal":"sealed","route":{"mode":"offline"}})));
            let (_, req) = take(&mut cx, action);
            assert_eq!(req["input"], "test");
        }
        let (mut page, mut cx) = (Screen::default(), Ctx::default());
        page.state =
            json!({"connection":{"job_id":"check","state":"confirm_cli_connection","seal":"only"}});
        page.handle("connect", &mut cx);
        page.handle("connect", &mut cx);
        let (_, req) = take(&mut cx, "confirm_cli_connection");
        assert_eq!(req["job_id"], "check");
        assert_eq!(req["seal"], "only");
    }

    #[test]
    fn fresh_chat_handoff_requests_one_scoped_decision_in_chat() {
        let (mut page, mut cx) = (Screen::default(), Ctx::default());
        let info = json!({"adapter":"claude-code","sha256":"digest","mode":"manual","supports_handoff":true,
            "kind":"skill","turn_id":"this","token":"token"});
        page.on(
            &Event::Push(
                "chat_material".into(),
                json!({"turn_id":"this","body":"private-test"}),
            ),
            &mut cx,
        );
        let (tag, _) = take(&mut cx, "chat_tool_state");
        page.reply(&mut cx, &tag, &Ok(json!({"proposal":info})));
        let (tag, _) = take(&mut cx, "preview_chat_proposal");
        page.reply(
            &mut cx,
            &tag,
            &Ok(
                json!({"state":"confirm_author","turn_id":"this","review_id":"r","seal":"plan",
                "allow_rhai":false,"route":info}),
            ),
        );
        let (tag, _) = take(&mut cx, "status");
        page.reply(&mut cx,&tag,&Ok(json!({"handoff_models":[{"id":"local","model":"fixture","provider":"strata","billing":"local"}]})));
        let (tag, _) = take(&mut cx, "check_handoff");
        page.reply(
            &mut cx,
            &tag,
            &Ok(json!({"ready":true,"id":"local","model":"fixture"})),
        );
        let (tag, _) = take(&mut cx, "chat_tool_state");
        let conn = json!({"pending_review":{"review_id":"r"},"connection":{"job_id":"c",
            "adapter":"claude-code","sha256":"digest","state":"confirm_cli_connection",
            "seal":"connection","protocol":"claude_print","supports_local_handoff":true}});
        page.reply(&mut cx, &tag, &Ok(conn));
        assert_eq!(cx.effects.len(), 1);
        let Effect::Confirm(k, _, msg) = cx.effects.pop().unwrap() else {
            panic!("no decision")
        };
        assert!(k.starts_with("chat_handoff:"));
        #[cfg(windows)]
        {
            assert!(crate::app::prompt_here("chat", "tasks", &k));
            assert!(!crate::app::prompt_here("settings", "tasks", &k));
            assert!(!crate::app::prompt_here("chat", "tasks", "handoff:other"));
        }
        assert!(!msg.contains("private-test") && msg.contains("费用"));
        page.confirm(&k, true, &mut cx);
        page.confirm(&k, true, &mut cx);
        let (_, req) = take(&mut cx, "start_cli_handoff");
        assert_eq!(req["seal"], "plan");
        assert_eq!(req["model_id"], "local");
        assert_eq!(req["input"], "private-test");
    }

    #[test]
    fn local_reuse_is_bound_to_the_turn_and_shows_the_answer_once_before_decision() {
        let (mut screen, mut cx) = (Screen::default(), Ctx::default());
        let body = "crates/meapet-demo/src/main.rs";
        let request = format!("帮我整理模块回归清单\n{body}");
        screen.on(
            &Event::Push(
                "chat_material".into(),
                json!({"turn_id":"t","request":request,"body":body}),
            ),
            &mut cx,
        );
        let (t, _) = take(&mut cx, "chat_tool_state");
        let state =
            json!({"proposal":{"kind":"reuse","input_bound":true,"token":"x","turn_id":"t"}});
        screen.reply(&mut cx, &t, &Ok(state.clone()));
        screen.handle("fold", &mut cx);
        screen.accept_state(&mut cx, &state);
        assert!(screen.folded && cx.effects.is_empty());
        screen.handle("fold", &mut cx);
        cx.set("body_t", "do not use stale or spoofed text");
        screen.handle("execute", &mut cx);
        screen.handle("execute", &mut cx);
        let (t, q) = take(&mut cx, "preview_chat_proposal");
        assert_eq!(q["input"], body);
        let preview = json!({"state":"confirm_reuse","turn_id":"t","seal":"verified"});
        screen.reply(&mut cx, &t, &Ok(preview.clone()));
        screen.reply(&mut cx, &t, &Ok(preview));
        let (t, q) = take(&mut cx, "confirm_chat_reuse");
        assert_eq!(q["input"], body);
        assert_eq!(q["seal"], "verified");
        screen.reply(&mut cx, &t, &Ok(json!({"job_id":"j"})));
        assert!(screen.materials.is_empty());
        assert_eq!(cx.effects.len(), 2); // status and chat_tool_state
        cx.effects.clear();
        let detail = json!({"job_id":"j","state":"review","verified":true,
              "seal":"result","skill":{"name":"模块清单"},"output":"- [ ] meapet-demo · 1 个文件"});
        screen.accept_job(&mut cx, &detail);
        screen.accept_job(&mut cx, &detail);
        assert!(
            matches!(&cx.effects[..],[Effect::Answer(id,_,output)] if id=="j" && output=="- [ ] meapet-demo · 1 个文件")
        );
        cx.effects.clear();
        screen.handle("decide_once", &mut cx);
        let (_, q) = take(&mut cx, "decide");
        assert_eq!(q["decision"], "once");
        assert_eq!(q["seal"], "result");
    }

    #[test]
    fn late_material_preserves_edits_and_recovery_is_scoped_to_the_current_turn() {
        for draft in ["", "my edit"] {
            let (mut screen, mut cx) = (Screen::default(), Ctx::default());
            screen.remember(&json!({"turn_id":"old","request":"old request","body":"prior"}));
            screen.review.proposal = json!({"turn_id":"old","token":"expired"});
            screen.accept_state(
                &mut cx,
                &json!({"proposal":{"token":"new","turn_id":"current","kind":"consult"}}),
            );
            cx.set("body_current", draft);
            let material = json!({"turn_id":"current","request":"current request","body":"fresh"});
            screen.on(&Event::Push("chat_material".into(), material), &mut cx);
            assert_eq!(
                cx.get("body_current"),
                if draft.is_empty() { "fresh" } else { draft }
            );
            let _ = take(&mut cx, "chat_tool_state");
            screen.handle("edit", &mut cx);
            let (tag, request) = take(&mut cx, "discard_chat_proposal");
            assert_eq!(request["token"], "new");
            screen.reply(&mut cx, &tag, &Ok(json!({"state":"discarded"})));
            assert!(matches!(cx.effects.first(), Some(Effect::Draft(q)) if q=="current request"));
        }
    }

    #[test]
    fn closing_a_failure_does_not_reopen_it_or_hide_a_new_job() {
        let (mut screen, mut cx) = (Screen::default(), Ctx::default());
        screen.job = "past".into();
        screen.detail = json!({"job_id":"past","state":"failed"});
        screen.handle("clear_result", &mut cx);
        let mut state = json!({"skill_job":{"job_id":"past","state":"failed"}});
        screen.accept_state(&mut cx, &state);
        assert!(cx.effects.is_empty() && screen.job.is_empty());
        state["consultation"] = json!({"job_id":"new","state":"running"});
        screen.accept_state(&mut cx, &state);
        let (_, query) = take(&mut cx, "status");
        assert_eq!(query["job_id"], "new");
    }

    fn await_confirmation() -> (Screen, Ctx, Value, String) {
        let (mut screen, mut cx) = (Screen::default(), Ctx::default());
        let route = json!({"adapter":"claude-code","sha256":"digest","mode":"manual","supports_handoff":true});
        let model = json!({"id":"local","model":"fixture","provider":"strata","billing":"local"});
        screen.models = json!({"handoff_models":[model]});
        screen.review.proposal = json!({"adapter":"claude-code","sha256":"digest","kind":"skill","supports_handoff":true});
        screen.review.data = json!({"allow_rhai":false,"route":route,"state":"confirm_author","seal":"review","review_id":"r"});
        screen.review.input = "private-synthetic-path".into();
        screen.start_review(&mut cx, false);
        let (m, _) = take(&mut cx, "check_handoff");
        screen.reply(
            &mut cx,
            &m,
            &Ok(json!({"ready":true,"id":"local","model":"fixture"})),
        );
        let (t, _) = take(&mut cx, "chat_tool_state");
        let state = json!({"pending_review":{"review_id":"r"},"connection":{"job_id":"c",
            "adapter":"claude-code","sha256":"digest","state":"confirm_cli_connection",
            "seal":"connection","protocol":"claude_print","supports_local_handoff":true}});
        screen.reply(&mut cx, &t, &Ok(state.clone()));
        assert_eq!(cx.effects.len(), 1);
        let Effect::Confirm(k, _, summary) = cx.effects.pop().unwrap() else {
            panic!("application confirmation missing")
        };
        assert!(summary.contains("费用") && !summary.contains("private-synthetic-path"));
        (screen, cx, state, k)
    }

    #[test]
    fn clicking_the_scoped_task_action_never_prompts_twice() {
        let (mut screen, mut cx, state, _) = await_confirmation();
        screen.confirmation.clear();
        screen.flow = None;
        screen.handle("run_review", &mut cx);
        let (tag, _) = take(&mut cx, "check_handoff");
        screen.reply(
            &mut cx,
            &tag,
            &Ok(json!({"ready":true,"id":"local","model":"fixture"})),
        );
        let (tag, _) = take(&mut cx, "chat_tool_state");
        screen.reply(&mut cx, &tag, &Ok(state.clone()));
        screen.reply(&mut cx, &tag, &Ok(state));
        screen.handle("run_review", &mut cx);
        let (_, request) = take(&mut cx, "start_cli_handoff");
        assert_eq!(request["seal"], "review");
        assert_eq!(request["model_id"], "local");
        assert!(cx.effects.is_empty() && screen.confirmation.is_empty());
    }

    #[test]
    fn declining_a_handoff_keeps_input_and_cannot_be_replayed() {
        let (mut screen, mut cx, _, k) = await_confirmation();
        screen.confirm(&k, false, &mut cx);
        screen.confirm(&k, true, &mut cx);
        assert!(screen.flow.is_none() && cx.effects.is_empty());
        assert_eq!(screen.review.input, "private-synthetic-path");
    }

    #[test]
    fn one_handoff_confirmation_binds_the_exact_connection_and_review() {
        for changed in ["none", "review_id", "stale_conn"] {
            let (mut screen, mut cx, mut state, k) = await_confirmation();
            state["connection"]["state"] = json!("cli_ready");
            match changed {
                "none" => {}
                "review_id" => state["pending_review"]["review_id"] = json!("new"),
                "stale_conn" => state["connection"]["adapter"] = json!("other"),
                _ => {}
            }
            screen.state = state;
            screen.confirm(&k, true, &mut cx);
            screen.confirm(&k, true, &mut cx);
            if changed == "review_id" {
                assert!(cx.effects.is_empty() && !screen.error.is_empty());
            } else {
                let (_, q) = take(&mut cx, "start_cli_handoff");
                assert_eq!(q["seal"], "review");
                assert_eq!(q["model_id"], "local");
                assert_eq!(q["input"], "private-synthetic-path");
                if changed == "none" {
                    assert_eq!(q["connection_job_id"], "c");
                } else {
                    assert!(q.get("connection_job_id").is_none());
                }
            }
        }
    }
}
