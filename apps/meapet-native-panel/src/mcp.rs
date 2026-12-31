//! Native owner controls. Opening this page only reads the host's cache.
use crate::ui::{Ctx, Event, Page, Ui};
use serde_json::{json, Value};

#[derive(Default)]
pub struct Screen {
    services: Vec<Value>,
    loaded: bool,
    serial: u64,
    pending: Option<String>,
    adding: Option<(String, String)>,
    expanded: Option<String>,
    removing: Option<String>,
    error: Option<String>,
}

// Surface actionable host errors without echoing transport payloads or user input.
pub(crate) fn failure(raw: &str, fallback: &str) -> String {
    let cases = [
        ("同名", "服务名或地址已存在，请刷新已有服务。"),
        ("控制端口", "不能连接 MeaPet 自己的控制端口。"),
        ("MeaPet 自己", "不能把 MeaPet 接回自己的控制服务。"),
        ("仅本机", "本轮仅限本机，不允许向服务发送材料。"),
        (
            "HTTP 地址",
            "请使用本机 HTTP 地址，端口不低于 1024，不带凭据、参数或片段。",
        ),
        (
            "简短的服务名",
            "名称最多 48 字，可用中文、字母、数字、空格或连字符。",
        ),
        ("12 个", "最多添加 12 个服务。可先移除不用的服务。"),
        ("读取或写入", "服务清单暂时无法读写，已保留原文件。"),
        ("无法连接", "连接失败，请检查本机服务和地址后刷新。"),
        ("重定向", "服务地址发生跳转，请改用最终接入地址。"),
        ("身份验证", "此服务要求登录，目前只能接入免登录的本机服务。"),
        ("未找到 MCP 端点", "未找到服务，请核对地址并刷新。"),
        ("协议版本", "服务协议版本不兼容，请核对服务版本。"),
        ("响应不完整", "服务响应不完整，请检查服务后刷新。"),
        ("连接超时", "连接超时，请确认服务已启动后刷新。"),
        ("没有返回可显示", "工具没有返回可显示的文字。"),
        ("文本过长", "工具返回内容过长，请缩小查询范围。"),
        ("报告执行失败", "工具执行失败，请核对参数和服务状态。"),
        ("已关闭", "服务已关闭，可在「插件 → MCP 服务」重新启用。"),
        ("停用", "服务已停用或暂不可用，请到 MCP 服务页检查。"),
        ("已变更", "服务信息已变化，请刷新服务后重新核对。"),
        ("刷新", "请在 MCP 服务页刷新工具清单后再试。"),
        ("参数", "参数不符合工具要求，请检查必填项和取值。"),
        ("超时", "等待服务超时，请先核实执行情况，避免重复发送。"),
        ("已失效", "本次确认已过期，请重新核对服务和材料。"),
        ("已过期", "任务状态已过期，请向服务核实执行情况。"),
        ("过多", "同时处理的任务较多，请稍后重试。"),
        ("缩短", "本次材料过长，请缩短后重试。"),
        ("本机工具", "本机工具清单暂不可用，请在工具页检查。"),
    ];
    cases
        .iter()
        .find_map(|(key, msg)| raw.contains(key).then_some(*msg))
        .unwrap_or(fallback)
        .into()
}

fn schema_type_label(spec: &Value) -> &'static str {
    if spec["enum"].is_array() {
        return "选项";
    }
    match spec["type"].as_str().unwrap_or("") {
        "string" => "文字",
        "integer" => "整数",
        "number" => "数字",
        "boolean" => "开关",
        _ => "值",
    }
}

fn tool_params_summary(tool: &Value) -> Option<String> {
    let schema = tool.get("input_schema").or_else(|| tool.get("schema"))?;
    let props = schema["properties"].as_object()?;
    if props.is_empty() {
        return Some("参数：无需参数".into());
    }
    let required: Vec<&str> = schema["required"]
        .as_array()
        .map(|arr| arr.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let mut parts = Vec::with_capacity(props.len());
    for (name, spec) in props {
        let req = if required.contains(&name.as_str()) {
            "必填"
        } else {
            "可选"
        };
        parts.push(format!(
            "{}（{}，{}）",
            short(name, 32),
            req,
            schema_type_label(spec)
        ));
    }
    Some(short(&format!("参数：{}", parts.join("、")), 200))
}

pub(crate) fn short(s: &str, n: usize) -> String {
    let mut chars = s.chars().filter(|c| {
        !c.is_control() && !matches!(*c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
    });
    let mut result = chars.by_ref().take(n).collect::<String>();
    if chars.next().is_some() {
        result.push('…');
    }
    result
}

impl Screen {
    fn send(&mut self, cx: &mut Ctx, request: Value) {
        if self.pending.is_some() {
            return;
        }
        self.serial = self.serial.wrapping_add(1);
        let tag = format!("mcp:services:{}", self.serial);
        cx.skill(&tag, request);
        self.pending = Some(tag);
        self.error = None;
        self.removing = None;
        cx.redraw();
    }

    fn reply(&mut self, cx: &mut Ctx, response: &Result<Value, String>) {
        self.pending = None;
        for old in &self.services {
            if let Some(id) = old["id"].as_str() {
                cx.reset(&format!("mcp:on:{id}"));
                cx.reset(&format!("mcp:remote:{id}"));
            }
        }
        let add = self.adding.take();
        if let Some(items) = response
            .as_ref()
            .ok()
            .and_then(|v| v["services"].as_array())
        {
            self.services = items.clone();
            self.loaded = true;
            self.error = None;
            if let Some((name, url)) = add {
                if cx.get("mcp:name").trim() == name && cx.get("mcp:url").trim() == url {
                    cx.reset("mcp:name");
                    cx.reset("mcp:url");
                }
            }
            if self
                .expanded
                .as_ref()
                .is_some_and(|id| !items.iter().any(|s| s["id"] == *id && s["enabled"] == true))
            {
                self.expanded = None;
            }
        } else {
            let raw = response
                .as_ref()
                .err()
                .map(String::as_str)
                .unwrap_or_default();
            self.error = Some(failure(raw, "未能更新服务清单。请检查连接后重新读取。"));
        }
        cx.redraw();
    }

    fn action(&mut self, cx: &mut Ctx, k: &str) {
        if self.pending.is_some() {
            return;
        }
        match k {
            "mcp:reload" => self.send(cx, json!({"action":"mcp_list"})),
            "mcp:add" => {
                let name = cx.get("mcp:name").trim().to_owned();
                let url = cx.get("mcp:url").trim().to_owned();
                if name.is_empty() || url.is_empty() {
                    self.error = Some("请填写服务名称和地址。".into());
                    cx.redraw();
                    return;
                }
                if !(url.starts_with("http://127.0.0.1:") || url.starts_with("http://[::1]:"))
                    || url.contains(['@', '?', '#'])
                {
                    self.error =
                        Some("只支持 127.0.0.1 或 [::1] 的 HTTP 地址，请移除凭据和参数。".into());
                    cx.redraw();
                    return;
                }
                self.send(cx, json!({"action":"mcp_add","name":name,"url":url}));
                self.adding = Some((name, url));
            }
            _ => {
                let Some((op, id)) = k.rsplit_once(':') else {
                    return;
                };
                let Some(item) = self.services.iter().find(|s| s["id"] == id) else {
                    return;
                };
                match op {
                    "mcp:on" => {
                        let enabled = cx.checked(k);
                        self.send(
                            cx,
                            json!({"action":"mcp_set_enabled","id":id,"enabled":enabled}),
                        );
                    }
                    "mcp:remote" => {
                        let allow = cx.checked(k);
                        self.send(
                            cx,
                            json!({"action":"mcp_set_remote_output","id":id,"allow_remote_output":allow}),
                        );
                    }
                    "mcp:refresh" if item["enabled"] == true => {
                        self.send(cx, json!({"action":"mcp_refresh","id":id}))
                    }
                    "mcp:remove" => self.removing = Some(id.into()),
                    "mcp:forget" if self.removing.as_deref() == Some(id) => {
                        self.send(cx, json!({"action":"mcp_remove","id":id}))
                    }
                    "mcp:back" => self.removing = None,
                    "mcp:tools" => {
                        self.expanded = (self.expanded.as_deref() != Some(id)).then(|| id.into())
                    }
                    _ => return,
                }
                cx.redraw();
            }
        }
    }
}

impl Page for Screen {
    fn render(&self, ui: &mut Ui) {
        ui.text("接入已在本机运行的服务。添加、启用或刷新会读取工具清单。已启用的服务可在聊天中直接由模型按需调用。");
        if let Some(error) = &self.error {
            ui.warn(error);
        }
        if self.pending.is_some() {
            ui.progress("正在更新服务清单…");
        } else {
            ui.button("mcp:reload", "重新读取清单");
        }
        if self.loaded && self.services.is_empty() {
            ui.muted("还没有添加服务。");
        }
        for service in &self.services {
            let Some(id) = service["id"].as_str() else {
                continue;
            };
            let name = short(service["name"].as_str().unwrap_or("本机服务"), 48);
            let on = service["enabled"] == true;
            let tools = service["tools"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_default();
            ui.divider();
            ui.heading(&name);
            ui.muted(service["url"].as_str().unwrap_or(""));
            let usable = if !on {
                ui.muted("已停用，不会出现在聊天候选里。");
                false
            } else if service["refreshing"] == true {
                ui.progress("正在读取工具…");
                false
            } else if let Some(msg) = service["error"].as_str() {
                ui.warn(&failure(msg, "服务暂不可用，请确认服务已启动后刷新。"));
                false
            } else if tools.is_empty() {
                ui.muted("没有兼容的工具。目前支持无参数、文字、数字或开关参数。");
                false
            } else {
                ui.pair("已列出", &format!("{} 个工具", tools.len()));
                true
            };
            if self.pending.is_some() {
                continue;
            }
            ui.check(&format!("mcp:on:{id}"), "启用此服务", on);
            if on {
                ui.check(
                    &format!("mcp:remote:{id}"),
                    "允许云端模型读取结果",
                    service["allow_remote_output"] == true,
                );
            }
            if self.removing.as_deref() == Some(id) {
                ui.warn("移除会断开此服务并停止等待相关任务，不会卸载软件。");
                ui.actions(&[
                    (&format!("mcp:forget:{id}"), "移除连接"),
                    (&format!("mcp:back:{id}"), "保留"),
                ]);
                continue;
            }
            let expanded = self.expanded.as_deref() == Some(id);
            let show = format!("mcp:tools:{id}");
            let refresh = format!("mcp:refresh:{id}");
            let remove = format!("mcp:remove:{id}");
            let mut actions: Vec<(&str, &str)> = Vec::new();
            if usable {
                actions.push((
                    &show,
                    if expanded {
                        "收起工具"
                    } else {
                        "查看工具"
                    },
                ));
            }
            if on {
                actions.push((&refresh, "刷新工具"));
            }
            actions.push((&remove, "移除"));
            ui.actions(&actions);
            if expanded && usable {
                for tool in tools {
                    ui.text(&short(tool["name"].as_str().unwrap_or("工具"), 128));
                    if let Some(desc) = tool["description"]
                        .as_str()
                        .filter(|s| !s.trim().is_empty())
                    {
                        ui.muted(&short(desc, 180));
                    }
                    if let Some(params) = tool_params_summary(tool) {
                        ui.muted(&params);
                    }
                }
            }
        }
        ui.divider();
        ui.heading("添加本机服务");
        ui.input("mcp:name", "服务名称", "");
        ui.input("mcp:url", "服务地址", "");
        ui.muted("例如 http://127.0.0.1:8765/mcp。仅支持本机 Streamable HTTP，不填写密钥。");
        if self.pending.is_none() {
            ui.primary("mcp:add", "添加服务");
        }
    }

    fn on(&mut self, event: &Event, cx: &mut Ctx) {
        match event {
            Event::Open(_) => self.send(cx, json!({"action":"mcp_list"})),
            Event::Reply(tag, res) if self.pending.as_ref() == Some(tag) => self.reply(cx, res),
            Event::Action(k) => self.action(cx, k),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{Effect, Node};
    use meapet_protocol::PanelCommand;

    fn take(cx: &mut Ctx, action: &str) -> (String, Value) {
        let mut items = std::mem::take(&mut cx.effects).into_iter();
        let Some(Effect::Request(tag, PanelCommand::SkillTask { request })) = items.next() else {
            panic!("request missing")
        };
        assert_eq!(request["action"], action);
        assert!(items.next().is_none());
        (tag, request)
    }
    fn item(enabled: bool) -> Value {
        json!({"services":[{"id":"a","name":"天气","url":"http://127.0.0.1:8765/mcp","enabled":enabled,
            "tools":[{"name":"get_weather","description":"天气预报"}]}]})
    }
    fn shows(screen: &Screen, text: &str) -> bool {
        let mut ui = Ui::default();
        screen.render(&mut ui);
        ui.rows
            .iter()
            .any(|row| matches!(row,Node::Label(_,s) if s.contains(text)))
    }

    #[test]
    fn open_only_reads_cache_and_mutations_are_keyed_to_the_service() {
        let mut page = Screen::default();
        let mut cx = Ctx::default();
        page.on(&Event::Open(String::new()), &mut cx);
        page.on(&Event::Open(String::new()), &mut cx);
        let (first, _) = take(&mut cx, "mcp_list");
        page.on(
            &Event::Reply(first.clone(), Ok(json!({"services":[]}))),
            &mut cx,
        );
        assert!(shows(&page, "还没有添加"));
        cx.set("mcp:name", "天气");
        cx.set("mcp:url", "http://127.0.0.1:8765/mcp");
        page.on(&Event::Action("mcp:add".into()), &mut cx);
        let (tag, req) = take(&mut cx, "mcp_add");
        assert_eq!(req["name"], "天气");
        cx.set("mcp:name", "另一个服务");
        page.on(&Event::Reply(tag, Ok(item(true))), &mut cx);
        page.on(&Event::Reply(first, Ok(json!({"services":[]}))), &mut cx);
        assert_eq!(cx.get("mcp:name"), "另一个服务");
        page.on(&Event::Action("mcp:tools:a".into()), &mut cx);
        assert!(shows(&page, "get_weather") && cx.effects.is_empty());
        page.on(&Event::Action("mcp:refresh:a".into()), &mut cx);
        let (tag, request) = take(&mut cx, "mcp_refresh");
        assert_eq!(request["id"], "a");
        page.on(&Event::Reply(tag, Ok(item(true))), &mut cx);
        assert!(shows(&page, "直接由模型按需调用") && !shows(&page, "调用前再核对"));
        cx.set("mcp:remote:a", "true");
        page.on(&Event::Action("mcp:remote:a".into()), &mut cx);
        let (tag, req) = take(&mut cx, "mcp_set_remote_output");
        assert_eq!(req["id"], "a");
        assert_eq!(req["allow_remote_output"], true);
        let mut with_remote = item(true);
        with_remote["services"][0]["allow_remote_output"] = json!(true);
        page.on(&Event::Reply(tag, Ok(with_remote)), &mut cx);
        cx.set("mcp:on:a", "false");
        page.on(&Event::Action("mcp:on:a".into()), &mut cx);
        let (tag, req) = take(&mut cx, "mcp_set_enabled");
        assert_eq!(req["enabled"], false);
        page.on(&Event::Reply(tag, Ok(item(false))), &mut cx);
        assert!(!shows(&page, "get_weather") && shows(&page, "已停用"));
        page.on(&Event::Action("mcp:refresh:a".into()), &mut cx);
        page.on(&Event::Action("mcp:remove:a".into()), &mut cx);
        assert!(cx.effects.is_empty());
        page.on(&Event::Action("mcp:forget:a".into()), &mut cx);
        assert_eq!(take(&mut cx, "mcp_remove").1["id"], "a");
    }

    #[test]
    fn rejects_credentials_and_preserves_edits_on_failure_without_showing_raw_errors() {
        let mut page = Screen::default();
        let mut cx = Ctx::default();
        cx.set("mcp:name", "服务");
        for url in [
            "https://remote.invalid",
            "http://127.0.0.1:8765/mcp?token=secret",
            "http://127.0.0.1:1234@remote.invalid",
        ] {
            cx.set("mcp:url", url);
            page.on(&Event::Action("mcp:add".into()), &mut cx);
            assert!(cx.effects.is_empty() && !shows(&page, "secret"));
        }
        let local = "http://[::1]:8765/mcp";
        cx.set("mcp:url", local);
        page.on(&Event::Action("mcp:add".into()), &mut cx);
        let (tag, _) = take(&mut cx, "mcp_add");
        page.on(
            &Event::Reply(tag, Err("sensitive raw error".into())),
            &mut cx,
        );
        assert_eq!(cx.get("mcp:url"), local);
        assert!(shows(&page, "未能更新") && !shows(&page, "sensitive"));
    }

    #[test]
    fn expanded_tool_list_summarizes_schema_parameters() {
        let mut page = Screen::default();
        let mut cx = Ctx::default();
        page.on(&Event::Open(String::new()), &mut cx);
        let (tag, _) = take(&mut cx, "mcp_list");
        let payload = json!({
            "services": [{
                "id": "svc1",
                "name": "本机笔记",
                "url": "http://127.0.0.1:8765/mcp",
                "enabled": true,
                "tools": [
                    {
                        "name": "search_notes",
                        "description": "检索本机笔记",
                        "input_schema": {
                            "type": "object",
                            "properties": {
                                "query": { "type": "string" },
                                "limit": { "type": "integer" }
                            },
                            "required": ["query"]
                        }
                    },
                    {
                        "name": "ping",
                        "description": "状态探针",
                        "input_schema": {
                            "type": "object",
                            "properties": {},
                            "required": []
                        }
                    }
                ]
            }]
        });
        page.on(&Event::Reply(tag, Ok(payload)), &mut cx);
        page.on(&Event::Action("mcp:tools:svc1".into()), &mut cx);
        assert!(shows(&page, "query（必填，文字）"));
        assert!(shows(&page, "limit（可选，整数）"));
        assert!(shows(&page, "参数：无需参数"));
    }
}
