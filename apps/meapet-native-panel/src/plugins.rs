//! Host-owned plugin registry. Discovery reads the catalogue only; detection,
//! activation and updates are separate, user-initiated and digest-bound.
use crate::ui::{Ctx, Event, Page, Ui};
use meapet_protocol::PanelCommand;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::Read;
use std::sync::mpsc::{self, Receiver, TryRecvError};

#[derive(Default, PartialEq)]
enum Filter {
    #[default]
    All,
    Connectors,
    Bridges,
    Appearance,
}

struct Pending {
    tag: String,
    operation: String,
    id: String,
}

struct Approval {
    id: String,
    digest: String,
    package: String,
    action: &'static str,
}

#[derive(Default)]
pub struct Screen {
    sequence: u64,
    pending: Option<Pending>,
    approval: Option<Approval>,
    file: Option<(String, Receiver<Result<String, &'static str>>)>,
    filter: Filter,
    category: String,
    templates_open: bool,
    query: String,
    from_tools: bool,
    bridge: Value,
    plugin_list: Vec<Value>,
    loaded: bool,
    updates: Vec<Value>,
    templates: Vec<Value>,
    inventory_tag: String,
    inventory_failed: bool,
    chat_state: Value,
    chat_state_tag: String,
    inspected: HashMap<String, Value>,
    expanded: String,
    parameters_for: String,
    online: bool,
    notice: String,
    error: bool,
}

fn text(v: &Value) -> &str {
    v.as_str().unwrap_or_default()
}
fn digest_ok(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|c| c.is_ascii_hexdigit())
}
// Win32 word wrapping does not split a long run of hexadecimal digits.
// Keep the original digest intact for the host, grouping only the display.
fn display_digest(s: &str) -> String {
    if !digest_ok(s) {
        return "未能核对".into();
    }
    (0..64)
        .step_by(8)
        .map(|i| &s[i..i + 8])
        .collect::<Vec<_>>()
        .join(" ")
}
fn kind(item: &Value) -> &'static str {
    match text(&item["kind"]) {
        "cli" => "模型连接器",
        "voice" => "语音",
        "appearance" => "形象",
        "interaction" => "互动",
        "growth" => "养成",
        "model" => "对话模型",
        _ => "插件",
    }
}

fn package_from_file(path: &str) -> Result<String, &'static str> {
    let file =
        std::fs::File::open(path).map_err(|_| "无法打开文件，请选择可读取的本地插件文件。")?;
    if !file.metadata().is_ok_and(|m| m.is_file()) {
        return Err("请选择普通插件文件。");
    }
    let mut data = Vec::new();
    file.take(65537)
        .read_to_end(&mut data)
        .map_err(|_| "未能读取插件文件，请重新选择。")?;
    if data.len() > 65536 {
        return Err("插件包不能超过 64 KiB。");
    }
    String::from_utf8(data).map_err(|_| "插件包需要使用 UTF-8 编码。")
}

fn safe_error(action: &str, error: &str) -> &'static str {
    if error.contains("SHA-256")
        || error.contains("checksum")
        || error.contains("变更")
        || error.contains("变化")
    {
        "版本或文件摘要不符。请刷新并重新核对后再试。"
    } else if error.contains("newer") {
        "更新包的版本必须高于当前版本。"
    } else if error.contains("type cannot change") || error.contains("id mismatch") {
        "请选择标识和类型与当前插件一致的更新包。"
    } else if error.contains("UNIQUE") {
        "该插件已经安装，请从它的详情中更新。"
    } else {
        match action {
            "list" => "无法读取插件清单，请确认桌宠已连接后刷新。",
            "inspect" => "未能检查本机入口，请刷新连接器清单后重试。",
            "online" => "在线更新未完成，请检查下载地址、版本和可信摘要。",
            "install" | "update" => "无法导入插件，请核对文件格式、类型和版本。",
            "approve_cli" | "install_cli_template" => {
                "无法核对此版本，请刷新后重新检查连接器参数。"
            }
            _ => "操作未完成，请刷新插件清单后重试。",
        }
    }
}

fn show_rules(ui: &mut Ui, rules: &Value, digest: &str) {
    // CliSpec::preview contains validated public arguments, not credentials or task input.
    let args = |key: &str| {
        rules[key]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(" ")
    };
    ui.pair("程序", &args("detect"));
    ui.pair(
        "声明的运行方式",
        match text(&rules["mode"]) {
            "manual" => "外部交接，第三方可能联网或计费",
            "offline" => "绑定本机隔离程序",
            _ => "未声明",
        },
    );
    let purposes = rules["consult"]["purposes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|value| match text(value) {
            "review" => Some("审阅"),
            "diagnose" => Some("诊断"),
            "plan" => Some("规划"),
            "explain" => Some("解释"),
            "ask" => Some("问答"),
            _ => None,
        })
        .collect::<Vec<_>>();
    if !purposes.is_empty() {
        ui.pair("可接收的用途", &purposes.join("、"));
    }
    ui.pair("启动参数", &args("launch"));
    if rules["resume"].is_array() {
        ui.pair("恢复会话", &args("resume"));
    }
    if let Some(flag) = rules["model_flag"].as_str() {
        ui.pair("模型参数", flag);
    }
    ui.pair(
        "输入方式",
        match text(&rules["input"]) {
            "stdin" => "标准输入",
            "argument" => "命令参数",
            _ => "未声明",
        },
    );
    ui.pair(
        "输出格式",
        match text(&rules["output"]["format"]) {
            "text" => "纯文本",
            "json" => "JSON",
            "jsonl" => "逐行 JSON",
            "acp" => "ACP",
            _ => "未声明",
        },
    );
    if let Some(n) = rules["timeout_ms"].as_u64() {
        ui.pair("超时", &format!("{n} 毫秒"));
    }
    if let Some(n) = rules["tests_passed"].as_u64() {
        ui.pair("解析样例", &format!("已通过 {n} 个"));
    }
    ui.pair("SHA-256", &display_digest(digest));
}

impl Screen {
    fn tell(&mut self, message: &str, error: bool) {
        self.notice = message.to_owned();
        self.error = error;
    }
    fn plugin(&self, id: &str) -> Option<&Value> {
        self.plugin_list.iter().find(|p| p["id"] == id)
    }
    fn start(&mut self, action: &str, id: &str, package: &str, cx: &mut Ctx) {
        if self.pending.is_some() {
            return;
        }
        self.sequence += 1;
        let tag = format!("plugin_{}", self.sequence);
        self.notice.clear();
        if action == "inspect" {
            cx.skill(
                &tag,
                json!({"action":"inspect_harness","id":id,"approved":true}),
            );
        } else if action == "set_chat_tool_enabled" {
            if let Ok(req) = serde_json::from_str::<Value>(package) {
                cx.skill(&tag, req);
            } else {
                return;
            }
        } else {
            cx.request(
                &tag,
                PanelCommand::ManagePlugin {
                    action: action.into(),
                    plugin_id: id.into(),
                    package: package.into(),
                },
            );
        }
        self.pending = Some(Pending {
            tag,
            operation: action.into(),
            id: id.into(),
        });
    }
    fn refresh(&mut self, cx: &mut Ctx) {
        if self.pending.is_some() || self.file.is_some() {
            return;
        }
        self.start("list", "", "", cx);
        self.inspected.clear();
        self.inventory_failed = false;
        self.inventory_tag = format!("templates_{}", self.sequence);
        // Keep the last list visible while revalidating. Inspections are
        // cleared above, so no stale template can be approved from the view.
        cx.skill(&self.inventory_tag, json!({"action":"list"}));
        self.chat_state_tag = format!("chat_state_{}", self.sequence);
        cx.skill(&self.chat_state_tag, json!({"action":"chat_tool_state"}));
    }
    fn chat_enabled(&self, id: &str, sha: &str) -> Option<bool> {
        let access = self.chat_state["access"].as_object()?;
        match access.get(id) {
            None => Some(false),
            Some(v) if v["sha256"] == sha => Some(true),
            _ => None,
        }
    }
    fn handle_reply(&mut self, tag: &str, result: &Result<Value, String>, cx: &mut Ctx) {
        if tag == self.chat_state_tag {
            self.chat_state = result.as_ref().cloned().unwrap_or_default();
            self.chat_state_tag.clear();
            return;
        }
        if tag == self.inventory_tag {
            let rows = result
                .as_ref()
                .ok()
                .and_then(|v| v["harness_templates"].as_array());
            self.templates = rows.cloned().unwrap_or_default();
            self.inventory_failed = rows.is_none();
            self.inventory_tag.clear();
            return;
        }
        if !self.pending.as_ref().is_some_and(|p| p.tag == tag) {
            return;
        }
        let Some(pending) = self.pending.take() else {
            return;
        };
        let id = &pending.id;
        let action = pending.operation.as_str();
        let data = match result {
            Ok(value) => value,
            Err(message) => {
                if action == "list" {
                    self.loaded = false;
                    self.plugin_list.clear();
                }
                if action.starts_with("bridge_") {
                    self.tell("未能应用开关，请在消息接入设置里检查已开启的通道。", true);
                    self.expanded = "@onebot".into();
                } else {
                    self.tell(safe_error(action, message), true);
                }
                return;
            }
        };
        if data["onebot_chat"].is_object() {
            self.bridge = data["onebot_chat"].clone();
        }
        if matches!(action, "bridge_enable" | "bridge_disable") {
            if self.bridge["enabled"].as_bool() != Some(action == "bridge_enable") {
                self.tell("开关没有生效，请刷新后检查消息接入。", true);
            } else {
                self.expanded = "@onebot".into();
            }
            return;
        }
        if action == "set_chat_tool_enabled" {
            self.sequence += 1;
            self.chat_state_tag = format!("chat_state_{}", self.sequence);
            cx.skill(&self.chat_state_tag, json!({"action":"chat_tool_state"}));
            self.tell("聊天调用开关已更新。", false);
            return;
        }
        if action == "inspect" {
            if data["id"] == id.as_str() && matches!(text(&data["state"]), "detected" | "not_found")
            {
                self.inspected.insert(id.clone(), data.clone());
                self.expanded = id.clone();
                self.online = false;
                cx.focus(&format!("inspect_{id}"));
            } else {
                self.tell(safe_error(action, ""), true);
            }
            return;
        }
        let Some(rows) = data["plugins"].as_array() else {
            self.loaded = false;
            self.tell(safe_error("list", ""), true);
            return;
        };
        self.loaded = true;
        if action == "install" {
            self.filter = Filter::All;
            self.expanded = rows
                .iter()
                .filter_map(|p| p["id"].as_str())
                .find(|id| self.plugin(id).is_none())
                .unwrap_or_default()
                .into();
        }
        self.plugin_list.clone_from(rows);
        self.updates = data["updates"].as_array().cloned().unwrap_or_default();
        if action == "check" {
            let count = self
                .updates
                .iter()
                .filter(|u| u["candidate"].is_object())
                .count();
            self.tell(
                &format!(
                    "可更新 {count} 个，未通过检查 {} 个。",
                    self.updates.len() - count
                ),
                false,
            );
        } else if action != "list" {
            self.parameters_for.clear();
            if action == "online" {
                cx.reset(&format!("url_{id}"));
                cx.reset(&format!("sha_{id}"));
            }
            self.online = false;
            self.inspected.remove(id);
            if action == "remove" {
                self.expanded.clear();
            }
            if action == "install_cli_template" {
                self.expanded = id.clone();
            }
            let updated_cli = self.plugin(id).is_some_and(|p| p["kind"] == "cli");
            let installed_cli = self
                .plugin(&self.expanded)
                .is_some_and(|p| p["kind"] == "cli");
            let msg = match action {
                "install_cli_template" => "连接器已启用。",
                "install" if installed_cli => "连接器已添加。",
                "approve_cli" => "连接器已启用。",
                "remove" => "已卸载插件及其回滚副本。",
                "rollback" => "已回滚到上一版本。",
                "update" | "online" | "apply_update" if updated_cli => "连接器已更新。",
                "update" | "online" | "apply_update" => "插件已更新。",
                "install" => "插件已安装。",
                "disable" => "插件已停用。",
                "enable" => "插件已启用。",
                _ => "插件设置已更新。",
            };
            self.tell(msg, false);
        }
        if let Some(item) = self.plugin(&self.expanded) {
            self.category = category(item).to_owned();
            cx.focus(&format!("open_{}", self.expanded));
        }
    }
}

impl Screen {
    fn render_plugin(&self, ui: &mut Ui, p: &Value) {
        let id = text(&p["id"]);
        let enabled = p["enabled"] == true;
        let cli = p["kind"] == "cli";
        let label = self
            .templates
            .iter()
            .find(|h| h["id"] == id)
            .and_then(|h| h["label"].as_str())
            .unwrap_or(id);
        let open = self.expanded == id;
        let action = if open { "收起" } else { "管理" };
        let detail = match text(&p["kind"]) {
            "cli" if !enabled => "启用后，Mea 可以在聊天中使用。",
            "cli" => "可在聊天中调用。",
            "interaction" if p["preferred"] == true => "优先使用这个插件提供的互动回应。",
            "interaction" => "为桌宠的点击互动提供回应。",
            "appearance" => "更换桌宠的显示形象。",
            "voice" => "为语音播报提供声音设置。",
            "model" => "为对话提供模型配置。",
            "growth" => "调整好感度规则。",
            _ => "查看这个插件的版本和更新选项。",
        };
        let info = format!("{} · {}　{}", kind(p), text(&p["version"]), detail);
        let key = format!("open_{id}");
        let toggle = format!("toggle_{id}");
        let mut actions = vec![(key.as_str(), action)];
        actions.push((toggle.as_str(), if enabled { "停用" } else { "启用" }));
        ui.entry(
            label,
            &info,
            if enabled { "已启用" } else { "已停用" },
            &actions,
        );
        if cli && enabled {
            let digest = text(&p["sha256"]);
            if digest_ok(digest) {
                if let Some(chat_on) = self.chat_enabled(id, digest) {
                    ui.check(&format!("chat_{id}"), "允许在聊天中调用此连接器", chat_on);
                }
            }
        }
        if let Some(update) = self.updates.iter().find(|u| u["id"] == id) {
            let next = &update["candidate"];
            if next.is_object() && digest_ok(text(&next["sha256"])) {
                ui.pair("更新包摘要", &display_digest(text(&next["sha256"])));
                ui.button(
                    &format!("apply_{id}"),
                    &format!("更新到 {}", text(&next["version"])),
                );
            } else {
                ui.warn("更新包未通过检查，请核对版本和来源。");
            }
        }
        if !open {
            return;
        }
        if cli {
            let digest = text(&p["sha256"]);
            if p["cli"].is_object() && digest_ok(digest) {
                let show = self.parameters_for == id;
                ui.button(
                    &format!("params_{id}"),
                    if show { "收起参数" } else { "启动参数" },
                );
                if show {
                    show_rules(ui, &p["cli"], digest);
                }
            } else {
                ui.warn("连接器未通过校验，请重新安装。");
            }
        } else if p["kind"] == "interaction" {
            ui.button(
                &format!("priority_{id}"),
                if p["preferred"] == true {
                    "恢复默认优先级"
                } else {
                    "优先使用此插件"
                },
            );
        }
        let local = format!("file_{id}");
        let rollback = format!("rollback_{id}");
        let mut versions = vec![(local.as_str(), "从文件更新"), ("online", "在线更新")];
        let previous = p["previous"].as_str().map(|v| format!("回滚到 {v}"));
        if let Some(label) = previous.as_deref() {
            versions.push((rollback.as_str(), label));
        }
        ui.entry(
            "版本管理",
            "从本机文件或可信下载地址更新这个插件。",
            "",
            &versions,
        );
        if self.online {
            ui.input(&format!("url_{id}"), "插件的 HTTPS 下载地址", "");
            ui.input(&format!("sha_{id}"), "可信来源提供的 SHA-256 摘要", "");
            ui.actions(&[("download", "校验并更新"), ("hideurl", "收起")]);
        }
        ui.entry(
            "移除插件",
            "将同时删除回滚副本，保留原始安装文件。",
            "",
            &[(&format!("remove_{id}"), "卸载")],
        );
    }

    fn render_templates(&self, ui: &mut Ui) {
        if self.inventory_failed {
            ui.warn("无法读取连接器模板，请刷新后重试。");
            return;
        }
        if !self.inventory_tag.is_empty() && self.templates.is_empty() {
            ui.progress("正在读取连接器模板…");
            return;
        }
        ui.muted("检查入口只查找本机程序，不会启动或登录。");
        let mut any = false;
        for h in &self.templates {
            let id = text(&h["id"]);
            if !self.candidate(h) {
                continue;
            }
            any = true;
            let info = self.inspected.get(id);
            let state = match info.map(|r| text(&r["state"])) {
                Some("detected") => "发现入口 · 未验证登录",
                Some("not_found") => "未发现本机入口",
                _ => "未检测",
            };
            let detail = if h["supports_connection_check"] == true {
                "在聊天中发送消息并取回回复。"
            } else {
                "支持手动交接。"
            };
            let inspect = format!("inspect_{id}");
            let add = format!("template_{id}");
            let mut actions = vec![(
                inspect.as_str(),
                if info.is_none() {
                    "检查入口"
                } else {
                    "重新检查"
                },
            )];
            if digest_ok(text(&h["sha256"])) || info.is_some() {
                actions.insert(0, (add.as_str(), "添加并启用"));
            }
            ui.entry(text(&h["label"]), detail, state, &actions);
        }
        if !any {
            ui.muted("没有其他待接入的模板。");
        }
    }

    fn handle_action(&mut self, key: &str, cx: &mut Ctx) {
        if self.approval.is_some() {
            return;
        }
        match key {
            "mcp" | "permissions" => cx.go(key, ""),
            "pet" => cx.go("settings", "pet"),
            "back_tools" => cx.go("tools", ""),
            "plugin_search" => self.query = cx.get("plugin_query").trim().to_lowercase(),
            "plugin_clear" => {
                self.query.clear();
                cx.reset("plugin_query");
            }
            "show_templates" => self.templates_open = !self.templates_open,
            "bridge_preset" => cx.go("settings", "messages_preset"),
            "bridge_settings" => cx.go("settings", "messages"),
            "bridge_details" => {
                self.expanded = if self.expanded == "@onebot" {
                    String::new()
                } else {
                    "@onebot".into()
                }
            }
            "bridge_switch" if self.bridge["enabled"].is_boolean() => {
                let op = if self.bridge["enabled"] == true {
                    "bridge_disable"
                } else {
                    "bridge_enable"
                };
                self.start(op, "builtin.onebot", "", cx);
            }
            _ if key.starts_with("category_") => {
                let id = key.trim_start_matches("category_");
                if !CATEGORIES.iter().any(|(name, _)| *name == id) {
                    return;
                }
                self.category = if self.category == id {
                    String::new()
                } else {
                    id.to_owned()
                };
                self.expanded.clear();
                self.templates_open = false;
                self.parameters_for.clear();
                self.online = false;
            }
            "all" | "connectors" | "platform_bridge" | "appearance" => {
                self.category.clear();
                self.templates_open = false;
                let next = match key {
                    "connectors" => Filter::Connectors,
                    "platform_bridge" => Filter::Bridges,
                    "appearance" => Filter::Appearance,
                    _ => Filter::All,
                };
                if next != self.filter && !self.query.is_empty() {
                    self.query.clear();
                    cx.reset("plugin_query");
                }
                self.filter = next;
                self.expanded.clear();
                self.online = false;
                self.parameters_for.clear();
            }
            _ if self.pending.is_some() || self.file.is_some() => (),
            _ if !self.inventory_tag.is_empty()
                && (key.starts_with("inspect_") || key.starts_with("template_")) => {}
            "refresh" => self.refresh(cx),
            "install" => cx.pick_file("install"),
            "check" => self.start("check", "", "", cx),
            "online" => self.online = true,
            "hideurl" => self.online = false,
            "download" => {
                let id = self.expanded.as_str();
                let url = cx.get(&format!("url_{id}"));
                let sha = cx.get(&format!("sha_{id}"));
                if !url.trim().starts_with("https://")
                    || url.trim().len() > 2048
                    || !digest_ok(sha.trim())
                {
                    self.tell("请填写 HTTPS 下载地址和 64 位十六进制摘要。", true);
                    return;
                }
                let Some(_plugin) = self.plugin(id) else {
                    return;
                };
                let package = json!({"url":url.trim(),"sha256":sha.trim()}).to_string();
                let target = id.to_owned();
                self.start("online", &target, &package, cx);
            }
            _ => {
                let Some((op, id)) = key.split_once('_') else {
                    return;
                };
                if op == "open" {
                    self.parameters_for.clear();
                    self.expanded = if self.expanded == id {
                        String::new()
                    } else {
                        id.to_owned()
                    };
                    self.online = false;
                    return;
                }
                if op == "inspect" && self.templates.iter().any(|t| t["id"] == id) {
                    self.start("inspect", id, "", cx);
                    return;
                }
                if op == "template" {
                    if let Some(t) = self
                        .templates
                        .iter()
                        .find(|t| t["id"] == id && self.candidate(t))
                    {
                        let digest = text(&t["sha256"]);
                        let sha = if digest_ok(digest) {
                            digest
                        } else {
                            self.inspected
                                .get(id)
                                .filter(|i| i["template"]["id"] == id)
                                .map(|i| text(&i["template"]["sha256"]))
                                .unwrap_or("")
                        }
                        .to_owned();
                        if digest_ok(&sha) {
                            self.start("install_cli_template", id, &sha, cx);
                        }
                    }
                    return;
                }
                let Some(p) = self.plugin(id) else {
                    return;
                };
                let digest = text(&p["sha256"]).to_owned();
                match op {
                    "params" if self.expanded == id && p["kind"] == "cli" => {
                        self.parameters_for = if self.parameters_for == id {
                            String::new()
                        } else {
                            id.into()
                        };
                    }
                    "toggle" if p["enabled"] == true => self.start("disable", id, "", cx),
                    "toggle" if p["kind"] != "cli" => self.start("enable", id, "", cx),
                    "toggle"
                        if p["enabled"] != true
                            && p["kind"] == "cli"
                            && p["cli"].is_object()
                            && digest_ok(&digest) =>
                    {
                        self.start("approve_cli", id, &digest, cx)
                    }
                    "chat" if p["enabled"] == true && p["kind"] == "cli" && digest_ok(&digest) => {
                        let next = cx.checked(key);
                        let req = json!({
                            "action": "set_chat_tool_enabled",
                            "id": id,
                            "sha256": digest,
                            "enabled": next
                        })
                        .to_string();
                        self.start("set_chat_tool_enabled", id, &req, cx);
                    }
                    "priority" if p["kind"] == "interaction" => {
                        let op = if p["preferred"] == true {
                            "fallback"
                        } else {
                            "prefer"
                        };
                        self.start(op, id, "", cx);
                    }
                    "file" => cx.pick_file(key),
                    "permissions" => cx.go("permissions", id),
                    "apply" => {
                        if let Some(update) = self.updates.iter().find(|u| u["id"] == id) {
                            let sha = text(&update["candidate"]["sha256"]).to_owned();
                            if digest_ok(&sha) {
                                self.start("apply_update", id, &sha, cx);
                            }
                        }
                    }
                    "rollback" if p["previous"].is_string() => self.start("rollback", id, "", cx),
                    "remove" => {
                        self.approval = Some(Approval {
                            id: id.into(),
                            digest,
                            action: "remove",
                            package: String::new(),
                        });
                        cx.confirm(
                            "remove",
                            "卸载插件",
                            &format!("卸载 {id} 并删除它的回滚副本？原始文件会保留。"),
                        );
                    }
                    _ => {}
                }
            }
        }
    }
}

pub(crate) const PLUGIN_FILTERS: &[(&str, &str)] = &[
    ("all", "全部插件"),
    ("connectors", "模型连接器"),
    ("platform_bridge", "平台桥接器"),
    ("appearance", "形象"),
];

const CATEGORIES: &[(&str, &str)] = &[
    ("cli", "模型连接器"),
    ("platform_bridge", "平台桥接器"),
    ("appearance", "形象"),
    ("model", "对话模型"),
    ("voice", "语音"),
    ("interaction", "互动"),
    ("growth", "养成"),
    ("other", "其他"),
];

fn category(p: &Value) -> &'static str {
    CATEGORIES
        .iter()
        .find(|(id, _)| p["kind"] == *id)
        .map_or("other", |v| v.0)
}

impl Screen {
    fn search_matches(&self, id: &str, label: &str) -> bool {
        self.query.is_empty()
            || id.to_lowercase().contains(&self.query)
            || label.to_lowercase().contains(&self.query)
    }
    fn show_groups(&self, ui: &mut Ui) {
        let mut any = false;
        for &(id, title) in CATEGORIES {
            if (self.filter == Filter::Connectors && id != "cli")
                || (self.filter == Filter::Bridges && id != "platform_bridge")
                || (self.filter == Filter::Appearance && id != "appearance")
            {
                continue;
            }
            let category_hit = self.search_matches(id, title);
            let mut members: Vec<_> = self
                .plugin_list
                .iter()
                .filter(|p| {
                    if category(p) != id {
                        return false;
                    }
                    let name = text(&p["id"]);
                    category_hit
                        || self.search_matches(name, kind(p))
                        || self.templates.iter().any(|h| {
                            h["id"] == name && self.search_matches(name, text(&h["label"]))
                        })
                })
                .collect();
            members.sort_by_key(|p| p["enabled"] != true);
            let built_in = id == "platform_bridge"
                && self.bridge.is_object()
                && (category_hit || self.search_matches("OneBot", "QQ 消息与任务通知"));
            let n = members.len() + usize::from(built_in);
            let enabled = members.iter().filter(|p| p["enabled"] == true).count()
                + usize::from(built_in && self.bridge["enabled"] == true);
            let proposed = if id == "cli" {
                self.templates.iter().filter(|t| self.candidate(t)).count()
            } else {
                0
            };
            if n == 0 && proposed == 0 && !category_hit {
                continue;
            }
            any = true;
            let open = self.filter != Filter::All
                || self.category == id
                || !self.query.is_empty()
                || members
                    .iter()
                    .any(|item| item["id"] == self.expanded.as_str());
            let count = if self.query.is_empty() {
                format!("{enabled} 已启用 / {n} 已接入")
            } else {
                format!("匹配 {n} 个")
            };
            if self.filter != Filter::All {
                ui.muted(&count);
            } else {
                let key = format!("category_{id}");
                let tip = match id {
                    "appearance" => "管理桌宠外观",
                    "other" => "尚未分类的插件",
                    _ => "",
                };
                let actions = [(key.as_str(), if open { "收起" } else { "展开" })];
                ui.entry(
                    title,
                    tip,
                    &count,
                    if self.query.is_empty() { &actions } else { &[] },
                );
            }
            if !open {
                continue;
            }
            if built_in {
                let expanded = self.expanded == "@onebot";
                let on = self.bridge["enabled"] == true;
                let ready = self.bridge["ready"] == true;
                ui.entry(
                    "OneBot v11",
                    "QQ 私聊、群消息和任务通知",
                    if !on {
                        "已停用"
                    } else if ready {
                        "聊天可用"
                    } else {
                        "已启用 · 未就绪"
                    },
                    &[
                        ("bridge_details", if expanded { "收起" } else { "管理" }),
                        ("bridge_switch", if on { "停用" } else { "启用" }),
                    ],
                );
                if expanded {
                    if on {
                        ui.text(text(&self.bridge["detail"]));
                    } else {
                        ui.muted("已保留连接设置。启用后按消息接入中的通道和范围工作。");
                    }
                    ui.actions(&[
                        ("bridge_preset", "一键配置本机 OneBot"),
                        ("bridge_settings", "消息接入设置"),
                    ]);
                }
            }
            for p in &members {
                self.render_plugin(ui, p);
            }
            if n == 0 {
                ui.muted(if id == "cli" {
                    "还没有安装模型连接器。"
                } else {
                    "此类别暂无插件。"
                });
            }
            if id == "cli" {
                ui.entry(
                    "待接入",
                    "只列出尚未安装的模板。",
                    &format!("{proposed} 个"),
                    &[(
                        "show_templates",
                        if self.templates_open {
                            "收起"
                        } else {
                            "查看模板"
                        },
                    )],
                );
                if self.templates_open || (!self.query.is_empty() && proposed > 0) {
                    self.render_templates(ui);
                }
            }
            ui.divider();
        }
        if !any {
            ui.muted("没有找到匹配的插件。");
        }
    }

    fn candidate(&self, h: &Value) -> bool {
        let id = text(&h["id"]);
        !id.is_empty()
            && self.plugin(id).is_none()
            && (self.search_matches(id, text(&h["label"]))
                || self.search_matches("cli", "模型连接器"))
    }
}

fn external_services(ui: &mut Ui) {
    ui.entry(
        "外部服务",
        "管理 MCP 服务和聊天可用的工具。",
        "",
        &[("mcp", "MCP 服务"), ("permissions", "聊天权限")],
    );
}

impl Page for Screen {
    fn render(&self, ui: &mut Ui) {
        let busy = self.file.is_some() || self.pending.is_some();
        let primary = [
            ("install", "从文件安装"),
            ("refresh", if busy { "处理中…" } else { "刷新" }),
        ];
        ui.active_filter = Some(
            match self.filter {
                Filter::All => "all",
                Filter::Connectors => "connectors",
                Filter::Bridges => "platform_bridge",
                Filter::Appearance => "appearance",
            }
            .into(),
        );
        ui.toolbar(PLUGIN_FILTERS, &primary);
        if self.from_tools {
            ui.button("back_tools", "返回工具");
        }
        if self.filter == Filter::Connectors {
            external_services(ui);
        }

        if self.file.is_some() && !self.loaded {
            ui.progress("正在读取插件文件…");
        } else if let Some(task) = self.pending.as_ref().filter(|_| !self.loaded) {
            ui.progress(match task.operation.as_str() {
                "list" => "正在读取插件…",
                "online" => "正在下载和校验更新包…",
                "inspect" => "正在检查本机入口…",
                _ => "正在处理插件…",
            });
        } else {
            if !self.notice.is_empty() {
                if self.error {
                    ui.warn(&self.notice);
                } else {
                    ui.text(&self.notice);
                }
            }
            if self.loaded {
                ui.input("plugin_query", "查找插件或类别", &self.query);
                ui.toolbar(
                    &[("plugin_search", "查找"), ("plugin_clear", "清除")],
                    &[("check", "检查本地更新")],
                );
                self.show_groups(ui);
            }
        }
        ui.divider();
        if self.filter == Filter::All {
            external_services(ui);
        }
        if matches!(self.filter, Filter::All | Filter::Appearance) {
            ui.entry(
                "桌宠形象",
                "调整当前形象的大小和显示方式。",
                "",
                &[("pet", "形象设置")],
            );
        }
    }

    fn on(&mut self, event: &Event, cx: &mut Ctx) {
        match event {
            Event::Open(target) => {
                self.from_tools = target == "from_tools";
                self.parameters_for.clear();
                self.filter = match target.as_str() {
                    "appearance" => Filter::Appearance,
                    "connectors" | "from_tools" => Filter::Connectors,
                    "platform_bridge" => Filter::Bridges,
                    _ => Filter::All,
                };
                self.category.clear();
                self.expanded =
                    if self.filter == Filter::All && !target.is_empty() && target != "open_plugins"
                    {
                        target.clone()
                    } else {
                        String::new()
                    };
                self.templates_open = false;
                self.query.clear();
                cx.reset("plugin_query");
                self.online = false;
                self.refresh(cx);
            }
            Event::Action(key) => self.handle_action(key, cx),
            Event::Reply(tag, reply) => self.handle_reply(tag, reply, cx),
            Event::Confirm(key, yes) => {
                let Some(req) = self.approval.take() else {
                    return;
                };
                if *yes
                    && key == req.action
                    && self
                        .plugin(&req.id)
                        .is_some_and(|p| p["sha256"] == req.digest.as_str())
                {
                    self.start(req.action, &req.id, &req.package, cx);
                }
            }
            Event::File(key, path)
                if !path.is_empty() && self.pending.is_none() && self.file.is_none() =>
            {
                let id = if key == "install" {
                    String::new()
                } else if let Some(id) = key.strip_prefix("file_") {
                    if self.plugin(id).is_none() {
                        return;
                    }
                    id.to_owned()
                } else {
                    return;
                };
                let path = path.clone();
                let (tx, rx) = mpsc::channel();
                if std::thread::Builder::new()
                    .spawn(move || {
                        let _ = tx.send(package_from_file(&path));
                    })
                    .is_ok()
                {
                    self.file = Some((id, rx));
                } else {
                    self.tell("无法读取插件，请稍后再试。", true);
                }
            }
            Event::Tick if self.file.is_some() => {
                let Some((id, rx)) = self.file.take() else {
                    return;
                };
                match rx.try_recv() {
                    Ok(Ok(body)) => self.start(
                        if id.is_empty() { "install" } else { "update" },
                        &id,
                        &body,
                        cx,
                    ),
                    Ok(Err(message)) => self.tell(message, true),
                    Err(TryRecvError::Empty) => {
                        self.file = Some((id, rx));
                        return;
                    }
                    Err(TryRecvError::Disconnected) => {
                        self.tell("读取插件文件中断，请重试。", true)
                    }
                }
            }
            _ => return,
        }
        cx.redraw();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::Effect;

    fn take_request(cx: &mut Ctx) -> (String, PanelCommand) {
        let Some(Effect::Request(tag, cmd)) = cx.effects.pop() else {
            panic!("expected an IPC request")
        };
        (tag, cmd)
    }
    fn reply(screen: &mut Screen, cx: &mut Ctx, tag: String, data: Value) {
        screen.on(&Event::Reply(tag, Ok(data)), cx);
    }
    fn click(screen: &mut Screen, cx: &mut Ctx, key: &str) {
        screen.on(&Event::Action(key.into()), cx);
    }

    #[test]
    fn grouped_overview_filters_unknown_legacy_and_toggles_the_real_bridge() {
        use crate::ui::Node;
        let render = |screen: &Screen| {
            let mut u = Ui::default();
            screen.render(&mut u);
            u
        };
        let has = |ui: &Ui, name: &str| {
            ui.rows
                .iter()
                .any(|n| matches!(n,Node::Entry(t,_,_,_) if t==name))
        };
        let (mut screen, mut cx) = (Screen::default(), Ctx::default());
        screen.on(&Event::Open("open_plugins".into()), &mut cx);
        let c_tag = take_request(&mut cx).0;
        let t = take_request(&mut cx).0;
        let p = take_request(&mut cx).0;
        reply(&mut screen, &mut cx, c_tag, json!({"access":{}}));
        reply(
            &mut screen,
            &mut cx,
            t,
            json!({"harness_templates":[{"id":"other-cli","label":"待接入样例"},{"id":"app","label":"已接入样例"}]}),
        );
        reply(
            &mut screen,
            &mut cx,
            p,
            json!({"plugins":[{"id":"app","kind":"cli","enabled":true},{"id":"old","kind":"legacy","enabled":false},{"id":"face","kind":"appearance"}],"onebot_chat":{"enabled":true,"ready":false,"detail":"等待本机连接"}}),
        );
        let u = render(&screen);
        let check_tabs = |ui: &Ui, selected: &str| {
            let Some(Node::Toolbar(left, _)) = ui.rows.first() else {
                panic!("missing plugin tabs")
            };
            assert_eq!(ui.active_filter.as_deref(), Some(selected));
            assert_eq!(
                left.iter()
                    .map(|(id, name)| (id.as_str(), name.as_str()))
                    .collect::<Vec<_>>(),
                PLUGIN_FILTERS
            );
        };
        check_tabs(&u, "all");
        for name in ["模型连接器", "平台桥接器", "其他", "形象", "互动"] {
            assert!(has(&u, name), "{name}");
        }
        for name in ["已接入样例", "待接入样例", "old", "face", "OneBot v11"] {
            assert!(!has(&u, name), "{name}");
        }
        assert!(u.rows.iter().any(
            |n| matches!(n,Node::Entry(t,_,v,_) if t=="平台桥接器" && v=="1 已启用 / 1 已接入")
        ));
        click(&mut screen, &mut cx, "category_platform_bridge");
        assert_eq!(
            render(&screen)
                .rows
                .iter()
                .filter(|n| matches!(n,Node::Entry(t,_,_,_) if t=="OneBot v11"))
                .count(),
            1
        );
        click(&mut screen, &mut cx, "bridge_details");
        click(&mut screen, &mut cx, "bridge_switch");
        let (tag, c) = take_request(&mut cx);
        assert!(
            matches!(c,PanelCommand::ManagePlugin{action,plugin_id,package} if action=="bridge_disable" && plugin_id=="builtin.onebot" && package.is_empty())
        );
        reply(
            &mut screen,
            &mut cx,
            tag,
            json!({"onebot_chat":{"enabled":false,"ready":false}}),
        );
        assert!(render(&screen)
            .rows
            .iter()
            .any(|n| matches!(n,Node::Entry(t,_,v,_) if t=="OneBot v11" && v=="已停用")));
        click(&mut screen, &mut cx, "category_other");
        assert!(has(&render(&screen), "old"));
        click(&mut screen, &mut cx, "category_other");
        assert!(!has(&render(&screen), "old"));
        click(&mut screen, &mut cx, "category_cli");
        assert!(has(&render(&screen), "已接入样例"));
        assert!(!has(&render(&screen), "待接入样例"));
        click(&mut screen, &mut cx, "show_templates");
        assert!(has(&render(&screen), "待接入样例"));
        click(&mut screen, &mut cx, "platform_bridge");
        check_tabs(&render(&screen), "platform_bridge");
        assert!(has(&render(&screen), "OneBot v11") && !has(&render(&screen), "已接入样例"));
        click(&mut screen, &mut cx, "connectors");
        check_tabs(&render(&screen), "connectors");
        assert!(has(&render(&screen), "已接入样例") && !has(&render(&screen), "OneBot v11"));
        click(&mut screen, &mut cx, "all");
        for (query, title) in [("OneBot", "OneBot v11"), ("已接入样例", "已接入样例")] {
            cx.set("plugin_query", query);
            click(&mut screen, &mut cx, "plugin_search");
            assert_eq!(
                render(&screen)
                    .rows
                    .iter()
                    .filter(|n| matches!(n,Node::Entry(t,_,_,_) if t==title))
                    .count(),
                1
            );
        }
        click(&mut screen, &mut cx, "platform_bridge");
        assert!(has(&render(&screen), "OneBot v11"));
        click(&mut screen, &mut cx, "all");
        assert!(screen.query.is_empty());
        cx.set("plugin_query", "old");
        click(&mut screen, &mut cx, "plugin_search");
        assert!(!has(&render(&screen), "已接入样例"));
        assert!(has(&render(&screen), "old"));
        click(&mut screen, &mut cx, "plugin_clear");
        screen.on(&Event::Open("from_tools".into()), &mut cx);
        assert!(screen.filter == Filter::Connectors && !screen.templates_open);
        click(&mut screen, &mut cx, "back_tools");
        assert!(matches!(cx.effects.last(),Some(Effect::Go(k,_)) if k=="tools"));
    }

    #[test]
    fn discovery_install_and_approval_use_separate_bound_actions() {
        let (mut screen, mut cx) = (Screen::default(), Ctx::default());
        let sha = "a".repeat(64);
        screen.on(&Event::Open("connectors".into()), &mut cx);
        assert_eq!(cx.effects.len(), 3);
        let (chat_state_tag, cmd) = take_request(&mut cx);
        assert!(
            matches!(cmd,PanelCommand::SkillTask{request} if request==json!({"action":"chat_tool_state"}))
        );
        let (templates, cmd) = take_request(&mut cx);
        assert!(
            matches!(cmd,PanelCommand::SkillTask{request} if request==json!({"action":"list"}))
        );
        let (plugins, cmd) = take_request(&mut cx);
        assert!(matches!(cmd,PanelCommand::ManagePlugin{action,..} if action=="list"));
        reply(&mut screen, &mut cx, chat_state_tag, json!({"access":{}}));
        reply(
            &mut screen,
            &mut cx,
            templates,
            json!({"harness_templates":[{"id":"claude-code","label":"Claude Code"}]}),
        );
        reply(
            &mut screen,
            &mut cx,
            plugins,
            json!({"plugins":[],"updates":[]}),
        );
        assert!(cx.effects.is_empty());
        click(&mut screen, &mut cx, "inspect_claude-code");
        let (tag, cmd) = take_request(&mut cx);
        assert!(
            matches!(cmd,PanelCommand::SkillTask{request} if request["action"]=="inspect_harness" && request["approved"]==true)
        );
        reply(
            &mut screen,
            &mut cx,
            tag,
            json!({"id":"claude-code","state":"detected","template":{
            "id":"claude-code","sha256":sha,"rules":{"detect":["claude"]}}}),
        );
        assert!(matches!(cx.effects.pop(),Some(Effect::Focus(key)) if key=="inspect_claude-code"));
        assert!(cx.effects.is_empty());
        click(&mut screen, &mut cx, "template_claude-code");
        let (tag, cmd) = take_request(&mut cx);
        assert!(
            matches!(cmd,PanelCommand::ManagePlugin{action,package,plugin_id} if action=="install_cli_template" && package==sha && plugin_id=="claude-code")
        );
        reply(
            &mut screen,
            &mut cx,
            tag,
            json!({"plugins":[{"id":"claude-code","kind":"cli","sha256":sha,"enabled":false,"cli":{"detect":["claude"]}}]}),
        );
        assert!(matches!(cx.effects.pop(),Some(Effect::Focus(key)) if key=="open_claude-code"));
        click(&mut screen, &mut cx, "toggle_claude-code");

        let (_, cmd) = take_request(&mut cx);
        assert!(
            matches!(cmd,PanelCommand::ManagePlugin{action,package,..} if action=="approve_cli" && package==sha)
        );
    }

    #[test]
    fn technical_detail_visibility_tracks_the_reviewed_connector() {
        use crate::ui::Node;
        let mut cx = Ctx::default();
        let mut screen = Screen {
            loaded: true,
            expanded: "sample".into(),
            plugin_list: vec![json!({"id":"sample","kind":"cli","enabled":false,
                "sha256":"1".repeat(64),"cli":{"detect":["example"]}})],
            ..Screen::default()
        };
        let rules = |page: &Screen| {
            let mut ui = Ui::default();
            page.render(&mut ui);
            ui.rows
                .iter()
                .any(|row| matches!(row, Node::Pair(label, _) if label=="SHA-256"))
        };
        assert!(!rules(&screen));
        click(&mut screen, &mut cx, "params_sample");
        assert!(rules(&screen));
        click(&mut screen, &mut cx, "params_sample");
        screen.plugin_list[0]["enabled"] = json!(true);
        assert!(!rules(&screen));
        click(&mut screen, &mut cx, "params_sample");
        assert!(rules(&screen));
        click(&mut screen, &mut cx, "open_sample");
        click(&mut screen, &mut cx, "open_sample");
        assert!(!rules(&screen));
        click(&mut screen, &mut cx, "approve_sample");
        assert!(cx.effects.is_empty());
    }

    #[test]
    fn update_matches_the_reviewed_package_and_keeps_the_previous_revision() {
        let (mut screen, mut cx) = (Screen::default(), Ctx::default());
        let next = "0123456789abcdef".repeat(4);
        assert_eq!(display_digest(&next).replace(' ', ""), next);
        click(&mut screen, &mut cx, "check");
        let (tag, cmd) = take_request(&mut cx);
        assert!(matches!(cmd,PanelCommand::ManagePlugin{action,..} if action=="check"));
        reply(
            &mut screen,
            &mut cx,
            tag,
            json!({
                "plugins":[{"id":"local_pet","kind":"interaction","version":"1.0.0","enabled":true}],
                "updates":[{"id":"local_pet","candidate":{"version":"2.0.0","sha256":next}}]
            }),
        );
        click(&mut screen, &mut cx, "apply_local_pet");
        let (tag, cmd) = take_request(&mut cx);
        assert!(
            matches!(cmd,PanelCommand::ManagePlugin{action,plugin_id,package} if
            action=="apply_update" && plugin_id=="local_pet" && package==next)
        );
        reply(
            &mut screen,
            &mut cx,
            tag,
            json!({
                "plugins":[{"id":"local_pet","kind":"interaction","version":"2.0.0","enabled":true,"previous":"1.0.0"}],
                "updates":[]
            }),
        );
        assert!(screen.updates.is_empty());
        click(&mut screen, &mut cx, "rollback_local_pet");
        let (_, cmd) = take_request(&mut cx);
        assert!(
            matches!(cmd,PanelCommand::ManagePlugin{action,plugin_id,..} if
            action=="rollback" && plugin_id=="local_pet")
        );
    }

    #[test]
    fn cancellation_keeps_fields_and_never_sends_an_update() {
        let (mut screen, mut cx) = (Screen::default(), Ctx::default());
        screen.plugin_list = vec![
            json!({"id":"sample","kind":"interaction","enabled":true,"sha256":"1".repeat(64)}),
        ];
        screen.expanded = "sample".into();
        cx.set("url_sample", "http://invalid.test");
        cx.set("sha_sample", &"2".repeat(64));
        click(&mut screen, &mut cx, "download");
        assert!(screen.error && cx.effects.is_empty());
        cx.set("url_sample", "https://invalid.test/version");
        click(&mut screen, &mut cx, "download");
        let (dl_tag, dl_cmd) = take_request(&mut cx);
        assert!(
            matches!(dl_cmd, PanelCommand::ManagePlugin{action, plugin_id, ..} if action == "online" && plugin_id == "sample")
        );
        screen.on(&Event::Reply(dl_tag, Err("network".into())), &mut cx);
        assert_eq!(cx.get("url_sample"), "https://invalid.test/version");
        click(&mut screen, &mut cx, "remove_sample");
        assert!(matches!(cx.effects.pop(),Some(Effect::Confirm(key,_,_)) if key=="remove"));
        screen.plugin_list[0]["sha256"] = json!("3".repeat(64));
        screen.on(&Event::Confirm("remove".into(), true), &mut cx);
        assert!(cx.effects.is_empty());
        assert!(!safe_error("list", "raw private path").contains("private"));
    }

    #[test]
    fn connector_row_includes_inline_chat_toggle_and_onebot_preset_navigation() {
        use crate::ui::Node;
        let sha = "b".repeat(64);
        let mut screen = Screen {
            loaded: true,
            filter: Filter::Connectors,
            plugin_list: vec![
                json!({"id":"deepseek","kind":"cli","enabled":true,"sha256":sha,"cli":{"detect":["dsh"]}}),
            ],
            chat_state: json!({"access":{"deepseek":{"sha256":sha}}}),
            bridge: json!({"enabled":false,"ready":false}),
            ..Screen::default()
        };
        let mut ui = Ui::default();
        screen.render(&mut ui);
        assert!(ui
            .rows
            .iter()
            .any(|r| matches!(r, Node::Check(k, _, true) if k == "chat_deepseek")));
        let mut cx = Ctx::default();
        cx.set("chat_deepseek", "false");
        click(&mut screen, &mut cx, "chat_deepseek");
        let (_, cmd) = take_request(&mut cx);
        assert!(
            matches!(cmd, PanelCommand::SkillTask { request } if request == json!({
                "action":"set_chat_tool_enabled","id":"deepseek","sha256":sha,"enabled":false
            }))
        );
        screen.pending = None;
        click(&mut screen, &mut cx, "bridge_preset");
        assert!(
            matches!(cx.effects.pop(), Some(Effect::Go(p, a)) if p == "settings" && a == "messages_preset")
        );
    }
}
