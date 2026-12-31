//! Native conversation, with in-memory-only drafts, thumbnails and private tool results.
use crate::{
    chat_match::{Match, Outcome},
    ui::{Ctx, Event, Page, Thumbnail, Ui},
};
use meapet_protocol::{ChatAttachment, PanelCommand};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, VecDeque},
    sync::Arc,
};

fn s<'a>(v: &'a Value, k: &str) -> &'a str {
    v[k].as_str().unwrap_or_default()
}
fn array<'a>(v: &'a Value, k: &str) -> &'a [Value] {
    v[k].as_array().map(Vec::as_slice).unwrap_or_default()
}

fn compact_request(text: &str) -> bool {
    text.trim() == "/compact"
}

fn truncate_window_title(title: &str, max_chars: usize) -> String {
    if title.chars().count() <= max_chars {
        title.to_owned()
    } else {
        let kept: String = title.chars().take(max_chars.saturating_sub(1)).collect();
        format!("{kept}…")
    }
}

// UTF-16 comes from the compatibility protocol. Reject split surrogate pairs.
fn material(text: &str, range: &Value) -> Option<String> {
    let [a, b] = range.as_array()?.as_slice() else {
        return None;
    };
    let start = usize::try_from(a.as_u64()?).ok()?;
    let end = usize::try_from(b.as_u64()?).ok()?;
    if start >= end {
        return None;
    }
    let units: Vec<_> = text.encode_utf16().collect();
    String::from_utf16(units.get(start..end)?).ok()
}

struct File {
    data: ChatAttachment,
    preview: Option<Arc<Thumbnail>>,
}

impl File {
    // photos::load emits standard padded Base64. Account for its padding
    // without allocating or decoding the private bytes a second time.
    fn bytes(&self) -> usize {
        let encoded = &self.data.base64_data;
        (encoded.len() / 4 * 3).saturating_sub(encoded.len() - encoded.trim_end_matches('=').len())
    }
}
#[derive(Default)]
struct Draft {
    raw: String,
    files: Vec<Arc<File>>,
    version: u64,
    id: String,
    route: Value,
}
#[derive(Default)]
struct Row {
    id: String,
    user: String,
    segments: BTreeMap<u64, String>,
    partial: String,
    artifact: bool,
    tool_detail: String,
    problem: String,
    photos: Vec<Arc<Thumbnail>>,
    files: usize,
    range: Value,
    workspace: bool,
    started: bool,
    ended: bool,
}
impl Row {
    fn show(&self, ui: &mut Ui) {
        if !self.user.is_empty() {
            ui.bubble(true, &self.user);
        }
        for picture in &self.photos {
            ui.picture(picture);
        }
        if self.files > self.photos.len() {
            ui.bubble(
                true,
                &format!("附件 · {} 份，仅保留记录", self.files - self.photos.len()),
            );
        }
        for t in self.segments.values().filter(|t| !t.trim().is_empty()) {
            if self.artifact {
                ui.text(t);
            } else {
                ui.bubble(false, t);
            }
        }
        if !self.partial.is_empty() {
            ui.bubble(false, &self.partial);
        }
        if !self.tool_detail.is_empty() {
            ui.muted(&self.tool_detail);
        }
        if !self.problem.is_empty() {
            ui.warn(&self.problem);
        }
    }
    fn historical(&mut self, v: &Value) {
        if self.user.is_empty() && self.photos.is_empty() {
            self.user = s(v, "user_text").to_owned();
        }
        self.files = self.files.max(array(v, "file_attachments").len());
        if let Some(entry) = array(v, "system_entries")
            .iter()
            .find(|e| e["state"] == "tool")
        {
            self.tool_detail = s(entry, "safe_text").to_owned();
        }
        for (i, p) in array(v, "segments").iter().enumerate() {
            let text = s(p, "display_text");
            if !text.is_empty() {
                self.segments
                    .entry(p["index"].as_u64().unwrap_or(i as u64))
                    .or_insert_with(|| text.to_owned());
            }
        }
        if self.problem.is_empty() {
            self.problem = match s(v, "status") {
                "error" | "failed" => {
                    if s(v, "error_text").is_empty() {
                        "本轮回复未完成。".into()
                    } else {
                        s(v, "error_text").into()
                    }
                }
                "cancelled" => "已取消。".into(),
                _ => String::new(),
            };
        }
        self.ended = true;
    }
}

#[derive(Default)]
struct Compact {
    id: String,
    pending: bool,
    cancel: bool,
    hidden: bool,
    raw: String,
    version: u64,
}

pub struct Screen {
    rows: Vec<Row>,
    active: String,
    pending: Option<Draft>,
    recovery: VecDeque<Draft>,
    recovery_hidden: bool,
    files: Vec<Arc<File>>,
    matches: Match,
    qq_reading: bool,
    qq_checked: Option<std::time::Instant>,
    version: u64,
    match_version: u64,
    timeline: u64,
    focus: String,
    revision: u64,
    history_rev: u64,
    serial: u64,
    compact: Option<Compact>,
    status: Value,
    once: Value,
    choosing: bool,
    route_tree: crate::model_tree::Tree,
    route_draft: Option<String>,
    saving: bool,
    failed: bool,
    cancel_queued: bool,
    voice_state: String,
    voice_detail: String,
    voice_enabled: bool,
    voice_mode: String,
    ptt_hotkey: String,
    kws_enabled: bool,
    vision_enabled: bool,
    watcher_enabled: bool,
    watcher_idle_only: bool,
    voice_pending: bool,
    voice_guide: bool,
    watch_open: bool,
    watch_busy: bool,
    watch_scope: String,
    watch_window: String,
    watch_windows: Vec<(String, u32, u32)>,
    watch_windows_loading: bool,
    watch_windows_error: Option<String>,
    watcher_saving: bool,
    config_cache: Option<Value>,
}

impl Default for Screen {
    fn default() -> Self {
        Self {
            rows: Vec::new(),
            active: String::new(),
            pending: None,
            recovery: VecDeque::new(),
            recovery_hidden: false,
            files: Vec::new(),
            matches: Match::default(),
            qq_reading: false,
            qq_checked: None,
            version: 0,
            match_version: 0,
            timeline: 0,
            focus: String::new(),
            revision: 0,
            history_rev: 0,
            serial: 0,
            compact: None,
            status: Value::Null,
            once: Value::Null,
            choosing: false,
            route_tree: crate::model_tree::Tree::default(),
            route_draft: None,
            saving: false,
            failed: false,
            cancel_queued: false,
            voice_state: String::new(),
            voice_detail: String::new(),
            voice_enabled: false,
            voice_mode: String::new(),
            ptt_hotkey: String::new(),
            kws_enabled: false,
            vision_enabled: false,
            watcher_enabled: false,
            watcher_idle_only: false,
            voice_pending: false,
            voice_guide: false,
            watch_open: false,
            watch_busy: false,
            watch_scope: "full_screen".into(),
            watch_window: String::new(),
            watch_windows: Vec::new(),
            watch_windows_loading: false,
            watch_windows_error: None,
            watcher_saving: false,
            config_cache: None,
        }
    }
}

impl Screen {
    fn attach(&mut self, file: File, cx: &mut Ctx) {
        if file.data.media_type.starts_with("image/")
            && self
                .files
                .iter()
                .filter(|f| f.data.media_type.starts_with("image/"))
                .count()
                >= 4
        {
            cx.status("一条消息最多附带 4 张图片。已保留原有附件。");
            return;
        }
        let bytes = self.files.iter().map(|f| f.bytes()).sum::<usize>() + file.bytes();
        if bytes > 2 * 1024 * 1024 {
            cx.status("附件总大小不能超过 2 MiB。已保留原有附件。");
            return;
        }
        self.files.push(Arc::new(file));
        self.failed = false;
        self.version += 1;
        cx.redraw();
        cx.focus("composer");
    }
    fn row(&mut self, id: &str) -> &mut Row {
        let idx = self
            .rows
            .iter()
            .position(|r| r.id == id)
            .unwrap_or_else(|| {
                self.rows.push(Row {
                    id: id.into(),
                    ..Default::default()
                });
                self.rows.len() - 1
            });
        &mut self.rows[idx]
    }
    fn answer(&mut self, id: &str, question: &str, label: &str, body: &str, cx: &mut Ctx) {
        if id.is_empty() || self.rows.iter().any(|r| r.id == id && r.ended) {
            return;
        }
        let r = self.row(id);
        r.user = question.into();
        r.partial.clear();
        // Raw artifacts, application errors and model speech have distinct
        // presentation. Never put a fallback status in the voice of Mea.
        r.artifact = id.starts_with("private:") || id.starts_with("mcp:");
        let answer = if body.trim().is_empty() {
            "工具没有返回可显示的文本，请在任务页查看详情。"
        } else {
            body
        };
        let text = if label.is_empty() || label == "QQ 消息" {
            answer.into()
        } else {
            format!("{label}\n{answer}")
        };
        if body.starts_with("【系统状态】") || body.trim().is_empty() {
            r.segments.clear();
            r.problem = answer.trim_start_matches("【系统状态】").into();
        } else {
            r.segments.insert(0, text);
        }
        r.ended = true;
        cx.redraw();
        cx.follow();
    }
    fn voice_active(&self) -> bool {
        matches!(self.voice_state.as_str(), "listening" | "processing")
    }
    fn refresh_controls(&mut self, cx: &mut Ctx) {
        cx.request("chat.state", PanelCommand::GetState);
        cx.request("chat.cfg", PanelCommand::GetConfig);
    }
    fn request_watch_windows(&mut self, cx: &mut Ctx) {
        self.watch_windows_loading = true;
        self.watch_windows_error = None;
        cx.request("chat.watch.windows", PanelCommand::ListWindows);
    }
    fn apply_state(&mut self, v: &Value) {
        let st = if v["state"].is_object() {
            &v["state"]
        } else {
            v
        };
        if let Some(vs) = st["voice_state"].as_str().filter(|t| !t.is_empty()) {
            self.voice_state = vs.to_owned();
        }
        if let Some(we) = st["watcher_enabled"].as_bool() {
            self.watcher_enabled = we;
        }
    }
    fn apply_config(&mut self, v: &Value) {
        if !v.is_object() {
            return;
        }
        self.config_cache = Some(v.clone());
        self.voice_enabled = v["voice_input"]["enabled"] == true;
        self.voice_mode = s(&v["voice_input"], "mode").to_owned();
        self.ptt_hotkey = s(&v["voice_input"], "ptt_hotkey").to_owned();
        self.kws_enabled = v["voice_input"]["wake_word"]["enabled"] == true;
        self.vision_enabled = v["vision"]["enabled"] == true;
        self.watcher_enabled = v["watcher"]["enabled"] == true;
        self.watcher_idle_only = v["watcher"]["idle_only"].as_bool().unwrap_or(true);
        if self.voice_enabled {
            self.voice_guide = false;
        }
    }
    fn voice_summary(&self) -> String {
        if !self.voice_enabled {
            return "未启用".into();
        }
        let base = match self.voice_state.as_str() {
            "listening" => "正在收音",
            "processing" => "正在转写",
            "error" => "异常（请检查设备或模型）",
            _ if self.kws_enabled => "待机 · 唤醒词监听中",
            _ => "待机（已启用）",
        };
        let mut out = base.to_owned();
        if !self.ptt_hotkey.trim().is_empty() {
            out.push_str(&format!(" · 快捷键 {}", self.ptt_hotkey.trim()));
        } else if !self.voice_mode.trim().is_empty() && self.voice_state == "idle" {
            out.push_str(&format!(" · {}", self.voice_mode.trim()));
        }
        out
    }
    fn history(&mut self, cx: &mut Ctx) {
        self.timeline += 1;
        self.history_rev = self.revision;
        cx.request(
            &format!("history.{}", self.timeline),
            PanelCommand::GetTimeline { limit: Some(40) },
        );
    }
    fn merge(&mut self, v: &Value, cx: &mut Ctx) {
        let was_empty = self.rows.is_empty();
        let mut advanced = false;
        let mut pos = 0;
        for item in array(v, "turns") {
            let id = s(item, "turn_id");
            if id.is_empty() {
                continue;
            }
            if let Some(index) = self.rows.iter().position(|r| r.id == id) {
                pos = index;
            } else {
                advanced = true;
                self.rows.insert(
                    pos,
                    Row {
                        id: id.into(),
                        ..Default::default()
                    },
                );
            }
            let row = &mut self.rows[pos];
            let before = (
                row.segments.len(),
                row.files,
                row.problem.len(),
                row.user.len(),
            );
            row.historical(item);
            advanced |= before
                != (
                    row.segments.len(),
                    row.files,
                    row.problem.len(),
                    row.user.len(),
                );
            pos += 1;
        }
        if self.history_rev == self.revision {
            // Returning to chat can recover a missed terminal notification.
            // A history row by itself never supplies material or starts a job.
            if let Some(id) = self
                .pending
                .as_ref()
                .map(|d| d.id.clone())
                .filter(|id| !id.is_empty())
            {
                self.complete(&id, cx);
            }
            if self.pending.is_none() {
                self.active = s(v, "active_turn_id").into();
            }
        }
        cx.redraw();
        if was_empty || !self.focus.is_empty() {
            cx.bottom();
        } else if advanced {
            cx.follow();
        }
    }
    fn busy(&self) -> bool {
        (self.matches.busy() && !self.matches.needs_review())
            || self.pending.is_some()
            || !self.active.is_empty()
            || self.compact.is_some()
            || self.saving
    }

    fn can_edit_files(&self) -> bool {
        // Before acknowledgement, attachments still belong to the outgoing
        // request. Afterwards it owns a separate immutable snapshot.
        (!self.matches.busy() || self.matches.needs_review())
            && self.compact.is_none()
            && !self.saving
            && self.pending.as_ref().is_none_or(|d| !d.id.is_empty())
    }

    fn retain_failed_draft(&mut self, d: Draft, cx: &mut Ctx) {
        let current = cx.get("composer");
        // A rejection can race the submission reply. A new draft must never
        // inherit files or a one-turn route from a failed outgoing message.
        if self.version != d.version || current != d.raw {
            self.files
                .retain(|file| !d.files.iter().any(|old| Arc::ptr_eq(file, old)));
            if self.once == d.route {
                self.once = Value::Null;
            }
        }
        let still_here = d.raw == current
            && self.version == d.version
            && d.files.len() == self.files.len()
            && d.files
                .iter()
                .zip(&self.files)
                .all(|(sent, now)| Arc::ptr_eq(sent, now));
        self.failed = still_here || (current.is_empty() && self.files.is_empty());
        if !still_here {
            self.restore(d, cx);
        }
    }

    fn prefill(&mut self, text: &str, cx: &mut Ctx) {
        if text.trim().is_empty() {
            return;
        }
        if cx.get("composer").is_empty() && self.files.is_empty() && !self.busy() {
            cx.set("composer", text);
            self.version += 1;
            cx.focus("composer");
        } else if !self
            .recovery
            .iter()
            .any(|d| d.raw == text && d.files.is_empty())
        {
            self.recovery_hidden = false;
            self.recovery.push_back(Draft {
                raw: text.into(),
                ..Default::default()
            });
            cx.status("输入框已有内容，另一份草稿已暂存。");
        }
    }
    fn restore(&mut self, d: Draft, cx: &mut Ctx) {
        if cx.get("composer").is_empty() && self.files.is_empty() {
            self.files = d.files;
            cx.set("composer", &d.raw);
            self.version += 1;
            if self.once.is_null() {
                self.once = d.route;
            }
        } else {
            self.recovery_hidden = false;
            self.recovery.push_front(d);
        }
        cx.redraw();
    }
    fn start(&mut self, cx: &mut Ctx) {
        if self.busy() {
            cx.status("当前请求仍在处理，请稍候。");
            return;
        }
        let raw = cx.get("composer");
        let text = raw.trim();
        if text.is_empty() && self.files.is_empty() {
            cx.focus("composer");
            return;
        }
        self.failed = false;
        self.focus.clear();
        if compact_request(text) {
            if !self.files.is_empty() {
                cx.status("压缩只处理当前对话，请先移除附件。");
                return;
            }
            self.matches.end_qq_context();
            self.compact = Some(Compact {
                raw,
                version: self.version,
                pending: true,
                ..Default::default()
            });
            cx.route("compact", json!({"action":"compact"}));
            cx.status("正在本机压缩较早对话，原记录会保留。");
            return;
        }
        cx.status("");
        self.match_version = self.version;
        self.submit(&raw, self.once.clone(), cx);
        cx.bottom();
    }
    fn submit(&mut self, text: &str, route: Value, cx: &mut Ctx) {
        let raw = cx.get("composer");
        let original = if raw.trim() == text {
            raw
        } else {
            text.to_owned()
        };
        self.pending = Some(Draft {
            raw: original,
            version: self.match_version,
            files: self.files.clone(),
            route: route.clone(),
            id: String::new(),
        });
        cx.request(
            "submit",
            PanelCommand::SubmitChat {
                text: text.into(),
                route: (!route.is_null()).then_some(route),
                motion_group: None,
                motion_index: None,
                attachments: self.files.iter().map(|a| a.data.clone()).collect(),
            },
        );
        cx.redraw();
    }
    fn accepted(&mut self, v: &Value, cx: &mut Ctx) {
        let Some(id) = s(v, "detail")
            .strip_prefix("turn_started:")
            .filter(|id| !id.is_empty())
        else {
            self.cancel_queued = false;
            if let Some(d) = self.pending.take() {
                self.retain_failed_draft(d, cx);
            }
            cx.status("未能确认本轮编号，请先查看对话记录。");
            return;
        };
        let Some(d) = self.pending.as_mut() else {
            return;
        };
        d.id = id.into();
        let raw = d.raw.clone();
        let files = d.files.clone();
        let untouched = self.version == d.version && cx.get("composer") == raw;
        let row = self.row(id);
        row.photos = files.iter().filter_map(|f| f.preview.clone()).collect();
        row.files = files.len();
        if !files.is_empty() || row.user.is_empty() {
            row.user = raw.trim().into();
        }
        if row.problem.is_empty() {
            self.once = Value::Null;
            if untouched {
                cx.set("composer", "");
            }
            self.files
                .retain(|f| !files.iter().any(|sent| Arc::ptr_eq(f, sent)));
        }
        if !self.row(id).ended {
            self.active = id.into();
        }
        self.complete(id, cx);
        if self.cancel_queued && self.active == id {
            self.cancel_queued = false;
            cx.request("cancel", PanelCommand::CancelTurn);
        }
        if untouched {
            cx.focus("composer");
        }
        cx.redraw();
        cx.bottom();
    }
    fn complete(&mut self, id: &str, cx: &mut Ctx) {
        if !self.pending.as_ref().is_some_and(|p| p.id == id) {
            return;
        }
        let Some(row) = self.rows.iter().find(|r| r.id == id && r.ended) else {
            return;
        };
        let d = self.pending.take().unwrap();
        self.cancel_queued = false;
        if self.active == id {
            self.active.clear();
        }
        if !row.problem.is_empty() {
            self.retain_failed_draft(d, cx);
            cx.status("本轮未完成，草稿和附件已保留。");
        } else if row.workspace {
            self.recovery_hidden = false;
            self.recovery.push_front(d);
            cx.status("未派发项目请求，可取回原文。");
        } else if row.started && d.files.is_empty() {
            let text = d.raw.trim();
            if let Some(body) = material(text, &row.range) {
                cx.material(id, text, &body);
            }
        }
    }

    fn push(&mut self, kind: &str, v: &Value, cx: &mut Ctx) {
        let id = s(v, "turn_id");
        // The event pipe and the RPC response can arrive in either order.
        // A stale delta must never create a new bubble or reopen a cancelled one.
        if id.starts_with("owner:") {
            let notice = id.starts_with("owner:notice:");
            let Some(question) = self
                .matches
                .receiving(id)
                .or_else(|| notice.then(String::new))
            else {
                return;
            };
            if self.rows.iter().any(|r| r.id == id && r.ended) {
                return;
            }
            match kind {
                "bubble_update" | "bubble_finalize" => {
                    let r = self.row(id);
                    r.user = question;
                    if kind == "bubble_finalize" {
                        r.partial.clear();
                        r.segments
                            .insert(0, s(&v["segment"], "display_text").to_owned());
                    } else if r.segments.is_empty() {
                        r.partial = s(v, "text").to_owned();
                    }
                }
                "turn_cancelled" | "turn_failed" => self.rows.retain(|r| r.id != id || r.ended),
                _ => return,
            }
            cx.redraw();
            cx.follow();
            return;
        }
        match kind {
            "owner_choice" if cx.get("composer") == s(v, "text") && self.files.is_empty() => {
                cx.set("composer", "");
                self.version += 1;
                self.failed = false;
                cx.focus("composer");
                return;
            }
            "draft" => return self.prefill(s(v, "text"), cx),
            "status_update" if s(v, "state").starts_with("tool:turn-") => {
                let turn = &s(v, "state")[5..];
                self.row(turn).tool_detail = s(v, "safe_text").to_owned();
                cx.redraw();
                return;
            }
            "status_update" if s(v, "state") == "watching" => {
                self.watch_busy = true;
                cx.redraw();
                return;
            }
            "status_update" if s(v, "state") == "idle" && self.watch_busy => {
                self.watch_busy = false;
                cx.redraw();
                return;
            }
            "private_answer" => {
                if !s(v, "id").is_empty() {
                    self.answer(
                        &format!("private:{}", s(v, "id")),
                        "",
                        s(v, "label"),
                        s(v, "body"),
                        cx,
                    );
                }
                return;
            }
            "config_reloaded" => {
                cx.route("routes", json!({"action":"status"}));
                self.refresh_controls(cx);
                return;
            }
            "voice_state_changed" => {
                let st = s(v, "state");
                if !st.is_empty() {
                    self.voice_state = st.to_owned();
                    self.voice_pending = false;
                }
                let detail = s(v, "detail");
                if !detail.is_empty() {
                    self.voice_detail = detail.to_owned();
                }
                let transcript = s(v, "transcript");
                if !transcript.is_empty() {
                    self.prefill(transcript, cx);
                }
                cx.redraw();
                return;
            }
            _ if id.is_empty() => return,
            "turn_started" => {
                if self.rows.iter().any(|row| row.id == id && row.ended) {
                    return;
                }
                self.revision += 1;
                self.active = id.into();
                let r = self.row(id);
                r.started = true;
                r.range = v["tool_material"].clone();
                r.workspace = v["workspace_request"] == true;
                if r.files == 0 {
                    r.user = s(v, "user_text").into();
                }
            }
            "bubble_update" => {
                let r = self.row(id);
                if !r.ended {
                    r.partial = s(v, "text").into();
                }
            }
            "bubble_finalize" => {
                let seg = &v["segment"];
                let r = self.row(id);
                r.partial.clear();
                let t = s(seg, "display_text");
                if !t.is_empty() {
                    r.segments.insert(
                        seg["index"].as_u64().unwrap_or(r.segments.len() as u64),
                        t.into(),
                    );
                }
            }
            "turn_finished" | "turn_failed" | "turn_cancelled" => {
                self.revision += 1;
                if self.active == id {
                    self.active.clear();
                }
                let r = self.row(id);
                r.ended = true;
                r.partial.clear();
                if kind == "turn_failed" {
                    r.problem = v["safe_message"]
                        .as_str()
                        .filter(|t| !t.is_empty())
                        .unwrap_or("本轮回复未完成。")
                        .into();
                }
                if kind == "turn_cancelled" {
                    r.problem = "本轮已取消。".into();
                }
                self.complete(id, cx);
                if kind == "turn_finished" {
                    cx.route("routes", json!({"action":"status"}));
                }
            }
            _ => return,
        }
        cx.redraw();
        cx.follow();
    }
    fn poll_compact(&mut self, cx: &mut Ctx) {
        let Some(c) = &mut self.compact else {
            return;
        };
        if c.pending || c.id.is_empty() {
            return;
        }
        c.pending = true;
        let action = if std::mem::take(&mut c.cancel) {
            "cancel_compact"
        } else {
            "compact_status"
        };
        cx.route("compact", json!({"action":action,"job_id":c.id}));
    }
    fn compact_reply(&mut self, v: &Value, cx: &mut Ctx) {
        let Some(mut c) = self.compact.take() else {
            return;
        };
        let state = s(v, "state");
        let id = s(v, "job_id");
        if !c.id.is_empty() && c.id != id {
            cx.status("压缩任务编号不匹配，已保留输入。");
            return;
        }
        if state == "running" && !id.is_empty() {
            c.pending = false;
            c.id = id.into();
            let stop = c.cancel;
            self.compact = Some(c);
            if stop {
                self.poll_compact(cx);
            }
            return;
        }
        if matches!(state, "compacted" | "too_short" | "cancelled")
            && c.version == self.version
            && cx.get("composer") == c.raw
        {
            cx.set("composer", "");
        }
        cx.status(
            v["message"]
                .as_str()
                .unwrap_or("未能确认压缩状态，原对话仍保留。"),
        );
    }
    fn qq_updates(&mut self, cx: &mut Ctx) {
        if !self.qq_reading
            && self
                .qq_checked
                .is_none_or(|t| t.elapsed().as_millis() >= 750)
        {
            self.qq_reading = true;
            self.qq_checked = Some(std::time::Instant::now());
            cx.skill("qq_news", json!({"action":"onebot_news"}));
        }
    }
    fn reply(&mut self, tag: &str, result: &Result<Value, String>, cx: &mut Ctx) {
        if tag == "qq_news" {
            self.qq_reading = false;
            if let Ok(data) = result {
                self.matches.qq_watch = data["active"] == true;
                if let Some(entries) = data["events"].as_array() {
                    for row in entries {
                        if !s(row, "id").is_empty() && !s(row, "text").is_empty() {
                            let id = s(row, "id");
                            let key = if id.starts_with("owner:notice:") {
                                id.to_owned()
                            } else {
                                format!("qq:{id}")
                            };
                            self.answer(&key, "", "", s(row, "text"), cx);
                        }
                    }
                }
            } else if self.matches.qq_watch {
                self.matches.qq_watch = false;
                cx.status("暂时无法读取 QQ 通知进度。回到聊天页可重查，未重复提交。");
            }
            return;
        }
        if tag == "chat.state" {
            if let Ok(v) = result {
                self.apply_state(v);
                cx.redraw();
            }
            return;
        }
        if tag == "chat.cfg" {
            if let Ok(v) = result {
                self.apply_config(v);
                cx.redraw();
            }
            return;
        }
        if tag == "chat.voice" {
            self.voice_pending = false;
            match result {
                Ok(v) => {
                    let st = s(v, "state");
                    if !st.is_empty() {
                        self.voice_state = st.to_owned();
                    }
                    cx.status(if self.voice_state == "listening" {
                        "正在收音，说完可自动转写或再点停止。"
                    } else {
                        "已停止语音收音。"
                    });
                }
                Err(message) => {
                    if !self.voice_enabled {
                        self.voice_guide = true;
                        self.watch_open = false;
                    }
                    cx.status(message);
                }
            }
            cx.redraw();
            return;
        }
        if tag == "chat.watch.windows" {
            self.watch_windows_loading = false;
            match result {
                Ok(v) => {
                    self.watch_windows_error = None;
                    let mut windows: Vec<(String, u32, u32)> = Vec::new();
                    for item in array(v, "windows") {
                        let title = s(item, "title");
                        if title.trim().is_empty()
                            || windows
                                .iter()
                                .any(|(existing, _, _)| existing.as_str() == title)
                        {
                            continue;
                        }
                        let width = item["width"]
                            .as_u64()
                            .and_then(|n| u32::try_from(n).ok())
                            .unwrap_or(0);
                        let height = item["height"]
                            .as_u64()
                            .and_then(|n| u32::try_from(n).ok())
                            .unwrap_or(0);
                        windows.push((title.to_owned(), width, height));
                        if windows.len() >= 32 {
                            break;
                        }
                    }
                    self.watch_windows = windows;
                    if self.watch_window.is_empty()
                        || !self
                            .watch_windows
                            .iter()
                            .any(|(title, _, _)| title.as_str() == self.watch_window.as_str())
                    {
                        self.watch_window = self
                            .watch_windows
                            .first()
                            .map(|(title, _, _)| title.clone())
                            .unwrap_or_default();
                        cx.reset("chat.watch.window");
                    }
                }
                Err(message) => {
                    self.watch_windows_error = Some(message.clone());
                }
            }
            cx.redraw();
            return;
        }
        if tag == "chat.watch.now" {
            self.watch_busy = false;
            match result {
                Ok(_) => cx.status("已发起单次屏幕观察，结果将显示在对话中。"),
                Err(message) => cx.status(message),
            }
            cx.redraw();
            return;
        }
        if tag == "chat.watcher.toggle" {
            self.watcher_saving = false;
            match result {
                Ok(v) => {
                    if v.get("watcher").is_some() {
                        self.apply_config(v);
                    } else {
                        self.watcher_enabled = !self.watcher_enabled;
                        self.refresh_controls(cx);
                    }
                    cx.status(if self.watcher_enabled {
                        "已开启空闲自动看屏观察。"
                    } else {
                        "已暂停空闲自动看屏观察。"
                    });
                }
                Err(message) => {
                    cx.status(message);
                    self.refresh_controls(cx);
                }
            }
            cx.redraw();
            return;
        }
        if tag.starts_with("history.") && tag != format!("history.{}", self.timeline) {
            return;
        }
        if tag == "session" {
            self.saving = false;
        }
        let v = match result {
            Ok(v) => v,
            Err(message) => {
                if tag == "submit" {
                    if let Some(d) = self.pending.take() {
                        self.retain_failed_draft(d, cx);
                    }
                    self.cancel_queued = false;
                }
                if tag == "compact" {
                    self.compact = None;
                }
                cx.status(message);
                return;
            }
        };
        match tag {
            "submit" => self.accepted(v, cx),
            "routes" | "session" => {
                if tag == "session" {
                    self.choosing = false;
                    self.once = Value::Null;
                    cx.status("已更新当前会话的模型选择。");
                }
                let once = s(&self.once, "model");
                if !once.is_empty()
                    && !array(v, "models")
                        .iter()
                        .any(|m| s(m, "id") == once && m["chat_allowed"] == true)
                {
                    self.once = Value::Null;
                    cx.reset("route.model");
                }
                self.status = v.clone();
                cx.redraw();
            }
            "compact" => self.compact_reply(v, cx),
            "owner_submit" => {
                let input = s(v, "text");
                // Opening the editor with a draft never counts as pressing Send.
                // Only the pet's explicit, single-use submission carries this bit.
                if v["submitted"] != true {
                    self.prefill(input, cx);
                    return;
                }
                let free = cx.get("composer").is_empty() && self.files.is_empty() && !self.busy();
                self.prefill(input, cx);
                if free && !input.trim().is_empty() {
                    self.start(cx);
                }
            }
            "take_draft" => self.prefill(s(v, "text"), cx),
            "cancel" => cx.status("已请求停止本轮回复。"),
            _ if tag.starts_with("history.") => self.merge(v, cx),
            _ => {}
        }
    }
    fn selected(&self) -> &Value {
        if !self.once.is_null() {
            &self.once
        } else if self.status["session"].is_object() {
            &self.status["session"]
        } else {
            &self.status["default_choice"]
        }
    }
    fn route_label(&self, m: &Value) -> String {
        crate::model_tree::path(&self.status, m)
    }
    fn choice_label(&self) -> Option<(&'static str, String)> {
        let selected = s(self.selected(), "model");
        let available: Vec<_> = array(&self.status, "models")
            .iter()
            .filter(|m| m["chat_allowed"] == true)
            .collect();
        if !selected.is_empty() {
            return available
                .iter()
                .find(|m| s(m, "id") == selected)
                .map(|m| ("已选", self.route_label(m)));
        }
        if let Some(last) = available
            .iter()
            .find(|m| s(m, "id") == s(&self.status["last"], "id"))
        {
            return Some(("上次", self.route_label(last)));
        }
        if available.len() == 1 {
            return Some(("文字", self.route_label(available[0])));
        }
        None
    }
    fn routes(&self, ui: &mut Ui) {
        if self.status["mode"] == "agent" {
            ui.muted("当前由外部 Agent 回复，切换到直连后可选择文字对话模型。");
            ui.button("route.manage", "管理模型");
            return;
        }
        if !self.status["models"].is_array() {
            ui.muted("暂未取得文字对话模型列表。");
            ui.button("route.manage", "管理模型");
            return;
        }
        let choice = self.selected();
        let selected = self
            .route_draft
            .as_deref()
            .unwrap_or_else(|| s(choice, "model"));
        self.route_tree.picker(
            ui,
            &self.status,
            selected,
            s(&self.status["last"], "id"),
            |m| m["chat_allowed"] == true,
        );
        ui.muted("发图与工具调用按各自的优先级选择。");
        ui.select(
            "route.strategy",
            "自动选择策略",
            s(choice, "strategy"),
            &[
                ("balanced", "均衡"),
                ("fast", "极速"),
                ("deep", "深度思考"),
                ("custom", "自定义"),
            ],
        );
        ui.select(
            "route.scope",
            "应用范围",
            if self.once.is_null() && self.status["session"].is_object() {
                "session"
            } else {
                "once"
            },
            &[("once", "仅本次"), ("session", "当前会话")],
        );
        if self.status["rules"]["free_mode"] == true {
            ui.muted("免费模式已开启。");
        } else {
            ui.check("route.free", "仅使用免费模型", choice["free_mode"] == true);
        }
        ui.actions(&[
            ("route.apply", "应用"),
            ("route.reset", "恢复默认"),
            ("route.manage", "管理模型"),
        ]);
    }
    fn action(&mut self, k: &str, cx: &mut Ctx) {
        match k {
            "send" | "retry" => self.start(cx),
            "attach" if self.can_edit_files() => cx.pick_file("attach"),
            "attach" => cx.status("正在提交上一条消息，请稍后再添加附件。"),
            "cancel" => {
                let id = self.matches.reply_id().to_owned();
                if self.pending.is_none() && self.active.is_empty() && self.matches.cancel(cx) {
                    if !id.is_empty() {
                        self.rows.retain(|r| r.id != id || r.ended);
                    }
                    return;
                }
                if let Some(c) = &mut self.compact {
                    c.cancel = true;
                    self.poll_compact(cx);
                    cx.status("正在取消本机压缩。");
                } else if self.pending.as_ref().is_some_and(|d| d.id.is_empty()) {
                    self.cancel_queued = true;
                    cx.status("提交后将停止本轮回复。");
                } else if !self.active.is_empty() {
                    cx.request("cancel", PanelCommand::CancelTurn);
                }
            }
            "card.hide" | "card.show" => {
                let hidden = k == "card.hide";
                if self.matches.busy() {
                    self.matches.hidden = hidden;
                } else if let Some(c) = &mut self.compact {
                    c.hidden = hidden;
                } else {
                    return;
                }
                cx.redraw();
                if !hidden {
                    cx.bottom();
                }
            }
            "recover.dismiss" | "recover.show" if !self.recovery.is_empty() => {
                // Keep both the visible composer and the alternate draft intact.
                self.recovery_hidden = k == "recover.dismiss";
                cx.redraw();
                if !self.recovery_hidden {
                    cx.bottom();
                }
            }
            "chat.tasks" => cx.go("tasks", ""),
            "chat.voice" => {
                if self.voice_pending {
                    return;
                }
                if self.voice_active() {
                    self.voice_pending = true;
                    cx.request(
                        "chat.voice",
                        PanelCommand::VoiceToggle {
                            action: "stop".into(),
                        },
                    );
                    cx.redraw();
                } else if self.voice_enabled {
                    self.voice_pending = true;
                    self.voice_guide = false;
                    cx.request(
                        "chat.voice",
                        PanelCommand::VoiceToggle {
                            action: "start".into(),
                        },
                    );
                    cx.redraw();
                } else {
                    self.voice_guide = !self.voice_guide;
                    if self.voice_guide {
                        self.watch_open = false;
                        self.choosing = false;
                        cx.status("语音输入尚未启用，可前往「设置 → 语音与听写」开启。");
                        cx.redraw();
                        cx.bottom();
                    } else {
                        cx.redraw();
                    }
                }
            }
            "chat.voice.close" => {
                self.voice_guide = false;
                cx.redraw();
            }
            "chat.voice.settings" => {
                self.voice_guide = false;
                cx.go("settings", "audio");
            }
            "chat.watch" => {
                self.watch_open = !self.watch_open;
                if self.watch_open {
                    self.voice_guide = false;
                    self.choosing = false;
                    self.refresh_controls(cx);
                    self.request_watch_windows(cx);
                    cx.redraw();
                    cx.bottom();
                } else {
                    cx.redraw();
                }
            }
            "chat.watch.close" => {
                self.watch_open = false;
                cx.redraw();
            }
            "chat.watch.scope" => {
                let scope = cx.get("chat.watch.scope");
                self.watch_scope = if scope == "application" {
                    "application".into()
                } else {
                    "full_screen".into()
                };
                if self.watch_scope == "application"
                    && self.watch_windows.is_empty()
                    && !self.watch_windows_loading
                {
                    self.request_watch_windows(cx);
                }
                cx.redraw();
            }
            "chat.watch.window" => {
                self.watch_window = cx.get("chat.watch.window");
                cx.redraw();
            }
            "chat.watch.refresh_windows" => {
                if self.watch_windows_loading {
                    return;
                }
                self.request_watch_windows(cx);
                cx.redraw();
            }
            "chat.watch.now" => {
                if self.watch_busy {
                    return;
                }
                let (scope, application) = if self.watch_scope == "application" {
                    if self.watch_window.trim().is_empty() {
                        cx.status("请先选择一个可见窗口。");
                        return;
                    }
                    (
                        Some("application".to_owned()),
                        Some(self.watch_window.clone()),
                    )
                } else {
                    (None, None)
                };
                self.watch_busy = true;
                self.watch_open = false;
                cx.request(
                    "chat.watch.now",
                    PanelCommand::TriggerWatchNow { scope, application },
                );
                cx.status("正在请求单次屏幕观察确认…");
                cx.redraw();
            }
            "chat.watcher.toggle" => {
                if self.watcher_saving {
                    return;
                }
                if !self.vision_enabled && !self.watcher_enabled {
                    cx.status("请先在「设置 → 隐私与屏幕」启用视觉能力，再开启空闲自动观察。");
                    return;
                }
                let Some(mut cfg) = self.config_cache.clone() else {
                    self.refresh_controls(cx);
                    cx.status("正在读取当前配置，请稍后再试。");
                    return;
                };
                if !cfg["watcher"].is_object() {
                    cfg["watcher"] = json!({});
                }
                cfg["watcher"]["enabled"] = json!(!self.watcher_enabled);
                self.watcher_saving = true;
                cx.save_config("chat.watcher.toggle", cfg);
                cx.redraw();
            }
            "chat.watch.settings" => {
                self.watch_open = false;
                cx.go("settings", "privacy");
            }
            // The card close control and the footer toggle coexist in R6,
            // so they must not share a widget ID or toggle on stale clicks.
            "chat.models.close" => {
                self.choosing = false;
                cx.redraw();
            }
            "chat.models" => {
                self.choosing = !self.choosing;
                if self.choosing {
                    self.watch_open = false;
                    self.voice_guide = false;
                    self.route_draft = None;
                    self.route_tree = Default::default();
                    for key in ["route.model", "route.scope", "route.strategy", "route.free"] {
                        cx.reset(key);
                    }
                    cx.route("routes", json!({"action":"status"}));
                }
                cx.redraw();
                cx.bottom();
            }
            "route.manage" => cx.go("models", ""),
            _ if self.choosing && self.route_tree.fold(k) => cx.redraw(),
            "route.strategy" | "choose.auto" => {
                self.route_draft = Some(String::new());
                cx.set("route.model", "");
            }
            _ if self.choosing && k.starts_with("choose.model.") => {
                let id = &k["choose.model.".len()..];
                if array(&self.status, "models")
                    .iter()
                    .any(|m| m["id"] == id && m["chat_allowed"] == true)
                {
                    self.route_draft = Some(id.to_owned());
                    cx.set("route.model", id);
                }
            }
            "route.apply" | "route.reset" if !self.busy() => {
                let strategy = cx.get("route.strategy");
                let model = cx
                    .form
                    .get("route.model")
                    .cloned()
                    .unwrap_or_else(|| s(self.selected(), "model").to_owned());
                let rules = &self.status["rules"];
                let free = rules["free_mode"] == true || cx.checked("route.free");
                if k == "route.apply"
                    && !model.is_empty()
                    && !array(&self.status, "models").iter().any(|m| {
                        m["id"] == model
                            && m["chat_allowed"] == true
                            && !(free && matches!(s(m, "billing"), "pay_as_you_go" | "unknown"))
                            && !(rules["local_only"] == true
                                && m["local_inference"] != true
                                && m["billing"] != "local")
                    })
                {
                    cx.status("所选模型不符合当前文字对话规则，请重新选择。");
                    return;
                }
                let choice = json!({
                    "model":model, "strategy":if strategy.is_empty(){"balanced"}else{&strategy},
                    "free_mode":free, "local_only":rules["local_only"]==true
                });
                if k == "route.reset" || cx.get("route.scope") == "session" {
                    self.saving = true;
                    let choice = if k == "route.reset" {
                        Value::Null
                    } else {
                        choice
                    };
                    cx.route("session", json!({"action":"session","choice":choice}));
                } else {
                    self.once = choice;
                    self.choosing = false;
                    cx.status("本次发送将使用所选模型策略。");
                }
            }
            "recover" if !self.busy() => {
                if let Some(d) = self.recovery.pop_front() {
                    self.recovery_hidden = false;
                    let old = Draft {
                        raw: cx.get("composer"),
                        files: std::mem::take(&mut self.files),
                        route: std::mem::take(&mut self.once),
                        ..Default::default()
                    };
                    if !old.raw.is_empty() || !old.files.is_empty() {
                        self.recovery.push_back(old);
                    }
                    cx.set("composer", &d.raw);
                    self.files = d.files;
                    self.once = d.route;
                    self.failed = false;
                    self.version += 1;
                    cx.focus("composer");
                }
            }
            _ if k.starts_with("detach.") && self.can_edit_files() => {
                if let Ok(i) = k[7..].parse::<usize>() {
                    if i < self.files.len() {
                        self.files.remove(i);
                        self.failed = false;
                        self.version += 1;
                        cx.redraw();
                        cx.focus("composer");
                    }
                }
            }
            _ => {}
        }
    }
}

impl Page for Screen {
    fn render(&self, ui: &mut Ui) {
        if self.rows.is_empty()
            && self.active.is_empty()
            && !self.choosing
            && !self.watch_open
            && !self.voice_guide
            && self.recovery.is_empty()
            && (!self.matches.busy() || self.matches.matching())
            && self.compact.is_none()
        {
            ui.rows.push(crate::ui::Node::Greeting);
        }
        for row in &self.rows {
            if row.id != self.focus {
                row.show(ui);
            }
        }
        if let Some(row) = self.rows.iter().find(|r| r.id == self.focus) {
            ui.heading("定位的对话");
            row.show(ui);
        }
        let mut hidden = Vec::new();
        if self.matches.matching() {
            ui.chat_progress = Some("正在处理…");
        } else if self.matches.qq_sending() {
            ui.chat_progress = Some("正在处理 QQ 消息…");
        } else if self.matches.busy() {
            if self.matches.hidden {
                let label = if self.matches.needs_review() {
                    "待确认工具"
                } else {
                    "工具进度"
                };
                hidden.push(("card.show", label));
            } else {
                ui.card_begin("工具辅助", Some("card.hide"));
                self.matches.render(ui);
                ui.card_end();
            }
        } else if let Some(compact) = &self.compact {
            if compact.hidden {
                hidden.push(("card.show", "整理进度"));
            } else {
                ui.card_begin("上下文整理", Some("card.hide"));
                ui.progress("正在本机压缩上下文…");
                ui.card_end();
            }
        } else if self.pending.is_some() || !self.active.is_empty() {
            ui.chat_progress = Some("正在回复…");
        } else if self.voice_state == "listening" {
            ui.chat_progress = Some("正在收音…");
        } else if self.voice_state == "processing" {
            ui.chat_progress = Some("正在转写…");
        } else if self.watch_busy {
            ui.chat_progress = Some("正在看屏…");
        }
        if self.choosing {
            ui.card_begin("对话模型与策略", Some("chat.models.close"));
            self.routes(ui);
            ui.card_end();
        }
        if self.voice_guide {
            ui.card_begin("本地语音输入", Some("chat.voice.close"));
            ui.muted("本地麦克风听写（PTT / 唤醒词）当前未启用。开启后可在此一键开始或停止收音。");
            ui.actions(&[("chat.voice.settings", "前往语音设置")]);
            ui.card_end();
        }
        if self.watch_open {
            ui.card_begin("屏幕观察与语音状态", Some("chat.watch.close"));
            ui.pair(
                "视觉能力",
                if self.vision_enabled {
                    "已开启（单次授权）"
                } else {
                    "未开启"
                },
            );
            ui.pair(
                "空闲自动观察",
                if self.watcher_enabled {
                    if self.watcher_idle_only {
                        "已开启（仅空闲时）"
                    } else {
                        "已开启"
                    }
                } else {
                    "已暂停"
                },
            );
            let voice_summary = self.voice_summary();
            ui.pair("语音与唤醒", &voice_summary);
            if !self.voice_detail.is_empty() {
                ui.muted(&self.voice_detail);
            }
            ui.select(
                "chat.watch.scope",
                "观察范围",
                &self.watch_scope,
                &[("full_screen", "整个屏幕"), ("application", "指定窗口")],
            );
            if self.watch_scope == "application" {
                if self.watch_windows_loading {
                    ui.muted("正在读取当前可见窗口…");
                } else if let Some(err) = &self.watch_windows_error {
                    ui.warn(err);
                } else if self.watch_windows.is_empty() {
                    ui.muted("暂未检测到可截取的可见窗口，可点「刷新窗口」重试。");
                } else {
                    let labels: Vec<(&str, String)> = self
                        .watch_windows
                        .iter()
                        .map(|(title, w, h)| {
                            let short = truncate_window_title(title, 40);
                            (title.as_str(), format!("{short} ({w}×{h})"))
                        })
                        .collect();
                    let opts: Vec<(&str, &str)> = labels
                        .iter()
                        .map(|(id, label)| (*id, label.as_str()))
                        .collect();
                    ui.select("chat.watch.window", "目标窗口", &self.watch_window, &opts);
                }
            }
            let mut actions = vec![(
                "chat.watch.now",
                if self.watch_busy {
                    "正在看屏…"
                } else {
                    "立即看屏（单次确认）"
                },
            )];
            if self.watch_scope == "application" {
                actions.push(("chat.watch.refresh_windows", "刷新窗口"));
            }
            actions.push((
                "chat.watcher.toggle",
                if self.watcher_saving {
                    "保存中…"
                } else if self.watcher_enabled {
                    "暂停自动观察"
                } else {
                    "开启自动观察"
                },
            ));
            actions.push(("chat.watch.settings", "隐私与看屏设置"));
            ui.actions(&actions);
            ui.card_end();
        }
        if !self.recovery.is_empty() {
            if self.recovery_hidden {
                hidden.push(("recover.show", "暂存草稿"));
            } else {
                let count = self.recovery.len();
                let title = if count == 1 {
                    "已暂存草稿".to_owned()
                } else {
                    format!("已暂存 {count} 份草稿")
                };
                ui.card_begin(&title, Some("recover.dismiss"));
                ui.button(
                    "recover",
                    if count == 1 {
                        "取回草稿"
                    } else {
                        "切换草稿"
                    },
                );
                ui.card_end();
            }
        }
        if !hidden.is_empty() {
            ui.actions(&hidden);
        }
        ui.footer();
        for (i, f) in self.files.iter().enumerate() {
            ui.attach_chip(
                &format!("detach.{i}"),
                &f.data.file_name,
                f.preview.as_ref(),
            );
        }
        ui.area("composer", "", "", 1);
        let free =
            self.status["rules"]["free_mode"] == true || self.selected()["free_mode"] == true;
        let model = if self.choosing {
            "收起模型"
        } else if !self.once.is_null() {
            "本次模型"
        } else if self.status["session"].is_object() {
            "会话模型"
        } else if free {
            "模型 · 免费"
        } else {
            "模型"
        };
        let short;
        let model = if let Some((what, label)) = self.choice_label().filter(|_| !self.choosing) {
            let part = |s: &str, n: usize| {
                if s.chars().count() <= n {
                    return s.to_owned();
                }
                let tail = s
                    .chars()
                    .rev()
                    .take(5)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .collect::<String>();
                format!("{}…{tail}", s.chars().take(n - 6).collect::<String>())
            };
            short = if let Some((a, b)) = label.rsplit_once(" › ") {
                format!("{what} {} › {}", part(a, 15), part(b, 14))
            } else {
                format!("{what} {}", part(&label, 25))
            };
            short.as_str()
        } else {
            model
        };
        let voice_label = match self.voice_state.as_str() {
            "listening" => "停麦",
            "processing" => "转写中",
            _ => "语音",
        };
        let watch_label = if self.watch_busy {
            "看屏中"
        } else if self.watcher_enabled {
            "看屏·开"
        } else {
            "看屏"
        };
        let mut controls = vec![
            ("attach", "附件"),
            ("chat.voice", voice_label),
            ("chat.watch", watch_label),
            ("chat.models", model),
            ("chat.tasks", "任务"),
        ];
        if !self.busy() {
            controls.push(("send", if self.failed { "重试" } else { "发送" }));
        } else if (!self.matches.busy() || self.matches.matching() || self.matches.qq_sending())
            && !self.saving
        {
            controls.push(("cancel", "停止"));
        }
        ui.actions(&controls);
    }
    fn on(&mut self, event: &Event, cx: &mut Ctx) {
        let reply_id = self.matches.reply_id().to_owned();
        if let Some(outcome) = self.matches.on(event, cx) {
            match outcome {
                Outcome::Handled => {
                    if !self.matches.hidden && cx.dirty && matches!(event, Event::Reply(_, _)) {
                        cx.follow();
                    }
                }
                Outcome::Keep { message } => cx.status(&message),
                Outcome::Pass { text, route } => self.submit(&text, route, cx),
                Outcome::Answer {
                    question,
                    label,
                    output,
                    failed,
                } => {
                    self.serial += 1;
                    if !failed
                        && self.match_version == self.version
                        && cx.get("composer").trim() == question
                    {
                        cx.set("composer", "");
                    }
                    let source = match event {
                        Event::Reply(_, Ok(data)) => s(data, "source"),
                        Event::Reply(_, Err(_)) => "system",
                        _ => "",
                    };
                    let key = if !reply_id.is_empty()
                        && (source == "chat_model" || source == "system" || label == "QQ 消息")
                    {
                        reply_id
                    } else {
                        format!("mcp:{}", self.serial)
                    };
                    if let Event::Reply(_, Ok(data)) = event {
                        if !s(data, "choices_text").is_empty() {
                            self.row(&key).tool_detail = s(data, "choices_text").to_owned();
                        }
                    }
                    if source == "system" {
                        let row = self.row(&key);
                        row.user = question;
                        row.partial.clear();
                        row.segments.clear();
                        row.problem = output.trim_start_matches("【系统状态】").to_owned();
                        row.ended = true;
                        cx.redraw();
                        cx.follow();
                    } else {
                        self.answer(&key, &question, &label, &output, cx);
                    }
                }
            }
            return;
        }
        match event {
            Event::Open(arg) => {
                self.focus = arg.strip_prefix("reply:").unwrap_or_default().into();
                self.history(cx);
                cx.route("routes", json!({"action":"status"}));
                self.refresh_controls(cx);
                if matches!(arg.as_str(), "open_timeline" | "open_owner_submit") {
                    cx.skill(
                        if arg == "open_owner_submit" {
                            "owner_submit"
                        } else {
                            "take_draft"
                        },
                        json!({"action":"take_floating_draft"}),
                    );
                }
                self.qq_updates(cx);
                if !self.focus.is_empty() {
                    cx.bottom();
                }
                cx.focus("composer");
            }
            Event::Action(k) => self.action(k, cx),
            Event::Edited(k) if k == "composer" => {
                self.version += 1;
                if self.failed {
                    self.failed = false;
                    cx.redraw();
                }
            }
            Event::File(k, path) if k == "attach" && !path.is_empty() && self.can_edit_files() => {
                match crate::photos::load(path) {
                    Ok((data, preview)) => self.attach(File { data, preview }, cx),
                    Err(e) => cx.status(&e),
                }
            }
            Event::Reply(tag, result) => self.reply(tag, result, cx),
            Event::Push(kind, v) => self.push(kind, v, cx),
            Event::Tick => {
                self.poll_compact(cx);
                if self.matches.qq_watch {
                    self.qq_updates(cx);
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{Effect, Node, Tone};

    fn photo(bytes: usize) -> File {
        let mut encoded = "A".repeat(bytes.div_ceil(3) * 4);
        let padding = (3 - bytes % 3) % 3;
        encoded.truncate(encoded.len() - padding);
        encoded.push_str(&"=".repeat(padding));
        File {
            data: ChatAttachment {
                file_name: "synthetic.png".into(),
                media_type: "image/png".into(),
                base64_data: encoded,
                sha256: None,
            },
            preview: Some(Arc::new(Thumbnail {
                width: 1,
                height: 1,
                bgra: vec![80, 80, 80, 255],
            })),
        }
    }
    fn ack(chat: &mut Screen, cx: &mut Ctx, id: &str) {
        chat.on(
            &Event::Reply(
                "submit".into(),
                Ok(json!({"detail":format!("turn_started:{id}")})),
            ),
            cx,
        );
    }
    fn action(chat: &mut Screen, cx: &mut Ctx, key: &str) {
        chat.on(&Event::Action(key.into()), cx);
    }
    fn push(chat: &mut Screen, cx: &mut Ctx, kind: &str, body: Value) {
        chat.on(&Event::Push(kind.into(), body), cx);
    }
    fn render(chat: &Screen) -> Ui {
        let mut ui = Ui::default();
        chat.render(&mut ui);
        ui
    }

    #[test]
    fn onebot_chat_floating_submit_dispatches_once_without_a_review_card() {
        let mut chat = Screen::default();
        let mut cx = Ctx::default();
        let text = "帮我给QQ 12345678 发消息说十分钟后到";
        chat.on(&Event::Open("open_owner_submit".into()), &mut cx);
        assert!(cx.effects.iter().any(|e|matches!(e,Effect::Request(tag,PanelCommand::SkillTask{request}) if tag=="owner_submit" && request["action"]=="take_floating_draft")));
        chat.on(
            &Event::Reply(
                "owner_submit".into(),
                Ok(json!({"text":text,"submitted":true})),
            ),
            &mut cx,
        );
        action(&mut chat, &mut cx, "send");
        assert_eq!(cx.effects.iter().filter(|e|matches!(e,Effect::Request(_,PanelCommand::SubmitChat{text:t,..}) if t==text)).count(),1);
        assert!(!chat.matches.needs_review());
        assert!(!cx.effects.iter().any(|e|matches!(e,Effect::Request(_,PanelCommand::SkillTask{request}) if request["action"]=="match_chat" || request["action"]=="onebot_confirm")));
        ack(&mut chat, &mut cx, "shared");
        push(
            &mut chat,
            &mut cx,
            "bubble_finalize",
            json!({"turn_id":"shared","segment":{"index":0,"display_text":"来自同一条模型流"}}),
        );
        push(
            &mut chat,
            &mut cx,
            "turn_finished",
            json!({"turn_id":"shared"}),
        );
        assert_eq!(chat.rows.len(), 1);
        assert_eq!(chat.rows[0].segments[&0], "来自同一条模型流");
    }

    #[test]
    fn tool_metadata_is_never_treated_as_a_reply_or_read_twice() {
        let (mut page, mut cx) = (Screen::default(), Ctx::default());
        push(
            &mut page,
            &mut cx,
            "turn_started",
            json!({"turn_id":"turn-report","user_text":"能做什么"}),
        );
        let status = json!({"state":"tool:turn-report","safe_text":"本机 · 2 项"});
        push(&mut page, &mut cx, "status_update", status.clone());
        push(&mut page, &mut cx, "status_update", status);
        assert!(page.rows[0].segments.is_empty());
        assert_eq!(page.rows[0].tool_detail, "本机 · 2 项");
        push(
            &mut page,
            &mut cx,
            "bubble_update",
            json!({"turn_id":"turn-report","text":"回复"}),
        );
        push(
            &mut page,
            &mut cx,
            "bubble_finalize",
            json!({"turn_id":"turn-report","segment":{"display_text":"回复 A","index":0}}),
        );
        push(
            &mut page,
            &mut cx,
            "turn_finished",
            json!({"turn_id":"turn-report"}),
        );
        assert_eq!(page.rows.len(), 1);
        assert_eq!(page.rows[0].segments[&0], "回复 A");
        assert_eq!(page.rows[0].tool_detail, "本机 · 2 项");
    }

    #[test]
    fn owner_stream_shows_one_live_row_and_ignores_late_events() {
        let (mut chat, mut cx) = (Screen::default(), Ctx::default());
        let id = "turn-shared";
        push(
            &mut chat,
            &mut cx,
            "turn_started",
            json!({"turn_id":id,"user_text":"浮窗发起"}),
        );
        for part in ["一", "一段"] {
            push(
                &mut chat,
                &mut cx,
                "bubble_update",
                json!({"turn_id":id,"text":part}),
            );
            assert_eq!(chat.rows.len(), 1);
            assert_eq!(chat.rows[0].partial, part);
        }
        push(
            &mut chat,
            &mut cx,
            "bubble_finalize",
            json!({"turn_id":id,"segment":{"index":0,"display_text":"一段完整答复"}}),
        );
        push(&mut chat, &mut cx, "turn_finished", json!({"turn_id":id}));
        push(
            &mut chat,
            &mut cx,
            "bubble_update",
            json!({"turn_id":id,"text":"过期"}),
        );
        assert!(chat.rows[0].partial.is_empty());
        assert_eq!(chat.rows[0].segments[&0], "一段完整答复");
        assert!(!chat.busy());
    }

    #[test]
    fn every_spoken_request_uses_submit_once_without_review_or_fixed_answer() {
        for line in [
            "你能使用deepseekharness吗",
            "使用说明怎么写",
            "改给另一个人",
            "不发了",
            "请压缩本次对话",
            "  给我的 QQ 试发一下  ",
            "这个任务完成时通知我",
            "以后就叫我小雨",
            "算了",
            "今天吃什么",
        ] {
            let (mut chat, mut cx) = (Screen::default(), Ctx::default());
            cx.set("composer", line);
            action(&mut chat, &mut cx, "send");
            assert_eq!(
                cx.effects
                    .iter()
                    .filter(|e| matches!(e, Effect::Request(..)))
                    .count(),
                1
            );
            assert!(cx.effects.iter().any(
                |e| matches!(e,Effect::Request(_,PanelCommand::SubmitChat{text,..}) if text==line)
            ));
            assert!(chat.rows.is_empty() && !chat.matches.busy());
            cx.set("composer", "更新后的草稿");
            chat.on(&Event::Edited("composer".into()), &mut cx);
            chat.on(
                &Event::Reply("submit".into(), Err("模拟连接失败".into())),
                &mut cx,
            );
            assert_eq!(cx.get("composer"), "更新后的草稿");
            assert_eq!(chat.recovery.front().unwrap().raw, line);
        }
    }
    #[test]
    fn notification_and_followup_share_the_normal_transcript() {
        let (mut chat, mut cx) = (Screen::default(), Ctx::default());
        for (id, line) in [("one", "帮我用 QQ 发消息"), ("two", "先别发了")] {
            cx.set("composer", line);
            action(&mut chat, &mut cx, "send");
            pass(&mut chat, &mut cx);
            ack(&mut chat, &mut cx, id);
            push(&mut chat, &mut cx, "turn_finished", json!({"turn_id":id}));
        }
        assert_eq!(chat.rows.len(), 2);
        assert!(!chat.busy());
        assert!(!cx.effects.iter().any(|e|matches!(e,Effect::Request(_,PanelCommand::SkillTask{request}) if request["action"]=="onebot_confirm")));
    }

    fn pass(chat: &mut Screen, cx: &mut Ctx) {
        assert!(chat.pending.is_some());
        assert!(cx
            .effects
            .iter()
            .any(|e| matches!(e, Effect::Request(_, PanelCommand::SubmitChat { .. }))));
        assert!(!cx.effects.iter().any(|e|matches!(e,Effect::Request(_,PanelCommand::SkillTask{request}) if request["action"]=="match_chat")));
    }

    #[test]
    fn r6_cards_keep_both_drafts_attachment_and_task_entry() {
        let (mut chat, mut cx) = (Screen::default(), Ctx::default());
        cx.set("composer", "未发送");
        chat.attach(photo(1), &mut cx);
        chat.prefill("快捷聊天草稿", &mut cx);
        action(&mut chat, &mut cx, "recover.dismiss");
        action(&mut chat, &mut cx, "chat.models");
        let ui = render(&chat);
        let footer = ui
            .rows
            .iter()
            .position(|n| matches!(n, Node::Footer))
            .unwrap();
        assert!(ui.rows[..footer].iter().any(|n| matches!(n,
            Node::CardBegin { close_key: Some(k), .. } if k == "chat.models.close")));
        assert!(ui.rows[..footer].iter().any(|n| matches!(n,
            Node::Actions(keys, _) if keys.iter().any(|(k, _)| k == "recover.show"))));
        assert!(ui.rows[footer + 1..].iter().any(|n| matches!(n,
            Node::AttachChip { key, preview: Some(_), .. } if key == "detach.0")));
        assert!(ui.rows[footer + 1..].iter().any(|n| matches!(n,
            Node::Actions(keys, _) if keys.iter().any(|(k, _)| k == "chat.tasks"))));
        cx.effects.clear();
        action(&mut chat, &mut cx, "chat.models.close");
        action(&mut chat, &mut cx, "chat.models.close");
        assert!(!chat.choosing && cx.effects.is_empty());
        assert_eq!(cx.get("composer"), "未发送");
        action(&mut chat, &mut cx, "recover.show");
        action(&mut chat, &mut cx, "recover");
        assert_eq!(cx.get("composer"), "快捷聊天草稿");
        let other = chat.recovery.front().unwrap();
        assert_eq!(other.raw, "未发送");
        assert_eq!(other.files.len(), 1);
        assert!(!cx.effects.iter().any(|e| matches!(e, Effect::Request(..))));
    }

    #[test]
    fn r6_initial_history_anchors_once_then_follows_the_reader() {
        let (mut chat, mut cx) = (Screen::default(), Ctx::default());
        let history = json!({"turns":[{"turn_id":"one","user_text":"第一条","status":"done"}]});
        chat.merge(&history, &mut cx);
        assert!(matches!(cx.effects.as_slice(), [Effect::End]));
        cx.effects.clear();
        chat.merge(&history, &mut cx);
        assert!(
            cx.effects.is_empty(),
            "reopening an unchanged timeline must not mark it unread"
        );
        chat.merge(
            &json!({"turns":[{"turn_id":"one","segments":[{"display_text":"补回的结果"}]}]}),
            &mut cx,
        );
        assert!(matches!(cx.effects.as_slice(), [Effect::Follow]));
        cx.effects.clear();
        push(
            &mut chat,
            &mut cx,
            "bubble_update",
            json!({"turn_id":"two","text":"正在回复"}),
        );
        assert!(matches!(cx.effects.as_slice(), [Effect::Follow]));
    }

    #[test]
    fn exact_2mib_limit_and_attachment_only_keep_thumbnail_after_refresh() {
        let (mut chat, mut cx) = (Screen::default(), Ctx::default());
        chat.attach(photo(2 * 1024 * 1024 - 1), &mut cx);
        chat.attach(photo(1), &mut cx);
        chat.attach(photo(2), &mut cx);
        assert_eq!(chat.files.len(), 2);
        assert!(cx.message.contains("2 MiB"));
        action(&mut chat, &mut cx, "send");
        assert!(cx.effects.iter().any(|e|matches!(e,Effect::Request(_,PanelCommand::SubmitChat{text,attachments,..}) if text.is_empty()&&attachments.len()==2)));
        assert!(!cx
            .effects
            .iter()
            .any(|e| matches!(e, Effect::Request(_, PanelCommand::SkillTask { .. }))));
        ack(&mut chat, &mut cx, "photo");
        push(
            &mut chat,
            &mut cx,
            "turn_started",
            json!({"turn_id":"photo","user_text":"placeholder"}),
        );
        push(
            &mut chat,
            &mut cx,
            "turn_finished",
            json!({"turn_id":"photo"}),
        );
        assert!(chat.pending.is_none() && chat.files.is_empty());
        chat.merge(&json!({"turns":[{"turn_id":"photo","file_attachments":[{},{}],"user_text":"placeholder"}]}),&mut cx);
        let ui = render(&chat);
        assert_eq!(
            ui.rows
                .iter()
                .filter(|n| matches!(n, Node::Picture(_)))
                .count(),
            2
        );
        assert!(!ui
            .rows
            .iter()
            .any(|n| matches!(n,Node::Label(Tone::User,text) if text=="图片")));
    }

    #[test]
    fn prepare_the_next_photo_without_replacing_a_failed_photo_only_turn() {
        let (mut chat, mut cx) = (Screen::default(), Ctx::default());
        chat.attach(photo(7), &mut cx);
        let first = chat.files[0].clone();
        action(&mut chat, &mut cx, "send");
        assert!(!chat.can_edit_files());
        action(&mut chat, &mut cx, "detach.0");
        assert_eq!(chat.files.len(), 1);
        ack(&mut chat, &mut cx, "photo-one");
        assert!(chat.can_edit_files() && chat.busy());
        cx.effects.clear();
        action(&mut chat, &mut cx, "attach");
        assert!(matches!(cx.effects.as_slice(), [Effect::File(f)] if f == "attach"));
        chat.attach(photo(7), &mut cx);
        action(&mut chat, &mut cx, "detach.0");
        assert!(chat.files.is_empty());
        chat.attach(photo(7), &mut cx);
        let second = chat.files[0].clone();
        action(&mut chat, &mut cx, "send");
        assert!(!cx
            .effects
            .iter()
            .any(|e| matches!(e, Effect::Request(..) | Effect::End)));
        push(
            &mut chat,
            &mut cx,
            "turn_failed",
            json!({"turn_id":"photo-one","safe_message":"离线"}),
        );
        assert!(!chat.busy() && !chat.failed);
        assert!(Arc::ptr_eq(&chat.files[0], &second));
        action(&mut chat, &mut cx, "recover");
        assert!(Arc::ptr_eq(&chat.files[0], &first));
        assert!(Arc::ptr_eq(
            &chat.recovery.front().unwrap().files[0],
            &second
        ));
    }
    #[test]
    fn cancelled_submit_ignores_a_late_legacy_match() {
        let (mut chat, mut cx) = (Screen::default(), Ctx::default());
        cx.set("composer", "下午好");
        action(&mut chat, &mut cx, "send");
        assert!(render(&chat).chat_progress.is_some());
        action(&mut chat, &mut cx, "cancel");
        ack(&mut chat, &mut cx, "id");
        push(
            &mut chat,
            &mut cx,
            "turn_cancelled",
            json!({"turn_id":"id"}),
        );
        chat.on(
            &Event::Reply(
                "match_chat".into(),
                Ok(json!({"kind":"onebot_review","seal":"obsolete"})),
            ),
            &mut cx,
        );
        assert_eq!(cx.get("composer"), "下午好");
        assert_eq!(
            cx.effects
                .iter()
                .filter(|e| matches!(e, Effect::Request(_, PanelCommand::SubmitChat { .. })))
                .count(),
            1
        );
        assert!(!chat.busy());
    }
    #[test]
    fn ime_reedit_during_submit_and_error_keep_both_drafts() {
        let (mut chat, mut cx) = (Screen::default(), Ctx::default());
        cx.set("composer", "看这张图");
        chat.attach(photo(3), &mut cx);
        action(&mut chat, &mut cx, "send");
        cx.set("composer", "新输入");
        chat.on(&Event::Edited("composer".into()), &mut cx);
        cx.effects.clear();
        ack(&mut chat, &mut cx, "a");
        assert_eq!(cx.get("composer"), "新输入");
        assert!(!cx.effects.iter().any(|e| matches!(e, Effect::Focus(_))));
        push(
            &mut chat,
            &mut cx,
            "turn_failed",
            json!({"turn_id":"a","safe_message":"模型已断开"}),
        );
        assert_eq!(cx.get("composer"), "新输入");
        assert!(!chat.failed);
        action(&mut chat, &mut cx, "recover");
        assert_eq!(cx.get("composer"), "看这张图");
        assert_eq!(chat.files.len(), 1);
        assert_eq!(chat.recovery.front().unwrap().raw, "新输入");
        action(&mut chat, &mut cx, "send");
        chat.on(
            &Event::Reply("submit".into(), Err("未连接".into())),
            &mut cx,
        );
        assert!(chat.failed && chat.files.len() == 1);
        assert_eq!(cx.get("composer"), "看这张图");
    }

    fn edit_during_send(kind: &str, same: bool) {
        let (mut chat, mut cx) = (Screen::default(), Ctx::default());
        cx.set("composer", "A");
        chat.attach(photo(9), &mut cx);
        let first = chat.files[0].clone();
        chat.once = json!({"model":"synthetic"});
        action(&mut chat, &mut cx, "send");
        let new = if same { "A" } else { "B" };
        cx.set("composer", new);
        chat.on(&Event::Edited("composer".into()), &mut cx);
        cx.effects.clear();
        match kind {
            "rpc" => chat.on(&Event::Reply("submit".into(), Err("离线".into())), &mut cx),
            "invalid" => chat.on(&Event::Reply("submit".into(), Ok(json!({}))), &mut cx),
            "late" => {
                ack(&mut chat, &mut cx, "a");
                push(&mut chat, &mut cx, "turn_failed", json!({"turn_id":"a"}));
            }
            _ => {
                push(&mut chat, &mut cx, kind, json!({"turn_id":"a"}));
                ack(&mut chat, &mut cx, "a");
            }
        }
        assert_eq!(cx.get("composer"), new);
        assert!(chat.files.is_empty(), "previous image on new draft: {kind}");
        assert!(
            chat.once.is_null(),
            "previous one-shot route leaked: {kind}"
        );
        assert!(!chat.failed && !chat.busy());
        assert!(!cx.effects.iter().any(|e| matches!(e, Effect::Request(..))));
        action(&mut chat, &mut cx, "recover");
        assert_eq!(cx.get("composer"), "A");
        assert_eq!(chat.files.len(), 1);
        assert!(Arc::ptr_eq(&chat.files[0], &first));
        assert_eq!(chat.once["model"], "synthetic");
    }
    #[test]
    fn failure_before_ack_edited() {
        edit_during_send("turn_failed", false);
    }
    #[test]
    fn cancel_before_ack_same_text_retyped() {
        edit_during_send("turn_cancelled", true);
    }
    #[test]
    fn invalid_ack_edited() {
        edit_during_send("invalid", false);
    }
    #[test]
    fn rpc_error_edited() {
        edit_during_send("rpc", false);
    }
    #[test]
    fn failure_after_ack_edited() {
        edit_during_send("late", false);
    }
    #[test]
    fn three_way_draft_collision_preserves_old_attachment() {
        let (mut chat, mut cx) = (Screen::default(), Ctx::default());
        chat.attach(photo(5), &mut cx);
        let original = chat.files[0].clone();
        chat.prefill("任务草稿", &mut cx);
        action(&mut chat, &mut cx, "recover");
        action(&mut chat, &mut cx, "recover.dismiss");
        chat.attach(photo(5), &mut cx);
        let sent = chat.files[0].clone();
        action(&mut chat, &mut cx, "send");
        ack(&mut chat, &mut cx, "a");
        chat.attach(photo(5), &mut cx);
        let current = chat.files[0].clone();
        push(&mut chat, &mut cx, "turn_failed", json!({"turn_id":"a"}));
        assert!(Arc::ptr_eq(&chat.files[0], &current));
        action(&mut chat, &mut cx, "recover");
        assert!(Arc::ptr_eq(&chat.files[0], &sent));
        action(&mut chat, &mut cx, "recover");
        assert!(
            Arc::ptr_eq(&chat.files[0], &original),
            "first unsent attachment lost"
        );
        action(&mut chat, &mut cx, "recover");
        assert!(Arc::ptr_eq(&chat.files[0], &current));
    }
    #[test]
    fn invalid_ack_does_not_cancel_next_turn() {
        let (mut chat, mut cx) = (Screen::default(), Ctx::default());
        chat.attach(photo(4), &mut cx);
        action(&mut chat, &mut cx, "send");
        action(&mut chat, &mut cx, "cancel");
        chat.on(
            &Event::Reply("submit".into(), Ok(json!({"detail":"unknown"}))),
            &mut cx,
        );
        action(&mut chat, &mut cx, "send");
        cx.effects.clear();
        ack(&mut chat, &mut cx, "new");
        assert!(!cx
            .effects
            .iter()
            .any(|e| matches!(e, Effect::Request(_, PanelCommand::CancelTurn))));
    }

    #[test]
    fn failure_before_ack_and_same_text_reentered_are_safe() {
        let (mut chat, mut cx) = (Screen::default(), Ctx::default());
        cx.set("composer", "重试");
        chat.attach(photo(3), &mut cx);
        action(&mut chat, &mut cx, "send");
        push(
            &mut chat,
            &mut cx,
            "turn_failed",
            json!({"turn_id":"one","safe_message":"尚未加载"}),
        );
        ack(&mut chat, &mut cx, "one");
        assert_eq!(cx.get("composer"), "重试");
        assert_eq!(chat.files.len(), 1);
        assert!(!chat.busy());
        action(&mut chat, &mut cx, "send");
        chat.on(&Event::Edited("composer".into()), &mut cx);
        ack(&mut chat, &mut cx, "two");
        assert_eq!(cx.get("composer"), "重试");
        assert!(chat.files.is_empty());
    }

    #[test]
    fn only_acked_material_is_forwarded_once_even_when_the_turn_precedes_ack() {
        let (mut chat, mut cx) = (Screen::default(), Ctx::default());
        let text = "帮我看🧩a后面";
        assert!(material(text, &json!([4, 6])).is_none());
        assert!(material(text, &json!([4, 999])).is_none());
        cx.set("composer", text);
        action(&mut chat, &mut cx, "send");
        pass(&mut chat, &mut cx);
        cx.effects.clear();
        for id in ["other", "mine"] {
            push(
                &mut chat,
                &mut cx,
                "turn_started",
                json!({"turn_id":id,"tool_material":[3,6],"user_text":"已隐藏"}),
            );
            push(&mut chat, &mut cx, "turn_finished", json!({"turn_id":id}));
        }
        assert!(!cx.effects.iter().any(|e| matches!(e, Effect::Material(_))));
        ack(&mut chat, &mut cx, "mine");
        push(
            &mut chat,
            &mut cx,
            "turn_finished",
            json!({"turn_id":"mine"}),
        );
        let materials: Vec<_> = cx
            .effects
            .iter()
            .filter_map(|e| {
                if let Effect::Material(m) = e {
                    Some(m)
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(materials.len(), 1);
        assert_eq!(
            materials[0],
            &json!({"turn_id":"mine","request":text,"body":"🧩a"})
        );
        assert_eq!(cx.get("composer"), "");
        assert!(!chat.busy());
        assert!(!render(&chat)
            .rows
            .iter()
            .any(|r| matches!(r,Node::Label(_,t) if t.contains("🧩"))));
    }

    #[test]
    fn private_results_and_history_are_idempotent_and_never_resend() {
        let (mut chat, mut cx) = (Screen::default(), Ctx::default());
        cx.set("composer", "保留原草稿");
        chat.on(&Event::Open("open_timeline".into()), &mut cx);
        assert!(cx.effects.iter().any(|e|matches!(e,Effect::Request(_,PanelCommand::SkillTask{request}) if request["action"]=="take_floating_draft")));
        push(&mut chat, &mut cx, "draft", json!({"text":"另一条"}));
        assert_eq!(cx.get("composer"), "保留原草稿");
        for _ in 0..2 {
            push(
                &mut chat,
                &mut cx,
                "private_answer",
                json!({"id":"one","label":"回归清单","body":"检查消息历史"}),
            );
            chat.merge(&json!({"turns":[{"turn_id":"t","user_text":"昨天","segments":[{"display_text":"早安"}]}]}),&mut cx);
        }
        let ui = render(&chat);
        for expected in ["早安", "检查消息历史"] {
            assert_eq!(
                ui.rows
                    .iter()
                    .filter(
                        |row| matches!(row,Node::Label(tone,t) if t.contains(expected) && matches!((expected,tone),("早安",Tone::Assistant)|("检查消息历史",Tone::Body)))
                    )
                    .count(),
                1
            );
        }
        assert!(!cx.effects.iter().any(|e| matches!(
            e,
            Effect::Request(_, PanelCommand::SubmitChat { .. }) | Effect::Material(_)
        )));
    }
    #[test]
    fn model_scope_respects_chat_eligibility_both_rules_and_failed_submission() {
        let (mut chat, mut cx) = (Screen::default(), Ctx::default());
        let status = json!({
            "mode":"direct","rules":{"free_mode":true,"local_only":true},
            "models":[
                {"id":"camera","model":"camera","billing":"local","vision_allowed":true,"chat_allowed":false},
                {"id":"remote","model":"remote","billing":"pay_as_you_go","chat_allowed":true},
                {"id":"local","model":"demo","billing":"local","chat_allowed":true}
            ]
        });
        chat.on(&Event::Reply("routes".into(), Ok(status.clone())), &mut cx);
        cx.set("route.scope", "once");
        cx.set("route.strategy", "deep");
        for blocked in ["camera", "remote", "missing"] {
            cx.set("route.model", blocked);
            action(&mut chat, &mut cx, "route.apply");
            assert!(chat.once.is_null());
        }
        cx.set("route.model", "local");
        action(&mut chat, &mut cx, "route.apply");
        let selected =
            json!({"model":"local","strategy":"deep","free_mode":true,"local_only":true});
        assert_eq!(chat.once, selected);
        cx.set("composer", "早上好");
        action(&mut chat, &mut cx, "send");
        pass(&mut chat, &mut cx);
        assert!(cx.effects.iter().any(|e|matches!(e,Effect::Request(_,PanelCommand::SubmitChat{route:Some(r),..}) if *r==selected)));
        chat.on(
            &Event::Reply("submit".into(), Err("本机离线".into())),
            &mut cx,
        );
        assert_eq!(chat.once, selected);
        assert_eq!(cx.get("composer"), "早上好");
        cx.set("route.scope", "session");
        action(&mut chat, &mut cx, "route.apply");
        assert!(cx.effects.iter().any(|e|matches!(e,Effect::Request(_,PanelCommand::ModelRoute{request}) if request["action"]=="session" && request["choice"]==selected)));
        let mut response = status;
        response["session"] = selected.clone();
        chat.on(&Event::Reply("session".into(), Ok(response)), &mut cx);
        assert!(chat.once.is_null());
        assert_eq!(chat.selected(), &selected);
    }
    #[test]
    fn stop_before_ack_only_cancels_an_accepted_live_turn() {
        let (mut chat, mut cx) = (Screen::default(), Ctx::default());
        cx.set("composer", "请帮忙解释");
        action(&mut chat, &mut cx, "send");
        pass(&mut chat, &mut cx);
        action(&mut chat, &mut cx, "cancel");
        assert!(!cx
            .effects
            .iter()
            .any(|e| matches!(e, Effect::Request(_, PanelCommand::CancelTurn))));
        ack(&mut chat, &mut cx, "accepted");
        assert_eq!(
            cx.effects
                .iter()
                .filter(|e| matches!(e, Effect::Request(_, PanelCommand::CancelTurn)))
                .count(),
            1
        );
        push(
            &mut chat,
            &mut cx,
            "turn_cancelled",
            json!({"turn_id":"accepted"}),
        );
        push(
            &mut chat,
            &mut cx,
            "turn_started",
            json!({"turn_id":"accepted"}),
        );
        assert!(!chat.busy());
        assert_eq!(cx.get("composer"), "请帮忙解释");
    }
    #[test]
    fn workspace_and_attachment_compaction_never_dispatch_material() {
        let (mut chat, mut cx) = (Screen::default(), Ctx::default());
        cx.set("composer", "请检查本机项目");
        action(&mut chat, &mut cx, "send");
        pass(&mut chat, &mut cx);
        ack(&mut chat, &mut cx, "workspace");
        push(
            &mut chat,
            &mut cx,
            "turn_started",
            json!({"turn_id":"workspace","workspace_request":true,"tool_material":[0,3]}),
        );
        push(
            &mut chat,
            &mut cx,
            "turn_finished",
            json!({"turn_id":"workspace"}),
        );
        assert!(!cx.effects.iter().any(|e| matches!(e, Effect::Material(_))));
        assert_eq!(chat.recovery.front().unwrap().raw, "请检查本机项目");
        cx.effects.clear();
        cx.set("composer", "/compact");
        chat.attach(photo(1), &mut cx);
        action(&mut chat, &mut cx, "send");
        assert!(!cx.effects.iter().any(|e| matches!(e, Effect::Request(..))));
        assert_eq!(cx.get("composer"), "/compact");
        assert_eq!(chat.files.len(), 1);
    }
    #[test]
    fn explicit_command_is_local_natural_compaction_goes_to_the_chat_model() {
        assert!(compact_request(" /compact "));
        for text in [
            "帮我压缩上下文",
            "请把这段对话压缩一下吧。",
            "Compress the current conversation.",
            "不要压缩上下文",
            "什么是压缩上下文？",
            "压缩上下文\n其他内容",
            "/compact/data",
            "帮我压缩这一份文本",
        ] {
            assert!(!compact_request(text), "{text}");
        }
        let (mut chat, mut cx) = (Screen::default(), Ctx::default());
        cx.set("composer", "/compact");
        action(&mut chat, &mut cx, "send");
        action(&mut chat, &mut cx, "cancel");
        chat.on(
            &Event::Reply(
                "compact".into(),
                Ok(json!({"state":"running","job_id":"a"})),
            ),
            &mut cx,
        );
        cx.set("composer", "新内容");
        chat.on(&Event::Edited("composer".into()), &mut cx);
        chat.on(
            &Event::Reply(
                "compact".into(),
                Ok(json!({"state":"cancelled","job_id":"a","message":"已取消"})),
            ),
            &mut cx,
        );
        let commands = cx
            .effects
            .iter()
            .filter_map(|e| match e {
                Effect::Request(_, PanelCommand::ModelRoute { request }) => {
                    Some(s(request, "action"))
                }
                Effect::Request(..) => panic!("unexpected request"),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(commands, ["compact", "cancel_compact"]);
        assert_eq!(cx.get("composer"), "新内容");
        assert!(!chat.busy());
    }

    #[test]
    fn voice_and_watcher_controls_sync_state_and_dispatch_safe_commands() {
        let (mut chat, mut cx) = (Screen::default(), Ctx::default());
        chat.on(&Event::Open(String::new()), &mut cx);
        assert!(cx.effects.iter().any(
            |e| matches!(e, Effect::Request(tag, PanelCommand::GetState) if tag == "chat.state")
        ));
        assert!(cx.effects.iter().any(
            |e| matches!(e, Effect::Request(tag, PanelCommand::GetConfig) if tag == "chat.cfg")
        ));
        cx.effects.clear();

        // Voice disabled -> opens guidance card without toggling mic.
        action(&mut chat, &mut cx, "chat.voice");
        assert!(!cx
            .effects
            .iter()
            .any(|e| matches!(e, Effect::Request(_, PanelCommand::VoiceToggle { .. }))));
        let ui = render(&chat);
        assert!(ui
            .rows
            .iter()
            .any(|n| matches!(n, Node::CardBegin { title, .. } if title == "本地语音输入")));

        // Receive config with voice + vision enabled, watcher off.
        let cfg = json!({
            "voice_input": {
                "enabled": true,
                "mode": "ptt",
                "ptt_hotkey": "Ctrl+Shift+Space",
                "wake_word": { "enabled": true }
            },
            "vision": { "enabled": true },
            "watcher": { "enabled": false, "idle_only": true }
        });
        chat.on(&Event::Reply("chat.cfg".into(), Ok(cfg)), &mut cx);
        chat.on(
            &Event::Reply(
                "chat.state".into(),
                Ok(json!({ "state": { "voice_state": "idle", "watcher_enabled": false } })),
            ),
            &mut cx,
        );

        // Enabled voice toggles mic start -> listening -> stop.
        cx.effects.clear();
        action(&mut chat, &mut cx, "chat.voice");
        assert!(cx.effects.iter().any(|e| matches!(
            e,
            Effect::Request(tag, PanelCommand::VoiceToggle { action })
                if tag == "chat.voice" && action == "start"
        )));
        push(
            &mut chat,
            &mut cx,
            "voice_state_changed",
            json!({ "state": "listening", "detail": "正在监听麦克风" }),
        );
        let ui = render(&chat);
        assert_eq!(ui.chat_progress, Some("正在收音…"));
        assert!(ui.rows.iter().any(|n| matches!(
            n,
            Node::Actions(keys, _) if keys.iter().any(|(k, l)| k == "chat.voice" && l == "停麦")
        )));

        // Transcript push prefills composer while updating state.
        push(
            &mut chat,
            &mut cx,
            "voice_state_changed",
            json!({ "state": "idle", "detail": "识别完成", "transcript": "今天天气怎么样" }),
        );
        assert_eq!(cx.get("composer"), "今天天气怎么样");

        // Clicking watch opens inline card (never fires capture immediately).
        cx.effects.clear();
        action(&mut chat, &mut cx, "chat.watch");
        assert!(!cx
            .effects
            .iter()
            .any(|e| matches!(e, Effect::Request(_, PanelCommand::TriggerWatchNow { .. }))));
        let ui = render(&chat);
        assert!(ui
            .rows
            .iter()
            .any(|n| matches!(n, Node::CardBegin { title, .. } if title == "屏幕观察与语音状态")));

        // Toggle Watcher ON saves updated config without touching unrelated keys.
        cx.effects.clear();
        action(&mut chat, &mut cx, "chat.watcher.toggle");
        let saved = cx.effects.iter().find_map(|e| match e {
            Effect::Request(tag, PanelCommand::SaveConfig { config_json })
                if tag == "chat.watcher.toggle" =>
            {
                serde_json::from_str::<Value>(config_json).ok()
            }
            _ => None,
        });
        let saved = saved.expect("watcher toggle should save config");
        assert_eq!(saved["watcher"]["enabled"], true);
        assert_eq!(saved["vision"]["enabled"], true);
        chat.on(
            &Event::Reply("chat.watcher.toggle".into(), Ok(saved)),
            &mut cx,
        );
        let ui = render(&chat);
        assert!(ui.rows.iter().any(|n| matches!(
            n,
            Node::Actions(keys, _) if keys.iter().any(|(k, l)| k == "chat.watch" && l == "看屏·开")
        )));

        // Explicit one-shot watch triggers host consent command.
        cx.effects.clear();
        action(&mut chat, &mut cx, "chat.watch.now");
        assert!(cx.effects.iter().any(|e| matches!(
            e,
            Effect::Request(tag, PanelCommand::TriggerWatchNow { scope: None, application: None })
                if tag == "chat.watch.now"
        )));
    }

    #[test]
    fn watch_card_lists_windows_and_dispatches_application_scope_trigger() {
        let (mut chat, mut cx) = (Screen::default(), Ctx::default());
        assert_eq!(chat.watch_scope, "full_screen");

        action(&mut chat, &mut cx, "chat.watch");
        assert!(chat.watch_windows_loading);
        assert!(cx.effects.iter().any(|e| matches!(
            e,
            Effect::Request(tag, PanelCommand::ListWindows) if tag == "chat.watch.windows"
        )));

        let long_title =
            "Very Long Application Window Title That Exceeds Forty Characters For Truncation";
        chat.on(
            &Event::Reply(
                "chat.watch.windows".into(),
                Ok(json!({
                    "windows": [
                        { "title": "", "width": 100, "height": 100 },
                        { "title": "   ", "width": 100, "height": 100 },
                        { "title": "Mea Studio", "width": 1280, "height": 720 },
                        { "title": "Mea Studio", "width": 800, "height": 600 },
                        { "title": long_title, "width": 1920, "height": 1080 }
                    ]
                })),
            ),
            &mut cx,
        );
        assert!(!chat.watch_windows_loading);
        assert_eq!(chat.watch_windows.len(), 2);
        assert_eq!(chat.watch_window, "Mea Studio");

        cx.set("chat.watch.scope", "application");
        action(&mut chat, &mut cx, "chat.watch.scope");
        let ui = render(&chat);
        assert!(ui.rows.iter().any(|n| matches!(
            n,
            Node::Select(k, _, sel, _, false) if k == "chat.watch.scope" && sel == "application"
        )));
        assert!(ui.rows.iter().any(|n| matches!(
            n,
            Node::Select(k, _, sel, items, false)
                if k == "chat.watch.window"
                    && sel == "Mea Studio"
                    && items.iter().any(|(id, label)| id == long_title
                        && label.contains('…')
                        && label.ends_with("(1920×1080)"))
        )));
        assert!(ui.rows.iter().any(|n| matches!(
            n,
            Node::Actions(keys, _)
                if keys.iter().any(|(k, l)| k == "chat.watch.refresh_windows" && l == "刷新窗口")
        )));

        cx.set("chat.watch.window", long_title);
        action(&mut chat, &mut cx, "chat.watch.window");
        assert_eq!(chat.watch_window, long_title);

        cx.effects.clear();
        action(&mut chat, &mut cx, "chat.watch.now");
        assert!(chat.watch_busy);
        assert!(!chat.watch_open);
        assert!(cx.effects.iter().any(|e| matches!(
            e,
            Effect::Request(
                tag,
                PanelCommand::TriggerWatchNow {
                    scope: Some(scope),
                    application: Some(app),
                }
            ) if tag == "chat.watch.now" && scope == "application" && app == long_title
        )));
    }

    #[test]
    fn watch_application_scope_blocks_trigger_without_selected_window() {
        let (mut chat, mut cx) = (Screen::default(), Ctx::default());
        action(&mut chat, &mut cx, "chat.watch");
        chat.on(
            &Event::Reply("chat.watch.windows".into(), Ok(json!({ "windows": [] }))),
            &mut cx,
        );
        assert!(chat.watch_windows.is_empty());
        assert!(chat.watch_window.is_empty());

        cx.effects.clear();
        cx.set("chat.watch.scope", "application");
        action(&mut chat, &mut cx, "chat.watch.scope");
        assert!(cx.effects.iter().any(|e| matches!(
            e,
            Effect::Request(tag, PanelCommand::ListWindows) if tag == "chat.watch.windows"
        )));
        chat.on(
            &Event::Reply("chat.watch.windows".into(), Err("窗口枚举失败".into())),
            &mut cx,
        );
        let ui = render(&chat);
        assert!(ui.rows.iter().any(|n| matches!(
            n,
            Node::Label(Tone::Warning, msg) if msg == "窗口枚举失败"
        )));

        cx.effects.clear();
        action(&mut chat, &mut cx, "chat.watch.now");
        assert!(!chat.watch_busy);
        assert!(chat.watch_open);
        assert_eq!(cx.message, "请先选择一个可见窗口。");
        assert!(!cx
            .effects
            .iter()
            .any(|e| matches!(e, Effect::Request(_, PanelCommand::TriggerWatchNow { .. }))));

        cx.effects.clear();
        action(&mut chat, &mut cx, "chat.watch.refresh_windows");
        action(&mut chat, &mut cx, "chat.watch.refresh_windows");
        assert!(chat.watch_windows_loading);
        assert!(chat.watch_windows_error.is_none());
        assert_eq!(
            cx.effects
                .iter()
                .filter(|e| matches!(
                    e,
                    Effect::Request(tag, PanelCommand::ListWindows) if tag == "chat.watch.windows"
                ))
                .count(),
            1
        );
    }
}
