//! Native settings. Keep a sparse draft across navigation and re-read the
//! host before save, so editing one group cannot roll back a subpage's work.
mod fields;
mod live;
pub(crate) mod save_error;

use crate::ui::{Ctx, Event, Page, Ui};
use fields::{text, yes, Field, Kind, GROUPS, VECTOR};
use live::{voice_pack_kind_cn, voice_pack_target, LiveState, VOICE_INPUT_DEVICE};
use meapet_protocol::PanelCommand;
use serde_json::Value;
use std::collections::BTreeMap;

type Edits = BTreeMap<&'static str, String>;
const MODEL_WAIT: &str = "/llm/direct/timeout_seconds";
const REVERSE_HOST: &str = "/onebot/reverse_ws/host";
const REVERSE_PATH: &str = "/onebot/reverse_ws/path";
const REVERSE_SCOPE: &str = "/onebot/reverse_ws/allow_insecure_remote";

fn reverse_scope(host: &str) -> Option<bool> {
    meapet_config::OneBotReverseWsConfig::bind_ip(host).map(|ip| !ip.is_loopback())
}

#[derive(Clone)]
struct PendingVoicePack {
    engine: &'static str,
    dir_field: &'static str,
    path: String,
    label: String,
}

#[derive(Default)]
pub struct Screen {
    config: Value,
    edits: Edits,
    section: Option<usize>,
    expanded: [bool; 7],
    vector: bool,
    pending: Option<&'static str>,
    pending_voice_pack: Option<PendingVoicePack>,
    notice: String,
    test_busy: bool,
    test_result: &'static str,
    generated_onebot_token: String,
    apply_onebot_preset: bool,
    update: Option<&'static str>,
    live: LiveState,
}

fn all_fields() -> impl Iterator<Item = Field> {
    GROUPS
        .iter()
        .flat_map(|g| g.common.iter().chain(g.advanced))
        .chain(VECTOR.iter())
        .copied()
}

fn flags(base: &Value, edits: &Edits) -> Value {
    let mut next = base.clone();
    for f in all_fields().filter(|f| matches!(f.2, Kind::Check | Kind::Select(_))) {
        if let (Some(v), Some(slot)) = (edits.get(f.0), next.pointer_mut(f.0)) {
            if let Ok(value) = f.parse(v) {
                *slot = value;
            }
        }
    }
    next
}

const SECRETS: &[(&str, &[&str])] = &[
    (
        "/llm/agent/auth_token",
        &["/llm/agent/base_url", "/llm/agent/kind"],
    ),
    (
        "/llm/agent/session_key",
        &["/llm/agent/base_url", "/llm/agent/kind"],
    ),
    (
        "/llm/agent/remote_session_id",
        &["/llm/agent/base_url", "/llm/agent/kind"],
    ),
    ("/tts/api_key", &["/tts/api_base"]),
    (
        "/voice_input/asr/api_key",
        &["/voice_input/asr/api_base", "/voice_input/asr/provider"],
    ),
    ("/vision/api_key", &["/vision/api_base", "/vision/backend"]),
    (
        "/memory/sleep_consolidation/model_override/api_key",
        &[
            "/memory/sleep_consolidation/model_override/api_base",
            "/memory/sleep_consolidation/model_override/protocol",
        ],
    ),
    (
        "/memory/embedding/api_key",
        &["/memory/embedding/api_base", "/memory/embedding/protocol"],
    ),
    (
        "/onebot/forward_ws/access_token",
        &["/onebot/forward_ws/url"],
    ),
    (
        "/onebot/http_api/access_token",
        &["/onebot/http_api/api_base"],
    ),
];

fn merge(original: &Value, fresh: &Value, edits: &Edits) -> Result<Value, String> {
    let view = flags(fresh, edits);
    let mut next = fresh.clone();
    for f in all_fields() {
        let Some(value) = edits.get(f.0) else {
            continue;
        };
        // Do not parse inactive fields. In particular, disabling a service
        // must remain possible while its port or speed edit is incomplete.
        if !f.active(&view) && !(matches!(f.2, Kind::Check) && value == "false") {
            continue;
        }
        let v = f.parse(value)?;
        // An empty legacy reference is omitted by the host serializer.
        if f.0 == "/tts/gsv_ref_wav"
            && next.pointer(f.0).is_none()
            && original.pointer(f.0).is_none()
            && next["tts"].is_object()
        {
            next["tts"]["gsv_ref_wav"] = v;
            continue;
        }
        let slot = next
            .pointer_mut(f.0)
            .ok_or("桌宠设置已改变，请重新读取。")?;
        if original.pointer(f.0) != Some(slot) && *slot != v {
            return Err(format!("「{}」已在其他页面更改。请核对后再保存。", f.1));
        }
        *slot = v;
    }
    if let Some(device_name) = edits.get(VOICE_INPUT_DEVICE) {
        let v = Value::String(device_name.trim().to_owned());
        let vi = next
            .get_mut("voice_input")
            .and_then(Value::as_object_mut)
            .ok_or("桌宠设置已改变，请重新读取。")?;
        let current_fresh = vi.get("input_device_name");
        let orig = original.pointer(VOICE_INPUT_DEVICE);
        if orig != current_fresh && current_fresh != Some(&v) {
            return Err("「输入麦克风」已在其他页面更改。请核对后再保存。".into());
        }
        vi.insert("input_device_name".into(), v);
        vi.remove("input_device_index");
    }
    for &(secret, targets) in SECRETS {
        let target_changed = |a: &Value, b: &Value| {
            targets
                .iter()
                .any(|path| a.pointer(path) != b.pointer(path))
        };
        if edits.contains_key(secret) && target_changed(original, fresh) {
            return Err("服务地址已在其他页面更改，请先核对地址与密钥。".into());
        }
        if target_changed(fresh, &next) && next.pointer(secret) == fresh.pointer(secret) {
            if let Some(value) = next.pointer_mut(secret) {
                *value = Value::String(String::new());
            }
        }
    }
    // Only an explicit address edit opts into a wider bind. Merely opening
    // or saving an old profile must not turn a blocked listener into a server.
    if edits.contains_key(REVERSE_HOST)
        && yes(&next, "/onebot/enabled")
        && yes(&next, "/onebot/reverse_ws/enabled")
    {
        let remote = reverse_scope(text(&next, REVERSE_HOST))
            .ok_or("「监听地址」只填本机 IP 或 localhost。端口和路径请分开填写。")?;
        next["onebot"]["reverse_ws"]["allow_insecure_remote"] = remote.into();
    }
    Ok(next)
}

fn message(e: &str) -> &'static str {
    if e.contains("OneBot") || e.contains("onebot") || e.contains("http_post") {
        "桌宠拒绝了消息接入设置，未说明具体字段。本次未保存，输入已保留。"
    } else if e.contains("MCP") || e.contains("证书") || e.contains("监听") {
        "请检查工具与权限里的控制地址、端口与证书。输入已保留。"
    } else if e.contains("模型") || e.contains("提供商") {
        "请在模型与费用中检查模型和提供商。输入已保留。"
    } else {
        "暂时无法保存，请检查桌宠连接后重试。输入已保留。"
    }
}

fn agent_link(cfg: &Value) -> bool {
    text(cfg, "/llm/mode") == "agent"
        && text(cfg, "/llm/agent/kind").eq_ignore_ascii_case("agent_link")
}

impl Screen {
    fn request(&mut self, cx: &mut Ctx, tag: &'static str) {
        if self.pending.is_some() {
            return;
        }
        self.pending = Some(tag);
        self.notice.clear();
        cx.request(tag, PanelCommand::GetConfig);
        cx.redraw();
    }

    fn sync_active_section(&mut self, cx: &mut Ctx) {
        if self.pending.is_some() {
            return;
        }
        if let Some(i) = self.section {
            self.live.enter_section(GROUPS[i].key, cx);
        }
    }

    fn show_fields(&self, ui: &mut Ui, cfg: &Value, list: &[Field]) {
        for &f in list {
            if f.active(cfg)
                && (self.config.pointer(f.0).is_some()
                    || (f.0 == "/tts/gsv_ref_wav" && self.config["tts"].is_object()))
            {
                let raw = self
                    .edits
                    .get(f.0)
                    .cloned()
                    .unwrap_or_else(|| f.current(&self.config));
                f.render(ui, &raw);
                if f.0 == MODEL_WAIT {
                    ui.muted("每次等模型回复的时间。慢模型可以填 300 或 600，QQ 等待发送结果的时间不变。");
                    ui.button("reply_wait_default", "恢复默认 60 秒");
                } else if f.0 == "/llm/direct/max_tokens" {
                    ui.muted("最高 1,000,000。实际能回复多长取决于服务和剩余上下文。");
                } else if f.0 == REVERSE_HOST {
                    match reverse_scope(&raw) {
                        Some(true) => ui.warn("保存后允许其他设备连接。0.0.0.0 监听所有 IPv4 网卡，必须设置反向连接令牌。请仅在可信网络使用。"),
                        Some(false) => ui.muted("只接收本机连接。跨设备可填本机网卡 IP 或 0.0.0.0，需令牌。"),
                        None => ui.muted("只填本机 IP 或 localhost，端口和连接路径在下方单独填写。"),
                    }
                } else if f.0 == REVERSE_PATH {
                    ui.muted("与机器人端的路径一致，例如 /ws。不要填完整网址。");
                }
            }
        }
    }

    fn content(&self, ui: &mut Ui, cfg: &Value, i: usize) {
        let section = &GROUPS[i];
        match section.key {
            "models" => {
                let mut rules = if yes(cfg, "/model_router/free_mode") {
                    "仅免费"
                } else {
                    "可用付费和免费模型"
                }
                .to_owned();
                if yes(cfg, "/model_router/local_only") {
                    rules.push_str(" · 仅本机");
                }
                ui.pair("调用规则", &rules);
                ui.actions(&[("providers", "模型提供商"), ("models", "模型顺序与费用")]);
                if text(cfg, "/llm/mode") == "agent" {
                    ui.muted("聊天交给外部智能体处理，需在高级设置中配置连接。");
                }
            }
            "tools" => {
                ui.actions(&[
                    ("permissions", "工具权限"),
                    ("connectors", "模型连接器"),
                    ("mcp", "MCP 服务"),
                ]);
                if agent_link(cfg) {
                    ui.muted("Agent Link 已通过对话连接提供控制通道。下方开关只影响切回其他模式后的独立 MCP 服务。");
                } else {
                    ui.muted("MCP 服务让 Mea 使用其他工具。下方开关用于让其他智能体控制 Mea。");
                }
            }
            "pet" => {
                ui.button("appearance", "管理形象插件");
                ui.muted("右键桌宠 → 形象，可选择本机立绘、Live2D 模型，或恢复插件默认外观。");
                self.live.pet.render(ui);
            }
            "audio" => {
                if yes(cfg, "/tts/enabled") && text(cfg, "/tts/engine") == "disabled" {
                    ui.muted("选择朗读方式后才能听到声音。");
                }
                if text(cfg, "/tts/engine") == "mimo" && yes(cfg, "/tts/enabled") {
                    ui.muted("云端朗读会发送回复文字，服务可能收费。");
                }
                if yes(cfg, "/voice_input/enabled")
                    && text(cfg, "/voice_input/asr/provider") == "openai_compatible"
                {
                    ui.warn("已选择外部听写服务，使用时会发送麦克风音频。");
                }
                self.live.audio.render(ui, &self.config, &self.edits);
            }
            "privacy" => {
                ui.button("memory", "查看和整理记忆");
                ui.muted("聊天中手动发图只需在模型信息中勾选「视觉」，无需开启屏幕识图或云端截屏开关。主动查看屏幕会让 Mea 定时获取画面。");
                if yes(cfg, "/watcher/enabled") && yes(cfg, "/vision/allow_cloud") {
                    ui.warn("已允许主动看屏及云端识图，屏幕内容可能离开本机。");
                }
            }
            "messages" => {
                let active = ["forward_ws", "reverse_ws", "http_api", "http_post", "hub"]
                    .iter()
                    .filter(|name| yes(cfg, &format!("/onebot/{name}/enabled")))
                    .count();
                if !yes(cfg, "/onebot/enabled") {
                    ui.muted("接收 QQ 消息需要先连接 OneBot。");
                } else if active == 0 {
                    ui.muted("暂未启用通信通道，OneBot 保持空闲。");
                } else {
                    ui.muted(&format!("已选择 {active} 个通道。连接情况可到诊断查看。"));
                    if !yes(cfg, "/onebot/allow/private") && !yes(cfg, "/onebot/allow/groups") {
                        ui.muted("私聊和群聊均已关闭。可以保持连接，桌宠不会收发聊天消息。");
                    }
                }
                ui.button("onebot_local_preset", "一键配置本机 OneBot");
                if !self.generated_onebot_token.is_empty() {
                    let host = self
                        .edits
                        .get(REVERSE_HOST)
                        .map(String::as_str)
                        .unwrap_or_else(|| text(&self.config, REVERSE_HOST));
                    let host = if host.is_empty() { "127.0.0.1" } else { host };
                    let port = self
                        .edits
                        .get("/onebot/reverse_ws/port")
                        .cloned()
                        .unwrap_or_else(|| {
                            let p = self
                                .config
                                .pointer("/onebot/reverse_ws/port")
                                .and_then(Value::as_u64)
                                .unwrap_or(14321);
                            if p == 0 {
                                "14321".into()
                            } else {
                                p.to_string()
                            }
                        });
                    let path = self
                        .edits
                        .get(REVERSE_PATH)
                        .map(String::as_str)
                        .unwrap_or_else(|| text(&self.config, REVERSE_PATH));
                    let path = if path.is_empty() {
                        "/onebot/v11/ws"
                    } else {
                        path
                    };
                    ui.pair("本机反向连接地址", &format!("ws://{host}:{port}{path}"));
                    ui.pair("已生成反向连接令牌", &self.generated_onebot_token);
                    ui.button("copy_onebot_token", "复制连接令牌");
                }
                if self.test_busy {
                    ui.progress("正在准备测试消息或等候发送结果…");
                    ui.button("stop_private_reply", "停止代写");
                } else if yes(cfg, "/onebot/enabled") && yes(cfg, "/onebot/reverse_ws/enabled") {
                    if cfg.pointer("/onebot/allow/private") == Some(&Value::Bool(false)) {
                        ui.muted("要测试私聊，可打开上方的私聊开关。");
                    } else if self.edits.keys().any(|p| p.starts_with("/onebot/")) {
                        ui.muted("消息接入有未保存的修改，保存后可测试私聊。");
                    } else {
                        ui.muted("让当前聊天模型写一句测试私聊，不保存号码。");
                        ui.input("test_recipient", "收件人 QQ 号", "");
                        ui.button("test_private", "发送测试私聊");
                    }
                }
                if !self.test_result.is_empty() {
                    ui.text(self.test_result);
                }
            }
            "checks" => {
                ui.actions(&[
                    ("doctor", "查看诊断"),
                    ("check", "检查版本"),
                    ("plugins", "管理插件"),
                ]);
                ui.muted("检查版本时会联系已配置的更新服务，不会自动下载。");
                if let Some(info) = self.update {
                    ui.text(info);
                }
            }
            _ => {}
        }
        self.show_fields(ui, cfg, section.common);
        ui.button(
            "advanced",
            if self.expanded[i] {
                "收起高级设置"
            } else {
                "高级设置"
            },
        );
        if self.expanded[i] {
            if section.key == "tools" && !yes(cfg, "/agent_control/enabled") {
                ui.muted("开启控制后可以设置连接范围、端口和访问令牌。");
            }
            self.show_fields(ui, cfg, section.advanced);
            if section.key == "tools"
                && yes(&self.config, "/agent_control/enabled")
                && yes(cfg, "/agent_control/enabled")
                && !agent_link(cfg)
                && !agent_link(&self.config)
            {
                ui.actions(&[("copy", "复制控制令牌"), ("rotate", "更换令牌")]);
            }
            if section.key == "privacy" && yes(cfg, "/memory/enabled") {
                ui.button(
                    "vector",
                    if self.vector {
                        "收起语义检索"
                    } else {
                        "语义检索（可选）"
                    },
                );
                if self.vector {
                    ui.muted("不配置向量模型也能通过文字检索和整理记忆。外部向量服务会接收待检索的文字。");
                    self.show_fields(ui, cfg, VECTOR);
                }
            }
        }
    }

    fn refresh_base(&mut self, data: &Value) {
        for &(secret, targets) in SECRETS {
            if targets
                .iter()
                .any(|path| self.config.pointer(path) != data.pointer(path))
                && self.edits.remove(secret).is_some()
            {
                self.notice =
                    "服务地址已改变，旧地址的密钥不会带过去。请核对地址后重新填写。".into();
            }
        }
        self.config = data.clone();
        self.live.sync_from_config(data);
    }

    fn handle_config(&mut self, tag: &str, reply: &Result<Value, String>, cx: &mut Ctx) {
        if self.pending != Some(tag) {
            return;
        }
        self.pending = None;
        if matches!(tag, "voice_pack_prepare" | "voice_pack_save") {
            self.handle_voice_pack_config(tag, reply, cx);
            return;
        }
        match reply {
            Ok(result) if tag == "save" && result["saved_settings"]["model_router"].is_object() => {
                self.edits.clear();
                self.refresh_base(&result["saved_settings"]);
                cx.clear_form();
                let status = match result["reverse_status"].as_str() {
                    Some("onebot_listening") => {
                        "已保存，反向连接正在监听。机器人连上后可测试私聊。"
                    }
                    Some("onebot_busy") => {
                        "已保存，但监听端口被占用。请检查是否有其他服务正在使用同一端口。"
                    }
                    Some("onebot_interface") => {
                        "已保存，但监听地址不属于当前可用网卡。请改填本机 IP 或 0.0.0.0。"
                    }
                    _ => "已保存，但消息服务未能启动。请检查网卡、端口和系统权限。",
                };
                if result["reverse_status"] != "onebot_listening" {
                    self.notice = status.into();
                }
                cx.status(status);
            }
            Ok(data) if data["model_router"].is_object() => {
                if tag == "prepare" {
                    match merge(&self.config, data, &self.edits) {
                        Ok(next) if next != *data => {
                            self.pending = Some("save");
                            cx.save_config("save", next);
                            cx.redraw();
                            return;
                        }
                        Err(error) => {
                            self.notice = error;
                            self.refresh_base(data);
                            cx.clear_form();
                            cx.status(&self.notice);
                            return;
                        }
                        _ => {}
                    }
                }
                if tag == "save" || tag == "prepare" {
                    self.edits.clear();
                    cx.status(if tag == "save" {
                        "设置已保存。"
                    } else {
                        "设置没有变化。"
                    });
                }
                self.refresh_base(data);
                cx.clear_form();
                if tag == "config" && std::mem::take(&mut self.apply_onebot_preset) {
                    self.apply_onebot_local_preset(cx);
                    return;
                }
                if tag == "config" {
                    self.sync_active_section(cx);
                }
            }
            Err(e) if tag == "save" => {
                if let Some((messages, hint)) = save_error::explain(e) {
                    if messages {
                        if let Some(i) = GROUPS.iter().position(|g| g.key == "messages") {
                            self.section = Some(i);
                            self.expanded[i] = true;
                        }
                    }
                    self.notice = hint;
                } else {
                    self.notice = message(e).into();
                }
            }
            _ => self.notice = "暂时读不到设置，请检查桌宠连接后重试。".into(),
        }
        if !self.notice.is_empty() {
            cx.status(&self.notice);
        }
        cx.redraw();
    }

    fn edit(&mut self, key: &str, cx: &mut Ctx) {
        if self.pending.is_some() {
            return;
        }
        let Some(f) = all_fields().find(|f| f.key() == key) else {
            return;
        };
        let input = cx.get(key);
        for &(secret, targets) in SECRETS {
            // A key typed before editing its endpoint belongs to the old
            // destination as well. Drop only that field, never the form.
            if targets.contains(&f.0) && self.edits.remove(secret).is_some() {
                if let Some(credential) = all_fields().find(|field| field.0 == secret) {
                    cx.reset(&credential.key());
                    cx.focus(key);
                }
            }
        }
        let refresh_scope = f.0 == REVERSE_HOST
            && reverse_scope(&input)
                != reverse_scope(
                    self.edits
                        .get(REVERSE_HOST)
                        .map(String::as_str)
                        .unwrap_or_else(|| text(&self.config, REVERSE_HOST)),
                );
        let explicit_remote = f.0 == REVERSE_HOST
            && reverse_scope(&input) == Some(true)
            && !yes(&self.config, REVERSE_SCOPE);
        if input == f.current(&self.config) && !explicit_remote {
            self.edits.remove(f.0);
        } else {
            self.edits.insert(f.0, input);
        }
        if refresh_scope || matches!(f.2, Kind::Select(_) | Kind::Check) {
            self.notice.clear();
            cx.redraw();
        }
    }

    fn clear_tts_pack_draft(&mut self, dir_field: &'static str, cx: &mut Ctx) {
        for path in ["/tts/enabled", "/tts/engine", dir_field] {
            self.edits.remove(path);
            if let Some(field) = all_fields().find(|f| f.0 == path) {
                cx.reset(&field.key());
            }
        }
    }

    fn handle_voice_pack_config(&mut self, tag: &str, reply: &Result<Value, String>, cx: &mut Ctx) {
        match reply {
            Ok(data) if tag == "voice_pack_prepare" && data["model_router"].is_object() => {
                let Some(pack) = self.pending_voice_pack.clone() else {
                    self.refresh_base(data);
                    cx.redraw();
                    return;
                };
                let mut next = data.clone();
                let applied = next.get_mut("tts").and_then(Value::as_object_mut).is_some()
                    && next.pointer_mut(pack.dir_field).is_some();
                if !applied {
                    self.pending_voice_pack = None;
                    self.notice = "桌宠设置结构已变化，请重新读取后再选用语音目录。".into();
                    self.refresh_base(data);
                    cx.status(&self.notice);
                    cx.redraw();
                    return;
                }
                next["tts"]["enabled"] = Value::Bool(true);
                next["tts"]["engine"] = Value::String(pack.engine.into());
                if let Some(slot) = next.pointer_mut(pack.dir_field) {
                    *slot = Value::String(pack.path.clone());
                }
                if next != *data {
                    self.pending = Some("voice_pack_save");
                    cx.save_config("voice_pack_save", next);
                    cx.redraw();
                    return;
                }
                self.pending_voice_pack = None;
                self.clear_tts_pack_draft(pack.dir_field, cx);
                self.refresh_base(data);
                cx.status(&format!("当前已使用语音包「{}」。", pack.label));
            }
            Ok(result) if tag == "voice_pack_save" => {
                let saved = if result["saved_settings"]["model_router"].is_object() {
                    &result["saved_settings"]
                } else if result["model_router"].is_object() {
                    result
                } else {
                    self.pending_voice_pack = None;
                    self.notice = "未能确认语音目录保存结果，请重新读取设置核对。".into();
                    cx.status(&self.notice);
                    cx.redraw();
                    return;
                };
                let pack = self.pending_voice_pack.take();
                if let Some(ref p) = pack {
                    self.clear_tts_pack_draft(p.dir_field, cx);
                }
                self.refresh_base(saved);
                let msg = pack.map_or_else(
                    || "已更新当前语音目录并重载朗读引擎。".into(),
                    |p| format!("已将「{}」设为当前语音目录并重载朗读引擎。", p.label),
                );
                cx.status(&msg);
            }
            Err(e) if tag == "voice_pack_save" => {
                self.pending_voice_pack = None;
                if let Some((_, hint)) = save_error::explain(e) {
                    self.notice = hint;
                } else {
                    self.notice = "未能应用所选语音目录，请检查桌宠连接后重试。".into();
                }
                cx.status(&self.notice);
            }
            _ => {
                self.pending_voice_pack = None;
                self.notice = "暂时读不到设置，请检查桌宠连接后重试。".into();
                cx.status(&self.notice);
            }
        }
        cx.redraw();
    }

    fn apply_voice_pack(&mut self, index: usize, cx: &mut Ctx) {
        if !self.config.is_object() || self.pending.is_some() {
            return;
        }
        let Some(pack) = self.live.audio.packs.get(index) else {
            return;
        };
        if !pack.ready || pack.path.trim().is_empty() {
            return;
        }
        let Some((engine, dir_field)) = voice_pack_target(&pack.kind) else {
            return;
        };
        self.pending_voice_pack = Some(PendingVoicePack {
            engine,
            dir_field,
            path: pack.path.clone(),
            label: format!("{} · {}", voice_pack_kind_cn(&pack.kind), pack.name),
        });
        self.request(cx, "voice_pack_prepare");
    }

    fn apply_onebot_local_preset(&mut self, cx: &mut Ctx) {
        if !self.config.is_object() || self.pending.is_some() {
            return;
        }
        if let Some(i) = GROUPS.iter().position(|g| g.key == "messages") {
            self.section = Some(i);
            self.expanded[i] = true;
        }
        self.edits.insert("/onebot/enabled", "true".into());
        self.edits
            .insert("/onebot/reverse_ws/enabled", "true".into());
        self.edits.insert("/onebot/allow/private", "true".into());
        let host = self
            .edits
            .get(REVERSE_HOST)
            .map(String::as_str)
            .unwrap_or_else(|| text(&self.config, REVERSE_HOST));
        if host.trim().is_empty() {
            self.edits.insert(REVERSE_HOST, "127.0.0.1".into());
        }
        let port = self
            .edits
            .get("/onebot/reverse_ws/port")
            .cloned()
            .unwrap_or_else(|| {
                self.config
                    .pointer("/onebot/reverse_ws/port")
                    .and_then(Value::as_u64)
                    .map(|n| n.to_string())
                    .unwrap_or_default()
            });
        if port.trim().is_empty() || port.trim() == "0" {
            self.edits.insert("/onebot/reverse_ws/port", "14321".into());
        }
        let path = self
            .edits
            .get(REVERSE_PATH)
            .map(String::as_str)
            .unwrap_or_else(|| text(&self.config, REVERSE_PATH));
        if path.trim().is_empty() {
            self.edits.insert(REVERSE_PATH, "/onebot/v11/ws".into());
        }
        let existing_token = self
            .edits
            .get("/onebot/reverse_ws/access_token")
            .map(String::as_str)
            .unwrap_or_else(|| text(&self.config, "/onebot/reverse_ws/access_token"));
        if existing_token.trim().is_empty() {
            let token = meapet_config::generate_hex_id(24);
            self.generated_onebot_token = token.clone();
            self.edits.insert("/onebot/reverse_ws/access_token", token);
        }
        self.request(cx, "prepare");
    }
}

impl Page for Screen {
    fn render(&self, ui: &mut Ui) {
        if let Some(tag) = self.pending {
            ui.progress(match tag {
                "config" => "正在读取设置…",
                "voice_pack_prepare" | "voice_pack_save" => "正在应用语音目录…",
                _ => "正在保存设置…",
            });
            return;
        }
        if !self.config.is_object() {
            if !self.notice.is_empty() {
                ui.warn(&self.notice);
            }
            ui.button("reload", "重新读取");
            return;
        }
        let keys: Vec<_> = GROUPS.iter().map(|s| format!("group_{}", s.key)).collect();
        let items: Vec<_> = keys
            .iter()
            .zip(GROUPS)
            .map(|(k, s)| (k.as_str(), s.title))
            .collect();
        ui.sections(self.section.map_or("", |i| keys[i].as_str()), &items);
        if !self.notice.is_empty() {
            ui.warn(&self.notice);
        }
        if let Some(i) = self.section {
            ui.heading(GROUPS[i].title);
            self.content(ui, &flags(&self.config, &self.edits), i);
        } else {
            ui.muted("选择分类查看设置。");
        }
        ui.footer();
        ui.actions(&[
            ("save", "保存设置"),
            ("reload", "重新读取"),
            ("discard", "撤销修改"),
        ]);
    }

    fn on(&mut self, event: &Event, cx: &mut Ctx) {
        match event {
            Event::Open(arg) => {
                if arg == "messages_preset" {
                    if let Some(i) = GROUPS.iter().position(|g| g.key == "messages") {
                        self.section = Some(i);
                        self.expanded[i] = true;
                    }
                    self.apply_onebot_preset = true;
                } else if let Some(i) = GROUPS.iter().position(|g| g.key == arg) {
                    self.section = Some(i);
                } else if self.config.is_null() && self.section.is_none() {
                    self.section = Some(0);
                }
                self.request(cx, "config");
            }
            Event::Action(key) if self.pending.is_none() => match key.as_str() {
                "reply_wait_default" => {
                    if let Some(field) = all_fields().find(|f| f.0 == MODEL_WAIT) {
                        let key = field.key();
                        cx.set(
                            &key,
                            &meapet_config::model_reply_default_seconds().to_string(),
                        );
                        self.edit(&key, cx);
                        cx.redraw();
                    }
                }
                "onebot_local_preset" => self.apply_onebot_local_preset(cx),
                "copy_onebot_token" if !self.generated_onebot_token.is_empty() => {
                    cx.copy(&self.generated_onebot_token);
                    cx.status("已复制本机 OneBot 连接令牌。");
                }
                "stop_private_reply" if self.test_busy => {
                    cx.skill("stop_private_reply",serde_json::json!({"action":"onebot_stop_reply","reply_wait":"private_probe"}));
                    cx.status("正在停止代写。若消息已经提交，仍会显示发送结果。");
                }
                "test_private" => {
                    if self.test_busy
                        || !yes(&self.config, "/onebot/enabled")
                        || !yes(&self.config, "/onebot/reverse_ws/enabled")
                        || self.edits.keys().any(|p| p.starts_with("/onebot/"))
                    {
                        return;
                    }
                    let Some(recipient) =
                        meapet_protocol::messages::TestRecipient::parse(&cx.get("test_recipient"))
                    else {
                        self.test_result = "请输入一个有效的个人 QQ 号，只填数字。未发送。";
                        cx.status(self.test_result);
                        return;
                    };
                    self.test_busy = true;
                    self.test_result = "";
                    cx.reset("test_recipient");
                    cx.request(
                        "private_result",
                        PanelCommand::TestOnebotPrivate { recipient },
                    );
                    cx.status("正在准备测试消息…");
                }
                "save" if self.edits.is_empty() => cx.status("设置没有变化。"),
                "save" => self.request(cx, "prepare"),
                "reload" => self.request(cx, "config"),
                "discard" => {
                    self.edits.clear();
                    self.notice.clear();
                    cx.clear_form();
                    cx.status("已撤销尚未保存的修改。");
                }
                "advanced" => {
                    if let Some(i) = self.section {
                        self.expanded[i] = !self.expanded[i];
                        cx.redraw();
                    }
                }
                "vector" => {
                    self.vector = !self.vector;
                    cx.redraw();
                }
                "models" | "providers" | "memory" | "permissions" | "plugins" | "mcp"
                | "doctor" => cx.go(key, ""),
                "connectors" | "appearance" => cx.go("plugins", key),
                "copy" | "rotate" => cx.request(
                    "control",
                    PanelCommand::ManageControlToken {
                        action: key.clone(),
                    },
                ),
                "check" if self.update != Some("正在检查版本…") => {
                    self.update = Some("正在检查版本…");
                    cx.request("updates", PanelCommand::CheckUpdates);
                    cx.redraw();
                }
                "audio.mic_pick" => {
                    let val = cx.get("audio.mic_pick");
                    let saved = text(&self.config, VOICE_INPUT_DEVICE);
                    if val == saved {
                        self.edits.remove(VOICE_INPUT_DEVICE);
                    } else {
                        self.edits.insert(VOICE_INPUT_DEVICE, val);
                    }
                    self.notice.clear();
                    cx.redraw();
                }
                name if name.starts_with("audio.use_pack:") => {
                    if let Ok(idx) = name["audio.use_pack:".len()..].parse::<usize>() {
                        self.apply_voice_pack(idx, cx);
                    }
                }
                name if name.starts_with("group_") => {
                    if let Some(i) = GROUPS.iter().position(|g| g.key == &name[6..]) {
                        self.section = if self.section == Some(i) {
                            None
                        } else {
                            Some(i)
                        };
                        self.sync_active_section(cx);
                        cx.redraw();
                    }
                }
                _ if self.live.handle_action(key, cx) => {}
                _ => self.edit(key, cx),
            },
            Event::Edited(key) => self.edit(key, cx),
            Event::Reply(tag, outcome) if tag == "private_result" => {
                if !self.test_busy {
                    return;
                }
                self.test_busy = false;
                let status = outcome
                    .as_ref()
                    .ok()
                    .and_then(|v| v["test_status"].as_str());
                self.test_result = match status {
                    Some("accepted") => "机器人已确认发送测试私聊。是否收到请以 QQ 为准。",
                    Some("already") => "刚刚发起过测试，请几秒后再试。",
                    Some("not_composed") => "聊天模型未能写出合适的测试文字。没有发送，请检查文字模型。",
                    Some("stopped") => "已停止代写，未发送。",
                    Some("local") => "当前限制为仅本机，未发送。",
                    Some("restricted" | "private_off" | "self") => "该号码暂时不能接收私聊。请检查是否为机器人自己的号码，以及私聊开关和允许范围。",
                    Some("rejected") => "机器人拒绝了测试私聊。请检查账号状态和好友关系，未重试。",
                    Some("invalid") => "收件号码无效，未发送。",
                    Some("unauthenticated") => "反向连接未设置令牌，不能验证机器人身份。未发送。",
                    Some("disconnected") => "尚未收到反向连接，请等机器人连上。未发送。",
                    Some("ambiguous") => "有多个反向连接，无法确定由谁发送。未发送。",
                    _ => "未取得有效回执，发送结果未知。请先查看 QQ，不会自动重试。",
                };
                cx.status(self.test_result);
            }
            Event::Reply(tag, outcome) if tag == "control" => {
                cx.status(if outcome.is_ok() {
                    "请在本机桌宠窗口确认。"
                } else {
                    "未能操作令牌，请先检查控制服务是否已开启并保存。"
                });
            }
            Event::Reply(tag, outcome) if tag == "updates" => {
                self.update = Some(
                    match outcome.as_ref().ok().and_then(|v| v["status"].as_str()) {
                        Some("update_available") => "有新版本可用。",
                        Some("up_to_date") => "当前已是最新版本。",
                        _ => "暂时无法确认版本，请检查更新服务后重试。",
                    },
                );
                cx.redraw();
            }
            Event::Reply(tag, outcome) if self.live.handle_reply(tag, outcome, cx) => {}
            Event::Reply(tag, outcome) => self.handle_config(tag, outcome, cx),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{Effect, Node};
    use serde_json::json;
    use std::collections::BTreeSet;

    fn profile() -> Value {
        json!({
            "model_router":{"models":[],"free_mode":true,"providers":[]},
            "llm":{"mode":"direct","direct":{"max_tokens":2048}},
            "agent_control":{"enabled":false,"auth_token":"***"},
            "display":{"size_factor":1.0,"fps":30},
            "tts":{"enabled":false,"engine":"gpt_sovits","gsv_speed":1.1},
            "audio":{"tts_volume_percent":50},
            "memory":{"enabled":true,"embedding":{"enabled":false,"api_key":"***"},
                "sleep_consolidation":{"enabled":true,"idle_minutes":60}},
            "onebot":{"enabled":false,"forward_ws":{"enabled":false,"access_token":"***","url":"ws://127.0.0.1:7676"},
                "reverse_ws":{"enabled":false,"port":6789}},
            "extra":{"preserve_me":123}
        })
    }

    #[test]
    fn seven_sections_unique_keys_and_optional_vector_hidden() {
        let mut keys = BTreeSet::new();
        for field in all_fields() {
            assert!(keys.insert(field.key()), "{}", field.0);
        }
        assert_eq!(GROUPS.len(), 7);
        let mut page = Screen {
            config: profile(),
            ..Default::default()
        };
        for (i, g) in GROUPS.iter().enumerate() {
            page.section = Some(i);
            page.expanded[i] = true;
            let mut ui = Ui::default();
            page.render(&mut ui);
            let mut shown = BTreeSet::new();
            for row in ui.rows {
                match row {
                    Node::Field { key, .. } | Node::Check(key, ..) | Node::Select(key, ..) => {
                        assert!(!key.contains("embedding"));
                        assert!(shown.insert(key));
                    }
                    Node::Sections(selected, items) => {
                        assert_eq!(selected, format!("group_{}", g.key));
                        assert_eq!(items.len(), GROUPS.len());
                        for ((key, title), group) in items.into_iter().zip(GROUPS) {
                            assert_eq!(key, format!("group_{}", group.key));
                            assert_eq!(title, group.title);
                            assert!(shown.insert(key));
                        }
                    }
                    Node::Actions(items, _) => {
                        for (key, _) in items {
                            assert!(shown.insert(key));
                        }
                    }
                    _ => {}
                }
            }
            assert!(shown.contains("save"));
            assert!(shown.contains("group_models"));
            assert!(shown.contains("advanced"));
            if g.key == "models" {
                assert!(shown.contains("models") && shown.contains("providers"));
            }
            if g.key == "privacy" {
                assert!(shown.contains("vector"));
            }
        }
    }

    #[test]
    fn model_reply_wait_visible_save_and_reset_do_not_touch_permissions() {
        let mut cfg = meapet_config::ConfigV2::default();
        cfg.llm.mode = "direct".into();
        assert_eq!(cfg.llm.direct.timeout_seconds, 60);
        cfg.llm.direct.timeout_seconds = 300;
        let cfg = serde_json::to_value(cfg).unwrap();
        let mut page = Screen::default();
        let mut cx = Ctx::default();
        page.on(&Event::Open("models".into()), &mut cx);
        page.on(&Event::Reply("config".into(), Ok(cfg.clone())), &mut cx);
        let mut ui = Ui::default();
        page.render(&mut ui);
        let key = "set_llm_direct_timeout_seconds";
        assert!(ui
            .rows
            .iter()
            .any(|n| matches!(n,Node::Field{key:k,..} if k==key)));
        let field = all_fields().find(|f| f.0 == MODEL_WAIT).unwrap();
        assert_eq!(field.1, "模型回复最长等待时间（秒）");
        assert_eq!(field.current(&cfg), "300");
        for invalid in ["", "0", "-1", "5.5", "abc", "86401"] {
            assert!(field.parse(invalid).is_err());
        }
        for valid in ["60", "120", "180", "300", "600", "1800"] {
            assert_eq!(
                field.parse(valid).unwrap(),
                json!(valid.parse::<u64>().unwrap())
            );
        }
        page.on(&Event::Action("reply_wait_default".into()), &mut cx);
        assert_eq!(cx.get(key), "60");
        assert_eq!(
            merge(&cfg, &cfg, &page.edits).unwrap().pointer(MODEL_WAIT),
            Some(&json!(60))
        );
        cx.set(key, "600");
        page.on(&Event::Edited(key.into()), &mut cx);
        page.on(&Event::Action("save".into()), &mut cx);
        page.on(&Event::Reply("prepare".into(), Ok(cfg.clone())), &mut cx);
        let Some(Effect::Request(_, PanelCommand::SaveConfig { config_json })) = cx.effects.last()
        else {
            panic!("missing save")
        };
        let mut wanted = cfg;
        *wanted.pointer_mut(MODEL_WAIT).unwrap() = json!(600);
        assert_eq!(serde_json::from_str::<Value>(config_json).unwrap(), wanted);
    }

    #[test]
    fn disabled_values_and_idle_onebot_do_not_block_other_settings() {
        let old = profile();
        let mut edits = Edits::from([
            ("/tts/gsv_speed", "bad input".into()),
            ("/onebot/enabled", "true".into()),
            ("/onebot/reverse_ws/port", String::new()),
            ("/display/fps", "60".into()),
        ]);
        let next = merge(&old, &old, &edits).unwrap();
        assert_eq!(next["tts"], old["tts"]);
        assert_eq!(next["onebot"]["reverse_ws"], old["onebot"]["reverse_ws"]);
        assert_eq!(next["onebot"]["enabled"], true);
        assert_eq!(next["display"]["fps"], 60);
        edits.insert("/onebot/reverse_ws/enabled", "true".into());
        assert!(merge(&old, &old, &edits).unwrap_err().contains("端口"));
        edits.insert("/onebot/enabled", "false".into());
        assert_eq!(merge(&old, &old, &edits).unwrap()["onebot"], old["onebot"]);
    }

    #[test]
    fn switching_to_local_speech_accepts_a_previously_absent_reference() {
        let base = profile();
        let next = merge(
            &base,
            &base,
            &Edits::from([
                ("/tts/enabled", "true".into()),
                ("/tts/gsv_ref_wav", "synthetic.wav".into()),
            ]),
        )
        .unwrap();
        assert_eq!(next["tts"]["gsv_ref_wav"], "synthetic.wav");
        assert_eq!(next["tts"]["gsv_speed"], base["tts"]["gsv_speed"]);
        assert_eq!(next["memory"], base["memory"]);
    }

    #[test]
    fn changed_destination_loses_old_key_but_allows_a_new_key() {
        let mut old = profile();
        old["onebot"]["enabled"] = json!(true);
        old["onebot"]["forward_ws"]["enabled"] = json!(true);
        let mut edits =
            Edits::from([("/onebot/forward_ws/url", "ws://127.0.0.1:7890".to_string())]);
        let next = merge(&old, &old, &edits).unwrap();
        assert_eq!(next["onebot"]["forward_ws"]["access_token"], "");
        assert_eq!(next["agent_control"], old["agent_control"]);
        edits.insert(
            "/onebot/forward_ws/access_token",
            "$NEW_TEST_ACCOUNT".into(),
        );
        let next = merge(&old, &old, &edits).unwrap();
        assert_eq!(
            next["onebot"]["forward_ws"]["access_token"],
            "$NEW_TEST_ACCOUNT"
        );
        assert!(merge(&old, &next, &edits).is_err());
        let mut page = Screen {
            config: old,
            edits,
            ..Default::default()
        };
        page.refresh_base(&next);
        assert!(!page.edits.contains_key("/onebot/forward_ws/access_token"));
    }

    #[test]
    fn message_page_saves_passive_reverse_ws_without_a_restart_action() {
        // Only the local view model is exercised. No IPC, user profile or socket.
        let config = serde_json::to_value(meapet_config::ConfigV2::default()).unwrap();
        let mut cx = Ctx::default();
        let mut page = Screen::default();
        page.on(&Event::Open("messages".into()), &mut cx);
        page.on(&Event::Reply("config".into(), Ok(config.clone())), &mut cx);
        page.on(&Event::Action("advanced".into()), &mut cx);
        for (key, value) in [
            ("set_onebot_enabled", "true"),
            ("set_onebot_reply_mode", "hub"),
            ("set_onebot_allow_private", "false"),
            ("set_onebot_allow_groups", "false"),
            ("set_onebot_hub_enabled", "false"),
            ("set_onebot_reverse_ws_enabled", "true"),
            ("set_onebot_reverse_ws_host", "127.0.0.1"),
            ("set_onebot_reverse_ws_port", "6199"),
            ("set_onebot_reverse_ws_path", "/ws"),
            ("set_onebot_reverse_ws_access_token", "synthetic-test-only"),
        ] {
            let field = all_fields().find(|f| f.key() == key).unwrap();
            assert!(field.active(&flags(&config, &page.edits)), "{key}");
            cx.set(key, value);
            // Win32 emits Action for checkboxes and combo boxes, Edited for text.
            let event = match field.2 {
                Kind::Check | Kind::Select(_) => Event::Action(key.into()),
                _ => Event::Edited(key.into()),
            };
            page.on(&event, &mut cx);
        }
        page.on(&Event::Action("save".into()), &mut cx);
        page.on(&Event::Reply("prepare".into(), Ok(config)), &mut cx);
        let Some(Effect::Request(_, PanelCommand::SaveConfig { config_json })) = cx.effects.last()
        else {
            panic!("no settings request")
        };
        let cfg = serde_json::from_str::<meapet_config::ConfigV2>(config_json)
            .unwrap()
            .onebot;
        assert!(cfg.enabled && cfg.reverse_ws.enabled && !cfg.forward_ws.enabled);
        assert_eq!(cfg.reply_mode, "hub");
        assert!(!cfg.hub.enabled && !cfg.allow.private && !cfg.allow.groups);
        assert_eq!(cfg.reverse_ws.host, "127.0.0.1");
        assert_eq!(cfg.reverse_ws.port, 6199);
        assert_eq!(cfg.reverse_ws.path, "/ws");
        assert_eq!(cfg.reverse_ws.access_token, "synthetic-test-only");
    }

    #[test]
    fn reverse_bind_saved_and_listening_have_separate_feedback() {
        let mut page = Screen::default();
        let mut cx = Ctx::default();
        for (state, expected) in [
            ("onebot_busy", "占用"),
            ("onebot_interface", "网卡"),
            ("onebot_not_listening", "未能启动"),
            ("onebot_listening", "正在监听"),
        ] {
            page.pending = Some("save");
            page.notice.clear();
            page.edits.insert(REVERSE_PATH, "/ws".into());
            page.on(
                &Event::Reply(
                    "save".into(),
                    Ok(json!({
                        "reverse_status": state, "saved_settings":profile()
                    })),
                ),
                &mut cx,
            );
            assert!(cx.message.contains(expected) && cx.message.contains("已保存"));
            assert!(page.edits.is_empty() && page.config.get("reverse_status").is_none());
            assert_eq!(page.notice.is_empty(), state == "onebot_listening");
        }
    }

    #[test]
    fn reverse_bind_follows_only_the_address_the_user_edits() {
        let mut cfg = serde_json::to_value(meapet_config::ConfigV2::default()).unwrap();
        cfg["onebot"]["enabled"] = json!(true);
        cfg["onebot"]["reverse_ws"]["enabled"] = json!(true);
        cfg["onebot"]["reverse_ws"]["access_token"] = json!("***");
        let mut page = Screen {
            config: cfg.clone(),
            ..Default::default()
        };
        let mut cx = Ctx::default();
        for host in [
            "0.0.0.0",
            "192.0.2.12",
            "[2001:db8::12]",
            "127.0.0.2",
            "::1",
            "localhost",
        ] {
            cx.set("set_onebot_reverse_ws_host", host);
            page.on(&Event::Edited("set_onebot_reverse_ws_host".into()), &mut cx);
            let out = merge(&cfg, &cfg, &page.edits).unwrap();
            assert_eq!(out.pointer(REVERSE_HOST).unwrap(), host);
            assert_eq!(
                yes(&out, REVERSE_SCOPE),
                matches!(host, "0.0.0.0" | "192.0.2.12" | "[2001:db8::12]")
            );
            assert_eq!(out["onebot"]["reverse_ws"]["access_token"], "***");
            assert_eq!(out["onebot"]["hub"], cfg["onebot"]["hub"]);
            assert_eq!(out["onebot"]["http_post"], cfg["onebot"]["http_post"]);
        }
        cfg["onebot"]["reverse_ws"]["host"] = json!("0.0.0.0");
        let only_path = Edits::from([(REVERSE_PATH, "/ws".into())]);
        assert!(!yes(&merge(&cfg, &cfg, &only_path).unwrap(), REVERSE_SCOPE));
        let bad = Edits::from([(REVERSE_HOST, "ws://host:6199/ws".into())]);
        assert!(merge(&cfg, &cfg, &bad).unwrap_err().contains("监听地址"));
        page.config = cfg.clone();
        cx.set("set_onebot_reverse_ws_host", "0.0.0.0");
        page.on(&Event::Edited("set_onebot_reverse_ws_host".into()), &mut cx);
        assert!(yes(&merge(&cfg, &cfg, &page.edits).unwrap(), REVERSE_SCOPE));
        cfg["onebot"]["reverse_ws"]["enabled"] = json!(false);
        assert!(!yes(
            &merge(&cfg, &cfg, &page.edits).unwrap(),
            REVERSE_SCOPE
        ));
    }

    #[test]
    fn private_probe_requires_explicit_action_and_forgets_the_recipient() {
        let mut config = serde_json::to_value(meapet_config::ConfigV2::default()).unwrap();
        config["onebot"]["enabled"] = json!(true);
        config["onebot"]["reverse_ws"]["enabled"] = json!(true);
        let mut page = Screen {
            section: GROUPS.iter().position(|g| g.key == "messages"),
            config,
            ..Default::default()
        };
        let mut cx = Ctx::default();
        let mut ui = Ui::default();
        page.render(&mut ui);
        assert!(ui
            .rows
            .iter()
            .any(|r| matches!(r, Node::Field{key,..} if key=="test_recipient")));
        assert!(ui
            .rows
            .iter()
            .any(|r| matches!(r, Node::Label(_,s) if s.contains("聊天模型写"))));
        let send = Event::Action("test_private".into());
        for bad in [
            "",
            "01",
            "10001,10002",
            "12345\n54321",
            "group:10001",
            "-10001",
        ] {
            cx.set("test_recipient", bad);
            page.on(&send, &mut cx);
            assert!(cx.effects.is_empty());
        }
        cx.set("test_recipient", "1111122222");
        page.on(&Event::Edited("test_recipient".into()), &mut cx);
        assert!(page.edits.is_empty() && cx.effects.is_empty());
        page.on(&send, &mut cx);
        page.on(&send, &mut cx);
        assert!(cx.get("test_recipient").is_empty() && page.test_busy);
        assert_eq!(cx.effects.len(), 1);
        let Some(Effect::Request(_, cmd @ PanelCommand::TestOnebotPrivate { .. })) =
            cx.effects.first()
        else {
            panic!("missing fixed test action");
        };
        assert!(!format!("{cmd:?}").contains("1111122222"));
        assert!(!page.config.to_string().contains("1111122222"));
        assert!(!serde_json::to_value(cmd)
            .unwrap()
            .as_object()
            .unwrap()
            .contains_key("message"));
        page.on(
            &Event::Reply(
                "private_result".into(),
                Ok(json!({"test_status":"accepted","text":"untrusted"})),
            ),
            &mut cx,
        );
        assert!(!page.test_busy);
        assert!(page.test_result.contains("确认发送") && !page.test_result.contains("untrusted"));
        // Re-testing is no longer permanently latched in UI; cooldown is enforced by host.
        cx.set("test_recipient", "1111122222");
        page.on(&send, &mut cx);
        assert_eq!(cx.effects.len(), 2);
    }

    #[test]
    fn one_click_local_onebot_preset_enables_reverse_ws_and_generates_copyable_token() {
        let config = serde_json::to_value(meapet_config::ConfigV2::default()).unwrap();
        let mut page = Screen::default();
        let mut cx = Ctx::default();
        page.on(&Event::Open("messages_preset".into()), &mut cx);
        assert!(
            matches!(cx.effects.pop(), Some(Effect::Request(tag, PanelCommand::GetConfig)) if tag == "config")
        );
        page.on(&Event::Reply("config".into(), Ok(config.clone())), &mut cx);
        assert!(
            matches!(cx.effects.pop(), Some(Effect::Request(tag, PanelCommand::GetConfig)) if tag == "prepare")
        );
        page.on(&Event::Reply("prepare".into(), Ok(config)), &mut cx);
        let Some(Effect::Request(_, PanelCommand::SaveConfig { config_json })) = cx.effects.pop()
        else {
            panic!("missing preset save")
        };
        let saved: meapet_config::ConfigV2 = serde_json::from_str(&config_json).unwrap();
        assert!(saved.onebot.enabled);
        assert!(saved.onebot.reverse_ws.enabled);
        assert!(saved.onebot.allow.private);
        assert_eq!(saved.onebot.reverse_ws.host, "127.0.0.1");
        assert_eq!(saved.onebot.reverse_ws.access_token.len(), 48);
        assert!(saved
            .onebot
            .reverse_ws
            .access_token
            .bytes()
            .all(|b| b.is_ascii_hexdigit()));
        assert_eq!(
            page.generated_onebot_token,
            saved.onebot.reverse_ws.access_token
        );
        page.pending = None;
        page.on(&Event::Action("copy_onebot_token".into()), &mut cx);
        assert!(
            matches!(cx.effects.pop(), Some(Effect::Copy(t)) if t == saved.onebot.reverse_ws.access_token)
        );
    }

    #[test]
    fn onebot_save_shows_all_rejected_fields_and_keeps_the_whole_draft() {
        let mut page = Screen {
            config: serde_json::to_value(meapet_config::ConfigV2::default()).unwrap(),
            pending: Some("save"),
            ..Default::default()
        };
        let mut cx = Ctx::default();
        page.edits.insert(
            "/onebot/reverse_ws/access_token",
            "synthetic-private".into(),
        );
        page.edits.insert("/audio/tts_volume_percent", "42".into());
        let before = page.edits.clone();
        let errors = save_error::classify("OneBot 私聊与群聊开关同时关闭，桌宠不会处理任何 QQ 消息。。onebot.reverse_ws 监听非回环地址需显式开启 allow_insecure_remote。").unwrap();
        page.on(&Event::Reply("save".into(), Err(errors)), &mut cx);
        assert!(page.notice.contains("仅转发") && page.notice.contains("监听地址"));
        assert!(page.notice.contains("未保存") && !page.notice.contains("synthetic-private"));
        let i = page.section.unwrap();
        assert!(GROUPS[i].key == "messages" && page.expanded[i]);
        assert_eq!(page.edits, before);
        page.pending = Some("save");
        let storage =
            save_error::classify("failed to write temp config 'synthetic-private': full").unwrap();
        page.on(&Event::Reply("save".into(), Err(storage)), &mut cx);
        assert!(page.notice.contains("磁盘空间") && !page.notice.contains("synthetic-private"));
        assert_eq!(page.edits, before);
        assert!(cx.effects.is_empty());
    }

    #[test]
    fn native_events_keep_draft_on_reopen_failure_and_merge_latest_pool() {
        let mut page = Screen::default();
        let mut cx = Ctx::default();
        page.on(&Event::Open("audio".into()), &mut cx);
        assert!(matches!(
            cx.effects.as_slice(),
            [Effect::Request(_, PanelCommand::GetConfig)]
        ));
        let old = profile();
        page.on(&Event::Reply("config".into(), Ok(old.clone())), &mut cx);
        let key = "set_audio_tts_volume_percent";
        let path = "/audio/tts_volume_percent";
        cx.set(key, "73");
        page.on(&Event::Edited(key.into()), &mut cx);
        page.on(&Event::Action("models".into()), &mut cx);
        assert!(matches!(cx.effects.last(),Some(Effect::Go(target,_)) if target=="models"));
        let mut fresh = old.clone();
        fresh["model_router"]["providers"] = json!([{"id":"recent"}]);
        page.on(&Event::Open("".into()), &mut cx);
        page.on(&Event::Reply("config".into(), Ok(fresh.clone())), &mut cx);
        assert_eq!(page.edits[path], "73");
        page.on(&Event::Action("save".into()), &mut cx);
        page.on(&Event::Reply("config".into(), Ok(old.clone())), &mut cx);
        assert_eq!(page.pending, Some("prepare"));
        fresh["extra"]["preserve_me"] = json!(456);
        page.on(&Event::Reply("prepare".into(), Ok(fresh.clone())), &mut cx);
        let Some(Effect::Request(_, PanelCommand::SaveConfig { config_json })) = cx.effects.last()
        else {
            panic!("missing save");
        };
        let outbound: Value = serde_json::from_str(config_json).unwrap();
        fresh["audio"]["tts_volume_percent"] = json!(73);
        assert_eq!(outbound, fresh);
        page.on(
            &Event::Reply("save".into(), Err("secret fake path and stack".into())),
            &mut cx,
        );
        assert!(!page.notice.contains("secret"));
        assert_eq!(page.edits[path], "73");
        page.on(&Event::Action("save".into()), &mut cx);
        page.on(&Event::Reply("prepare".into(), Ok(fresh)), &mut cx);
        assert!(page.edits.is_empty());
    }

    #[test]
    fn audio_tts_probe_and_audition_guard_busy_and_format_safe_result() {
        let cfg = serde_json::to_value(meapet_config::ConfigV2::default()).unwrap();
        let mut page = Screen {
            section: GROUPS.iter().position(|g| g.key == "audio"),
            config: cfg,
            ..Default::default()
        };
        page.edits.insert("/tts/gsv_speed", "1.2".into());
        let mut ui = Ui::default();
        page.render(&mut ui);
        assert!(ui.rows.iter().any(|r| matches!(
            r,
            Node::Label(crate::ui::Tone::Muted, s) if s.contains("语音设置存在未保存修改")
        )));

        let mut cx = Ctx::default();
        page.on(&Event::Action("audio.test_tts".into()), &mut cx);
        page.on(&Event::Action("audio.test_tts".into()), &mut cx);
        page.on(&Event::Action("audio.audition_tts".into()), &mut cx);
        assert_eq!(cx.effects.len(), 1);
        assert!(matches!(
            cx.effects.first(),
            Some(Effect::Request(tag, PanelCommand::TestConnectivity { target }))
                if tag == "audio.test_tts" && target == "tts"
        ));
        let mut busy_ui = Ui::default();
        page.render(&mut busy_ui);
        assert!(busy_ui
            .rows
            .iter()
            .any(|r| matches!(r, Node::Label(crate::ui::Tone::Progress, _))));

        page.on(
            &Event::Reply(
                "audio.test_tts".into(),
                Ok(json!({
                    "ok": true,
                    "duration_ms": 820,
                    "synthesis_ms": 145,
                    "played": false
                })),
            ),
            &mut cx,
        );
        assert!(!page.live.audio.tts_busy);
        assert!(
            page.live.audio.tts_result.contains("820 ms")
                && page.live.audio.tts_result.contains("145 ms")
        );

        page.on(&Event::Action("audio.audition_tts".into()), &mut cx);
        assert!(matches!(
            cx.effects.last(),
            Some(Effect::Request(tag, PanelCommand::TestConnectivity { target }))
                if tag == "audio.audition_tts" && target == "tts_audition"
        ));
        page.on(
            &Event::Reply(
                "audio.audition_tts".into(),
                Ok(json!({
                    "ok": true,
                    "duration_ms": 910,
                    "synthesis_ms": 160,
                    "played": true
                })),
            ),
            &mut cx,
        );
        assert!(
            page.live.audio.tts_result.contains("已试听")
                && page.live.audio.tts_result.contains("910 ms")
                && page.live.audio.tts_result.contains("160 ms")
        );

        page.on(&Event::Action("audio.test_tts".into()), &mut cx);
        page.on(
            &Event::Reply(
                "audio.test_tts".into(),
                Err(r"C:\secret\api_key=sk-12345".into()),
            ),
            &mut cx,
        );
        assert!(!page.live.audio.tts_result.contains("sk-12345"));
        assert!(!page.live.audio.tts_result.contains("secret"));
    }

    #[test]
    fn audio_mic_scan_preserves_saved_device_and_merge_clears_legacy_index() {
        let mut cfg = serde_json::to_value(meapet_config::ConfigV2::default()).unwrap();
        cfg["voice_input"]["input_device_name"] = json!("SavedMic");
        cfg["voice_input"]["input_device_index"] = json!(3);

        let mut page = Screen::default();
        let mut cx = Ctx::default();
        page.on(&Event::Open("audio".into()), &mut cx);
        page.on(&Event::Reply("config".into(), Ok(cfg.clone())), &mut cx);
        assert!(cx.effects.iter().any(|e| matches!(
            e,
            Effect::Request(tag, PanelCommand::ListInputDevices) if tag == "audio.mics"
        )));
        assert!(cx.effects.iter().any(|e| matches!(
            e,
            Effect::Request(tag, PanelCommand::ListVoicePacks) if tag == "audio.packs"
        )));

        cx.set("audio.mic_pick", "stale");
        page.on(
            &Event::Reply(
                "audio.mics".into(),
                Ok(json!({ "devices": ["USB Mic", "Headset", "USB Mic"] })),
            ),
            &mut cx,
        );
        assert!(cx.get("audio.mic_pick").is_empty());

        let mut ui = Ui::default();
        page.render(&mut ui);
        let choices = ui
            .rows
            .iter()
            .find_map(|r| match r {
                Node::Select(k, _, sel, items, _) if k == "audio.mic_pick" => {
                    assert_eq!(sel, "SavedMic");
                    Some(items.clone())
                }
                _ => None,
            })
            .expect("missing mic selector");
        assert_eq!(choices[0], ("".into(), "系统默认麦克风".into()));
        assert_eq!(choices[1], ("USB Mic".into(), "USB Mic".into()));
        assert_eq!(choices[2], ("Headset".into(), "Headset".into()));
        assert_eq!(
            choices[3],
            ("SavedMic".into(), "SavedMic（当前配置）".into())
        );

        cx.set("audio.mic_pick", "USB Mic");
        page.on(&Event::Action("audio.mic_pick".into()), &mut cx);
        assert_eq!(page.edits[VOICE_INPUT_DEVICE], "USB Mic");

        page.on(&Event::Action("save".into()), &mut cx);
        page.on(&Event::Reply("prepare".into(), Ok(cfg.clone())), &mut cx);
        let Some(Effect::Request(_, PanelCommand::SaveConfig { config_json })) = cx.effects.last()
        else {
            panic!("missing save config");
        };
        let saved: Value = serde_json::from_str(config_json).unwrap();
        assert_eq!(saved["voice_input"]["input_device_name"], "USB Mic");
        assert!(saved["voice_input"].get("input_device_index").is_none());

        page.pending = None;
        cx.set("audio.mic_pick", "SavedMic");
        page.on(&Event::Action("audio.mic_pick".into()), &mut cx);
        assert!(!page.edits.contains_key(VOICE_INPUT_DEVICE));

        page.on(&Event::Action("audio.scan_mics".into()), &mut cx);
        assert!(matches!(
            cx.effects.last(),
            Some(Effect::Request(tag, PanelCommand::ListInputDevices)) if tag == "audio.mics"
        ));
    }

    #[test]
    fn audio_voice_packs_render_loading_empty_ready_and_missing() {
        let cfg = serde_json::to_value(meapet_config::ConfigV2::default()).unwrap();
        let mut page = Screen::default();
        let mut cx = Ctx::default();
        page.on(&Event::Open("audio".into()), &mut cx);
        page.on(&Event::Reply("config".into(), Ok(cfg)), &mut cx);

        let mut loading_ui = Ui::default();
        page.render(&mut loading_ui);
        assert!(loading_ui.rows.iter().any(|r| matches!(
            r,
            Node::Label(crate::ui::Tone::Muted, s) if s.contains("正在扫描本机离线语音包")
        )));

        page.on(
            &Event::Reply("audio.packs".into(), Ok(json!({ "packs": [] }))),
            &mut cx,
        );
        let mut empty_ui = Ui::default();
        page.render(&mut empty_ui);
        assert!(empty_ui.rows.iter().any(|r| matches!(
            r,
            Node::Label(crate::ui::Tone::Muted, s) if s.contains("暂未扫描到本机离线语音包")
        )));

        page.on(&Event::Action("audio.scan_packs".into()), &mut cx);
        assert!(matches!(
            cx.effects.last(),
            Some(Effect::Request(tag, PanelCommand::ListVoicePacks)) if tag == "audio.packs"
        ));
        page.on(
            &Event::Reply(
                "audio.packs".into(),
                Ok(json!({
                    "packs": [
                        {
                            "kind": "sherpa_onnx",
                            "name": "mea-zh",
                            "path": "C:\\packs\\mea-zh",
                            "ready": true,
                            "files_found": ["model.onnx", "tokens.txt", "lexicon.txt"],
                            "missing_files": []
                        },
                        {
                            "kind": "gpt_sovits",
                            "name": "mea-gsv",
                            "path": "C:\\packs\\mea-gsv",
                            "ready": false,
                            "files_found": ["ref.wav"],
                            "missing_files": ["gpt.ckpt", "sovits.pth"]
                        }
                    ]
                })),
            ),
            &mut cx,
        );
        let mut packs_ui = Ui::default();
        page.render(&mut packs_ui);
        assert!(packs_ui.rows.iter().any(|r| matches!(
            r,
            Node::Pair(l, v) if l == "Sherpa ONNX · mea-zh" && v == "已就绪（3 项文件）"
        )));
        assert!(packs_ui.rows.iter().any(|r| matches!(
            r,
            Node::Pair(l, v) if l == "GPT-SoVITS · mea-gsv" && v == "缺少 2 项文件"
        )));
        assert!(packs_ui.rows.iter().any(|r| matches!(
            r,
            Node::Actions(items, _)
                if items.iter().any(|(k, label)| k == "audio.use_pack:0" && label == "设为当前语音目录")
        )));
        assert!(!packs_ui.rows.iter().any(|r| matches!(
            r,
            Node::Actions(items, _) if items.iter().any(|(k, _)| k == "audio.use_pack:1")
        )));
    }

    #[test]
    fn audio_voice_pack_install_guards_busy_sanitizes_errors_and_refreshes_list() {
        let cfg = serde_json::to_value(meapet_config::ConfigV2::default()).unwrap();
        let mut page = Screen::default();
        let mut cx = Ctx::default();
        page.on(&Event::Open("audio".into()), &mut cx);
        page.on(&Event::Reply("config".into(), Ok(cfg)), &mut cx);
        page.on(
            &Event::Reply("audio.packs".into(), Ok(json!({ "packs": [] }))),
            &mut cx,
        );
        cx.effects.clear();

        // Trigger install and verify re-entrant clicks are ignored
        page.on(&Event::Action("audio.install_onnx".into()), &mut cx);
        page.on(&Event::Action("audio.install_onnx".into()), &mut cx);
        let install_reqs = cx
            .effects
            .iter()
            .filter(|e| {
                matches!(
                    e,
                    Effect::Request(tag, PanelCommand::InstallVoicePack { preset })
                        if tag == "audio.install_onnx" && preset == "aishell3_onnx"
                )
            })
            .count();
        assert_eq!(install_reqs, 1);
        assert!(page.live.audio.pack_installing);

        let mut busy_ui = Ui::default();
        page.render(&mut busy_ui);
        assert!(busy_ui.rows.iter().any(|r| matches!(
            r,
            Node::Label(crate::ui::Tone::Progress, s) if s.contains("AISHELL-3")
        )));
        assert!(!busy_ui.rows.iter().any(|r| matches!(
            r,
            Node::Actions(items, _) if items.iter().any(|(k, _)| k == "audio.install_onnx")
        )));

        // Sanitize error containing secret/path
        page.on(
            &Event::Reply(
                "audio.install_onnx".into(),
                Err(r"C:\Users\secret\token=xyz failed".into()),
            ),
            &mut cx,
        );
        assert!(!page.live.audio.pack_installing);
        assert!(page.live.audio.pack_install_error);
        assert!(!page.live.audio.pack_install_result.contains("secret"));
        assert!(!page.live.audio.pack_install_result.contains("token"));

        // Retry install -> succeeds, populates packs without altering config, and triggers ListVoicePacks refresh
        cx.effects.clear();
        page.on(&Event::Action("audio.install_onnx".into()), &mut cx);
        page.on(
            &Event::Reply(
                "audio.install_onnx".into(),
                Ok(json!({
                    "preset": "aishell3_onnx",
                    "already_installed": false,
                    "packs": [{
                        "kind": "sherpa_onnx",
                        "name": live::BUILTIN_ONNX_PACK_NAME,
                        "path": "C:\\data\\addons\\onnx-ab468db3a3308cdd861495e0db2f25d79418a0c00639f74944c7cdf5dd8c6ec1",
                        "ready": true,
                        "files_found": ["model.onnx", "tokens.txt"],
                        "missing_files": []
                    }]
                })),
            ),
            &mut cx,
        );
        assert!(!page.live.audio.pack_installing);
        assert!(!page.live.audio.pack_install_error);
        assert!(page.edits.is_empty(), "install must never modify config");
        assert!(cx.effects.iter().any(|e| matches!(
            e,
            Effect::Request(tag, PanelCommand::ListVoicePacks) if tag == "audio.packs"
        )));
    }

    #[test]
    fn audio_use_voice_pack_maps_all_engines_and_preserves_unrelated_edits() {
        let base_cfg = serde_json::to_value(meapet_config::ConfigV2::default()).unwrap();
        let mut page = Screen::default();
        let mut cx = Ctx::default();
        page.on(&Event::Open("audio".into()), &mut cx);
        page.on(
            &Event::Reply("config".into(), Ok(base_cfg.clone())),
            &mut cx,
        );
        page.on(
            &Event::Reply(
                "audio.packs".into(),
                Ok(json!({
                    "packs": [
                        {
                            "kind": "sherpa_onnx",
                            "name": "aishell3",
                            "path": "C:\\data\\addons\\onnx-demo",
                            "ready": true,
                            "files_found": ["model.onnx", "tokens.txt"],
                            "missing_files": []
                        },
                        {
                            "kind": "vits",
                            "name": "mea-vits",
                            "path": "C:\\data\\voice_packs\\mea-vits",
                            "ready": true,
                            "files_found": ["model.onnx", "tokens.txt", "lexicon.txt"],
                            "missing_files": []
                        },
                        {
                            "kind": "gpt_sovits",
                            "name": "mea-gsv",
                            "path": "C:\\data\\voice_packs\\mea-gsv",
                            "ready": true,
                            "files_found": ["t2s_encoder.onnx"],
                            "missing_files": []
                        }
                    ]
                })),
            ),
            &mut cx,
        );

        // Stage an unrelated draft edit + a stale TTS dir edit
        page.edits.insert("/display/fps", "60".into());
        page.edits
            .insert("/tts/onnx_model_dir", "C:\\old\\onnx".into());

        let cases = [
            (
                0usize,
                "sherpa_onnx",
                "onnx_model_dir",
                "C:\\data\\addons\\onnx-demo",
            ),
            (
                1usize,
                "vits_onnx",
                "vits_model_dir",
                "C:\\data\\voice_packs\\mea-vits",
            ),
            (
                2usize,
                "gpt_sovits",
                "gsv_root",
                "C:\\data\\voice_packs\\mea-gsv",
            ),
        ];
        let mut current_cfg = base_cfg;
        for (idx, expected_engine, field_key, expected_path) in cases {
            cx.effects.clear();
            page.on(&Event::Action(format!("audio.use_pack:{idx}")), &mut cx);
            assert!(matches!(
                cx.effects.last(),
                Some(Effect::Request(tag, PanelCommand::GetConfig)) if tag == "voice_pack_prepare"
            ));
            page.on(
                &Event::Reply("voice_pack_prepare".into(), Ok(current_cfg.clone())),
                &mut cx,
            );
            let Some(Effect::Request(tag, PanelCommand::SaveConfig { config_json })) =
                cx.effects.last()
            else {
                panic!("expected SaveConfig for pack {idx}");
            };
            assert_eq!(tag, "voice_pack_save");
            let saved: Value = serde_json::from_str(config_json).unwrap();
            assert_eq!(saved["tts"]["enabled"], json!(true));
            assert_eq!(saved["tts"]["engine"], json!(expected_engine));
            assert_eq!(saved["tts"][field_key], json!(expected_path));
            // Unrelated draft edit must NOT be silently saved
            assert_eq!(saved["display"]["fps"], current_cfg["display"]["fps"]);

            current_cfg = saved.clone();
            page.on(&Event::Reply("voice_pack_save".into(), Ok(saved)), &mut cx);
            assert_eq!(
                page.edits.get("/display/fps").map(String::as_str),
                Some("60")
            );
            assert!(!page.edits.contains_key("/tts/onnx_model_dir"));
            // Status feedback must never leak raw local path
            assert!(!cx.message.contains("C:\\"));

            let mut ui = Ui::default();
            page.render(&mut ui);
            assert!(ui.rows.iter().any(|r| matches!(
                r,
                Node::Pair(_, v) if v.starts_with("当前已选用")
            )));
            assert!(!ui.rows.iter().any(|r| matches!(
                r,
                Node::Actions(items, _)
                    if items.iter().any(|(k, _)| k == &format!("audio.use_pack:{idx}"))
            )));
        }
    }

    #[test]
    fn pet_live_controls_sync_state_toggle_standby_and_adjust_volume() {
        let mut page = Screen {
            config: profile(),
            section: GROUPS.iter().position(|g| g.key == "models"),
            ..Default::default()
        };
        page.live.sync_from_config(&page.config);
        let mut cx = Ctx::default();
        page.on(&Event::Action("group_pet".into()), &mut cx);
        assert!(matches!(
            cx.effects.last(),
            Some(Effect::Request(tag, PanelCommand::GetState)) if tag == "pet.state"
        ));

        cx.set("pet.live.standby", "false");
        page.on(
            &Event::Reply(
                "pet.state".into(),
                Ok(json!({
                    "event": "state_snapshot",
                    "id": 1,
                    "state": {
                        "render_mode": "live2d",
                        "standby_click_through": true,
                        "size_factor": 1.2,
                        "live2d_scale": 1.1,
                        "live2d_offset": [0.1, -0.05],
                        "fps": 60,
                        "last_motion": "TapHead",
                        "last_expression": "happy"
                    }
                })),
            ),
            &mut cx,
        );
        assert!(page.live.pet.standby);
        assert!(cx.get("pet.live.standby").is_empty());

        let mut ui = Ui::default();
        page.render(&mut ui);
        assert!(ui.rows.iter().any(|r| matches!(
            r,
            Node::Pair(l, v) if l == "当前渲染模式" && v == "Live2D · 比例 120% · 60 FPS"
        )));
        assert!(ui
            .rows
            .iter()
            .any(|r| matches!(r, Node::Pair(l, v) if l == "实时朗读音量" && v == "50%")));
        assert!(ui.rows.iter().any(|r| matches!(
            r,
            Node::Pair(l, v) if l == "最近动作 / 表情" && v == "TapHead / happy"
        )));
        assert!(ui
            .rows
            .iter()
            .any(|r| matches!(r, Node::Check(k, _, true) if k == "pet.live.standby")));

        cx.set("pet.live.standby", "false");
        page.on(&Event::Action("pet.live.standby".into()), &mut cx);
        assert!(matches!(
            cx.effects.last(),
            Some(Effect::Request(tag, PanelCommand::SetStandbyClickThrough { enabled: false }))
                if tag == "pet.live.standby"
        ));
        page.on(
            &Event::Reply(
                "pet.live.standby".into(),
                Ok(json!({
                    "detail": "standby_click_through=false",
                    "state": { "standby_click_through": false }
                })),
            ),
            &mut cx,
        );
        assert!(!page.live.pet.standby);
        assert!(cx.get("pet.live.standby").is_empty());

        // Volume step down, mute, unmute, and clamp boundaries.
        page.on(&Event::Action("pet.live.vol_down".into()), &mut cx);
        assert!(matches!(
            cx.effects.last(),
            Some(Effect::Request(tag, PanelCommand::SetVolume { tts_volume_percent: 40 }))
                if tag == "pet.live.volume"
        ));
        page.on(
            &Event::Reply(
                "pet.live.volume".into(),
                Ok(json!({ "detail": "tts_volume_percent=40", "state": {} })),
            ),
            &mut cx,
        );
        assert_eq!(page.live.pet.volume, 40);

        page.on(&Event::Action("pet.live.vol_mute".into()), &mut cx);
        assert!(matches!(
            cx.effects.last(),
            Some(Effect::Request(tag, PanelCommand::SetVolume { tts_volume_percent: 0 }))
                if tag == "pet.live.volume"
        ));
        page.on(
            &Event::Reply(
                "pet.live.volume".into(),
                Ok(json!({ "detail": "tts_volume_percent=0", "state": {} })),
            ),
            &mut cx,
        );
        assert_eq!(page.live.pet.volume, 0);

        page.on(&Event::Action("pet.live.vol_mute".into()), &mut cx);
        assert!(matches!(
            cx.effects.last(),
            Some(Effect::Request(tag, PanelCommand::SetVolume { tts_volume_percent: 40 }))
                if tag == "pet.live.volume"
        ));
        page.on(
            &Event::Reply(
                "pet.live.volume".into(),
                Ok(json!({ "detail": "tts_volume_percent=40", "state": {} })),
            ),
            &mut cx,
        );
        assert_eq!(page.live.pet.volume, 40);

        page.live.pet.volume = 95;
        page.on(&Event::Action("pet.live.vol_up".into()), &mut cx);
        assert!(matches!(
            cx.effects.last(),
            Some(Effect::Request(
                _,
                PanelCommand::SetVolume {
                    tts_volume_percent: 100
                }
            ))
        ));
        page.on(
            &Event::Reply(
                "pet.live.volume".into(),
                Ok(json!({ "detail": "tts_volume_percent=100", "state": {} })),
            ),
            &mut cx,
        );

        page.live.pet.volume = 5;
        page.on(&Event::Action("pet.live.vol_down".into()), &mut cx);
        assert!(matches!(
            cx.effects.last(),
            Some(Effect::Request(
                _,
                PanelCommand::SetVolume {
                    tts_volume_percent: 0
                }
            ))
        ));
        page.on(
            &Event::Reply(
                "pet.live.volume".into(),
                Ok(json!({ "detail": "tts_volume_percent=0", "state": {} })),
            ),
            &mut cx,
        );

        // Standby error reverts checkbox and resets form override.
        cx.set("pet.live.standby", "true");
        page.on(&Event::Action("pet.live.standby".into()), &mut cx);
        page.on(
            &Event::Reply("pet.live.standby".into(), Err("offline".into())),
            &mut cx,
        );
        assert!(!page.live.pet.standby);
        assert!(cx.get("pet.live.standby").is_empty());
    }

    #[test]
    fn pet_live_display_viewport_preview_expression_and_motion() {
        let mut page = Screen {
            config: profile(),
            section: GROUPS.iter().position(|g| g.key == "pet"),
            ..Default::default()
        };
        let mut cx = Ctx::default();

        page.live.pet.size_factor = 2.95;
        page.on(&Event::Action("pet.live.size_up".into()), &mut cx);
        assert!(matches!(
            cx.effects.last(),
            Some(Effect::Request(tag, PanelCommand::UpdatePetDisplay { size_factor: Some(sf), .. }))
                if tag == "pet.live.display" && (*sf - 3.0).abs() < 1e-5
        ));
        page.live.pet.size_factor = 0.35;
        page.on(&Event::Action("pet.live.size_down".into()), &mut cx);
        assert!(matches!(
            cx.effects.last(),
            Some(Effect::Request(_, PanelCommand::UpdatePetDisplay { size_factor: Some(sf), .. }))
                if (*sf - 0.3).abs() < 1e-5
        ));
        page.on(&Event::Action("pet.live.size_reset".into()), &mut cx);
        assert!(matches!(
            cx.effects.last(),
            Some(Effect::Request(_, PanelCommand::UpdatePetDisplay { size_factor: Some(sf), .. }))
                if (*sf - 1.0).abs() < 1e-5
        ));

        page.live.pet.live2d_scale = 0.1;
        page.on(&Event::Action("pet.live.l2d_zoom_out".into()), &mut cx);
        assert!(matches!(
            cx.effects.last(),
            Some(Effect::Request(_, PanelCommand::UpdatePetDisplay { live2d_scale: Some(ls), .. }))
                if (*ls - 0.05).abs() < 1e-5
        ));
        page.live.pet.live2d_offset = [0.98, -0.98];
        page.on(&Event::Action("pet.live.l2d_right".into()), &mut cx);
        assert!(matches!(
            cx.effects.last(),
            Some(Effect::Request(_, PanelCommand::UpdatePetDisplay { live2d_offset_x: Some(ox), .. }))
                if (*ox - 1.0).abs() < 1e-5
        ));
        page.on(&Event::Action("pet.live.l2d_down".into()), &mut cx);
        assert!(matches!(
            cx.effects.last(),
            Some(Effect::Request(_, PanelCommand::UpdatePetDisplay { live2d_offset_y: Some(oy), .. }))
                if (*oy + 1.0).abs() < 1e-5
        ));
        page.on(&Event::Action("pet.live.l2d_reset".into()), &mut cx);
        assert!(matches!(
            cx.effects.last(),
            Some(Effect::Request(_, PanelCommand::UpdatePetDisplay {
                live2d_scale: Some(ls),
                live2d_offset_x: Some(ox),
                live2d_offset_y: Some(oy),
                ..
            })) if (*ls - 1.0).abs() < 1e-5 && ox.abs() < 1e-5 && oy.abs() < 1e-5
        ));
        // Drain the 7 display requests above with a stale CommandAck snapshot;
        // committed values must not be rolled back by async host state lag.
        for _ in 0..7 {
            page.on(
                &Event::Reply(
                    "pet.live.display".into(),
                    Ok(json!({
                        "detail": "display updated (size=100% fps=30)",
                        "state": {
                            "size_factor": 0.5,
                            "live2d_scale": 0.5,
                            "live2d_offset": [0.5, 0.5],
                            "fps": 60
                        }
                    })),
                ),
                &mut cx,
            );
        }
        assert!((page.live.pet.size_factor - 1.0).abs() < 1e-5);
        assert!((page.live.pet.live2d_scale - 1.0).abs() < 1e-5);
        assert!(page.live.pet.live2d_offset[0].abs() < 1e-5);
        assert!(page.live.pet.live2d_offset[1].abs() < 1e-5);
        assert_eq!(page.live.pet.fps, 60);

        // Failed display update reverts to the last committed values.
        page.on(&Event::Action("pet.live.size_up".into()), &mut cx);
        assert!((page.live.pet.size_factor - 1.1).abs() < 1e-5);
        page.on(
            &Event::Reply("pet.live.display".into(), Err("offline".into())),
            &mut cx,
        );
        assert!((page.live.pet.size_factor - 1.0).abs() < 1e-5);

        page.on(&Event::Action("pet.live.l2d_preview".into()), &mut cx);
        assert!(matches!(
            cx.effects.last(),
            Some(Effect::Request(tag, PanelCommand::GetLive2dPreview)) if tag == "pet.live.preview"
        ));
        page.on(
            &Event::Reply(
                "pet.live.preview".into(),
                Ok(json!({ "width": 512, "height": 640 })),
            ),
            &mut cx,
        );
        assert_eq!(page.live.pet.feedback, "Live2D 渲染预览就绪（512×640）。");

        page.on(
            &Event::Reply(
                "pet.live.preview".into(),
                Err("请先启用 Live2D 并保存，再刷新预览。".into()),
            ),
            &mut cx,
        );
        assert!(page.live.pet.feedback.contains("Live2D"));

        cx.set("pet.live.expr_pick", "curious");
        page.on(&Event::Action("pet.live.expr_pick".into()), &mut cx);
        assert!(cx.get("pet.live.expr_pick").is_empty());
        page.on(&Event::Action("pet.live.expr_apply".into()), &mut cx);
        assert!(matches!(
            cx.effects.last(),
            Some(Effect::Request(tag, PanelCommand::SetExpression { name }))
                if tag == "pet.live.expr" && name == "curious"
        ));

        cx.set("pet.live.motion_pick", "TapHead");
        page.on(&Event::Action("pet.live.motion_pick".into()), &mut cx);
        assert!(cx.get("pet.live.motion_pick").is_empty());
        page.on(&Event::Action("pet.live.motion_apply".into()), &mut cx);
        assert!(matches!(
            cx.effects.last(),
            Some(Effect::Request(tag, PanelCommand::TriggerMotion { group, index: -1 }))
                if tag == "pet.live.motion" && group == "TapHead"
        ));
    }
}
