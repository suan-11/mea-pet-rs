//! Chat eligibility and execution are separate. The one switch applies to the
//! exact enabled connector digest; it never starts a CLI or grants a new scope.
use crate::ui::{Ctx, Event, Page, Ui};
use meapet_protocol::PanelCommand;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::time::{Duration, Instant};

// Exists only after the owner presses the named tool's "start and check"
// button. A reload, a stale listing or a different job cannot start a CLI.
struct Check {
    id: String,
    sha: String,
    job: String,
    until: Instant,
    launched: bool,
}

#[derive(Default)]
pub struct Screen {
    epoch: u64,
    target: String,
    entries: Option<Vec<Value>>,
    descriptions: HashMap<String, Value>,
    labels: HashMap<String, String>,
    state: Value,
    changing: String,
    expected: Option<(String, String, bool)>,
    check: Option<Check>,
    check_seq: u64,
    error: String,
    note: String,
}

fn usable(plugin: &Value, desc: &Value) -> bool {
    plugin["enabled"] == true
        && plugin["kind"] == "cli"
        && plugin["id"].is_string()
        && desc["id"] == plugin["id"]
        && plugin["sha256"].as_str().is_some_and(|s| s.len() == 64)
        && desc["sha256"] == plugin["sha256"]
}

fn grant(state: &Value, id: &str, sha: &str) -> Option<bool> {
    let access = state["access"].as_object()?;
    match access.get(id) {
        None => Some(false),
        Some(v) if v["sha256"] == sha => Some(true),
        _ => None,
    }
}

fn setting(plugin: &Value, desc: &Value, enabled: bool) -> Option<Value> {
    usable(plugin,desc).then(||json!({
        "action":"set_chat_tool_enabled","id":plugin["id"],"sha256":plugin["sha256"],"enabled":enabled
    }))
}

impl Screen {
    fn refresh(&mut self, cx: &mut Ctx) {
        if !self.changing.is_empty() {
            return;
        }
        self.epoch += 1;
        self.state = Value::Null;
        self.entries = None;
        self.descriptions.clear();
        self.labels.clear();
        self.error.clear();
        // Never let a checkbox cached for an earlier plugin version win over
        // the authoritative access map after a reload.
        cx.clear_form();
        let n = self.epoch;
        cx.request(
            &format!("plugins_{n}"),
            PanelCommand::ManagePlugin {
                action: "list".into(),
                plugin_id: String::new(),
                package: String::new(),
            },
        );
        cx.skill(&format!("state_{n}"), json!({"action":"chat_tool_state"}));
        cx.skill(&format!("labels_{n}"), json!({"action":"list"}));
    }
    fn name<'a>(&'a self, id: &'a str) -> &'a str {
        self.labels.get(id).map(String::as_str).unwrap_or(id)
    }
    fn act(&mut self, op: &str, cx: &mut Ctx) {
        if self.check.is_some() {
            if op == "cancel_check" {
                self.stop_check(cx);
            }
            return;
        }
        if op == "refresh" {
            self.refresh(cx);
            return;
        }
        if op == "plugins" {
            cx.go("plugins", "connectors");
            return;
        }
        if op == "tasks" {
            cx.go("tasks", "");
            return;
        }
        let Some((verb, id)) = op.split_once('_') else {
            return;
        };
        if verb == "plugin" {
            cx.go("plugins", id);
            return;
        }
        if !self.changing.is_empty() {
            return;
        }
        let Some(row) = self.entries.iter().flatten().find(|p| p["id"] == id) else {
            return;
        };
        let Some(descr) = self.descriptions.get(id).filter(|d| usable(row, d)) else {
            return;
        };
        let Some(sha) = row["sha256"].as_str() else {
            return;
        };
        let Some(current) = grant(&self.state, id, sha) else {
            return;
        };
        let request = match verb {
            "switch" => {
                let next = cx.checked(op);
                if next == current {
                    return;
                }
                self.expected = Some((id.to_string(), sha.to_string(), next));
                let Some(v) = setting(row, descr, next) else {
                    return;
                };
                v
            }
            "check" if current && descr["supports_connection_check"] == true => {
                self.check = Some(Check {
                    id: id.to_owned(),
                    sha: sha.to_owned(),
                    job: String::new(),
                    until: Instant::now() + Duration::from_secs(45),
                    launched: true,
                });
                json!({"action":"check_cli_connection","id":id,"sha256":sha})
            }
            "revoke" => json!({"action":"revoke_cli_automation","id":id}),
            _ => return,
        };
        self.note.clear();
        self.error.clear();
        self.changing = format!("change_{}_{}", self.epoch, verb);
        cx.skill(&self.changing, request);
    }

    fn stop_check(&mut self, cx: &mut Ctx) {
        if let Some(check) = self.check.take() {
            if !check.job.is_empty() {
                cx.skill(
                    "stop_probe",
                    json!({"action":"cancel_cli_connection","job_id":check.job}),
                );
            }
            self.changing.clear();
            self.note = "已停止这次检查。".into();
            self.refresh(cx);
        }
    }

    fn check_reply(&mut self, reply: &Result<Value, String>, cx: &mut Ctx) {
        let Some(mut check) = self.check.take() else {
            return;
        };
        let Some(v) = reply.as_ref().ok() else {
            self.note = "检查没有完成，请在任务页查看状态。".into();
            self.refresh(cx);
            return;
        };
        let (c, access) = if v["connection"].is_object() {
            (&v["connection"], v)
        } else {
            (v, &self.state)
        };
        let id = c["job_id"].as_str().unwrap_or_default();
        if id.is_empty()
            || (!check.job.is_empty() && check.job != id)
            || c["adapter"] != check.id
            || c["sha256"] != check.sha
            || grant(access, &check.id, &check.sha) != Some(true)
            || c["profile"] != "temporary"
        {
            self.note = "工具或检查任务已变化，这次检查已停止。".into();
            self.refresh(cx);
            return;
        }
        check.job = id.into();
        if check.until <= Instant::now() {
            self.check = Some(check);
            self.stop_check(cx);
            self.note = "检查超时，没有重试。".into();
            return;
        }
        self.note = crate::tasks::connection_note(c).into();
        match c["state"].as_str() {
            Some("checking" | "running") => self.check = Some(check),
            Some("confirm_cli_connection")
                if !check.launched && c["seal"].as_str().is_some_and(|s| !s.is_empty()) =>
            {
                check.launched = true;
                self.check = Some(check);
                self.check_seq += 1;
                self.changing = format!("probe_{}", self.check_seq);
                cx.skill(&self.changing,json!({"action":"confirm_cli_connection","job_id":id,"seal":c["seal"],"approved":true}));
            }
            _ => self.refresh(cx),
        }
    }

    fn receive(&mut self, tag: &str, result: &Result<Value, String>, cx: &mut Ctx) {
        if !self.changing.is_empty() && tag == self.changing {
            self.changing.clear();
            if self.check.is_some() {
                self.check_reply(result, cx);
                return;
            }
            self.refresh(cx);
            match result {
                Err(_) => {
                    self.expected = None;
                    self.note = if tag.ends_with("_check") {
                        "未能开始核对。请检查连接器状态和仅本机规则。"
                    } else {
                        "未能应用更改，已重读当前设置。"
                    }
                    .into();
                }
                Ok(_) if tag.ends_with("_revoke") => self.note = "已撤销限次授权。".into(),
                _ => {}
            }
            return;
        }
        let n = self.epoch;
        let v = result.as_ref().ok();
        if tag == format!("plugins_{n}") {
            let Some(rows) = v.and_then(|s| s["plugins"].as_array()) else {
                self.error = "暂时读不到插件清单，连接桌宠后请刷新。".into();
                return;
            };
            let mut rows = rows
                .iter()
                .filter(|p| p["kind"] == "cli" && p["id"].is_string())
                .cloned()
                .collect::<Vec<_>>();
            rows.sort_by_key(|p| p["id"] != self.target);
            for row in &rows {
                if row["enabled"] == true {
                    let Some(id) = row["id"].as_str() else {
                        continue;
                    };
                    cx.skill(
                        &format!("desc_{n}_{id}"),
                        json!({"action":"describe_chat_tool","id":id}),
                    );
                }
            }
            self.entries = Some(rows);
        } else if tag == format!("state_{n}") {
            self.state = v.cloned().unwrap_or_default();
            if !self.state["access"].is_object() {
                self.error = "暂时读不到聊天开关，请刷新。".into();
            }
            if let Some((id, sha, want)) = self.expected.take() {
                self.note = match grant(&self.state, &id, &sha) {
                    Some(got) if got == want && got => "已开启，聊天时会按需选择。",
                    Some(got) if got == want => "已关闭，聊天时不会再选择此工具。",
                    _ => "状态已变化，请核对当前开关。",
                }
                .into();
            }
        } else if tag == format!("labels_{n}") {
            if let Some(list) = v.and_then(|v| v["harness_templates"].as_array()) {
                for row in list {
                    if let (Some(id), Some(label)) = (row["id"].as_str(), row["label"].as_str()) {
                        self.labels.insert(id.to_owned(), label.to_owned());
                    }
                }
            }
        } else if let Some(id) = tag.strip_prefix(&format!("desc_{n}_")) {
            self.descriptions
                .insert(id.into(), v.cloned().unwrap_or_default());
        }
    }
}

impl Page for Screen {
    fn render(&self, ui: &mut Ui) {
        if let Some(check) = &self.check {
            ui.progress(&format!("正在检查 {}…", self.name(&check.id)));
            ui.muted(&self.note);
            if !check.job.is_empty() {
                ui.button("cancel_check", "停止检查");
            }
            return;
        }
        ui.text("开启后，Mea 可以在聊天中按需直接调用该工具，无需逐次审批。也可以在插件页的模型连接器行中直接开关。");
        ui.actions(&[
            ("plugins", "管理连接器"),
            ("tasks", "查看任务"),
            ("refresh", "刷新"),
        ]);
        if !self.error.is_empty() {
            ui.warn(&self.error);
        }
        if !self.note.is_empty() {
            ui.muted(&self.note);
        }
        if !self.changing.is_empty() {
            ui.progress("正在应用更改…");
            return;
        }
        let Some(rows) = &self.entries else {
            if self.error.is_empty() {
                ui.progress("正在读取已接入的工具…");
            }
            return;
        };
        if rows.is_empty() {
            ui.muted("目前没有已接入的工具。可以在插件页添加连接器。");
            return;
        }
        for row in rows {
            let Some(id) = row["id"].as_str() else {
                continue;
            };
            let name = self.name(id);
            ui.divider();
            let go = format!("plugin_{id}");
            if row["enabled"] != true {
                ui.pair(name, "尚未启用");
                ui.button(&go, "去插件页查看");
                continue;
            }
            let Some(desc) = self.descriptions.get(id) else {
                ui.pair(name, "正在核对本机版本…");
                continue;
            };
            let Some(current) = grant(&self.state, id, row["sha256"].as_str().unwrap_or_default())
                .filter(|_| usable(row, desc))
            else {
                ui.pair(name, "当前版本或权限尚未核实");
                ui.button(&go, "检查插件");
                continue;
            };
            ui.check(&format!("switch_{id}"), name, current);
            ui.muted(if desc["supports_handoff"] == true {
                "可配合本机模型生成技能并自动取回验收。安装和登录状态需另行核对。"
            } else if desc["mode"] == "manual" {
                "只支持手动交接，无法自行派发。"
            } else if desc["status"] == "bound" {
                "已绑定隔离程序，可按已核对的用途处理粘贴的文字。"
            } else {
                "本机程序尚未绑定或不兼容。"
            });
            if self.state["connection"]["adapter"] == id
                && self.state["connection"]["sha256"] == row["sha256"]
            {
                ui.muted(crate::tasks::connection_note(&self.state["connection"]));
            }
            if self.state["automatic"]
                .as_array()
                .is_some_and(|a| a.iter().any(|v| v["adapter"] == id))
            {
                ui.button(&format!("revoke_{id}"), "撤销限次授权");
            }
            if current && desc["supports_connection_check"] == true {
                ui.muted("检查会临时启动这个程序，可能联网，不传聊天和任务。");
                ui.actions(&[
                    (&format!("check_{id}"), "启动并检查一次"),
                    (&go, "查看插件"),
                ]);
            } else {
                ui.button(&go, "查看插件");
            }
        }
    }
    fn on(&mut self, event: &Event, cx: &mut Ctx) {
        match event {
            Event::Open(target) => {
                self.target = target.clone();
                if self.check.is_none() {
                    self.refresh(cx);
                }
            }
            Event::Tick if self.check.is_some() && self.changing.is_empty() => {
                self.check_seq += 1;
                self.changing = format!("probe_{}", self.check_seq);
                cx.skill(&self.changing, json!({"action":"chat_tool_state"}));
            }
            Event::Action(k) => {
                self.act(k, cx);
                cx.redraw();
            }
            Event::Reply(tag, result) => {
                self.receive(tag, result, cx);
                cx.redraw();
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn check_is_one_owner_action_for_one_unchanged_enabled_program() {
        use crate::ui::Effect;
        let hash = "1".repeat(64);
        let row = json!({"kind":"cli","id":"sample","enabled":true,"sha256":hash,"supports_connection_check":true});
        let active = json!({"access":{"sample":{"sha256":hash}}});
        for scenario in [
            "ok",
            "cancel",
            "unplugged",
            "changed",
            "other_job",
            "disabled",
            "non_temporary",
        ] {
            let (mut page, mut cx) = (Screen::default(), Ctx::default());
            page.entries = Some(vec![row.clone()]);
            page.descriptions.insert("sample".into(), row.clone());
            page.state = active.clone();
            page.act("check_sample", &mut cx);
            page.act("check_sample", &mut cx);
            assert_eq!(cx.effects.len(), 1);
            let Some(Effect::Request(tag, PanelCommand::SkillTask { request })) = cx.effects.pop()
            else {
                panic!()
            };
            assert_eq!(request["action"], "check_cli_connection");
            let preview = json!({"state":"running","job_id":"A","profile":"temporary","adapter":"sample","sha256":hash});
            page.receive(&tag, &Ok(preview.clone()), &mut cx);
            assert!(cx.effects.is_empty());
            if scenario == "cancel" {
                page.act("cancel_check", &mut cx);
                assert!(
                    matches!(&cx.effects[0],Effect::Request(_,PanelCommand::SkillTask{request}) if request["action"]=="cancel_cli_connection")
                );
                continue;
            }
            page.on(&Event::Tick, &mut cx);
            let Some(Effect::Request(tag, _)) = cx.effects.pop() else {
                panic!()
            };
            let mut state = active.clone();
            state["connection"] = preview;
            state["connection"]["state"] = json!("cli_ready");
            match scenario {
                "unplugged" => state["connection"] = Value::Null,
                "changed" => state["connection"]["sha256"] = json!("2".repeat(64)),
                "other_job" => state["connection"]["job_id"] = json!("B"),
                "disabled" => state["access"] = json!({}),
                "non_temporary" => state["connection"]["profile"] = json!("daily"),
                _ => {}
            }
            page.receive(&tag, &Ok(state.clone()), &mut cx);
            // Single-step check_cli_connection finishes without a confirm_cli_connection seal.
            assert!(
                !cx.effects.iter().any(|e| matches!(e, Effect::Request(_, PanelCommand::SkillTask { request }) if request["action"] == "confirm_cli_connection")),
                "{scenario}"
            );
            assert_eq!(page.note.contains("已停止"), scenario != "ok", "{scenario}");
        }
    }
    #[test]
    fn switch_requires_host_identity_and_never_includes_execution() {
        let digest = "7".repeat(64);
        let mut p = json!({"id":"example","enabled":true,"sha256":digest,"kind":"cli"});
        let mut d = p.clone();
        let v = setting(&p, &d, false).unwrap();
        assert_eq!(
            v,
            json!({"action":"set_chat_tool_enabled","id":"example","sha256":digest,"enabled":false})
        );
        d["sha256"] = json!("8".repeat(64));
        assert!(setting(&p, &d, true).is_none());
        p["enabled"] = json!(false);
        assert!(setting(&p, &p, true).is_none());
        assert_eq!(grant(&json!({}), "example", &digest), None);
        assert_eq!(
            grant(&json!({"access":{}}), "example", &digest),
            Some(false)
        );
    }
}
