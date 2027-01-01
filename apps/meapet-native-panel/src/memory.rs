//! Native memory notebook. The host owns all records, retrieval and consolidation.
//! Only fetch the visible scope. A delayed RPC must never display another scope.
use crate::ui::{Ctx, Event, Page, Ui};
use chrono::{Local, NaiveDate, TimeZone};
use meapet_protocol::PanelCommand as Cmd;
use serde_json::{json, Value};

#[path = "memory_export.rs"]
mod memory_export;

const CHUNK: usize = 8;
const VIEWS: &[(&str, &str)] = &[
    ("profile", "核心档案"),
    ("stream", "记忆流"),
    ("diary", "日记"),
    ("lore", "世界书"),
    ("plans", "惦记事项"),
];
const KINDS: &[(&str, &str)] = &[
    ("fact", "事实"),
    ("episode", "情景"),
    ("preference", "偏好"),
    ("milestone", "里程碑"),
];

fn text<'a>(row: &'a Value, key: &str) -> &'a str {
    row[key].as_str().unwrap_or("")
}
fn yes(row: &Value, key: &str) -> bool {
    row[key].as_bool() == Some(true)
}
fn arr<'a>(row: &'a Value, key: &str) -> &'a [Value] {
    row[key].as_array().map(Vec::as_slice).unwrap_or(&[])
}
fn number(row: &Value, key: &str) -> i64 {
    row[key].as_i64().unwrap_or(0)
}
fn join(row: &Value, key: &str) -> String {
    arr(row, key)
        .iter()
        .filter_map(Value::as_str)
        .collect::<Vec<_>>()
        .join("，")
}
fn split(value: &str) -> Vec<String> {
    value
        .split([',', '，', '\n'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .collect()
}
fn label<'a>(options: &[(&str, &'a str)], key: &str) -> &'a str {
    options
        .iter()
        .find(|(id, _)| *id == key)
        .map_or("其他", |(_, name)| *name)
}
fn slot_label<'a>(data: &'a Value, key: &'a str) -> &'a str {
    arr(data, "slot_defs")
        .iter()
        .find(|d| text(d, "slot_key") == key)
        .map(|d| text(d, "label"))
        .filter(|s| !s.is_empty())
        .unwrap_or(match key {
            "identity" => "主人画像",
            "nicknames" => "称呼与昵称",
            "preferences" => "长期喜好与雷区",
            "relationships" => "重要人际与宠物",
            "current_focus" => "近期生活与关注",
            "boundaries" => "沟通习惯与边界",
            other => other,
        })
}
fn valid_key(key: &str) -> bool {
    key.chars().count() <= 32
        && key.chars().any(char::is_alphanumeric)
        && key
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_'))
}
fn scope_name(scope: &str) -> Option<String> {
    if scope == "owner" {
        return Some("我的对话".into());
    }
    for (prefix, name) in [("onebot_group:", "QQ 群"), ("onebot_user:", "QQ 私聊")] {
        if let Some(id) = scope
            .strip_prefix(prefix)
            .filter(|id| !id.is_empty() && id.trim() == *id && !id.chars().any(char::is_control))
        {
            return Some(format!("{name} {id}"));
        }
    }
    None
}
fn scoped_items(data: &Value, field: &str, scope: &str) -> Vec<Value> {
    if text(data, "scope") != scope {
        return vec![];
    }
    arr(data, field)
        .iter()
        .filter(|item| text(item, "scope") == scope)
        .cloned()
        .collect()
}
fn date(time: &Value) -> String {
    time.as_f64()
        .and_then(|t| Local.timestamp_opt(t as i64, 0).single())
        .map(|d| d.format("%Y-%m-%d").to_string())
        .unwrap_or_default()
}
fn parsed_date(s: &str) -> Result<NaiveDate, &'static str> {
    NaiveDate::parse_from_str(s, "%Y-%m-%d")
        .ok()
        .filter(|d| d.format("%Y-%m-%d").to_string() == s)
        .ok_or("请填写有效日期，格式为年-月-日，例如 2026-12-30。")
}
fn reminder_date(s: &str, prior: &Value, end: bool) -> Result<Option<f64>, &'static str> {
    if s.is_empty() {
        return Ok(None);
    }
    if date(prior) == s {
        return Ok(prior.as_f64());
    }
    let d = parsed_date(s)?;
    let at = if end {
        d.and_hms_opt(23, 59, 59)
    } else {
        d.and_hms_opt(9, 0, 0)
    };
    at.and_then(|d| Local.from_local_datetime(&d).earliest())
        .map(|t| Some(t.timestamp() as f64))
        .ok_or("日期不在本机支持的范围内。")
}
fn feedback(error: &str) -> String {
    // Never put a raw endpoint, database error or provider response on screen.
    if error.chars().count() <= 140
        && error.chars().any(|c| ('一'..='鿿').contains(&c))
        && !error.contains([
            '\\', '/', ':', '{', '}', '[', ']', '\n', '\r', '@', '=', '"', '$',
        ])
        && !["sk-", "token", "Bearer", "api_key"]
            .iter()
            .any(|s| error.contains(s))
    {
        error.to_owned()
    } else if error.contains("timeout") || error.contains("超时") {
        "等待时间较长。请先刷新，确认结果后再重试。".into()
    } else {
        "操作未完成，请检查桌宠连接后重试。".into()
    }
}
fn summary(payload: &Value) -> String {
    if !payload["reports"].is_array() {
        return "未收到整理结果，请刷新查看。".into();
    }
    let reports = arr(payload, "reports");
    if reports.is_empty() {
        return "当前没有待整理的对话。".into();
    }
    let total = |k: &str| reports.iter().map(|v| number(v, k)).sum::<i64>();
    format!(
        "已整理 {} 条对话，新增 {} 条记忆，更新 {} 项档案。",
        total("chats_marked"),
        total("memories_added"),
        total("profile_updated")
    )
}

#[derive(Default)]
pub struct Screen {
    scope: String,
    view: String,
    overview: Value,
    rows: Vec<Value>,
    scopes: Vec<(String, String)>,
    page: usize,
    total: usize,
    query: String,
    kind: String,
    pins: bool,
    history: bool,
    closed: bool,
    revision: u64,
    overview_busy: bool,
    rows_busy: bool,
    editor: Option<Value>,
    pending: Option<&'static str>,
    export: Option<memory_export::Export>,
    toggle: Option<(&'static str, bool)>,
    deleting: Option<Cmd>,
    clearing: bool,
    message: String,
    warning: String,
    dirty: bool,
}

impl Screen {
    fn finish_export(&mut self) -> bool {
        let Some(outcome) = self.export.as_ref().and_then(memory_export::Export::poll) else {
            return false;
        };
        self.export = None;
        self.pending = None;
        match outcome {
            Ok(message) => self.message = message.into(),
            Err(problem) => self.warning = problem.into(),
        }
        true
    }

    fn refresh(&mut self, cx: &mut Ctx) {
        self.dirty = false;
        self.revision += 1;
        self.overview_busy = true;
        self.rows_busy = self.view != "profile";
        let scope = Some(self.scope.clone());
        cx.request(
            &format!("overview.{}", self.revision),
            Cmd::GetMemoryOverview {
                scope: scope.clone(),
            },
        );
        let cmd = match self.view.as_str() {
            "stream" => Cmd::ListMemories {
                scope,
                page: if self.query.is_empty() {
                    self.page + 1
                } else {
                    1
                },
                page_size: if self.query.is_empty() { CHUNK } else { 50 },
                query: (!self.query.is_empty()).then(|| self.query.clone()),
                memory_type: (!self.kind.is_empty()).then(|| self.kind.clone()),
                pinned_only: self.pins,
                include_inactive: self.history && self.query.is_empty(),
            },
            "diary" if self.scope == "owner" => Cmd::ListDiaries {
                scope,
                limit: Some(365),
            },
            "lore" => Cmd::ListLorebook { scope },
            "plans" => Cmd::ListForesights {
                scope,
                include_closed: self.closed,
            },
            _ => {
                self.rows_busy = false;
                return;
            }
        };
        cx.request(&format!("rows.{}", self.revision), cmd);
    }
    fn server_paging(&self) -> bool {
        self.view == "stream" && self.query.is_empty()
    }
    fn load(&mut self, data: &Value, overview: bool, cx: &mut Ctx) {
        if text(data, "scope") != self.scope {
            self.warning = "当前记忆范围已变化，请刷新。".into();
            return;
        }
        if overview {
            self.scopes = arr(data, "scopes")
                .iter()
                .filter_map(Value::as_str)
                .filter_map(|s| scope_name(s).map(|name| (s.to_owned(), name)))
                .collect();
            for scope in ["owner", self.scope.as_str()] {
                if !self.scopes.iter().any(|(id, _)| id == scope) {
                    if let Some(name) = scope_name(scope) {
                        self.scopes.push((scope.to_owned(), name))
                    }
                }
            }
            // Never retain diagnostics paths, error dumps or prior run contents.
            self.overview = json!({
                "mode":data["mode"],"memory_enabled":data["memory_enabled"],
                "sleep_enabled":data["sleep_enabled"],"embedding_enabled":data["embedding_enabled"],
                "pending":data["diagnostics"]["pending_consolidation_chats"], "slot_defs":data["slot_defs"]
            });
            cx.reset("enabled");
            cx.reset("auto");
            if self.view != "profile" {
                return;
            }
        }
        if self.view == "diary" && (self.scope != "owner" || !yes(data, "allows_diary")) {
            self.rows.clear();
            self.total = 0;
            return;
        }
        self.rows = scoped_items(
            data,
            if overview { "profile_slots" } else { "items" },
            &self.scope,
        );
        if self.view == "stream" && self.pins {
            self.rows.retain(|m| yes(m, "pinned"))
        }
        self.total = if self.server_paging() {
            data["total"].as_u64().unwrap_or(0) as usize
        } else {
            self.rows.len()
        };
        let last = self.total.saturating_sub(1) / CHUNK;
        if self.page > last {
            self.page = last;
            if self.server_paging() {
                self.refresh(cx)
            }
        }
    }
    fn request(&mut self, cx: &mut Ctx, tag: &'static str, cmd: Cmd) {
        self.pending = Some(tag);
        self.message.clear();
        self.warning.clear();
        cx.request(tag, cmd);
    }
    fn reply(&mut self, tag: &str, result: &Result<Value, String>, cx: &mut Ctx) {
        if tag.starts_with("markdown.") {
            if let Some(export) = self.export.as_mut() {
                export.accept(tag, &self.scope, result);
            }
            self.finish_export();
            return;
        }
        let overview = tag == format!("overview.{}", self.revision);
        if overview || tag == format!("rows.{}", self.revision) {
            if overview {
                self.overview_busy = false
            } else {
                self.rows_busy = false
            }
            match result {
                Ok(data) => self.load(data, overview, cx),
                Err(e) => self.warning = feedback(e),
            }
            return;
        }
        if self.pending != Some(tag) {
            return;
        }
        self.pending = None;
        let data = match result {
            Err(e) => {
                self.warning = feedback(e);
                self.toggle = None;
                cx.reset("enabled");
                cx.reset("auto");
                return;
            }
            Ok(data) => data,
        };
        if tag == "check_profile" {
            if text(data, "scope") != self.scope || !data["profile_slots"].is_array() {
                self.warning = "档案暂时无法核对，已保留编辑内容。".into();
                return;
            }
            self.dirty = false;
            self.load(data, true, cx);
            // Only recheck after a host update during editing. A changed or
            // deleted field cannot be silently overwritten by an older draft.
            if let Some(old) = self.editor.as_ref().filter(|r| !r.is_null()) {
                let current = self
                    .rows
                    .iter()
                    .find(|r| text(r, "slot_key") == text(old, "slot_key"));
                if current != Some(old) {
                    self.warning = if current.is_some() {
                        "编辑期间这项档案有更新。再次保存会使用你的编辑，取消可查看新版。"
                    } else {
                        "编辑期间这项档案已删除。再次保存会恢复它，取消可保留删除。"
                    }
                    .into();
                    return;
                }
            }
            match self.save_editor(cx) {
                Ok(command) => self.request(cx, "save", command),
                Err(error) => self.warning = error.into(),
            }
            return;
        }
        if tag == "config" {
            let Some((field, target)) = self.toggle.take() else {
                return;
            };
            let mut latest = data.clone();
            let setting = if field == "auto" {
                "/memory/sleep_consolidation/enabled"
            } else {
                "/memory/enabled"
            };
            let Some(old) = latest.pointer_mut(setting).filter(|v| v.is_boolean()) else {
                self.warning = "无法读取当前记忆设置，请刷新重试。".into();
                cx.reset(field);
                return;
            };
            if old.as_bool() != Some(target) {
                *old = Value::Bool(target);
                self.pending = Some("configured");
                cx.save_config("configured", latest);
                return;
            }
        }
        if tag == "clear_memory" {
            if text(data, "mode") == "agent" {
                self.message = "已为外部智能体开启新会话，旧时间线只读保留。".into();
            } else {
                self.scope = "owner".into();
                self.scopes.clear();
                self.overview = Value::Null;
                self.rows.clear();
                self.page = 0;
                self.total = 0;
                self.query.clear();
                self.kind.clear();
                self.pins = false;
                self.history = false;
                self.closed = false;
                cx.clear_form();
                self.message = "已清空直连模式本地记忆、对话历史与时间线。".into();
            }
            self.refresh(cx);
            return;
        }
        self.message = match tag {
            "consolidate" => summary(data),
            "configured" | "config" => "记忆设置已更新。".into(),
            "delete" => "已删除。".into(),
            "save" => {
                self.close_editor(cx);
                "已保存。".into()
            }
            _ => "已更新。".into(),
        };
        self.refresh(cx);
    }

    fn close_editor(&mut self, cx: &mut Ctx) {
        self.editor = None;
        for key in [
            "name", "content", "locked", "kind", "weight", "tags", "emotion", "pinned", "day",
            "title", "mood", "active", "priority", "due", "expires",
        ] {
            cx.reset(key)
        }
    }
    fn edit_view(&self, ui: &mut Ui, row: &Value) {
        let new = row.is_null();
        let view = label(VIEWS, &self.view);
        let scope = scope_name(&self.scope).unwrap_or_default();
        ui.heading(&format!(
            "{}{} · {scope}",
            if new { "新增" } else { "编辑" },
            view
        ));
        if self.pending.is_some() {
            ui.progress("正在保存…");
            return;
        }
        let content = text(row, "content");
        match self.view.as_str() {
            "profile" => {
                if new {
                    ui.input("name", "档案项名称", "");
                    ui.muted("可填写 1 至 32 个字，如「常用称呼」或「作息」。");
                } else {
                    ui.pair("名称", slot_label(&self.overview, text(row, "slot_key")))
                }
                ui.area("content", "内容", content, 4);
                ui.check("locked", "锁定，防止自动整理覆盖", yes(row, "locked"));
            }
            "stream" => {
                ui.area("content", "记忆内容", content, 4);
                ui.select(
                    "kind",
                    "类型",
                    if new { "fact" } else { text(row, "kind") },
                    KINDS,
                );
                let weight = if new {
                    3
                } else {
                    number(row, "importance").clamp(1, 5)
                };
                ui.select(
                    "weight",
                    "重要度",
                    &weight.to_string(),
                    &[("1", "1"), ("2", "2"), ("3", "3"), ("4", "4"), ("5", "5")],
                );
                ui.input("tags", "标签，用逗号分隔", &join(row, "tags"));
                ui.input("emotion", "情绪", text(row, "emotion"));
                ui.check("pinned", "钉选", yes(row, "pinned"));
                ui.check("locked", "锁定，防止自动整理覆盖", yes(row, "locked"));
            }
            "diary" => {
                if new {
                    ui.input("day", "日期", &Local::now().format("%Y-%m-%d").to_string())
                } else {
                    ui.pair("日期", text(row, "diary_date"))
                }
                ui.input("title", "标题", text(row, "title"));
                ui.input("mood", "心情", text(row, "mood"));
                ui.area("content", "日记正文", content, 7);
                ui.muted("手动保存的日记会保留修订，不会被自动整理覆盖。");
            }
            "lore" => {
                ui.input("title", "标题", text(row, "title"));
                ui.input("tags", "触发词，用逗号分隔", &join(row, "keywords"));
                ui.area("content", "词条内容", content, 4);
                ui.input("priority", "优先级", &number(row, "priority").to_string());
                ui.check("active", "启用这个词条", new || yes(row, "enabled"));
            }
            "plans" => {
                ui.area("content", "惦记的事", content, 3);
                ui.input("due", "目标日期，可留空", &date(&row["due_at"]));
                ui.input("expires", "归档日期，可留空", &date(&row["expires_at"]));
                ui.muted(
                    "按年-月-日填写。未指定归档日期时，默认保留到目标日期后两天，或从今天起一周。",
                );
            }
            _ => return,
        }
        ui.toolbar(&[("back", "取消")], &[("save", "保存")]);
    }

    fn save_editor(&self, cx: &mut Ctx) -> Result<Cmd, &'static str> {
        let row = self.editor.as_ref().ok_or("请重新打开编辑。")?;
        let value = |key: &str| cx.get(key).trim().to_owned();
        let content = value("content");
        if content.is_empty() {
            return Err("请填写内容。要移除整条记录，请返回列表选择删除。");
        }
        let scope = self.scope.clone();
        let new = row.is_null();
        let id = row["id"].as_i64().filter(|id| *id > 0);
        if !new && self.view != "profile" && id.is_none() {
            return Err("找不到这条记录，请刷新。");
        }
        match self.view.as_str() {
            "profile" => {
                let slot_key = if new {
                    value("name")
                } else {
                    text(row, "slot_key").to_owned()
                };
                if !valid_key(&slot_key) {
                    return Err(
                        "名称限 1 至 32 个字，可用中文、字母、数字、空格、短横线或下划线。",
                    );
                }
                if new
                    && self.rows.iter().any(|item| {
                        let key = text(item, "slot_key");
                        key == slot_key || slot_label(&self.overview, key) == slot_key
                    })
                {
                    return Err("已有同名的档案项，请返回列表编辑原项。");
                }
                Ok(Cmd::UpdateCoreProfileSlot {
                    scope,
                    slot_key,
                    content,
                    locked: cx.checked("locked"),
                })
            }
            "stream" => {
                let importance = value("weight")
                    .parse::<i64>()
                    .ok()
                    .filter(|n| (1..=5).contains(n))
                    .unwrap_or(3);
                let memory_type = value("kind");
                let tags = split(&value("tags"));
                let emotion = value("emotion");
                let pinned = cx.checked("pinned");
                let locked = cx.checked("locked");
                Ok(if let Some(id) = id {
                    Cmd::UpdateMemory {
                        id,
                        content: Some(content),
                        importance: Some(importance),
                        memory_type: Some(memory_type),
                        tags: Some(tags),
                        emotion: Some(emotion),
                        entities: None,
                        pinned: Some(pinned),
                        locked: Some(locked),
                    }
                } else {
                    Cmd::CreateMemory {
                        content,
                        importance,
                        memory_type,
                        tags,
                        scope: Some(scope),
                        emotion: Some(emotion),
                        entities: vec![],
                        pinned,
                        locked,
                    }
                })
            }
            "diary" if scope == "owner" => {
                let diary_date = if new {
                    value("day")
                } else {
                    text(row, "diary_date").to_owned()
                };
                parsed_date(&diary_date)?;
                if new
                    && self
                        .rows
                        .iter()
                        .any(|r| text(r, "diary_date") == diary_date)
                {
                    return Err("这一天已有日记，请返回列表编辑原日记。");
                }
                let highlights = arr(row, "highlights")
                    .iter()
                    .filter_map(Value::as_str)
                    .map(String::from)
                    .collect();
                Ok(Cmd::UpsertDiary {
                    scope,
                    diary_date,
                    title: value("title"),
                    mood: value("mood"),
                    content,
                    highlights,
                })
            }
            "lore" => {
                let title = value("title");
                if title.is_empty() {
                    return Err("请填写词条标题。");
                }
                let priority = value("priority")
                    .parse::<i64>()
                    .map_err(|_| "优先级请填写整数。")?;
                Ok(Cmd::UpsertLorebookEntry {
                    id,
                    scope,
                    title,
                    keywords: split(&value("tags")),
                    content,
                    priority,
                    enabled: cx.checked("active"),
                })
            }
            "plans" => {
                let due_at = reminder_date(&value("due"), &row["due_at"], false)?;
                let expires_at = reminder_date(&value("expires"), &row["expires_at"], true)?;
                if matches!((due_at,expires_at),(Some(a),Some(b)) if a>b) {
                    return Err("归档日期不能早于目标日期。");
                }
                Ok(Cmd::UpsertForesight {
                    id,
                    scope,
                    content,
                    due_at,
                    expires_at,
                })
            }
            _ => Err("当前范围不可编辑这条记录。"),
        }
    }

    fn row_command(&self, action: &str, row: &Value) -> Option<Cmd> {
        if text(row, "scope") != self.scope {
            return None;
        }
        let scope = self.scope.clone();
        if self.view == "profile" {
            let slot_key = text(row, "slot_key").to_owned();
            let content = text(row, "content");
            if slot_key.is_empty() {
                return None;
            }
            return match action {
                "delete" => Some(Cmd::UpdateCoreProfileSlot {
                    scope,
                    slot_key,
                    content: String::new(),
                    locked: false,
                }),
                "lock" if !content.is_empty() => Some(Cmd::UpdateCoreProfileSlot {
                    scope,
                    slot_key,
                    content: content.to_owned(),
                    locked: !yes(row, "locked"),
                }),
                _ => None,
            };
        }
        let id = row["id"].as_i64().filter(|id| *id > 0)?;
        match (self.view.as_str(), action) {
            ("stream", "pin" | "lock") => Some(Cmd::UpdateMemory {
                id,
                content: None,
                importance: None,
                memory_type: None,
                tags: None,
                emotion: None,
                entities: None,
                pinned: (action == "pin").then(|| !yes(row, "pinned")),
                locked: (action == "lock").then(|| !yes(row, "locked")),
            }),
            ("stream", "restore") => Some(Cmd::RestoreSupersededMemory { id }),
            ("stream", "delete") => Some(Cmd::DeleteMemory { id }),
            ("diary", "delete") if scope == "owner" => Some(Cmd::DeleteDiary { id }),
            ("lore", "delete") => Some(Cmd::DeleteLorebookEntry { id }),
            ("lore", "toggle") => Some(Cmd::UpsertLorebookEntry {
                id: Some(id),
                scope,
                title: text(row, "title").into(),
                keywords: arr(row, "keywords")
                    .iter()
                    .filter_map(Value::as_str)
                    .map(String::from)
                    .collect(),
                content: text(row, "content").into(),
                priority: number(row, "priority"),
                enabled: !yes(row, "enabled"),
            }),
            ("plans", "delete") => Some(Cmd::DeleteForesight { id }),
            ("plans", "done") => Some(Cmd::SetForesightStatus {
                id,
                status: "done".into(),
            }),
            _ => None,
        }
    }

    fn show_record(&self, ui: &mut Ui, index: usize, row: &Value) {
        let mut actions = vec![("edit", "编辑")];
        let mut status = Vec::new();
        let content = text(row, "content");
        let lock = if yes(row, "locked") {
            "解锁"
        } else {
            "锁定"
        };
        let (title, detail) = match self.view.as_str() {
            "profile" => {
                let name = slot_label(&self.overview, text(row, "slot_key"));
                if yes(row, "locked") {
                    status.push("已锁定");
                }
                if !content.is_empty() {
                    actions.push(("lock", lock))
                }
                (name.to_owned(), content.to_owned())
            }
            "stream" => {
                let mut info = vec![format!("重要度 {}", number(row, "importance"))];
                for (key, name) in [("pinned", "已钉选"), ("locked", "已锁定")] {
                    if yes(row, key) {
                        status.push(name)
                    }
                }
                if !row["superseded_by"].is_null() {
                    status.push("已取代");
                    actions.push(("restore", "恢复"))
                }
                if !text(row, "emotion").is_empty() {
                    info.push(text(row, "emotion").to_string())
                }
                if !arr(row, "tags").is_empty() {
                    info.push(join(row, "tags"))
                }
                actions.push((
                    "pin",
                    if yes(row, "pinned") {
                        "取消钉选"
                    } else {
                        "钉选"
                    },
                ));
                actions.push(("lock", lock));
                (
                    label(KINDS, text(row, "kind")).to_owned(),
                    info.join("  ·  "),
                )
            }
            "diary" => {
                if yes(row, "user_edited") {
                    status.push("已手动修订")
                }
                (
                    format!("{}  {}", text(row, "diary_date"), text(row, "title")),
                    text(row, "mood").to_owned(),
                )
            }
            "lore" => {
                status.push(if yes(row, "enabled") {
                    "已启用"
                } else {
                    "已停用"
                });
                actions.push((
                    "toggle",
                    if yes(row, "enabled") {
                        "停用"
                    } else {
                        "启用"
                    },
                ));
                (
                    text(row, "title").to_owned(),
                    format!(
                        "优先级 {}  {}",
                        number(row, "priority"),
                        join(row, "keywords")
                    ),
                )
            }
            "plans" => {
                status.push(match text(row, "status") {
                    "done" => "已完成",
                    "expired" => "已归档",
                    "mentioned" => "已提及",
                    _ => "惦记中",
                });
                let mut info = Vec::new();
                for (field, name) in [("due_at", "目标"), ("expires_at", "归档")] {
                    if row[field].as_f64().is_some() {
                        info.push(format!("{name} {}", date(&row[field])))
                    }
                }
                if !matches!(text(row, "status"), "done" | "expired") {
                    actions.push(("done", "完成"))
                }
                (info.join("  ·  "), content.to_owned())
            }
            _ => return,
        };
        actions.push(("delete", "删除"));
        let keys: Vec<_> = actions
            .iter()
            .map(|(key, _)| format!("{key}.{index}"))
            .collect();
        let buttons: Vec<_> = keys
            .iter()
            .zip(actions)
            .map(|(key, (_, name))| (key.as_str(), name))
            .collect();
        ui.entry(&title, &detail, &status.join(" · "), &buttons);
        if matches!(self.view.as_str(), "stream" | "diary" | "lore") {
            ui.text(content);
        }
        ui.divider();
    }

    fn show_list(&self, ui: &mut Ui) {
        let compact = self.view == "profile";
        let owner = self.scope == "owner";
        if self.view == "diary" && !owner {
            ui.muted("日记仅属于「我的对话」，不会出现在 QQ 群或私聊中。");
            return;
        }
        if self.view == "stream" {
            ui.input("query", "搜索记忆", &self.query);
            let mut kinds = vec![("", "全部类型")];
            kinds.extend_from_slice(KINDS);
            ui.select("filter", "类型", &self.kind, &kinds);
            ui.check("pins", "只看钉选", self.pins);
            if self.query.is_empty() {
                ui.check("history", "包含被取代的记忆", self.history)
            } else {
                ui.muted("搜索只显示相关的有效记忆，最多 50 条。")
            }
            ui.toolbar(
                &[("search", "查找"), ("clear", "清除筛选")],
                &[("new", "新增记忆")],
            );
        } else {
            if self.view == "plans" {
                ui.check("closed", "包含已完成和已归档的事项", self.closed)
            }
            ui.primary(
                "new",
                match self.view.as_str() {
                    "profile" => "添加档案项",
                    "diary" => "写日记",
                    "lore" => "添加词条",
                    _ => "添加惦记事项",
                },
            );
        }
        if self.rows_busy || (compact && self.overview_busy) {
            ui.progress("正在读取…");
            return;
        }
        if self.rows.is_empty() {
            if self.warning.is_empty() {
                ui.muted(match self.view.as_str() {
                    "profile" => {
                        "还没有档案项。可以直接添加，也可以在聊天时告诉 Mea 你的称呼和喜好。"
                    }
                    "stream" if !self.query.is_empty() || self.pins || !self.kind.is_empty() => {
                        "没有匹配的记忆，请调整筛选条件。"
                    }
                    "stream" => "还没有长期记忆，可手动新增或在聊天后整理。",
                    "diary" => "暂无日记。聊天后整理，或在这里写下第一篇。",
                    "lore" => "使用触发词让 Mea 在合适的对话里引用词条。",
                    _ => "暂无惦记事项。",
                })
            }
            return;
        }
        ui.divider();
        let first = if self.server_paging() {
            0
        } else {
            self.page * CHUNK
        };
        for (i, row) in self.rows.iter().enumerate().skip(first).take(CHUNK) {
            self.show_record(ui, i, row)
        }
        if self.total > CHUNK {
            let mut actions = vec![];
            if self.page > 0 {
                actions.push(("prev", "上一页"))
            }
            if (self.page + 1) * CHUNK < self.total {
                actions.push(("next", "下一页"))
            }
            ui.entry(
                &format!("第 {} / {} 页", self.page + 1, self.total.div_ceil(CHUNK)),
                "",
                &format!("共 {} 条", self.total),
                &actions,
            );
        }
    }

    fn action(&mut self, key: &str, cx: &mut Ctx) {
        if self.pending.is_some() || self.deleting.is_some() || self.clearing {
            if self.export.is_some() && key == "scope" {
                cx.reset("scope");
            }
            return;
        }
        self.message.clear();
        self.warning.clear();
        if self.editor.is_some() {
            match key {
                "back" => {
                    self.close_editor(cx);
                    if self.dirty {
                        self.refresh(cx)
                    }
                }
                "save" if self.dirty && self.view == "profile" => {
                    self.request(
                        cx,
                        "check_profile",
                        Cmd::GetMemoryOverview {
                            scope: Some(self.scope.clone()),
                        },
                    );
                }
                "save" => match self.save_editor(cx) {
                    Ok(command) => self.request(cx, "save", command),
                    Err(error) => self.warning = error.into(),
                },
                _ => return,
            }
            return;
        }
        match key {
            "settings" => cx.go("settings", "privacy"),
            "export" if !self.overview.is_null() => {
                match memory_export::Export::start(&self.scope, cx) {
                    Ok(job) => {
                        self.export = Some(job);
                        self.pending = Some("export");
                    }
                    Err(error) => self.warning = error.into(),
                }
            }
            "reload" => self.refresh(cx),
            "enabled" | "auto" => {
                self.toggle = Some((
                    if key == "auto" { "auto" } else { "enabled" },
                    cx.checked(key),
                ));
                self.request(cx, "config", Cmd::GetConfig);
            }
            "consolidate"
                if yes(&self.overview, "memory_enabled")
                    && text(&self.overview, "mode") == "direct" =>
            {
                self.request(
                    cx,
                    "consolidate",
                    Cmd::TriggerConsolidationNow {
                        scope: Some(self.scope.clone()),
                    },
                );
            }
            "clear_all" if !self.overview.is_null() => {
                self.clearing = true;
                if text(&self.overview, "mode") == "direct" {
                    cx.confirm(
                        "clear_memory",
                        "确认清空全部本地记忆？",
                        "将永久清空直连模式下的全部长期记忆、核心档案、日记、世界书、惦记事项与本地对话时间线（所有对话范围）。此操作无法撤销，建议先导出 Markdown 备份。",
                    );
                } else {
                    cx.confirm(
                        "clear_memory",
                        "确认切换为新会话？",
                        "将为外部智能体创建新的会话编号，旧时间线将以只读方式保留，不会删除外部智能体内部记忆。",
                    );
                }
            }
            "scope" | "view" => {
                if key == "scope" {
                    let scope = cx.get(key);
                    if !self.scopes.iter().any(|(s, _)| s == &scope) {
                        cx.reset(key);
                        return;
                    }
                    self.scope = scope;
                    self.overview = Value::Null;
                    self.kind.clear();
                    self.query.clear();
                    self.pins = false;
                    self.history = false;
                    self.closed = false;
                    cx.clear_form();
                } else {
                    let view = cx.get(key);
                    if !VIEWS.iter().any(|(v, _)| *v == view) {
                        cx.reset(key);
                        return;
                    }
                    self.view = view;
                }
                self.rows.clear();
                self.page = 0;
                self.total = 0;
                self.refresh(cx);
            }
            "search" | "filter" | "history" | "pins" | "closed" | "clear" => {
                if key == "clear" {
                    for field in ["query", "filter", "history", "pins"] {
                        cx.reset(field)
                    }
                    self.query.clear();
                    self.kind.clear();
                    self.history = false;
                    self.pins = false;
                } else if key == "closed" {
                    self.closed = cx.checked("closed")
                } else {
                    self.query = cx.get("query").trim().into();
                    self.kind = cx.get("filter");
                    self.pins = cx.checked("pins");
                    self.history = cx.checked("history");
                }
                self.rows.clear();
                self.page = 0;
                self.total = 0;
                self.refresh(cx);
            }
            "next" | "prev" => {
                if key == "prev" {
                    self.page = self.page.saturating_sub(1)
                } else if (self.page + 1) * CHUNK < self.total {
                    self.page += 1
                }
                if self.server_paging() {
                    self.rows.clear();
                    self.refresh(cx)
                }
            }
            "new" => {
                self.editor = Some(Value::Null);
                cx.focus(if self.view == "profile" {
                    "name"
                } else {
                    "content"
                })
            }
            _ => {
                let Some((action, id)) = key.split_once('.') else {
                    return;
                };
                let Some(row) = id.parse::<usize>().ok().and_then(|i| self.rows.get(i)) else {
                    return;
                };
                if action == "edit" {
                    self.editor = Some(row.clone());
                    cx.focus("content");
                    return;
                }
                let Some(cmd) = self.row_command(action, row) else {
                    return;
                };
                if action == "delete" {
                    self.deleting = Some(cmd);
                    cx.confirm(
                        "remove",
                        "确认删除",
                        "从当前记忆范围删除这条记录？此操作无法撤销。",
                    )
                } else {
                    self.request(cx, "change", cmd)
                }
            }
        }
    }
}

impl Page for Screen {
    fn render(&self, ui: &mut Ui) {
        if !self.warning.is_empty() {
            ui.warn(&self.warning)
        }
        if !self.message.is_empty() {
            ui.text(&self.message)
        }
        if let Some(row) = &self.editor {
            self.edit_view(ui, row);
            return;
        }
        if self.export.is_some() {
            let name = scope_name(&self.scope).unwrap_or_default();
            ui.progress(&format!(
                "正在导出「{name}」的记忆本，请在另存为窗口选择新的 .md 文件。"
            ));
            return;
        }
        if let Some(job) = self.pending {
            ui.progress(match job {
                "consolidate" => "正在整理这一范围的记忆，可以切换到其他页面。",
                "clear_memory" if text(&self.overview, "mode") == "agent" => {
                    "正在切换外部智能体会话…"
                }
                "clear_memory" => "正在清空本地记忆与对话时间线…",
                _ => "正在更新记忆…",
            });
            return;
        }
        if self.overview.is_null() {
            if self.overview_busy {
                ui.progress("正在读取记忆…")
            } else {
                ui.button("reload", "重新读取")
            }
            return;
        }
        let enabled = yes(&self.overview, "memory_enabled");
        let direct = text(&self.overview, "mode") == "direct";
        ui.check("enabled", "启用本地记忆", enabled);
        if direct && enabled {
            ui.check(
                "auto",
                "空闲时自动整理",
                yes(&self.overview, "sleep_enabled"),
            );
            if yes(&self.overview, "embedding_enabled") {
                ui.muted("语义检索已启用，可在记忆设置的高级设置中调整。");
            }
        } else if !direct {
            ui.muted("当前使用外部智能体，本地不自动整理对话。")
        } else {
            ui.muted("本地记忆已关闭，已有记录仍可查阅。")
        }
        if self.scopes.len() > 1 {
            let items: Vec<_> = self
                .scopes
                .iter()
                .map(|(scope, name)| (scope.as_str(), name.as_str()))
                .collect();
            ui.select("scope", "对话范围", &self.scope, &items)
        }
        let export = scope_name(&self.scope).map(|name| format!("导出「{name}」记忆本 (.md)"));
        let mut commands = vec![("reload", "刷新"), ("settings", "记忆设置")];
        if let Some(caption) = export.as_deref() {
            commands.push(("export", caption));
        }
        if enabled && direct {
            if self.scopes.len() == 1 {
                ui.muted(&format!(
                    "待整理对话 {} 条",
                    number(&self.overview, "pending")
                ))
            }
            ui.toolbar(&commands, &[("consolidate", "立即整理")]);
        } else {
            ui.actions(&commands)
        }
        ui.button(
            "clear_all",
            if direct {
                "清空全部记忆"
            } else {
                "开启新会话"
            },
        );
        ui.divider();
        ui.select("view", "查看", &self.view, VIEWS);
        self.show_list(ui)
    }

    fn on(&mut self, event: &Event, cx: &mut Ctx) {
        match event {
            Event::Open(target) => {
                self.finish_export();
                if self.scope.is_empty() {
                    self.scope = "owner".into()
                }
                if self.view.is_empty() {
                    self.view = "profile".into()
                }
                if self.editor.is_some() {
                    self.dirty = true;
                }
                if self.editor.is_none() && self.pending.is_none() {
                    if VIEWS.iter().any(|(key, _)| *key == target) && self.view != *target {
                        self.view = target.clone();
                        self.page = 0;
                        self.rows.clear();
                        cx.reset("view");
                    }
                    self.refresh(cx);
                }
            }
            Event::Action(key) => self.action(key, cx),
            Event::Confirm(key, confirmed) if key == "remove" => {
                if let Some(cmd) = self.deleting.take().filter(|_| *confirmed) {
                    self.request(cx, "delete", cmd)
                }
            }
            Event::Confirm(key, confirmed) if key == "clear_memory" => {
                if std::mem::take(&mut self.clearing) && *confirmed {
                    self.request(cx, "clear_memory", Cmd::ClearMemory)
                }
            }
            Event::Reply(tag, result) => self.reply(tag, result, cx),
            Event::Push(kind, data)
                if kind == "memory_consolidated" && text(data, "scope") == self.scope =>
            {
                self.dirty = true;
                return;
            }
            Event::Push(kind, _) if kind == "turn_finished" || kind == "config_changed" => {
                self.dirty = true;
                return;
            }
            Event::Tick if self.export.is_some() => {
                if !self.finish_export() {
                    return;
                }
            }
            Event::Tick
                if self.dirty
                    && self.pending.is_none()
                    && self.editor.is_none()
                    && self.deleting.is_none()
                    && !self.clearing
                    && !self.rows_busy
                    && !self.overview_busy =>
            {
                self.refresh(cx)
            }
            _ => return,
        }
        cx.redraw();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{Effect, Node};
    use std::collections::BTreeSet;

    fn profile() -> (Screen, Ctx) {
        let mut page = Screen::default();
        let mut cx = Ctx::default();
        page.on(&Event::Open(String::new()), &mut cx);
        assert!(
            matches!(&cx.effects[..], [Effect::Request(tag, Cmd::GetMemoryOverview {scope:Some(scope)})] if tag == "overview.1" && scope=="owner")
        );
        page.on(&Event::Reply("overview.1".into(), Ok(json!({
            "mode":"direct", "memory_enabled":true, "sleep_enabled":true,
            "scope":"owner", "scopes":["owner","onebot_group:42","invalid"],
            "slot_defs":[{"slot_key":"bio","label":"近况"},{"slot_key":"unused","label":"空槽"}],
            "profile_slots":[{"slot_key":"bio","content":"在写测试","locked":true,"scope":"owner"},
                {"slot_key":"作息","content":"早睡","locked":false,"scope":"owner"},
                {"slot_key":"隔离","content":"其他范围","scope":"onebot_group:42"}],
            "diagnostics":{"path":"not-for-panel","pending_consolidation_chats":2}
        }))), &mut cx);
        cx.effects.clear();
        (page, cx)
    }

    fn action(page: &mut Screen, cx: &mut Ctx, key: &str) {
        page.on(&Event::Action(key.to_owned()), cx);
    }

    #[test]
    fn native_memory_real_fields_only_and_late_replies_cannot_cross_scopes() {
        let (mut page, mut cx) = profile();
        assert_eq!(page.rows.len(), 2);
        assert_eq!(page.scopes.len(), 2);
        assert!(!page.overview.to_string().contains("not-for-panel"));
        assert_eq!(slot_label(&page.overview, "bio"), "近况");
        assert_eq!(slot_label(&page.overview, "作息"), "作息");
        let mut ui = Ui::default();
        page.render(&mut ui);
        let mut keys = BTreeSet::new();
        let check_scope = |s: &str| assert!(!s.contains("空槽") && !s.contains("其他范围"));
        for row in ui.rows {
            let items = match row {
                Node::Label(_, s) => {
                    check_scope(&s);
                    continue;
                }
                Node::Entry(title, detail, status, items) => {
                    check_scope(&title);
                    check_scope(&detail);
                    check_scope(&status);
                    items
                }
                Node::Toolbar(mut left, right) => {
                    left.extend(right);
                    left
                }
                Node::Actions(items, _) => items,
                _ => continue,
            };
            for (k, caption) in items {
                check_scope(&caption);
                assert!(keys.insert(k))
            }
        }
        assert!(keys.contains("edit.0") && keys.contains("delete.1") && !keys.contains("edit.2"));
        cx.set("scope", "onebot_group:42");
        action(&mut page, &mut cx, "scope");
        assert!(page.rows.is_empty());
        page.on(
            &Event::Reply("overview.1".into(), Ok(json!({"scope":"owner"}))),
            &mut cx,
        );
        assert!(page.overview.is_null());
        page.on(
            &Event::Reply(
                "overview.2".into(),
                Ok(json!({"scope":"onebot_group:42","profile_slots":[]})),
            ),
            &mut cx,
        );
        cx.set("view", "diary");
        action(&mut page, &mut cx, "view");
        assert!(cx
            .effects
            .iter()
            .all(|effect| !matches!(effect, Effect::Request(_, Cmd::ListDiaries { .. }))));
        assert!(page
            .row_command("delete", &json!({"scope":"owner","id":1}))
            .is_none());
    }

    #[test]
    fn native_memory_custom_profile_saves_and_failed_writes_keep_draft() {
        let (mut page, mut cx) = profile();
        action(&mut page, &mut cx, "new");
        cx.set("name", "作息");
        cx.set("content", " 试用中 ");
        cx.set("locked", "true");
        action(&mut page, &mut cx, "save");
        assert!(page.pending.is_none() && page.warning.contains("同名"));
        cx.set("name", "工作计划");
        action(&mut page, &mut cx, "save");
        assert!(
            matches!(cx.effects.last(), Some(Effect::Request(_,Cmd::UpdateCoreProfileSlot{scope,slot_key,content,locked:true})) if scope=="owner"&&slot_key=="工作计划"&&content=="试用中")
        );
        page.on(
            &Event::Reply("save".into(), Err("写入失败 C:\\private\\secret".into())),
            &mut cx,
        );
        assert!(page.editor.is_some() && !page.warning.contains("secret"));
        assert_eq!(cx.get("content"), " 试用中 ");
        action(&mut page, &mut cx, "save");
        page.on(
            &Event::Reply("save".into(), Ok(json!({"saved":true}))),
            &mut cx,
        );
        assert!(page.editor.is_none() && cx.get("content").is_empty());
    }

    #[test]
    fn native_memory_live_changes_never_silently_overwrite_a_profile_draft() {
        let (mut page, mut cx) = profile();
        action(&mut page, &mut cx, "edit.0");
        cx.set("content", "人工编辑");
        page.on(
            &Event::Push("memory_consolidated".into(), json!({"scope":"owner"})),
            &mut cx,
        );
        action(&mut page, &mut cx, "save");
        assert!(matches!(
            cx.effects.last(),
            Some(Effect::Request(_, Cmd::GetMemoryOverview { .. }))
        ));
        page.on(&Event::Reply("check_profile".into(),Ok(json!({
            "scope":"owner","profile_slots":[{"scope":"owner","slot_key":"bio","content":"更新的自动整理值"}]
        }))),&mut cx);
        assert!(page.warning.contains("有更新"));
        assert_eq!(cx.get("content"), "人工编辑");
        assert!(cx
            .effects
            .iter()
            .all(|e| !matches!(e, Effect::Request(_, Cmd::UpdateCoreProfileSlot { .. }))));
        action(&mut page, &mut cx, "back");
        assert_eq!(text(&page.rows[0], "content"), "更新的自动整理值");
    }

    #[test]
    fn native_memory_diary_keeps_original_day_and_highlights_in_owner_scope() {
        let (mut page, mut cx) = profile();
        cx.set("view", "diary");
        action(&mut page, &mut cx, "view");
        page.on(
            &Event::Reply(
                "rows.2".into(),
                Ok(json!({
                    "scope":"owner","allows_diary":true,"items":[{"id":37,"scope":"owner",
                    "diary_date":"2026-12-28","content":"正文","highlights":["合成记录"]}]
                })),
            ),
            &mut cx,
        );
        action(&mut page, &mut cx, "edit.0");
        cx.set("content", "手动修订");
        cx.set("day", "2026-12-29");
        action(&mut page, &mut cx, "save");
        assert!(
            matches!(cx.effects.last(),Some(Effect::Request(_,Cmd::UpsertDiary{
            scope,diary_date,content,highlights,..})) if scope=="owner"&&diary_date=="2026-12-28"
            &&content=="手动修订"&&highlights==&["合成记录"])
        );
    }

    #[test]
    fn native_memory_explicit_delete_is_not_an_edit_or_an_unlock() {
        let (mut page, mut cx) = profile();
        assert!(matches!(page.row_command("lock",&page.rows[0]),
            Some(Cmd::UpdateCoreProfileSlot{content,locked:false,..}) if content=="在写测试"));
        action(&mut page, &mut cx, "delete.0");
        page.on(&Event::Confirm("remove".into(), false), &mut cx);
        assert!(cx.effects.iter().all(|e| !matches!(e, Effect::Request(..))));
        action(&mut page, &mut cx, "delete.0");
        page.on(&Event::Confirm("remove".into(), true), &mut cx);
        assert!(
            matches!(cx.effects.last(),Some(Effect::Request(_,Cmd::UpdateCoreProfileSlot{
            scope,slot_key,content,locked:false})) if scope=="owner"&&slot_key=="bio"&&content.is_empty())
        );
    }

    #[test]
    fn native_memory_async_consolidation_is_scoped_and_only_sent_once() {
        let (mut page, mut cx) = profile();
        action(&mut page, &mut cx, "consolidate");
        action(&mut page, &mut cx, "consolidate");
        assert!(
            matches!(&cx.effects[..],[Effect::Request(_,Cmd::TriggerConsolidationNow{scope:Some(scope)})] if scope=="owner")
        );
        page.on(
            &Event::Reply(
                "consolidate".into(),
                Ok(json!({"reports":[{"chats_marked":3,"memories_added":2,"profile_updated":1}]})),
            ),
            &mut cx,
        );
        assert!(
            page.pending.is_none()
                && page.message.contains("3 条对话")
                && page.message.contains("2 条记忆")
        );
        assert!(matches!(
            cx.effects.last(),
            Some(Effect::Request(_, Cmd::GetMemoryOverview { .. }))
        ));
        assert!(summary(&json!({"reports":[]})).contains("没有待整理"));
    }

    #[test]
    fn native_memory_switch_uses_latest_config_and_preserves_embedding_and_model_rules() {
        let (mut page, mut cx) = profile();
        cx.set("enabled", "false");
        action(&mut page, &mut cx, "enabled");
        assert!(matches!(
            cx.effects.last(),
            Some(Effect::Request(_, Cmd::GetConfig))
        ));
        let mut config = json!({"memory":{"enabled":true,"embedding":{"enabled":false},"sleep_consolidation":{"enabled":true}},
            "model_router":{"local_only":true,"free_mode":true}});
        page.on(&Event::Reply("config".into(), Ok(config.clone())), &mut cx);
        let Some(Effect::Request(_, Cmd::SaveConfig { config_json })) = cx.effects.last() else {
            panic!()
        };
        config["memory"]["enabled"] = json!(false);
        assert_eq!(serde_json::from_str::<Value>(config_json).unwrap(), config);
    }

    #[test]
    fn native_memory_stream_updates_only_one_field_and_dates_are_checked() {
        let (mut page, mut cx) = profile();
        cx.set("view", "stream");
        action(&mut page, &mut cx, "view");
        cx.set("query", "测试");
        action(&mut page, &mut cx, "search");
        assert!(
            matches!(cx.effects.last(),Some(Effect::Request(_,Cmd::ListMemories{query:Some(q),scope:Some(scope),..})) if scope=="owner"&&q=="测试")
        );
        page.on(&Event::Reply("rows.3".into(),Ok(json!({"scope":"owner","items":[{"id":99,"scope":"owner","content":"纯合成","pinned":false}]}))),&mut cx);
        action(&mut page, &mut cx, "pin.0");
        assert!(matches!(
            cx.effects.last(),
            Some(Effect::Request(
                _,
                Cmd::UpdateMemory {
                    id: 99,
                    pinned: Some(true),
                    content: None,
                    locked: None,
                    ..
                }
            ))
        ));
        assert!(parsed_date("2025-02-29").is_err());
        assert!(parsed_date("2024-02-29").is_ok());
        assert!(!valid_key("  ") && !valid_key("a/b") && valid_key("称呼_1"));
    }

    #[test]
    fn clear_memory_requires_confirmation_and_resets_direct_mode_state() {
        let (mut page, mut cx) = profile();
        page.scope = "onebot_group:42".into();
        page.query = "乌龙茶".into();
        page.pins = true;

        action(&mut page, &mut cx, "clear_all");
        assert!(page.clearing);
        assert!(matches!(
            &cx.effects[..],
            [Effect::Confirm(key, title, body)]
                if key == "clear_memory"
                    && title.contains("清空全部本地记忆")
                    && body.contains("无法撤销")
        ));

        // Cancelling confirmation never sends ClearMemory
        cx.effects.clear();
        page.on(&Event::Confirm("clear_memory".into(), false), &mut cx);
        assert!(!page.clearing && page.pending.is_none());
        assert!(cx.effects.is_empty());

        // Confirming sends ClearMemory, resets scope/filters, and refreshes overview
        action(&mut page, &mut cx, "clear_all");
        cx.effects.clear();
        page.on(&Event::Confirm("clear_memory".into(), true), &mut cx);
        assert!(!page.clearing && page.pending == Some("clear_memory"));
        assert!(matches!(
            &cx.effects[..],
            [Effect::Request(tag, Cmd::ClearMemory)] if tag == "clear_memory"
        ));

        cx.effects.clear();
        page.on(
            &Event::Reply(
                "clear_memory".into(),
                Ok(json!({"mode": "direct", "cleared": true})),
            ),
            &mut cx,
        );
        assert!(page.pending.is_none());
        assert_eq!(page.scope, "owner");
        assert!(page.query.is_empty() && !page.pins && page.rows.is_empty());
        assert!(page.message.contains("已清空直连模式"));
        assert!(matches!(
            cx.effects.last(),
            Some(Effect::Request(_, Cmd::GetMemoryOverview { scope: Some(scope) })) if scope == "owner"
        ));
    }

    #[test]
    fn clear_memory_in_agent_mode_rotates_session_and_sanitizes_errors() {
        let mut page = Screen::default();
        let mut cx = Ctx::default();
        page.on(&Event::Open(String::new()), &mut cx);
        page.on(
            &Event::Reply(
                "overview.1".into(),
                Ok(json!({
                    "mode": "agent",
                    "memory_enabled": true,
                    "sleep_enabled": false,
                    "scope": "owner",
                    "scopes": ["owner"],
                    "profile_slots": []
                })),
            ),
            &mut cx,
        );
        cx.effects.clear();

        let mut ui = Ui::default();
        page.render(&mut ui);
        assert!(ui.rows.iter().any(|node| matches!(
            node,
            Node::Actions(items, _) if items.iter().any(|(k, l)| k == "clear_all" && l == "开启新会话")
        )));

        action(&mut page, &mut cx, "clear_all");
        assert!(matches!(
            &cx.effects[..],
            [Effect::Confirm(key, title, body)]
                if key == "clear_memory"
                    && title.contains("新会话")
                    && body.contains("只读")
        ));

        cx.effects.clear();
        page.on(&Event::Confirm("clear_memory".into(), true), &mut cx);
        assert!(matches!(
            &cx.effects[..],
            [Effect::Request(tag, Cmd::ClearMemory)] if tag == "clear_memory"
        ));

        // Failure is sanitized and does not leak raw paths or tokens
        page.on(
            &Event::Reply(
                "clear_memory".into(),
                Err(r"sqlite error C:\Users\secret\memory.db token=sk-123".into()),
            ),
            &mut cx,
        );
        assert!(page.pending.is_none());
        assert!(!page.warning.contains("C:\\"));
        assert!(!page.warning.contains("sk-123"));

        // Retry succeeds with agent-mode wording
        action(&mut page, &mut cx, "clear_all");
        page.on(&Event::Confirm("clear_memory".into(), true), &mut cx);
        page.on(
            &Event::Reply(
                "clear_memory".into(),
                Ok(json!({"mode": "agent", "new_session_id": "meapet-sess-abcdef123456"})),
            ),
            &mut cx,
        );
        assert!(page.message.contains("外部智能体开启新会话"));
        assert!(!page.message.contains("meapet-sess-abcdef123456"));
    }
}
