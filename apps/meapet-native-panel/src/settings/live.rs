//! Live IPC controls embedded in the `audio` and `pet` settings groups.
//! Kept separate from config draft merging so immediate actions never dirty
//! unrelated settings fields.
use super::{fields::text, Edits};
use crate::ui::{Ctx, Ui};
use meapet_protocol::PanelCommand;
use serde_json::Value;

pub(super) const VOICE_INPUT_DEVICE: &str = "/voice_input/input_device_name";
pub(super) const BUILTIN_ONNX_PACK_NAME: &str =
    "onnx-ab468db3a3308cdd861495e0db2f25d79418a0c00639f74944c7cdf5dd8c6ec1";

pub(super) fn voice_pack_target(kind: &str) -> Option<(&'static str, &'static str)> {
    match kind {
        "sherpa_onnx" => Some(("sherpa_onnx", "/tts/onnx_model_dir")),
        "vits" | "vits_onnx" => Some(("vits_onnx", "/tts/vits_model_dir")),
        "gpt_sovits" => Some(("gpt_sovits", "/tts/gsv_root")),
        _ => None,
    }
}

fn same_dir_path(a: &str, b: &str) -> bool {
    let norm = |s: &str| s.trim().replace('\\', "/").trim_end_matches('/').to_owned();
    let a = norm(a);
    let b = norm(b);
    if a.is_empty() || b.is_empty() {
        return false;
    }
    if cfg!(windows) {
        a.eq_ignore_ascii_case(&b)
    } else {
        a == b
    }
}

fn parse_voice_packs(v: &Value) -> Option<Vec<VoicePackSummary>> {
    let arr = v.get("packs").and_then(Value::as_array)?;
    let mut packs = Vec::with_capacity(arr.len());
    for item in arr {
        let kind = item
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let name = item
            .get("name")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("未命名语音包")
            .to_owned();
        let path = item
            .get("path")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_owned();
        let ready = item.get("ready").and_then(Value::as_bool).unwrap_or(false);
        let found_count = item
            .get("files_found")
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        let missing_count = item
            .get("missing_files")
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        packs.push(VoicePackSummary {
            kind,
            name,
            path,
            ready,
            found_count,
            missing_count,
        });
    }
    Some(packs)
}

const EXPR_CHOICES: &[(&str, &str)] = &[
    ("neutral", "自然 (neutral)"),
    ("happy", "开心 (happy)"),
    ("curious", "好奇 (curious)"),
    ("angry", "生气 (angry)"),
    ("annoyed", "不悦 (annoyed)"),
];

const MOTION_CHOICES: &[(&str, &str)] = &[
    ("Idle", "待机 (Idle)"),
    ("TapBody", "轻点身体 (TapBody)"),
    ("TapHead", "轻点头部 (TapHead)"),
    ("Angry", "生气 (Angry)"),
];

fn sanitize_feedback(detail: &str, fallback: &'static str) -> String {
    let text = detail.trim();
    let lower = text.to_ascii_lowercase();
    if text.is_empty()
        || text.chars().count() > 200
        || text.chars().any(char::is_control)
        || text.contains(['{', '}', '\\', '/'])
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
        return fallback.to_owned();
    }
    text.to_owned()
}

fn round_step(v: f32) -> f32 {
    let r = (v * 100.0).round() / 100.0;
    if r == 0.0 {
        0.0
    } else {
        r
    }
}

pub(super) fn voice_pack_kind_cn(kind: &str) -> &'static str {
    match kind {
        "sherpa_onnx" => "Sherpa ONNX",
        "vits" | "vits_onnx" => "VITS",
        "gpt_sovits" => "GPT-SoVITS",
        _ => "离线语音包",
    }
}

fn render_mode_cn(mode: &str, loading: bool) -> &'static str {
    match mode {
        "live2d" => "Live2D",
        "sprite" => "静态立绘",
        "headless" => "无界面模式",
        "" if loading => "正在同步…",
        "" => "未同步",
        _ => "自定义模式",
    }
}

pub(super) struct VoicePackSummary {
    pub kind: String,
    pub name: String,
    pub path: String,
    pub ready: bool,
    pub found_count: usize,
    pub missing_count: usize,
}

#[derive(Default)]
pub(super) struct AudioLive {
    pub tts_busy: bool,
    pub tts_audition: bool,
    pub tts_result: String,
    pub mics_loading: bool,
    pub mics_loaded: bool,
    pub mics: Vec<String>,
    pub mics_error: String,
    pub packs_loading: bool,
    pub packs_loaded: bool,
    pub packs: Vec<VoicePackSummary>,
    pub packs_error: String,
    pub pack_installing: bool,
    pub pack_install_result: String,
    pub pack_install_error: bool,
}

impl AudioLive {
    fn enter(&mut self, cx: &mut Ctx) {
        if !self.mics_loaded && !self.mics_loading {
            self.mics_loading = true;
            self.mics_error.clear();
            cx.request("audio.mics", PanelCommand::ListInputDevices);
        }
        if !self.packs_loaded && !self.packs_loading {
            self.packs_loading = true;
            self.packs_error.clear();
            cx.request("audio.packs", PanelCommand::ListVoicePacks);
        }
    }

    pub(super) fn render(&self, ui: &mut Ui, config: &Value, edits: &Edits) {
        ui.card_begin("语音试听与设备检查", None);
        if edits
            .keys()
            .any(|p| p.starts_with("/tts/") || p.starts_with("/audio/"))
        {
            ui.muted("语音设置存在未保存修改，试听将按已保存配置执行。");
        }
        if self.tts_busy {
            ui.progress(if self.tts_audition {
                "正在合成并试听当前朗读…"
            } else {
                "正在测试语音合成…"
            });
        } else {
            ui.actions(&[
                ("audio.test_tts", "测试语音合成"),
                ("audio.audition_tts", "试听当前朗读"),
            ]);
        }
        if !self.tts_result.is_empty() {
            ui.text(&self.tts_result);
        }

        let current_mic = edits
            .get(VOICE_INPUT_DEVICE)
            .map(String::as_str)
            .unwrap_or_else(|| text(config, VOICE_INPUT_DEVICE));
        let mut owned_choices: Vec<(String, String)> = Vec::with_capacity(self.mics.len() + 2);
        owned_choices.push((String::new(), "系统默认麦克风".into()));
        for name in &self.mics {
            owned_choices.push((name.clone(), name.clone()));
        }
        if !current_mic.is_empty() && !self.mics.iter().any(|m| m == current_mic) {
            owned_choices.push((current_mic.to_owned(), format!("{current_mic}（当前配置）")));
        }
        let choice_refs: Vec<(&str, &str)> = owned_choices
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        ui.select("audio.mic_pick", "输入麦克风", current_mic, &choice_refs);
        if self.mics_loading {
            ui.muted("正在刷新麦克风列表…");
        } else if !self.mics_error.is_empty() {
            ui.warn(&self.mics_error);
        }

        ui.actions(&[
            ("audio.scan_mics", "刷新麦克风"),
            ("audio.scan_packs", "扫描离线语音包"),
        ]);

        let builtin_ready = self
            .packs
            .iter()
            .any(|p| p.ready && p.kind == "sherpa_onnx" && p.name == BUILTIN_ONNX_PACK_NAME);
        if self.pack_installing {
            ui.progress("正在下载并校验内置离线语音包（AISHELL-3，约 30 MB）…");
        } else if builtin_ready {
            ui.muted("内置离线语音包（AISHELL-3）已安装，可在下方直接选用。");
        } else {
            ui.button("audio.install_onnx", "安装内置语音包 (AISHELL-3)");
        }
        if !self.pack_install_result.is_empty() {
            if self.pack_install_error {
                ui.warn(&self.pack_install_result);
            } else {
                ui.text(&self.pack_install_result);
            }
        }

        if self.packs_loading {
            ui.muted("正在扫描本机离线语音包…");
        } else if !self.packs_error.is_empty() {
            ui.warn(&self.packs_error);
        }
        if self.packs_loaded && self.packs.is_empty() && !self.packs_loading {
            ui.muted("暂未扫描到本机离线语音包。");
        } else if self.packs_loaded && !self.packs.is_empty() {
            let saved_enabled = config
                .pointer("/tts/enabled")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let saved_engine = text(config, "/tts/engine");
            for (idx, pack) in self.packs.iter().enumerate() {
                let target = voice_pack_target(&pack.kind);
                let active = pack.ready
                    && !pack.path.is_empty()
                    && saved_enabled
                    && target.is_some_and(|(engine, dir_field)| {
                        saved_engine == engine && same_dir_path(text(config, dir_field), &pack.path)
                    });
                let label = format!("{} · {}", voice_pack_kind_cn(&pack.kind), pack.name);
                let value = if active {
                    format!("当前已选用（{} 项文件）", pack.found_count)
                } else if pack.ready {
                    format!("已就绪（{} 项文件）", pack.found_count)
                } else {
                    format!("缺少 {} 项文件", pack.missing_count)
                };
                ui.pair(&label, &value);
                if pack.ready && !active && !pack.path.is_empty() && target.is_some() {
                    ui.button(&format!("audio.use_pack:{idx}"), "设为当前语音目录");
                }
            }
        }
        ui.card_end();
    }

    fn handle_action(&mut self, key: &str, cx: &mut Ctx) -> bool {
        match key {
            "audio.test_tts" => {
                if self.tts_busy {
                    return true;
                }
                self.tts_busy = true;
                self.tts_audition = false;
                self.tts_result.clear();
                cx.request(
                    "audio.test_tts",
                    PanelCommand::TestConnectivity {
                        target: "tts".into(),
                    },
                );
                cx.status("正在测试语音合成…");
                true
            }
            "audio.audition_tts" => {
                if self.tts_busy {
                    return true;
                }
                self.tts_busy = true;
                self.tts_audition = true;
                self.tts_result.clear();
                cx.request(
                    "audio.audition_tts",
                    PanelCommand::TestConnectivity {
                        target: "tts_audition".into(),
                    },
                );
                cx.status("正在合成并试听当前朗读…");
                true
            }
            "audio.scan_mics" => {
                if !self.mics_loading {
                    self.mics_loading = true;
                    self.mics_error.clear();
                    cx.request("audio.mics", PanelCommand::ListInputDevices);
                    cx.status("正在刷新麦克风列表…");
                }
                true
            }
            "audio.scan_packs" => {
                if !self.packs_loading {
                    self.packs_loading = true;
                    self.packs_error.clear();
                    cx.request("audio.packs", PanelCommand::ListVoicePacks);
                    cx.status("正在扫描本机离线语音包…");
                }
                true
            }
            "audio.install_onnx" => {
                if self.pack_installing {
                    return true;
                }
                self.pack_installing = true;
                self.pack_install_result.clear();
                self.pack_install_error = false;
                cx.request(
                    "audio.install_onnx",
                    PanelCommand::InstallVoicePack {
                        preset: "aishell3_onnx".into(),
                    },
                );
                cx.status("正在下载并校验内置离线语音包（AISHELL-3）…");
                cx.redraw();
                true
            }
            _ => false,
        }
    }

    fn handle_reply(&mut self, tag: &str, outcome: &Result<Value, String>, cx: &mut Ctx) -> bool {
        match tag {
            "audio.test_tts" | "audio.audition_tts" => {
                self.tts_busy = false;
                self.tts_result = match outcome {
                    Ok(v) if v.get("ok").and_then(Value::as_bool) == Some(false) => {
                        let msg = v.get("message").and_then(Value::as_str).unwrap_or("");
                        sanitize_feedback(msg, "语音测试未通过，请检查朗读配置。")
                    }
                    Ok(v) => {
                        let dur = v.get("duration_ms").and_then(Value::as_u64);
                        let synth = v.get("synthesis_ms").and_then(Value::as_u64);
                        let played = v.get("played").and_then(Value::as_bool).unwrap_or(false);
                        match (dur, synth) {
                            (Some(d), Some(s)) if played => {
                                format!("语音合成成功并已试听（音频 {d} ms，耗时 {s} ms）。")
                            }
                            (Some(d), Some(s)) if tag == "audio.audition_tts" => {
                                format!(
                                    "语音合成成功（音频 {d} ms，耗时 {s} ms），但本机未能播放试听。"
                                )
                            }
                            (Some(d), Some(s)) => {
                                format!("语音合成成功（音频 {d} ms，耗时 {s} ms）。")
                            }
                            _ if played => "语音合成并试听成功。".into(),
                            _ => "语音合成测试成功。".into(),
                        }
                    }
                    Err(e) => sanitize_feedback(e, "语音测试失败，请检查朗读引擎与配置。"),
                };
                cx.status(&self.tts_result);
                true
            }
            "audio.mics" => {
                self.mics_loading = false;
                match outcome {
                    Ok(v) => {
                        let mut list = Vec::new();
                        if let Some(arr) = v.get("devices").and_then(Value::as_array) {
                            for item in arr {
                                let Some(name) =
                                    item.as_str().map(str::trim).filter(|s| !s.is_empty())
                                else {
                                    continue;
                                };
                                if !list.iter().any(|existing| existing == name) {
                                    list.push(name.to_owned());
                                }
                            }
                        }
                        self.mics = list;
                        self.mics_loaded = true;
                        self.mics_error.clear();
                        cx.reset("audio.mic_pick");
                    }
                    Err(e) => {
                        self.mics_error = sanitize_feedback(
                            e,
                            "暂时无法读取麦克风列表，请检查音频设备与桌宠连接。",
                        );
                    }
                }
                cx.redraw();
                true
            }
            "audio.packs" => {
                self.packs_loading = false;
                match outcome {
                    Ok(v) => {
                        self.packs = parse_voice_packs(v).unwrap_or_default();
                        self.packs_loaded = true;
                        self.packs_error.clear();
                    }
                    Err(e) => {
                        self.packs_error = sanitize_feedback(
                            e,
                            "暂时无法扫描本机离线语音包，请检查桌宠连接后重试。",
                        );
                    }
                }
                cx.redraw();
                true
            }
            "audio.install_onnx" => {
                self.pack_installing = false;
                match outcome {
                    Ok(v) => {
                        self.pack_install_error = false;
                        if let Some(packs) = parse_voice_packs(v) {
                            self.packs = packs;
                            self.packs_loaded = true;
                            self.packs_error.clear();
                        }
                        self.pack_install_result = if v
                            .get("already_installed")
                            .and_then(Value::as_bool)
                            == Some(true)
                        {
                            "内置离线语音包（AISHELL-3）已安装，配置未改动，可在下方直接选用。"
                                .into()
                        } else {
                            "内置离线语音包（AISHELL-3）安装完成，配置未改动，可在下方直接选用。"
                                .into()
                        };
                        if !self.packs_loading {
                            self.packs_loading = true;
                            self.packs_error.clear();
                            cx.request("audio.packs", PanelCommand::ListVoicePacks);
                        }
                    }
                    Err(e) => {
                        self.pack_install_error = true;
                        self.pack_install_result = sanitize_feedback(
                            e,
                            "安装离线语音包失败，请检查网络连接或磁盘权限后重试。",
                        );
                    }
                }
                cx.status(&self.pack_install_result);
                cx.redraw();
                true
            }
            _ => false,
        }
    }
}

pub(super) struct PetLive {
    pub state_loaded: bool,
    pub state_loading: bool,
    manual_refresh: bool,
    pub render_mode: String,
    pub standby: bool,
    prev_standby: bool,
    pub size_factor: f32,
    pub live2d_scale: f32,
    pub live2d_offset: [f32; 2],
    prev_display: (f32, f32, [f32; 2]),
    display_in_flight: usize,
    pub fps: u32,
    pub last_motion: Option<String>,
    pub last_expression: Option<String>,
    pub volume: u8,
    pub prev_nonzero_vol: u8,
    pending_volume: Option<u8>,
    pub expr: String,
    pub motion: String,
    pub feedback: String,
}

impl Default for PetLive {
    fn default() -> Self {
        Self {
            state_loaded: false,
            state_loading: false,
            manual_refresh: false,
            render_mode: String::new(),
            standby: false,
            prev_standby: false,
            size_factor: 1.0,
            live2d_scale: 1.0,
            live2d_offset: [0.0, 0.0],
            prev_display: (1.0, 1.0, [0.0, 0.0]),
            display_in_flight: 0,
            fps: 30,
            last_motion: None,
            last_expression: None,
            volume: 60,
            prev_nonzero_vol: 60,
            pending_volume: None,
            expr: "neutral".into(),
            motion: "Idle".into(),
            feedback: String::new(),
        }
    }
}

impl PetLive {
    fn sync_from_config(&mut self, cfg: &Value) {
        if let Some(vol) = cfg
            .pointer("/audio/tts_volume_percent")
            .and_then(Value::as_u64)
        {
            let vol = vol.min(100) as u8;
            self.volume = vol;
            if vol > 0 {
                self.prev_nonzero_vol = vol;
            }
        }
        if !self.state_loaded {
            if let Some(sf) = cfg
                .pointer("/display/size_factor")
                .and_then(Value::as_f64)
                .map(|x| x as f32)
                .filter(|x| x.is_finite())
            {
                self.size_factor = round_step(sf.clamp(0.3, 3.0));
            }
            if let Some(fps) = cfg.pointer("/display/fps").and_then(Value::as_u64) {
                self.fps = fps as u32;
            }
            if let Some(ls) = cfg
                .pointer("/live2d/scale")
                .and_then(Value::as_f64)
                .map(|x| x as f32)
                .filter(|x| x.is_finite())
            {
                self.live2d_scale = round_step(ls.clamp(0.05, 3.0));
            }
            if let Some(ox) = cfg
                .pointer("/live2d/offset_x")
                .and_then(Value::as_f64)
                .map(|x| x as f32)
                .filter(|x| x.is_finite())
            {
                self.live2d_offset[0] = round_step(ox.clamp(-1.0, 1.0));
            }
            if let Some(oy) = cfg
                .pointer("/live2d/offset_y")
                .and_then(Value::as_f64)
                .map(|x| x as f32)
                .filter(|x| x.is_finite())
            {
                self.live2d_offset[1] = round_step(oy.clamp(-1.0, 1.0));
            }
            if self.display_in_flight == 0 {
                self.prev_display = (self.size_factor, self.live2d_scale, self.live2d_offset);
            }
        }
    }

    fn enter(&mut self, cx: &mut Ctx) {
        if !self.state_loaded && !self.state_loading {
            self.state_loading = true;
            self.manual_refresh = false;
            cx.request("pet.state", PanelCommand::GetState);
        }
    }

    fn apply_snapshot(&mut self, v: &Value, cx: &mut Ctx) {
        let has_state_wrapper = v.get("state").is_some_and(Value::is_object);
        let snap = v.get("state").filter(|s| s.is_object()).unwrap_or(v);
        if !snap.is_object() {
            return;
        }
        if let Some(mode) = snap.get("render_mode").and_then(Value::as_str) {
            self.render_mode = mode.to_owned();
        }
        if let Some(sb) = snap.get("standby_click_through").and_then(Value::as_bool) {
            self.standby = sb;
            self.prev_standby = sb;
            cx.reset("pet.live.standby");
        }
        if let Some(sf) = snap
            .get("size_factor")
            .and_then(Value::as_f64)
            .map(|x| x as f32)
            .filter(|x| x.is_finite())
        {
            if self.display_in_flight == 0 {
                self.size_factor = round_step(sf.clamp(0.3, 3.0));
            }
        }
        if let Some(ls) = snap
            .get("live2d_scale")
            .and_then(Value::as_f64)
            .map(|x| x as f32)
            .filter(|x| x.is_finite())
        {
            if self.display_in_flight == 0 {
                self.live2d_scale = round_step(ls.clamp(0.05, 3.0));
            }
        }
        if let Some((ox, oy)) = snap
            .get("live2d_offset")
            .and_then(Value::as_array)
            .and_then(|a| {
                let ox = a.first()?.as_f64()? as f32;
                let oy = a.get(1)?.as_f64()? as f32;
                (ox.is_finite() && oy.is_finite()).then_some((ox, oy))
            })
        {
            if self.display_in_flight == 0 {
                self.live2d_offset = [
                    round_step(ox.clamp(-1.0, 1.0)),
                    round_step(oy.clamp(-1.0, 1.0)),
                ];
            }
        }
        if self.display_in_flight == 0 {
            self.prev_display = (self.size_factor, self.live2d_scale, self.live2d_offset);
        }
        if let Some(fps) = snap.get("fps").and_then(Value::as_u64) {
            self.fps = fps as u32;
        }
        if snap.get("last_motion").is_some() {
            self.last_motion = snap
                .get("last_motion")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
        }
        if snap.get("last_expression").is_some() {
            self.last_expression = snap
                .get("last_expression")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
        }
        if has_state_wrapper
            || snap.get("render_mode").is_some()
            || snap.get("size_factor").is_some()
        {
            self.state_loaded = true;
        }
    }

    pub(super) fn render(&self, ui: &mut Ui) {
        ui.card_begin("实时桌宠操控（立即生效）", None);

        let mode_cn = render_mode_cn(&self.render_mode, self.state_loading);
        let mode_summary = if self.state_loaded {
            format!(
                "{mode_cn} · 比例 {:.0}% · {} FPS",
                self.size_factor * 100.0,
                self.fps
            )
        } else {
            mode_cn.to_owned()
        };
        ui.pair("当前渲染模式", &mode_summary);
        ui.pair("实时朗读音量", &format!("{}%", self.volume));
        if self.last_motion.is_some() || self.last_expression.is_some() {
            let motion = self.last_motion.as_deref().unwrap_or("—");
            let expr = self.last_expression.as_deref().unwrap_or("—");
            ui.pair("最近动作 / 表情", &format!("{motion} / {expr}"));
        }

        ui.check("pet.live.standby", "待机点击穿透（立即生效）", self.standby);

        ui.actions(&[
            ("pet.live.vol_down", "音量 -10%"),
            ("pet.live.vol_up", "音量 +10%"),
            (
                "pet.live.vol_mute",
                if self.volume == 0 {
                    "恢复音量"
                } else {
                    "静音"
                },
            ),
        ]);

        ui.actions(&[
            ("pet.live.size_down", "缩小 10%"),
            ("pet.live.size_reset", "默认 100%"),
            ("pet.live.size_up", "放大 10%"),
            ("pet.live.refresh", "同步状态"),
        ]);

        ui.pair(
            "Live2D 视口",
            &format!(
                "缩放 {:.0}% · 偏移 ({:+.2}, {:+.2})",
                self.live2d_scale * 100.0,
                self.live2d_offset[0],
                self.live2d_offset[1]
            ),
        );
        ui.actions(&[
            ("pet.live.l2d_zoom_out", "视口缩小"),
            ("pet.live.l2d_zoom_in", "视口放大"),
            ("pet.live.l2d_left", "左移"),
            ("pet.live.l2d_right", "右移"),
            ("pet.live.l2d_up", "上移"),
            ("pet.live.l2d_down", "下移"),
            ("pet.live.l2d_reset", "重置视口"),
            ("pet.live.l2d_preview", "检查 Live2D 预览"),
        ]);

        ui.select("pet.live.expr_pick", "测试表情", &self.expr, EXPR_CHOICES);
        ui.select(
            "pet.live.motion_pick",
            "测试动作组",
            &self.motion,
            MOTION_CHOICES,
        );
        ui.actions(&[
            ("pet.live.expr_apply", "应用表情"),
            ("pet.live.motion_apply", "触发动作"),
        ]);

        if !self.feedback.is_empty() {
            ui.muted(&self.feedback);
        }
        ui.card_end();
    }

    fn begin_display_update(&mut self) {
        if self.display_in_flight == 0 {
            self.prev_display = (self.size_factor, self.live2d_scale, self.live2d_offset);
        }
        self.display_in_flight += 1;
    }

    fn send_display(
        &mut self,
        cx: &mut Ctx,
        size_factor: Option<f32>,
        live2d_scale: Option<f32>,
        live2d_offset_x: Option<f32>,
        live2d_offset_y: Option<f32>,
    ) {
        cx.request(
            "pet.live.display",
            PanelCommand::UpdatePetDisplay {
                size_factor,
                live2d_scale,
                live2d_offset_x,
                live2d_offset_y,
                fps: None,
                reduced_motion: None,
            },
        );
        cx.redraw();
    }

    fn handle_action(&mut self, key: &str, cx: &mut Ctx) -> bool {
        match key {
            "pet.live.refresh" => {
                if !self.state_loading {
                    self.state_loading = true;
                    self.manual_refresh = true;
                    cx.request("pet.state", PanelCommand::GetState);
                    cx.status("正在同步桌宠状态…");
                }
                true
            }
            "pet.live.standby" => {
                self.prev_standby = self.standby;
                let enabled = cx.checked("pet.live.standby");
                self.standby = enabled;
                cx.request(
                    "pet.live.standby",
                    PanelCommand::SetStandbyClickThrough { enabled },
                );
                cx.redraw();
                true
            }
            "pet.live.vol_down" | "pet.live.vol_up" | "pet.live.vol_mute" => {
                let base = self.pending_volume.unwrap_or(self.volume);
                let next = match key {
                    "pet.live.vol_down" => base.saturating_sub(10),
                    "pet.live.vol_up" => base.saturating_add(10).min(100),
                    _ if base == 0 => {
                        if self.prev_nonzero_vol > 0 {
                            self.prev_nonzero_vol.min(100)
                        } else {
                            60
                        }
                    }
                    _ => {
                        self.prev_nonzero_vol = base;
                        0
                    }
                };
                self.pending_volume = Some(next);
                cx.request(
                    "pet.live.volume",
                    PanelCommand::SetVolume {
                        tts_volume_percent: next,
                    },
                );
                cx.redraw();
                true
            }
            "pet.live.size_down" | "pet.live.size_reset" | "pet.live.size_up" => {
                self.begin_display_update();
                let next = match key {
                    "pet.live.size_down" => round_step((self.size_factor - 0.10).clamp(0.3, 3.0)),
                    "pet.live.size_up" => round_step((self.size_factor + 0.10).clamp(0.3, 3.0)),
                    _ => 1.0,
                };
                self.size_factor = next;
                self.send_display(cx, Some(next), None, None, None);
                true
            }
            "pet.live.l2d_zoom_out" | "pet.live.l2d_zoom_in" => {
                self.begin_display_update();
                let delta = if key == "pet.live.l2d_zoom_in" {
                    0.10
                } else {
                    -0.10
                };
                let next = round_step((self.live2d_scale + delta).clamp(0.05, 3.0));
                self.live2d_scale = next;
                self.send_display(cx, None, Some(next), None, None);
                true
            }
            "pet.live.l2d_left" | "pet.live.l2d_right" => {
                self.begin_display_update();
                let delta = if key == "pet.live.l2d_right" {
                    0.05
                } else {
                    -0.05
                };
                let next_x = round_step((self.live2d_offset[0] + delta).clamp(-1.0, 1.0));
                self.live2d_offset[0] = next_x;
                self.send_display(cx, None, None, Some(next_x), None);
                true
            }
            "pet.live.l2d_up" | "pet.live.l2d_down" => {
                self.begin_display_update();
                let delta = if key == "pet.live.l2d_up" {
                    0.05
                } else {
                    -0.05
                };
                let next_y = round_step((self.live2d_offset[1] + delta).clamp(-1.0, 1.0));
                self.live2d_offset[1] = next_y;
                self.send_display(cx, None, None, None, Some(next_y));
                true
            }
            "pet.live.l2d_reset" => {
                self.begin_display_update();
                self.live2d_scale = 1.0;
                self.live2d_offset = [0.0, 0.0];
                self.send_display(cx, None, Some(1.0), Some(0.0), Some(0.0));
                true
            }
            "pet.live.l2d_preview" => {
                cx.request("pet.live.preview", PanelCommand::GetLive2dPreview);
                cx.status("正在检查 Live2D 渲染预览…");
                true
            }
            "pet.live.expr_pick" => {
                let val = cx.get("pet.live.expr_pick");
                if EXPR_CHOICES.iter().any(|&(id, _)| id == val) {
                    self.expr = val;
                }
                cx.reset("pet.live.expr_pick");
                true
            }
            "pet.live.motion_pick" => {
                let val = cx.get("pet.live.motion_pick");
                if MOTION_CHOICES.iter().any(|&(id, _)| id == val) {
                    self.motion = val;
                }
                cx.reset("pet.live.motion_pick");
                true
            }
            "pet.live.expr_apply" => {
                cx.request(
                    "pet.live.expr",
                    PanelCommand::SetExpression {
                        name: self.expr.clone(),
                    },
                );
                cx.redraw();
                true
            }
            "pet.live.motion_apply" => {
                cx.request(
                    "pet.live.motion",
                    PanelCommand::TriggerMotion {
                        group: self.motion.clone(),
                        index: -1,
                    },
                );
                cx.redraw();
                true
            }
            _ => false,
        }
    }

    fn handle_reply(&mut self, tag: &str, outcome: &Result<Value, String>, cx: &mut Ctx) -> bool {
        match tag {
            "pet.state" => {
                self.state_loading = false;
                let manual = std::mem::take(&mut self.manual_refresh);
                match outcome {
                    Ok(v) => {
                        self.apply_snapshot(v, cx);
                        if manual {
                            self.feedback = "已同步桌宠实时状态。".into();
                            cx.status(&self.feedback);
                        } else {
                            cx.redraw();
                        }
                    }
                    Err(e) => {
                        self.feedback =
                            sanitize_feedback(e, "暂时无法同步桌宠状态，请检查连接后重试。");
                        cx.status(&self.feedback);
                    }
                }
                true
            }
            "pet.live.standby" => {
                match outcome {
                    Ok(v) => {
                        self.apply_snapshot(v, cx);
                        self.prev_standby = self.standby;
                        cx.reset("pet.live.standby");
                        self.feedback = if self.standby {
                            "待机点击穿透已开启。"
                        } else {
                            "待机点击穿透已关闭。"
                        }
                        .into();
                    }
                    Err(e) => {
                        self.standby = self.prev_standby;
                        cx.reset("pet.live.standby");
                        self.feedback =
                            sanitize_feedback(e, "未能切换待机点击穿透，请检查桌宠连接。");
                    }
                }
                cx.status(&self.feedback);
                true
            }
            "pet.live.volume" => {
                match outcome {
                    Ok(v) => {
                        self.apply_snapshot(v, cx);
                        let parsed = v
                            .get("detail")
                            .and_then(Value::as_str)
                            .and_then(|d| d.strip_prefix("tts_volume_percent="))
                            .and_then(|n| n.trim().parse::<u8>().ok());
                        let next = parsed
                            .or(self.pending_volume)
                            .unwrap_or(self.volume)
                            .min(100);
                        self.pending_volume = None;
                        self.volume = next;
                        if next > 0 {
                            self.prev_nonzero_vol = next;
                        }
                        self.feedback = if next == 0 {
                            "已静音（实时朗读音量 0%）。".into()
                        } else {
                            format!("实时朗读音量已调整为 {next}%。")
                        };
                    }
                    Err(e) => {
                        self.pending_volume = None;
                        self.feedback = sanitize_feedback(e, "未能调整朗读音量，请检查桌宠连接。");
                    }
                }
                cx.status(&self.feedback);
                true
            }
            "pet.live.display" => {
                match outcome {
                    Ok(v) => {
                        // Host CommandAck can carry a pre-DisplayUpdated snapshot
                        // before the GUI event loop applies it; keep our committed
                        // values intact while syncing the rest of the snapshot.
                        let desired = (self.size_factor, self.live2d_scale, self.live2d_offset);
                        self.apply_snapshot(v, cx);
                        (self.size_factor, self.live2d_scale, self.live2d_offset) = desired;
                        self.display_in_flight = self.display_in_flight.saturating_sub(1);
                        if self.display_in_flight == 0 {
                            self.prev_display = desired;
                        }
                        self.feedback = format!(
                            "显示已实时更新：比例 {:.0}% · 视口 {:.0}% ({:+.2}, {:+.2})。",
                            self.size_factor * 100.0,
                            self.live2d_scale * 100.0,
                            self.live2d_offset[0],
                            self.live2d_offset[1]
                        );
                    }
                    Err(e) => {
                        self.display_in_flight = self.display_in_flight.saturating_sub(1);
                        if self.display_in_flight == 0 {
                            (self.size_factor, self.live2d_scale, self.live2d_offset) =
                                self.prev_display;
                        }
                        self.feedback =
                            sanitize_feedback(e, "未能更新桌宠显示，请检查连接后重试。");
                    }
                }
                cx.status(&self.feedback);
                true
            }
            "pet.live.preview" => {
                match outcome {
                    Ok(v) => {
                        let w = v.get("width").and_then(Value::as_u64).unwrap_or(0);
                        let h = v.get("height").and_then(Value::as_u64).unwrap_or(0);
                        self.feedback = if w > 0 && h > 0 {
                            format!("Live2D 渲染预览就绪（{w}×{h}）。")
                        } else {
                            "Live2D 渲染预览已响应。".into()
                        };
                    }
                    Err(e) => {
                        self.feedback = sanitize_feedback(
                            e,
                            "当前无法获取 Live2D 预览，请确认已启用 Live2D 模式。",
                        );
                    }
                }
                cx.status(&self.feedback);
                true
            }
            "pet.live.expr" => {
                match outcome {
                    Ok(v) => {
                        self.apply_snapshot(v, cx);
                        self.feedback = format!("已应用表情：{}。", self.expr);
                    }
                    Err(e) => {
                        self.feedback =
                            sanitize_feedback(e, "未能切换表情，当前外观可能不支持该表情。");
                    }
                }
                cx.status(&self.feedback);
                true
            }
            "pet.live.motion" => {
                match outcome {
                    Ok(v) => {
                        self.apply_snapshot(v, cx);
                        self.feedback = format!("已触发动作组：{}。", self.motion);
                    }
                    Err(e) => {
                        self.feedback =
                            sanitize_feedback(e, "未能触发动作，当前外观可能不支持该动作组。");
                    }
                }
                cx.status(&self.feedback);
                true
            }
            _ => false,
        }
    }
}

#[derive(Default)]
pub(super) struct LiveState {
    pub audio: AudioLive,
    pub pet: PetLive,
}

impl LiveState {
    pub(super) fn sync_from_config(&mut self, cfg: &Value) {
        self.pet.sync_from_config(cfg);
    }

    pub(super) fn enter_section(&mut self, section_key: &str, cx: &mut Ctx) {
        match section_key {
            "audio" => self.audio.enter(cx),
            "pet" => self.pet.enter(cx),
            _ => {}
        }
    }

    pub(super) fn handle_action(&mut self, key: &str, cx: &mut Ctx) -> bool {
        self.audio.handle_action(key, cx) || self.pet.handle_action(key, cx)
    }

    pub(super) fn handle_reply(
        &mut self,
        tag: &str,
        outcome: &Result<Value, String>,
        cx: &mut Ctx,
    ) -> bool {
        self.audio.handle_reply(tag, outcome, cx) || self.pet.handle_reply(tag, outcome, cx)
    }
}
