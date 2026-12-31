//! Local catalogue only. The skills editor owns drafts, execution and approval.
use crate::ui::{Ctx, Event, Page, Ui};
use serde_json::{json, Value};

#[derive(Default)]
pub struct Screen {
    rows: Vec<Value>,
    generation: u64,
    pending: bool,
    failed: bool,
    worker: bool,
    running: bool,
    drafts: usize,
    query: String,
    basic: bool,
    archive: bool,
    qq: Value,
    connectors: Value,
}

fn matches(item: &Value, query: &str) -> bool {
    query.is_empty()
        || [&item["name"], &item["description"], &item["id"]]
            .into_iter()
            .chain(item["aliases"].as_array().into_iter().flatten())
            .filter_map(Value::as_str)
            .any(|s| s.to_lowercase().contains(query))
}

fn input_label(item: &Value) -> &'static str {
    if item["contract"] == "module_checklist" {
        return "每行一个变更路径";
    }
    match item["input"].as_str() {
        Some("text") => "文本",
        Some("integer") => "整数",
        Some("integers") => "一组整数",
        Some("lines") => "多行文本",
        Some("ledger") => "订单与退款记录",
        _ => "在本机运行",
    }
}

impl Screen {
    fn refresh(&mut self, cx: &mut Ctx) {
        self.generation += 1;
        self.pending = true;
        cx.skill(
            &format!("list_{}", self.generation),
            json!({"action":"list"}),
        );
    }

    fn item(&self, ui: &mut Ui, item: &Value) {
        let Some(id) = item["id"].as_str() else {
            return;
        };
        let name = item["name"].as_str().unwrap_or(id);
        let description = item["description"].as_str().unwrap_or("").trim();
        let detail = if item["contract"] == "module_checklist" {
            "每行粘贴一个 Git 变更路径，按模块整理回归清单。".to_owned()
        } else if description.is_empty() || item["builtin"] == true {
            input_label(item).to_owned()
        } else {
            format!("{description}　{}", input_label(item))
        };
        let (status, action) = if self.running {
            ("已有任务", "查看任务")
        } else if item["active"] != true {
            ("已归档", "查看归档")
        } else if !self.worker {
            ("暂不可用", "查看详情")
        } else if item["builtin"] == true {
            ("可代办", "查看")
        } else {
            ("可使用", "试一试")
        };
        ui.entry(name, &detail, status, &[(&format!("skill_{id}"), action)]);
    }
}

impl Page for Screen {
    fn render(&self, ui: &mut Ui) {
        let manage = if self.drafts > 0 {
            format!("管理技能和草稿 · {}", self.drafts)
        } else {
            "管理技能".into()
        };
        ui.toolbar(&[], &[("manage", &manage), ("refresh", "刷新")]);
        if self.pending && self.rows.is_empty() {
            ui.progress("正在读取本机工具…");
            return;
        }
        if self.failed {
            ui.warn("暂时无法读取工具清单，请确认桌宠已连接后刷新。");
            return;
        }
        if !self.worker {
            ui.warn("缺少技能运行程序。可以先查看技能，补齐运行程序后再试。");
        }
        if self.running {
            ui.entry(
                "当前任务",
                "可在任务页查看进度和结果。",
                "处理中",
                &[("tasks", "查看任务")],
            );
        }
        if self.query.is_empty() || "模型连接器 外部工具".contains(&self.query) {
            let summary = match (
                self.connectors["selectable"].as_u64(),
                self.connectors["installed"].as_u64(),
            ) {
                (Some(n), Some(all)) if n <= all => format!("可选 {n} / 已接入 {all}"),
                _ => "状态未读取".to_owned(),
            };
            ui.entry(
                "模型连接器",
                "让外部助手参与任务。可选数量按聊天开关统计，未检查登录。",
                &summary,
                &[("plugins", "管理")],
            );
        }
        if let Some(detail) = self.qq["detail"].as_str().filter(|_| {
            self.query.is_empty() || "qq 消息 通知 onebot 私聊 群聊".contains(&self.query)
        }) {
            let enabled = self.qq["ready"] == true;
            let (state, action) = if enabled {
                ("可委托", ("chat", "去聊天"))
            } else {
                ("不可用", ("qq_settings", "消息接入"))
            };
            ui.entry("QQ 消息", detail, state, &[action]);
        }
        if !self.query.is_empty() || self.rows.iter().any(|s| s["builtin"] != true) {
            ui.input("filter", "按名称或用途查找", &self.query);
            ui.toolbar(&[], &[("search", "查找"), ("clear", "显示全部")]);
        }
        let mut learned = Vec::new();
        let mut basic = Vec::new();
        let mut archive = Vec::new();
        for item in self.rows.iter().filter(|s| matches(s, &self.query)) {
            if item["active"] != true {
                archive.push(item);
            } else if item["builtin"] == true {
                basic.push(item);
            } else {
                learned.push(item);
            }
        }
        if !learned.is_empty() {
            ui.heading("已保存的工具");
            for item in learned {
                self.item(ui, item);
            }
        } else if self.query.is_empty() {
            ui.entry(
                "还没有保存的工具",
                "在聊天里告诉 Mea 你想解决的问题。安装验证过的技能后，就能在这里再次使用。",
                "",
                &[("chat", "去聊天")],
            );
        } else if archive.is_empty() && basic.is_empty() {
            ui.muted("没有匹配的工具，换个词试试。");
        }
        for (key, title, open, group) in [
            ("basic", "基础能力", self.basic, basic),
            ("archive", "已归档", self.archive, archive),
        ] {
            if group.is_empty() {
                continue;
            }
            ui.divider();
            let expanded = open || !self.query.is_empty();
            if self.query.is_empty() {
                let label = format!(
                    "{}{} · {}",
                    if expanded { "收起" } else { "展开" },
                    title,
                    group.len()
                );
                let (heading, detail) = if key == "basic" {
                    ("聊天代办", "这些小事可以在聊天里直接交给 Mea。")
                } else {
                    ("历史工具", "查看以前保存、目前已归档的技能。")
                };
                ui.entry(heading, detail, "", &[(key, &label)]);
            } else {
                ui.heading(title);
            }
            if expanded {
                for item in group {
                    self.item(ui, item);
                }
            }
        }
    }

    fn on(&mut self, event: &Event, cx: &mut Ctx) {
        match event {
            Event::Open(query) => {
                if !query.is_empty() && query != "open_tools" {
                    cx.set("filter", query);
                    self.query = query.trim().to_lowercase();
                }
                self.refresh(cx);
            }
            Event::Reply(tag, result)
                if self.pending && tag == &format!("list_{}", self.generation) =>
            {
                self.pending = false;
                self.failed = true;
                self.rows.clear();
                self.drafts = 0;
                if let Ok(data) = result {
                    if let (Some(items), Some(worker)) =
                        (data["items"].as_array(), data["worker_present"].as_bool())
                    {
                        self.rows.clone_from(items);
                        self.qq = data["onebot_chat"].clone();
                        self.connectors = data["connectors"].clone();
                        self.worker = worker;
                        self.running = !data["current"].is_null();
                        self.drafts = data["drafts"].as_array().map_or(0, Vec::len);
                        self.failed = false;
                    }
                }
            }
            Event::Action(key) => match key.as_str() {
                "chat" | "tasks" => return cx.go(key, ""),
                "qq_settings" => return cx.go("settings", "messages"),
                "plugins" => return cx.go("plugins", "from_tools"),
                "manage" => return cx.go("skills", ""),
                "refresh" => self.refresh(cx),
                "search" => self.query = cx.get("filter").trim().to_lowercase(),
                "clear" => {
                    self.query.clear();
                    cx.reset("filter");
                }
                "basic" => self.basic = !self.basic,
                "archive" => self.archive = !self.archive,
                _ => {
                    let Some(id) = key.strip_prefix("skill_") else {
                        return;
                    };
                    if !self.pending && self.rows.iter().any(|item| item["id"] == id) {
                        if self.running {
                            cx.go("tasks", "");
                        } else {
                            cx.go("skills", id);
                        }
                    }
                    return;
                }
            },
            _ => return,
        }
        cx.redraw();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{Effect, Node};
    use meapet_protocol::PanelCommand;

    fn list(screen: &mut Screen, cx: &mut Ctx, current: Value) {
        screen.on(&Event::Open("open_tools".into()), cx);
        let Some(Effect::Request(tag, PanelCommand::SkillTask { request })) = cx.effects.pop()
        else {
            panic!()
        };
        assert_eq!(request["action"], "list");
        let data = json!({"worker_present":true, "current":current, "drafts":[{"sig":"draft"}],
        "items":[
            {"id":"basic","active":true,"builtin":true,"name":"转大写"},
            {"id":"module_checklist","name":"模块回归清单","aliases":["变更模块"],"active":true,"builtin":false},
            {"id":"archive","name":"旧版技能","active":false,"builtin":false}
        ]});
        screen.on(&Event::Reply(tag, Ok(data)), cx);
    }

    #[test]
    fn open_only_lists_and_learned_tools_come_first() {
        let (mut screen, mut cx) = (Screen::default(), Ctx::default());
        list(&mut screen, &mut cx, Value::Null);
        let mut ui = Ui::default();
        screen.render(&mut ui);
        assert_eq!(screen.drafts, 1);
        assert!(cx.effects.is_empty());
        assert!(ui.rows.iter().any(|n| matches!(n,Node::Entry(name,_,status,actions)
            if name=="模块回归清单" && status=="可使用" && actions.iter().any(|(key,_)|key=="skill_module_checklist"))));
        assert!(!ui.rows.iter().any(|n| match n {
            Node::Entry(name, _, _, a) =>
                name == "转大写"
                    || name == "旧版技能"
                    || a.iter()
                        .any(|(k, _)| k == "skill_basic" || k == "skill_archive"),
            Node::Actions(a, _) => a.iter().any(|(_, s)| s == "转大写" || s == "旧版技能"),
            _ => false,
        }));
        assert!(matches(&screen.rows[1], "变更模块"));
        screen.on(&Event::Action("skill_module_checklist".into()), &mut cx);
        assert!(
            matches!(cx.effects.pop(),Some(Effect::Go(page,id)) if page=="skills" && id=="module_checklist")
        );
        list(&mut screen, &mut cx, json!("in-progress"));
        screen.on(&Event::Action("skill_module_checklist".into()), &mut cx);
        assert!(matches!(cx.effects.pop(),Some(Effect::Go(page,_)) if page=="tasks"));
    }

    #[test]
    fn connector_summary_never_lists_individual_templates_or_assumes_login() {
        let (mut s, mut cx) = (Screen::default(), Ctx::default());
        s.on(&Event::Open("open_tools".into()), &mut cx);
        s.on(&Event::Reply("list_1".into(),Ok(json!({"items":[],"worker_present":true,
            "connectors":{"installed":3,"selectable":1},"harness_templates":[{"id":"demo","label":"不应默认展开"}]}))),&mut cx);
        let mut ui = Ui::default();
        s.render(&mut ui);
        assert_eq!(ui.rows.iter().filter(|n|matches!(n,Node::Entry(title,_,count,_) if title=="模型连接器" && count=="可选 1 / 已接入 3")).count(),1);
        assert!(!ui
            .rows
            .iter()
            .any(|n| matches!(n,Node::Entry(title,_,_,_) if title=="不应默认展开")));
        s.on(&Event::Action("plugins".into()), &mut cx);
        assert!(
            matches!(cx.effects.last(),Some(Effect::Go(page,arg)) if page=="plugins"&&arg=="from_tools")
        );
    }

    #[test]
    fn stale_inventory_and_error_detail_are_ignored() {
        let (mut screen, mut cx) = (Screen::default(), Ctx::default());
        screen.on(&Event::Open(String::new()), &mut cx);
        screen.on(&Event::Open(String::new()), &mut cx);
        screen.on(
            &Event::Reply("list_1".into(), Err("private".into())),
            &mut cx,
        );
        assert!(screen.pending && !screen.failed);
        screen.on(
            &Event::Reply("list_2".into(), Err("private".into())),
            &mut cx,
        );
        assert!(!screen.pending && screen.failed && screen.rows.is_empty());
    }
}
