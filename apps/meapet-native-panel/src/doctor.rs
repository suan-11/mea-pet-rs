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
    probe_busy: Option<&'static str>,
    probe_result: Option<(bool, String)>,
}

const PROBE_ACTIONS: &[(&str, &str)] = &[
    ("probe.direct", "测直连模型"),
    ("probe.agent", "测智能体"),
    ("probe.tts", "测语音合成"),
    ("probe.tts_audition", "试听朗读"),
    ("probe.vision", "测看屏通道"),
];

fn probe_target(key: &str) -> Option<&'static str> {
    match key {
        "probe.direct" => Some("direct"),
        "probe.agent" => Some("agent"),
        "probe.tts" => Some("tts"),
        "probe.tts_audition" => Some("tts_audition"),
        "probe.vision" => Some("vision"),
        _ => None,
    }
}

fn probe_label(target: &str) -> &'static str {
    match target {
        "direct" => "直连模型",
        "agent" => "外部智能体",
        "tts" => "语音合成",
        "tts_audition" => "朗读试听",
        "vision" => "看屏通道",
        _ => "连通性",
    }
}

fn probe_busy_label(target: &str) -> &'static str {
    match target {
        "direct" => "正在检测直连模型连通性…",
        "agent" => "正在检测外部智能体连接…",
        "tts" => "正在检测语音合成…",
        "tts_audition" => "正在试听当前朗读…",
        "vision" => "正在检测看屏通道…",
        _ => "正在检测连通性…",
    }
}

fn sanitize_probe_error(msg: &str) -> &str {
    const FALLBACK: &str = "请检查对应设置与服务状态。";
    let trimmed = msg.trim();
    let lower = trimmed.to_ascii_lowercase();
    if trimmed.is_empty()
        || trimmed.chars().count() > 200
        || trimmed.chars().any(char::is_control)
        || lower.contains("http://")
        || lower.contains("https://")
        || trimmed.contains(":\\")
        || trimmed.contains(['/', '\\', '{', '}'])
        || [
            "bearer ",
            "api_key",
            "password",
            "sk-",
            "token=",
            "apikey",
            "authorization:",
        ]
        .iter()
        .any(|k| lower.contains(k))
    {
        FALLBACK
    } else {
        trimmed
    }
}

fn format_tts_metrics(payload: &Value) -> String {
    match (
        payload["duration_ms"].as_u64(),
        payload["synthesis_ms"].as_u64(),
    ) {
        (Some(duration), Some(synthesis)) => {
            format!("（音频 {duration} ms，合成耗时 {synthesis} ms）")
        }
        (Some(duration), None) => format!("（音频 {duration} ms）"),
        (None, Some(synthesis)) => format!("（合成耗时 {synthesis} ms）"),
        (None, None) => String::new(),
    }
}

fn format_probe_result(target: &str, outcome: &Result<Value, String>) -> (bool, String) {
    match outcome {
        Ok(payload) if payload.get("ok").and_then(Value::as_bool) == Some(false) => {
            let msg = payload.get("message").and_then(Value::as_str).unwrap_or("");
            (
                false,
                format!(
                    "{}检测未通过：{}",
                    probe_label(target),
                    sanitize_probe_error(msg)
                ),
            )
        }
        Ok(payload) => {
            let summary = match target {
                "direct" => "直连模型连通性检测通过。".into(),
                "agent" => "外部智能体连接正常。".into(),
                "tts" => format!("语音合成检测通过{}。", format_tts_metrics(payload)),
                "tts_audition" => {
                    let metrics = format_tts_metrics(payload);
                    if payload["played"].as_bool() == Some(false) {
                        format!("朗读试听已完成，但未实际播放音频{metrics}。")
                    } else {
                        format!("朗读试听已完成{metrics}。")
                    }
                }
                "vision" => match payload["status"]["state"].as_str() {
                    Some("ready") => "看屏通道已就绪。",
                    Some("disabled") => "看屏功能当前未开启。",
                    Some("blocked") => "看屏通道受当前设置限制。",
                    _ => "看屏通道检测通过。",
                }
                .into(),
                _ => "连通性检测通过。".into(),
            };
            (true, summary)
        }
        Err(msg) => (
            false,
            format!(
                "{}检测未通过：{}",
                probe_label(target),
                sanitize_probe_error(msg)
            ),
        ),
    }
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

    fn render_probes(&self, ui: &mut Ui) {
        ui.divider();
        ui.heading("实时连通性与试听");
        ui.muted("按需发起单次连通性检查或语音试听，不会改动已保存的配置。");
        if let Some(target) = self.probe_busy {
            ui.progress(probe_busy_label(target));
        } else {
            ui.actions(PROBE_ACTIONS);
        }
        if let Some((ok, summary)) = &self.probe_result {
            if *ok {
                ui.text(summary);
            } else {
                ui.warn(summary);
            }
        }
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
        self.render_probes(ui);
    }
    fn on(&mut self, event: &Event, cx: &mut Ctx) {
        match event {
            Event::Open(_) => self.refresh(cx),
            Event::Reply(tag, result) => {
                if self.pending && *tag == format!("report_{}", self.generation) {
                    self.pending = false;
                    if let Ok(data) = result {
                        if data.is_object() {
                            self.read(data);
                        }
                    }
                } else if let Some(target) = tag.strip_prefix("probe.") {
                    self.probe_busy = None;
                    self.probe_result = Some(format_probe_result(target, result));
                } else {
                    return;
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
                other => {
                    let Some(target) = probe_target(other) else {
                        return;
                    };
                    if self.probe_busy.is_some() {
                        return;
                    }
                    self.probe_busy = Some(target);
                    self.probe_result = None;
                    cx.request(
                        other,
                        PanelCommand::TestConnectivity {
                            target: target.into(),
                        },
                    );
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
    use crate::ui::{Effect, Node, Tone};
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

    fn loaded_screen() -> (Screen, Ctx) {
        let (mut page, mut cx) = (Screen::default(), Ctx::default());
        page.on(&Event::Open(String::new()), &mut cx);
        let Some(Effect::Request(tag, PanelCommand::RunDoctor)) = cx.effects.pop() else {
            panic!()
        };
        page.on(
            &Event::Reply(
                tag,
                Ok(json!({"summary":{"chat":"ready","memory":"ready"}})),
            ),
            &mut cx,
        );
        cx.effects.clear();
        cx.dirty = false;
        (page, cx)
    }

    #[test]
    fn connectivity_probes_dispatch_all_targets_and_guard_busy_state() {
        let (mut page, mut cx) = loaded_screen();

        let mut initial_ui = Ui::default();
        page.render(&mut initial_ui);
        assert!(initial_ui.rows.iter().any(|row| {
            matches!(
                row,
                Node::Actions(actions, false)
                    if actions.iter().map(|(k, _)| k.as_str()).collect::<Vec<_>>()
                        == [
                            "probe.direct",
                            "probe.agent",
                            "probe.tts",
                            "probe.tts_audition",
                            "probe.vision",
                        ]
            )
        }));

        for (action_key, expected_target) in [
            ("probe.direct", "direct"),
            ("probe.agent", "agent"),
            ("probe.tts", "tts"),
            ("probe.tts_audition", "tts_audition"),
            ("probe.vision", "vision"),
        ] {
            cx.effects.clear();
            cx.dirty = false;

            page.on(&Event::Action(action_key.into()), &mut cx);
            assert_eq!(page.probe_busy, Some(expected_target));
            assert!(page.probe_result.is_none());
            assert!(cx.dirty);
            assert_eq!(cx.effects.len(), 1);
            assert!(matches!(
                &cx.effects[0],
                Effect::Request(tag, PanelCommand::TestConnectivity { target })
                    if tag == action_key && target == expected_target
            ));

            let mut busy_ui = Ui::default();
            page.render(&mut busy_ui);
            assert!(busy_ui.rows.iter().any(|row| matches!(
                row,
                Node::Label(Tone::Progress, s) if s == probe_busy_label(expected_target)
            )));
            assert!(!busy_ui.rows.iter().any(|row| matches!(
                row,
                Node::Actions(actions, _) if actions.iter().any(|(k, _)| k.starts_with("probe."))
            )));

            // Duplicate clicks while busy must be ignored.
            cx.dirty = false;
            page.on(&Event::Action("probe.direct".into()), &mut cx);
            page.on(&Event::Action(action_key.into()), &mut cx);
            assert_eq!(cx.effects.len(), 1);
            assert!(!cx.dirty);

            page.on(
                &Event::Reply(
                    action_key.into(),
                    Ok(json!({
                        "ok": true,
                        "target": expected_target,
                        "message": "raw https://secret.example/internal"
                    })),
                ),
                &mut cx,
            );
            assert!(page.probe_busy.is_none());
            assert!(matches!(page.probe_result.as_ref(), Some((true, _))));
            assert!(cx.dirty);

            let mut done_ui = Ui::default();
            page.render(&mut done_ui);
            for row in done_ui.rows {
                if let Node::Label(_, s) | Node::Pair(_, s) = row {
                    assert!(!s.contains("https://"));
                    assert!(!s.contains("secret.example"));
                }
            }
        }
    }

    #[test]
    fn tts_audition_and_vision_probe_summaries_format_metrics_and_states() {
        let (mut page, mut cx) = loaded_screen();

        page.on(
            &Event::Reply(
                "probe.tts".into(),
                Ok(json!({
                    "ok": true,
                    "target": "tts",
                    "duration_ms": 1200,
                    "synthesis_ms": 340,
                    "played": false,
                    "message": "C:\\private\\tts.wav"
                })),
            ),
            &mut cx,
        );
        assert_eq!(
            page.probe_result,
            Some((
                true,
                "语音合成检测通过（音频 1200 ms，合成耗时 340 ms）。".into()
            ))
        );

        page.on(
            &Event::Reply(
                "probe.tts_audition".into(),
                Ok(json!({
                    "ok": true,
                    "target": "tts_audition",
                    "duration_ms": 1200,
                    "synthesis_ms": 340,
                    "played": true,
                    "message": "played"
                })),
            ),
            &mut cx,
        );
        assert_eq!(
            page.probe_result,
            Some((
                true,
                "朗读试听已完成（音频 1200 ms，合成耗时 340 ms）。".into()
            ))
        );

        page.on(
            &Event::Reply(
                "probe.tts_audition".into(),
                Ok(json!({
                    "ok": true,
                    "target": "tts_audition",
                    "duration_ms": 850,
                    "synthesis_ms": 210,
                    "played": false,
                    "message": "skipped"
                })),
            ),
            &mut cx,
        );
        assert_eq!(
            page.probe_result,
            Some((
                true,
                "朗读试听已完成，但未实际播放音频（音频 850 ms，合成耗时 210 ms）。".into()
            ))
        );

        let mut ui = Ui::default();
        page.render(&mut ui);
        assert!(ui.rows.iter().any(|row| matches!(
            row,
            Node::Label(Tone::Body, s)
                if s == "朗读试听已完成，但未实际播放音频（音频 850 ms，合成耗时 210 ms）。"
        )));

        for (state, expected) in [
            ("ready", "看屏通道已就绪。"),
            ("disabled", "看屏功能当前未开启。"),
            ("blocked", "看屏通道受当前设置限制。"),
            ("other", "看屏通道检测通过。"),
        ] {
            page.on(
                &Event::Reply(
                    "probe.vision".into(),
                    Ok(json!({
                        "ok": true,
                        "target": "vision",
                        "status": {"state": state, "reason": "C:\\secret\\path"},
                        "message": "raw"
                    })),
                ),
                &mut cx,
            );
            assert_eq!(page.probe_result, Some((true, expected.into())));
        }
    }

    #[test]
    fn probe_error_sanitizes_urls_paths_and_json_payloads() {
        let (mut page, mut cx) = loaded_screen();

        page.on(
            &Event::Reply("probe.direct".into(), Err("连接超时，请稍后重试。".into())),
            &mut cx,
        );
        assert_eq!(
            page.probe_result,
            Some((false, "直连模型检测未通过：连接超时，请稍后重试。".into()))
        );
        let mut safe_ui = Ui::default();
        page.render(&mut safe_ui);
        assert!(safe_ui.rows.iter().any(|row| matches!(
            row,
            Node::Label(Tone::Warning, s) if s == "直连模型检测未通过：连接超时，请稍后重试。"
        )));

        for (tag, label, raw_err) in [
            (
                "probe.direct",
                "直连模型",
                "failed calling https://api.secret.internal/v1/chat",
            ),
            (
                "probe.agent",
                "外部智能体",
                "connect error http://127.0.0.1:9000/rpc",
            ),
            (
                "probe.tts",
                "语音合成",
                "missing file C:\\Users\\alice\\voice\\model.onnx",
            ),
            (
                "probe.tts_audition",
                "朗读试听",
                "cannot open /var/lib/meapet/secret.wav",
            ),
            (
                "probe.vision",
                "看屏通道",
                "unexpected payload {\"token\":\"secret\"}",
            ),
            (
                "probe.direct",
                "直连模型",
                "unauthorized Bearer sk-secret-value",
            ),
        ] {
            page.on(&Event::Reply(tag.into(), Err(raw_err.into())), &mut cx);
            let expected = format!("{label}检测未通过：请检查对应设置与服务状态。");
            assert_eq!(page.probe_result, Some((false, expected.clone())));

            let mut ui = Ui::default();
            page.render(&mut ui);
            assert!(ui.rows.iter().any(|row| matches!(
                row,
                Node::Label(Tone::Warning, s) if s == expected.as_str()
            )));
            for row in ui.rows {
                if let Node::Label(_, s) | Node::Pair(_, s) = row {
                    for forbidden in [
                        "http://", "https://", ":\\", "/", "{", "}", "alice", "secret", "sk-",
                        "Bearer",
                    ] {
                        assert!(!s.contains(forbidden));
                    }
                }
            }
        }

        // Even an Ok payload carrying ok: false must render as a sanitized failure.
        page.on(
            &Event::Reply(
                "probe.direct".into(),
                Ok(json!({ "ok": false, "message": "api_key=sk-secret" })),
            ),
            &mut cx,
        );
        assert_eq!(
            page.probe_result,
            Some((
                false,
                "直连模型检测未通过：请检查对应设置与服务状态。".into()
            ))
        );
    }
}
