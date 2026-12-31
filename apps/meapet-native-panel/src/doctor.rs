//! Diagnostics use only host state enums; paths, log messages and secrets stay out of the UI.
use crate::ui::{Ctx, Event, Page, Ui};
use meapet_protocol::PanelCommand;
use serde_json::Value;

struct Check {
    name: &'static str,
    status: &'static str,
    detail: &'static str,
    route: &'static str,
    action: &'static str,
}

impl Check {
    fn show(&self, ui: &mut Ui) {
        ui.entry(
            self.name,
            self.detail,
            self.status,
            &[(self.route, self.action)],
        );
    }
}

#[derive(Default)]
pub struct Screen {
    generation: u64,
    pending: bool,
    expanded: bool,
    title: &'static str,
    impact: &'static str,
    core: Vec<Check>,
    options: Vec<Check>,
}

fn speech(report: &Value, output: bool) -> (&'static str, &'static str) {
    let config = &report[if output { "tts" } else { "voice" }];
    let unknown = ("未检查", "暂时无法确认语音配置。");
    match config["enabled"].as_bool() {
        Some(false) => {
            return (
                "未启用",
                if output {
                    "回复只显示文字。"
                } else {
                    "仍可用键盘输入。"
                },
            )
        }
        Some(true) => {}
        None => return unknown,
    }
    let state = |v: &Value| match v["state"].as_str() {
        Some("ready" | "configured") => Some(true),
        Some(
            "missing_library" | "missing_model" | "missing_endpoint" | "missing_api_key"
            | "missing_worker" | "missing_reference" | "missing_weights" | "invalid_config"
            | "load_failed" | "init_failed" | "synthesis_failed" | "symbol_mismatch",
        ) => Some(false),
        _ => None,
    };
    if output {
        let engine = match config["active_engine"].as_str() {
            Some("disabled") => return ("待配置", "请先选择播报引擎，仍可阅读文字回复。"),
            Some(e @ ("mimo" | "gpt_sovits" | "sherpa_onnx" | "vits_onnx")) => e,
            _ => return unknown,
        };
        match (
            state(&config[engine]),
            report["audio"]["status"]["state"].as_str(),
        ) {
            (_, Some("no_output_device" | "init_failed")) => ("暂不可用", "请检查系统播放设备。"),
            (Some(false), _) => ("待配置", "请检查当前播报引擎和语音资源。"),
            (Some(true), Some("ready")) => ("已配置", "检测到播放设备，尚未实际播报。"),
            _ => unknown,
        }
    } else {
        let count = config["input_devices"]["count"].as_u64();
        let vad = if config["mode"] == "hands_free" {
            state(&config["vad"])
        } else {
            Some(true)
        };
        match (count, state(&config["asr"]), vad) {
            (Some(0), _, _) => ("暂不可用", "没有检测到麦克风，仍可用键盘输入。"),
            (_, Some(false), _) | (_, _, Some(false)) => {
                ("待配置", "请检查语音识别配置，仍可用键盘输入。")
            }
            (Some(_), Some(true), Some(true)) => ("已配置", "检测到麦克风，未进行实际录音。"),
            _ => unknown,
        }
    }
}

impl Screen {
    fn refresh(&mut self, cx: &mut Ctx) {
        self.generation += 1;
        self.pending = true;
        self.core.clear();
        self.options.clear();
        cx.request(
            &format!("report_{}", self.generation),
            PanelCommand::RunDoctor,
        );
    }

    fn read(&mut self, report: &Value) {
        let memory = report["summary"]["memory"].as_str();
        let (title, status, detail, route, action) = match report["summary"]["chat"].as_str() {
            Some("configured") => (
                "聊天已配置",
                "已配置",
                "本次检查没有发送消息，可在聊天中试用。",
                "chat",
                "去聊天",
            ),
            Some("ready") => (
                "聊天服务已就绪",
                "就绪",
                "本次检查没有发送消息。",
                "chat",
                "去聊天",
            ),
            Some("missing") => (
                "聊天还需要配置",
                "待配置",
                "请选择支持聊天的模型或接入服务。",
                "models",
                "模型设置",
            ),
            Some("connecting") => (
                "正在连接聊天服务",
                "连接中",
                "稍后可以重新检查。",
                "models",
                "模型设置",
            ),
            Some("disabled") => (
                "聊天已关闭",
                "未启用",
                "需要时可到模型设置中开启。",
                "models",
                "模型设置",
            ),
            Some("failed") => (
                "聊天暂不可用",
                "需检查",
                "请检查所选模型及连接设置。",
                "models",
                "模型设置",
            ),
            _ => (
                "暂时无法确认聊天状态",
                "未检查",
                "请重新检查或查看模型设置。",
                "models",
                "模型设置",
            ),
        };
        self.title = title;
        self.impact = if route == "chat" && matches!(memory, Some("failed" | "missing")) {
            "本地记忆需要检查，可以先尝试文字聊天。"
        } else if route == "chat" {
            "可选功能单独列出，按需设置即可。"
        } else if memory == Some("ready") {
            "仍可查看本地记忆、管理工具和插件。"
        } else {
            "仍可查看工具和插件。"
        };
        self.core.push(Check {
            name: "文字聊天",
            status,
            detail,
            route,
            action,
        });
        let (status, detail) = match memory {
            Some("ready") => ("就绪", "本地记忆库可用。"),
            Some("disabled") => ("未启用", "当前模式不使用本地长期记忆。"),
            Some("configured") => ("已配置", "尚未确认本地记忆读写状态。"),
            Some("failed" | "missing") => ("需检查", "本地记忆可能无法读取或保存，请稍后重试。"),
            _ => ("未检查", "暂时无法确认本地记忆状态。"),
        };
        let (route, action) = if memory == Some("ready") {
            ("memory", "查看记忆")
        } else {
            ("privacy", "记忆设置")
        };
        self.core.push(Check {
            name: "本地记忆",
            status,
            detail,
            route,
            action,
        });
        let mut add = |name, (status, detail), route, action| {
            self.options.push(Check {
                name,
                status,
                detail,
                route,
                action,
            });
        };
        add("语音播报", speech(report, true), "tts", "播报设置");
        add("语音输入", speech(report, false), "voice", "听写设置");
        let screen = report["vision"]["state"].as_str();
        add(
            "屏幕识图",
            match screen {
                Some("ready") => ("已配置", "本次检查没有截屏。"),
                Some("disabled") => ("未启用", "不读取屏幕，聊天发图单独设置。"),
                Some("blocked") => ("受限", "请检查屏幕识图和隐私设置，聊天发图单独设置。"),
                _ => ("未检查", "无法确认屏幕识图状态。"),
            },
            "vision",
            "识图设置",
        );
        add(
            "主动观察",
            match (report["watcher"]["enabled"].as_bool(), screen) {
                (Some(false), _) => ("未启用", "不会定时观察屏幕。"),
                (Some(true), Some("ready")) => ("已配置", "已开启定时观察，未测试实际触发。"),
                (Some(true), Some("disabled" | "blocked")) => {
                    ("受限", "定时观察需要先配置屏幕识图。")
                }
                _ => ("未检查", "无法确认定时观察状态。"),
            },
            "watcher",
            "观察设置",
        );
        add(
            "消息接入",
            match report["onebot"]["state"].as_str() {
                Some("disabled") => ("未启用", "不接收外部消息。"),
                Some("idle") => ("待接入", "未选择消息通道，需要接收外部消息时再配置。"),
                Some("running") => ("运行中", "消息服务已启动，未测试实际收发。"),
                Some("invalid_config" | "failed") => ("需检查", "请检查消息通道配置。"),
                _ => ("未检查", "无法确认消息接入状态。"),
            },
            "messages",
            "接入设置",
        );
        add(
            "远程控制",
            match report["companion_mcp"]["state"].as_str() {
                Some("disabled") => ("未启用", "未启动独立的远程控制服务。"),
                Some("skipped_for_agent_link") => {
                    ("复用连接", "通过已有智能体通道控制，未单独测试连接。")
                }
                Some("running") => ("运行中", "控制服务已启动，未测试外部连接。"),
                Some("failed") => ("需检查", "控制服务启动失败，请检查监听设置。"),
                _ => ("未检查", "无法确认控制服务状态。"),
            },
            "control",
            "控制设置",
        );
    }
}

impl Page for Screen {
    fn render(&self, ui: &mut Ui) {
        if self.pending {
            ui.progress("正在检查本机配置和运行状态…");
            return;
        }
        if self.core.is_empty() {
            ui.heading("暂时无法读取诊断");
            ui.text("请确认桌宠正在运行，然后重试。此次未能检查各项功能。");
            ui.primary("retry", "重试");
            return;
        }
        ui.entry(self.title, self.impact, "", &[("retry", "重新检查")]);
        ui.divider();
        for item in &self.core {
            item.show(ui);
        }
        ui.divider();
        let count = self
            .options
            .iter()
            .filter(|r| matches!(r.status, "需检查" | "受限" | "暂不可用" | "待配置"))
            .count();
        let status = if count > 0 {
            format!("{count} 项需检查")
        } else {
            String::new()
        };
        let label = if self.expanded { "收起" } else { "展开" };
        ui.entry(
            "可选功能",
            "语音、屏幕识图、消息接入和远程控制。",
            &status,
            &[("expand", label)],
        );
        if self.expanded {
            for item in &self.options {
                item.show(ui);
            }
        }
    }
    fn on(&mut self, event: &Event, cx: &mut Ctx) {
        match event {
            Event::Open(_) => self.refresh(cx),
            Event::Reply(tag, result)
                if tag == &format!("report_{}", self.generation) && self.pending =>
            {
                self.pending = false;
                if let Ok(data) = result {
                    if data.is_object() {
                        self.read(data);
                    }
                }
            }
            Event::Action(key) => match key.as_str() {
                "retry" if !self.pending => self.refresh(cx),
                "expand" => self.expanded = !self.expanded,
                "models" | "memory" | "chat" => return cx.go(key, ""),
                "tts" | "voice" => return cx.go("settings", "audio"),
                "privacy" | "vision" | "watcher" => return cx.go("settings", "privacy"),
                "messages" => return cx.go("settings", "messages"),
                "control" => return cx.go("settings", "tools"),
                _ => return,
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
    use serde_json::json;

    #[test]
    fn optional_idle_and_inactive_engines_do_not_override_the_real_chat_route() {
        let (mut page, mut cx) = (Screen::default(), Ctx::default());
        page.on(&Event::Open(String::new()), &mut cx);
        let Some(Effect::Request(tag, PanelCommand::RunDoctor)) = cx.effects.pop() else {
            panic!()
        };
        let report = json!({
            "overall_ready":false,"summary":{"chat":"configured","memory":"ready"},
            "backend":{"state":"missing_api_key","reason":"private"},
            "onebot":{"state":"idle"},
            "tts":{"enabled":true,"active_engine":"gpt_sovits","gpt_sovits":{"state":"configured"},
                "mimo":{"state":"missing_api_key"}},
            "audio":{"status":{"state":"ready","device_name":"private"}},
            "voice":{"enabled":false,"asr":{"state":"load_failed","reason":"private"}},
            "vision":{"state":"blocked","reason":"private"},"watcher":{"enabled":false},
            "companion_mcp":{"state":"failed","reason":"private"}
        });
        page.on(&Event::Reply(tag, Ok(report)), &mut cx);
        assert_eq!(page.title, "聊天已配置");
        assert_eq!(
            page.options.iter().map(|r| r.status).collect::<Vec<_>>(),
            ["已配置", "未启用", "受限", "未启用", "待接入", "需检查"]
        );
        assert!(!page.expanded);
        page.on(&Event::Action("expand".into()), &mut cx);
        let mut ui = Ui::default();
        page.render(&mut ui);
        for row in ui.rows {
            match row {
                Node::Label(_, s) | Node::Pair(_, s) => assert!(!s.contains("private")),
                Node::Entry(name, detail, status, actions) => {
                    assert!(![name, detail, status].iter().any(|s| s.contains("private")));
                    assert!(!actions
                        .iter()
                        .any(|(k, v)| k.contains("private") || v.contains("private")));
                }
                _ => {}
            }
        }
        page.on(&Event::Action("messages".into()), &mut cx);
        assert!(
            matches!(cx.effects.pop(),Some(Effect::Go(page,arg)) if page=="settings" && arg=="messages")
        );
    }

    #[test]
    fn unknown_and_failed_checks_are_never_green() {
        let (mut page, mut cx) = (Screen::default(), Ctx::default());
        page.on(&Event::Open(String::new()), &mut cx);
        page.on(&Event::Open(String::new()), &mut cx);
        page.on(
            &Event::Reply("report_1".into(), Ok(json!({"summary":{"chat":"ready"}}))),
            &mut cx,
        );
        assert!(page.pending);
        page.on(
            &Event::Reply("report_2".into(), Err("private".into())),
            &mut cx,
        );
        assert!(!page.pending && page.core.is_empty());
        page.on(&Event::Action("retry".into()), &mut cx);
        page.on(
            &Event::Reply("report_3".into(), Ok(json!({"overall_ready":true}))),
            &mut cx,
        );
        assert!(page
            .core
            .iter()
            .chain(&page.options)
            .all(|item| item.status == "未检查"));
    }
}
