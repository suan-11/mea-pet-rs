//! Native model pool. Edits are confined to the router; provider connections
//! are owned by their own page. Re-read the live config before committing.
use crate::ui::{Ctx, Event, Page, Ui};
use meapet_config::router::{CatalogInfo, Model};
use meapet_protocol::PanelCommand;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

const CONTEXT_ERROR: &str = "上下文请填 1 到 16777216 之间的整数，或留空。";
const CAPS: [(&str, &str); 5] = [
    ("chat", "文字"),
    ("vision", "视觉"),
    ("hearing", "听力"),
    ("tools", "工具调用"),
    ("video", "视频理解"),
];
pub(crate) fn fee_label(m: &Value) -> &'static str {
    match s(&m["billing"]) {
        "local" | "free" => "免费",
        "subscription" => "订阅",
        "free_quota" => "免费额度",
        _ => "付费",
    }
}
fn is_local(m: &Value) -> bool {
    m["local_inference"] == true || m["billing"] == "local"
}
const STRATEGIES: [(&str, &str); 4] = [
    ("fast", "极速"),
    ("balanced", "均衡"),
    ("deep", "深度思考"),
    ("custom", "自定义"),
];

fn s(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}
fn list(v: &Value) -> &[Value] {
    v.as_array().map(Vec::as_slice).unwrap_or_default()
}
fn contains(v: &Value, id: &str) -> bool {
    list(v).iter().any(|x| x == id)
}
fn mark(v: &mut Value, id: &str, yes: bool) {
    if contains(v, id) == yes {
        return;
    }
    if !v.is_array() {
        *v = json!([]);
    }
    if let Some(a) = v.as_array_mut() {
        if yes {
            a.push(json!(id))
        } else {
            a.retain(|x| x != id)
        }
    }
}
fn find<'a>(r: &'a Value, group: &str, id: &str) -> Option<&'a Value> {
    list(&r[group]).iter().find(|x| x["id"] == id)
}
fn index(r: &Value, id: &str) -> Option<usize> {
    list(&r["models"]).iter().position(|m| m["id"] == id)
}
fn model<'a>(r: &'a Value, id: &str) -> Option<&'a Value> {
    find(r, "models", id)
}
fn local(m: &Value) -> bool {
    serde_json::from_value::<Model>(m.clone()).is_ok_and(|m| m.local_controls())
}
// Clearing the name while typing must not turn a pinned local edit into
// a cloud grant form. A blank name can never be committed or probed.
fn local_draft(m: &Value) -> bool {
    if m["model"] != "" {
        return local(m);
    }
    let mut draft = m.clone();
    draft["model"] = json!("draft");
    local(&draft)
}
fn has_use(m: &Value, key: &str) -> bool {
    match key {
        "chat" => {
            contains(&m["uses"], "chat")
                || contains(&m["uses"], "memory")
                || contains(&m["uses"], "agent")
        }
        "vision" => contains(&m["uses"], "vision"),
        "tools" => contains(&m["uses"], "tool_routing"),
        _ => false,
    }
}
fn wanted(m: &Value, key: &str) -> bool {
    !contains(&m["disabled_capabilities"], key)
        && (matches!(key, "hearing" | "video") || has_use(m, key))
}
fn toggle(m: &mut Value, key: &str, on: bool) {
    let pinned = local_draft(m);
    let agent = contains(&m["uses"], "agent");
    mark(&mut m["disabled_capabilities"], key, !on);
    // The host omits an empty list. IndexMut on an old row would leave null
    // when enabling a purpose that was absent from the legacy uses list.
    if list(&m["disabled_capabilities"]).is_empty() {
        if let Some(row) = m.as_object_mut() {
            row.remove("disabled_capabilities");
        }
    }
    if agent {
        return;
    }
    let uses = &mut m["uses"];
    match key {
        "chat" => {
            mark(uses, "chat", on);
            if !on {
                mark(uses, "memory", false);
            }
        }
        "vision" => mark(uses, "vision", on),
        "tools" => {
            mark(uses, "tool_routing", on);
            if pinned || !on {
                mark(uses, "skill_generation", on);
            }
        }
        _ => {}
    }
}
fn order(r: &Value, key: &str) -> Vec<String> {
    let mut ids = Vec::new();
    for item in list(&r["capability_order"][key])
        .iter()
        .chain(list(&r["models"]).iter().map(|m| &m["id"]))
    {
        let id = s(item);
        if !id.is_empty() && model(r, id).is_some() && !ids.iter().any(|x| x == id) {
            ids.push(id.to_owned());
        }
    }
    ids
}
/// Both the provider form and the model editor create chat models here.
/// Existing rows keep their saved switches, including an explicit opt-out.
pub(crate) fn new_chat_uses(local: bool) -> Value {
    if local {
        json!(["chat", "vision", "tool_routing", "skill_generation"])
    } else {
        json!(["chat", "tool_routing"])
    }
}

pub(crate) fn append_model(router: &mut Value, mut m: Value) {
    let id = s(&m["id"]).to_owned();
    if id.is_empty() || model(router, &id).is_some() || list(&router["models"]).len() >= 24 {
        return;
    }
    if !router["models"].is_array() {
        router["models"] = json!([]);
    }
    if let Some(map) = m.as_object_mut() {
        map.remove("provider_reconfirmed");
    }
    for (key, _) in CAPS {
        if !has_use(&m, key) || !wanted(&m, key) {
            continue;
        }
        let mut queue = order(router, key);
        queue.push(id.clone());
        router["capability_order"][key] = json!(queue);
    }
    router["models"].as_array_mut().unwrap().push(m);
}
pub(crate) fn remove_model(r: &mut Value, id: &str) {
    if let Some(items) = r["models"].as_array_mut() {
        items.retain(|m| m["id"] != id);
    }
    if let Some(groups) = r.get_mut("capability_order").and_then(Value::as_object_mut) {
        for ids in groups.values_mut() {
            mark(ids, id, false);
        }
    }
    if r["default_choice"]["model"] == id {
        r["default_choice"]["model"] = json!("");
    }
    if r["classifier"] == id {
        r["classifier"] = json!("");
    }
}
fn identity(m: &Value) -> Value {
    json!([
        m["provider_id"],
        m["protocol"],
        m["api_base"],
        m["key_env"],
        m["model"]
    ])
}

// Only overwrite a field or row we edited ourselves. A changed endpoint
// invalidates the whole pending grant, even when its provider ID is stable.
fn merge(base: &Value, edit: &Value, live: &Value) -> Option<Value> {
    if !live["models"].is_array() || !edit["models"].is_array() {
        return None;
    }
    let mut r = live.clone();
    for field in [
        "free_mode",
        "local_only",
        "allow_subscription",
        "default_choice",
        "classifier",
    ] {
        if edit[field] != base[field] {
            if live[field] != base[field] && live[field] != edit[field] {
                return None;
            }
            r[field] = edit[field].clone();
        }
    }
    for old in list(&base["models"]) {
        let id = s(&old["id"]);
        if model(edit, id).is_none() {
            if model(live, id).is_some_and(|fresh| fresh != old) {
                return None;
            }
            remove_model(&mut r, id);
        }
    }
    let mut clear_free = false;
    for row in list(&edit["models"]) {
        let id = s(&row["id"]);
        let old = model(base, id);
        if old == Some(row) {
            continue;
        }
        let pid = s(&row["provider_id"]);
        if !pid.is_empty() {
            let provider = find(live, "providers", pid)?;
            let previous = find(base, "providers", pid)?;
            if [
                "protocol",
                "api_base",
                "key_env",
                "legacy_model",
                "sealed_key",
            ]
            .iter()
            .any(|key| provider[*key] != previous[*key])
            {
                return None;
            }
        }
        if model(live, id) != old && model(live, id) != Some(row) {
            return None;
        }
        if let Some(i) = index(&r, id) {
            r["models"][i] = row.clone();
            // The user explicitly selected this model + provider pair in
            // the editor. The fresh read above has ruled out stale accounts.
            if row["authorized"] == true && old.is_some_and(|m| identity(m) != identity(row)) {
                r["models"][i]["provider_reconfirmed"] = json!(true);
            }
        } else {
            if row["authorized"] == true
                && row["billing"] == "pay_as_you_go"
                && !is_local(row)
                && edit["free_mode"] == base["free_mode"]
            {
                clear_free = true;
            }
            append_model(&mut r, row.clone());
            model(&r, id)?;
        }
    }
    if clear_free && r["free_mode"] == true {
        r["free_mode"] = json!(false);
    }
    for (key, _) in CAPS {
        let prev = &base["capability_order"][key];
        let next = &edit["capability_order"][key];
        let active = &live["capability_order"][key];
        if prev != next {
            if active != prev && active != next {
                return None;
            }
            if list(next).iter().any(|id| model(&r, s(id)).is_none()) {
                return None;
            }
            r["capability_order"][key] = next.clone();
        }
    }
    Some(r)
}

struct Probe {
    tag: String,
    id: String,
    identity: Value,
    explicit: bool,
}
#[derive(Default)]
pub struct Screen {
    base: Value,
    draft: Value,
    selected: String,
    cleared_context: bool,
    category: usize,
    expanded: bool,
    defaults: bool,
    tree: crate::model_tree::Tree,
    pending_provider: String,
    serial: u64,
    fetching: String,
    saving: bool,
    pending: Option<Value>,
    switch: Option<(String, Value)>,
    // Reversible draft edit only. Never keep an undo snapshot past a reload.
    removed: Option<(String, Value)>,
    checks: BTreeMap<String, Value>,
    probes: Vec<Probe>,
    next_probe: Option<Instant>,
    verify: BTreeSet<String>,
    message: String,
}

fn title(m: &Value) -> &str {
    let t = s(&m["model"]);
    if t.is_empty() {
        "未填写模型名"
    } else {
        t
    }
}
fn model_label(r: &Value, m: &Value) -> String {
    crate::model_tree::path(r, m)
}
fn capability(m: &Value, key: &str, report: &Value) -> &'static str {
    let state = match s(&report["detection"][key]) {
        "" | "unknown" | "unavailable" => match m["catalog_info"][key].as_bool() {
            Some(true) => "supported",
            Some(false) => "unsupported",
            None => s(&report["detection"][key]),
        },
        state => state,
    };
    if state == "unsupported" {
        return "模型不支持";
    }
    if key == "hearing" || key == "video" {
        return match state {
            "supported" => "模型支持，通道未接入",
            "offline" => "服务离线，通道未接入",
            "unknown" => "模型未报告，通道未接入",
            _ => "通道未接入",
        };
    }
    if m["authorized"] != true {
        return "模型已停用";
    }
    if !wanted(m, key) {
        return "此用途已关闭";
    }
    if state == "offline" || report["detection"]["vision"] == "offline" {
        return "未连上本机服务";
    }
    match key {
        "tools" => "已启用",
        "vision" => match state {
            "supported" => "模型支持",
            "offline" => "服务离线",
            "unavailable" => "未能核验",
            _ => "服务未报告",
        },
        _ if contains(&m["uses"], "agent") => "由 Agent 提供",
        _ if !contains(&m["uses"], "chat") => "仅原有文字任务",
        _ => "文字对话及已启用的整理",
    }
}
pub(crate) fn policy_note(r: &Value, m: &Value) -> Option<&'static str> {
    if m["authorized"] != true {
        return Some("模型已停用");
    }
    if !is_local(m) && (r["local_only"] == true || r["default_choice"]["local_only"] == true) {
        return Some("仅本机模式下不会使用外部服务");
    }
    match s(&m["billing"]) {
        "pay_as_you_go" if r["free_mode"] == true || r["default_choice"]["free_mode"] == true => {
            Some("已开启仅免费，这个模型按付费处理")
        }
        "unknown" => Some("请在模型信息里保存一次免费或付费选择"),
        _ => None,
    }
}
fn manual(m: &Value) -> bool {
    match s(&m["context_mode"]) {
        "manual" => true,
        "auto" => false,
        _ => serde_json::from_value::<Model>(m.clone()).is_ok_and(|m| m.manual_context()),
    }
}
fn reported_window(v: &Value) -> Option<u32> {
    u32::try_from(v.as_u64()?)
        .ok()
        .filter(|n| (1..=Model::MAX_CONTEXT).contains(n))
}
fn auto_context(m: &Value, report: &Value) -> u32 {
    reported_window(&report["reported"])
        .or_else(|| reported_window(&m["catalog_info"]["context_window"]))
        .unwrap_or(Model::DEFAULT_CONTEXT)
}
fn context(m: &Value, report: &Value) -> String {
    if manual(m) {
        if let Some(raw) = m["context_window"].as_str() {
            return raw.to_owned();
        }
        if let Some(n) = reported_window(&m["context_window"]) {
            return n.to_string();
        }
    }
    auto_context(m, report).to_string()
}
fn edit_context(m: &mut Value, val: &str, report: &Value) {
    if val.is_empty() {
        m["context_mode"] = json!("auto");
        m["context_window"] = json!(auto_context(m, report));
    } else {
        let n = if val.eq_ignore_ascii_case("1M") {
            Some(Model::DEFAULT_CONTEXT)
        } else {
            val.parse::<u32>()
                .ok()
                .filter(|n| (1..=Model::MAX_CONTEXT).contains(n))
        };
        m["context_mode"] = json!("manual");
        // Invalid partial input is an editor draft only. Never send it to the host.
        m["context_window"] = n.map_or_else(|| json!(val), |n| json!(n));
    }
}
pub(crate) fn apply_catalog(m: &mut Value, raw: &Value) {
    let is_manual = manual(m);
    let info = serde_json::from_value::<CatalogInfo>(raw.clone()).unwrap_or_default();
    if info == CatalogInfo::default() {
        if let Some(fields) = m.as_object_mut() {
            fields.remove("catalog_info");
        }
    } else {
        m["catalog_info"] = json!(info);
        if info.vision == Some(true)
            && !contains(&m["uses"], "agent")
            && !contains(&m["disabled_capabilities"], "vision")
        {
            mark(&mut m["uses"], "vision", true);
        }
    }
    if !is_manual {
        m["context_mode"] = json!("auto");
        m["context_window"] = json!(auto_context(m, &Value::Null));
    }
}
fn options(rows: &[(String, String)]) -> Vec<(&str, &str)> {
    rows.iter()
        .map(|(id, name)| (id.as_str(), name.as_str()))
        .collect()
}
fn preserve_legacy_limit(m: &mut Value) {
    // On old presets, 32768 meant auto. On other old rows it was a limit.
    // That distinction would be lost after changing the service or name.
    if m["context_mode"].is_null() && m["context_window"] == 32768 {
        if let Ok(old) = serde_json::from_value::<Model>(m.clone()) {
            m["context_mode"] = json!(if old.manual_context() {
                "manual"
            } else {
                "auto"
            });
        }
    }
}
fn bind(m: &mut Value, p: &Value) {
    preserve_legacy_limit(m);
    if m["provider_id"] != p["id"]
        || m["api_base"] != p["api_base"]
        || m["protocol"] != p["protocol"]
    {
        apply_catalog(m, &Value::Null);
    }
    m["provider_id"] = p["id"].clone();
    for key in ["api_base", "protocol", "key_env"] {
        m[key] = json!(s(&p[key]));
    }
    let addr = s(&m["api_base"]).trim_end_matches('/');
    let local = s(&p["key_env"]).is_empty()
        && s(&p["sealed_key"]).is_empty()
        && s(&p["legacy_model"]).is_empty()
        && !s(&m["model"]).to_ascii_lowercase().contains("cloud")
        && ((m["protocol"] == "ollama_chat" && meapet_config::router::loopback(addr))
            || (m["protocol"] == "openai_chat"
                && matches!(addr, "http://127.0.0.1:8085" | "http://127.0.0.1:8085/v1")));
    m["local_inference"] = json!(local);
    m["allow_load"] = json!(local && m["protocol"] == "ollama_chat");
    m["quota_path"] = json!("");
    if let Some(map) = m.as_object_mut() {
        map.remove("provider_reconfirmed");
    }
}
impl Screen {
    fn dirty(&self) -> bool {
        self.draft != self.base
    }
    fn removable_snapshot(&self) -> Option<&(String, Value)> {
        let undo = self.removed.as_ref()?;
        let mut expected = undo.1.clone();
        remove_model(&mut expected, &undo.0);
        (expected == self.draft).then_some(undo)
    }
    fn busy(&self) -> bool {
        self.saving || self.switch.is_some()
    }
    fn redraw(&mut self, cx: &mut Ctx) {
        self.cleared_context = false;
        cx.clear_form();
        cx.redraw();
    }
    fn fetch(&mut self, cx: &mut Ctx) {
        self.serial += 1;
        self.fetching = format!("model.load.{}", self.serial);
        cx.request(&self.fetching, PanelCommand::GetConfig);
    }
    fn probe(&mut self, id: &str, cx: &mut Ctx) {
        self.query_metadata(id, false, cx);
    }
    fn query_metadata(&mut self, id: &str, explicit: bool, cx: &mut Ctx) {
        let Some(m) = model(&self.draft, id) else {
            return;
        };
        self.probes.retain(|p| p.id != id);
        self.checks.remove(id);
        if s(&m["model"]).is_empty() || s(&m["api_base"]).is_empty() {
            return;
        }
        self.serial += 1;
        let tag = format!("model.report.{}", self.serial);
        let pid = s(&m["provider_id"]);
        let saved_service = !pid.is_empty() && !local(m);
        if saved_service && !explicit {
            // Display the catalog bound to the account. Do not silently
            // query another endpoint or try a credential-free local probe.
            return;
        }
        let req = if saved_service {
            // Only the owner's refresh action contacts a configured remote provider.
            json!({"action":"provider_catalog","provider_id":pid})
        } else {
            json!({"action":"context_window","model_id":id,"model":m["model"],
                "api_base":m["api_base"],"protocol":m["protocol"],"context_mode":m["context_mode"],
                "context_window":m["context_window"].as_u64()})
        };
        self.probes.push(Probe {
            tag: tag.clone(),
            id: id.to_owned(),
            identity: identity(m),
            explicit,
        });
        cx.route(&tag, req);
    }
    fn selected_probe(&mut self, cx: &mut Ctx) {
        self.next_probe = None;
        let id = self.selected.clone();
        self.probe(&id, cx);
    }
    fn add(&mut self, pid: &str, cx: &mut Ctx) {
        if list(&self.draft["models"]).len() >= 24 {
            cx.status("模型池已满，最多 24 个模型。");
            return;
        }
        let p =
            find(&self.draft, "providers", pid).or_else(|| list(&self.draft["providers"]).first());
        let Some(p) = p else {
            cx.status("请先添加提供商。");
            return;
        };
        let id = (1..=1000)
            .map(|i| format!("model-{i}"))
            .find(|id| model(&self.draft, id).is_none() && model(&self.base, id).is_none())
            .unwrap();
        let mut m = json!({"id":id,"model":"","billing":"pay_as_you_go","authorized":true,"preferred":[],
            "disabled_capabilities":[],"context_window":Model::DEFAULT_CONTEXT,"context_mode":"auto"});
        bind(&mut m, p);
        if is_local(&m) {
            m["billing"] = json!("local");
        }
        let agent = s(&p["api_base"]).starts_with("ws");
        m["uses"] = if agent {
            json!(["agent"])
        } else {
            new_chat_uses(local_draft(&m))
        };
        append_model(&mut self.draft, m);
        self.selected = id;
        self.expanded = true;
        self.message = "填好模型名就能保存。".into();
        self.redraw(cx);
    }
    fn load(&mut self, router: &Value, cx: &mut Ctx) {
        if !router["models"].is_array() {
            self.message = "未取得模型池，保留编辑内容。".into();
            cx.redraw();
            return;
        }
        let Some(next) = (if self.dirty() {
            merge(&self.base, &self.draft, router)
        } else {
            Some(router.clone())
        }) else {
            self.message = "其他页面已改动同一模型。草稿已保留，请先核对或重新读取。".into();
            cx.redraw();
            return;
        };
        self.removed = None;
        self.base = router.clone();
        self.draft = next;
        self.checks.clear();
        self.probes.clear();
        if model(&self.draft, &self.selected).is_none() {
            self.selected = list(&self.draft["models"])
                .first()
                .map(|m| s(&m["id"]).to_owned())
                .unwrap_or_default();
        }
        let pid = std::mem::take(&mut self.pending_provider);
        if !pid.is_empty() && find(&self.draft, "providers", &pid).is_some() {
            self.add(&pid, cx);
        } else if let Some(id) = pid.strip_prefix("pick:") {
            if model(&self.draft, id).is_some() {
                self.selected = id.into();
                self.expanded = true;
            }
        }
        let ids: Vec<String> = list(&self.draft["models"])
            .iter()
            .filter(|m| m["id"] == self.selected || self.verify.contains(s(&m["id"])))
            .map(|m| s(&m["id"]).to_owned())
            .collect();
        for id in ids {
            self.probe(&id, cx);
        }
        self.redraw(cx);
    }
    fn edit(&mut self, key: &str, cx: &mut Ctx) {
        let Some(i) = index(&self.draft, &self.selected) else {
            return;
        };
        let m = &mut self.draft["models"][i];
        let val = cx.get(key).trim().to_owned();
        if key == "model.context" {
            let report = self.checks.get(&self.selected).unwrap_or(&Value::Null);
            edit_context(m, &val, report);
            self.cleared_context = val.is_empty();
            if cx.message == CONTEXT_ERROR && reported_window(&m["context_window"]).is_some() {
                cx.message.clear();
            }
            self.message.clear();
            cx.redraw();
            return;
        }
        let field = if key == "model.name" {
            "model"
        } else {
            "quota_path"
        };
        if m[field] == val {
            return;
        }
        if field == "model" {
            preserve_legacy_limit(m);
            let prior = model(&self.base, &self.selected)
                .filter(|old| old["model"] == val && old["provider_id"] == m["provider_id"]);
            apply_catalog(
                m,
                prior
                    .map(|old| &old["catalog_info"])
                    .unwrap_or(&Value::Null),
            );
            if !manual(m) {
                cx.reset("model.context");
            }
        }
        m[field] = json!(val);
        if let Some(map) = m.as_object_mut() {
            map.remove("provider_reconfirmed");
        }
        self.probes.retain(|p| p.id != self.selected);
        self.checks.remove(&self.selected);
        self.verify.remove(&self.selected);
        self.next_probe = Some(Instant::now() + Duration::from_millis(350));
    }
    fn set_preference(&mut self, id: &str, key: Option<&str>, on: bool, cx: &mut Ctx) {
        let Some(i) = index(&self.draft, id) else {
            return;
        };
        let m = &self.draft["models"][i];
        let mut changed = m.clone();
        if let Some(key) = key {
            if !CAPS.iter().any(|(k, _)| *k == key) {
                return;
            }
            toggle(&mut changed, key, on);
        } else {
            changed["authorized"] = json!(on);
            if on && changed["billing"] == "unknown" {
                changed["billing"] = json!("pay_as_you_go");
            }
            if on && !local_draft(m) {
                changed["provider_reconfirmed"] = json!(true);
            } else if let Some(map) = changed.as_object_mut() {
                map.remove("provider_reconfirmed");
            }
        }
        if !self.dirty() && local(m) {
            self.switch = Some((id.to_owned(), changed));
            cx.route("model.switch",json!({"action":"local_switch","model_id":id,"model":m["model"],"protocol":m["protocol"],"api_base":m["api_base"],"usage":key,"enabled":on}));
        } else {
            self.draft["models"][i] = changed;
            if key.is_none() && !on && self.draft["classifier"] == id {
                self.draft["classifier"] = json!("");
            }
        }
        self.redraw(cx);
    }

    fn move_model(&mut self, id: &str, step: isize) {
        let key = CAPS[self.category].0;
        let mut queue = order(&self.draft, key);
        if let Some(at) = queue.iter().position(|v| v == id) {
            let desired = (at as isize + step).clamp(0, queue.len() as isize - 1) as usize;
            let item = queue.remove(at);
            queue.insert(desired, item);
            self.draft["capability_order"][key] = json!(queue);
        }
    }
    fn action(&mut self, k: &str, cx: &mut Ctx) {
        if self.busy() {
            cx.status("正在保存，请稍等。");
            self.redraw(cx);
            return;
        }
        let id = k
            .strip_prefix("model.delete.")
            .unwrap_or(&self.selected)
            .to_owned();
        let cat = CAPS[self.category].0;
        let val = cx.get(k);
        match k {
            "model.reload" => {
                if self.dirty() {
                    cx.confirm("discard", "重新读取", "放弃本页尚未保存的修改？");
                } else {
                    self.fetch(cx);
                }
                return;
            }
            "model.providers" => {
                let pid = model(&self.draft, &id)
                    .map(|m| s(&m["provider_id"]))
                    .unwrap_or_default();
                cx.go("providers", pid);
                return;
            }
            "model.save" => {
                if let Some(bad) = list(&self.draft["models"])
                    .iter()
                    .find(|m| reported_window(&m["context_window"]).is_none())
                {
                    self.selected = s(&bad["id"]).into();
                    self.expanded = true;
                    self.redraw(cx);
                    cx.focus("model.context");
                    cx.status(CONTEXT_ERROR);
                    return;
                }
                if self.expanded {
                    if let Some(i) = index(&self.draft, &id) {
                        let row = &mut self.draft["models"][i];
                        if row["billing"] == "unknown" {
                            row["billing"] = json!("pay_as_you_go");
                        }
                    }
                }
                if !self.dirty() {
                    self.redraw(cx);
                    return;
                }
                if list(&self.draft["models"])
                    .iter()
                    .any(|m| s(&m["model"]).trim().is_empty())
                {
                    cx.status("请填写模型名称，或移除未完成的条目。");
                    return;
                }
                self.fetching.clear();
                self.saving = true;
                self.pending = None;
                cx.request("model.fresh", PanelCommand::GetConfig);
            }
            "model.add" => {
                self.add("", cx);
                return;
            }
            "model.defaults" => {
                self.defaults = !self.defaults;
                self.tree = Default::default();
            }
            _ if self.defaults && self.tree.fold(k) => {}
            "model.free" => self.draft["free_mode"] = json!(cx.checked(k)),
            "model.private" => self.draft["local_only"] = json!(cx.checked(k)),
            "choose.auto" => self.draft["default_choice"]["model"] = json!(""),
            _ if self.defaults && k.starts_with("choose.model.") => {
                let chosen = &k["choose.model.".len()..];
                if model(&self.draft, chosen).is_some_and(|m| contains(&m["uses"], "chat")) {
                    self.draft["default_choice"]["model"] = json!(chosen);
                }
            }
            "model.strategy" => self.draft["default_choice"]["strategy"] = json!(val),
            "model.kind" => {
                self.category = CAPS
                    .iter()
                    .position(|(key, _)| *key == val)
                    .unwrap_or_default()
            }
            "model.collapse" => self.expanded = false,
            "model.report" => {
                self.next_probe = None;
                self.query_metadata(&id, true, cx);
            }
            "model.auth" => {
                self.set_preference(&id, None, cx.checked(k), cx);
                return;
            }
            _ if k == "model.remove" || k.starts_with("model.delete.") => {
                if model(&self.draft, &id).is_none() {
                    return;
                }
                // Nothing is deleted here. Save already commits the draft.
                self.removed = model(&self.base, &id).map(|_| (id.clone(), self.draft.clone()));
                remove_model(&mut self.draft, &id);
                self.verify.remove(&id);
                self.probes.retain(|p| p.id != id);
                self.next_probe = None;
                self.checks.remove(&id);
                self.expanded = false;
                self.selected.clear();
                self.message.clear();
                self.redraw(cx);
                return;
            }
            "model.undo_remove" => {
                if self.removable_snapshot().is_some() {
                    let (id, previous) = self.removed.take().unwrap();
                    self.draft = previous;
                    self.selected = id;
                    self.expanded = true;
                    self.selected_probe(cx);
                    self.redraw(cx);
                }
                return;
            }
            "model.provider" | "model.fee" | "model.wake" => {
                let Some(i) = index(&self.draft, &id) else {
                    return;
                };
                let mut row = self.draft["models"][i].clone();
                if k == "model.provider" {
                    let Some(p) = find(&self.draft, "providers", &val) else {
                        return;
                    };
                    if row["provider_id"] == val {
                        return;
                    }
                    // Restore an existing connection's policy when revisiting it.
                    let previous = model(&self.base, &id).filter(|old| old["provider_id"] == val);
                    bind(&mut row, p);
                    row["billing"] = json!(if is_local(&row) {
                        "local"
                    } else {
                        "pay_as_you_go"
                    });
                    if let Some(old) = previous {
                        for name in ["billing", "quota_path", "allow_load"] {
                            row[name] = old[name].clone();
                        }
                        row["local_inference"] = json!(old["local_inference"] == true);
                        if old["model"] == row["model"] {
                            apply_catalog(&mut row, &old["catalog_info"]);
                        }
                    }
                } else if k == "model.fee" {
                    preserve_legacy_limit(&mut row);
                    if row["billing"] == "local" {
                        row["local_inference"] = json!(true);
                    }
                    row["billing"] = json!(if cx.checked(k) {
                        "free"
                    } else {
                        "pay_as_you_go"
                    });
                    row["quota_path"] = json!("");
                } else {
                    row["allow_load"] = json!(cx.checked(k));
                }
                if let Some(map) = row.as_object_mut() {
                    map.remove("provider_reconfirmed");
                }
                self.draft["models"][i] = row;
                self.selected_probe(cx);
            }
            _ => {
                if let Some(row) = k
                    .strip_prefix("model.pick.")
                    .or_else(|| k.strip_prefix("model.warn."))
                {
                    if model(&self.draft, row).is_none() {
                        return;
                    }
                    self.selected = row.to_owned();
                    self.expanded = true;
                    self.selected_probe(cx);
                    cx.focus("model.name");
                } else if let Some(row) = k.strip_prefix("model.up.") {
                    self.move_model(row, -1);
                } else if let Some(row) = k.strip_prefix("model.down.") {
                    self.move_model(row, 1);
                } else if let Some(row) = k.strip_prefix("model.use.") {
                    self.set_preference(row, Some(cat), cx.checked(k), cx);
                    return;
                } else if let Some(key) = k.strip_prefix("model.cap.") {
                    self.set_preference(&id, Some(key), cx.checked(k), cx);
                    return;
                } else {
                    return;
                }
            }
        }
        self.redraw(cx);
    }
    fn report_for(&self, id: &str) -> &Value {
        self.checks.get(id).unwrap_or(&Value::Null)
    }
    fn editor(&self, ui: &mut Ui, m: &Value) {
        let id = s(&m["id"]);
        let agent = contains(&m["uses"], "agent");
        let report = self.report_for(id);
        let providers: Vec<_> = list(&self.draft["providers"])
            .iter()
            .filter(|p| s(&p["api_base"]).starts_with("ws") == agent || p["id"] == m["provider_id"])
            .map(|p| {
                (
                    s(&p["id"]).to_owned(),
                    crate::model_tree::caption(&self.draft, p),
                )
            })
            .collect();
        ui.heading("模型信息");
        if !providers.is_empty() {
            ui.select(
                "model.provider",
                "提供商",
                s(&m["provider_id"]),
                &options(&providers),
            );
        }
        if self.busy() {
            ui.pair("模型名称", s(&m["model"]));
        } else {
            ui.input("model.name", "模型名称", s(&m["model"]));
        }
        ui.check("model.fee", "这个模型免费", fee_label(m) == "免费");
        if m["protocol"] == "ollama_chat" && is_local(m) {
            ui.check(
                "model.wake",
                "允许按需加载已下载的模型",
                m["allow_load"] == true,
            );
        }
        if self.busy() {
            ui.pair("上下文（tokens）", &context(m, report));
        } else {
            ui.input("model.context", "上下文（tokens）", &context(m, report));
        }
        ui.check("model.auth", "启用模型", m["authorized"] == true);
        if let Some(reason) = policy_note(&self.draft, m) {
            ui.warn(reason);
        }
        if m["authorized"] == true {
            for &(key, label) in &[("chat", "文字"), ("vision", "视觉"), ("tools", "工具调用")]
            {
                let text = if key == "tools" {
                    label.to_owned()
                } else {
                    format!("{label}  ·  {}", capability(m, key, report))
                };
                ui.check(&format!("model.cap.{key}"), &text, wanted(m, key));
            }
            ui.muted("勾选后可用于对应任务。");
        } else {
            ui.muted("模型已停用，勾选上方「启用模型」后即可按能力使用。");
        }
        ui.actions(&[
            ("model.report", "重新核验"),
            ("model.remove", "移除模型"),
            ("model.collapse", "收起"),
        ]);
        ui.divider();
    }
}
impl Page for Screen {
    fn render(&self, ui: &mut Ui) {
        if self.draft.is_null() {
            if self.message.is_empty() {
                ui.progress("正在读取模型配置…");
            } else {
                ui.warn(&self.message);
            }
            ui.button("model.reload", "重新读取");
            return;
        }
        ui.toolbar(
            &[("model.providers", "提供商")],
            &[("model.add", "添加模型"), ("model.reload", "重新读取")],
        );
        if self.busy() {
            ui.progress("正在保存…");
        } else if self.dirty()
            || self.cleared_context
            || (self.expanded
                && model(&self.draft, &self.selected).is_some_and(|m| m["billing"] == "unknown"))
        {
            if let Some((id, previous)) = self.removable_snapshot() {
                let name = model(previous, id).map_or(id.as_str(), title);
                ui.entry(
                    name,
                    "保存后移出模型池，保留模型文件和提供商。",
                    "待移除",
                    &[("model.undo_remove", "撤销")],
                );
            }
            ui.primary("model.save", "保存模型设置");
        }
        if !self.message.is_empty() {
            ui.muted(&self.message);
        }
        for id in &self.verify {
            if let Some(m) = model(&self.draft, id) {
                let report = self.report_for(id);
                let missing: Vec<_> = CAPS
                    .iter()
                    .filter(|(k, _)| wanted(m, k) && report["detection"][*k] == "unsupported")
                    .map(|(_, l)| *l)
                    .collect();
                if !missing.is_empty() {
                    ui.warn(&format!(
                        "{} 明确不支持{}，可更换模型或关闭偏好。",
                        title(m),
                        missing.join("、")
                    ));
                    ui.button(&format!("model.warn.{id}"), "修改模型");
                }
            }
        }
        if self.expanded {
            if let Some(m) = model(&self.draft, &self.selected) {
                self.editor(ui, m);
            }
        }
        ui.heading("按能力选择模型");
        let key = CAPS[self.category].0;
        ui.select("model.kind", "能力", key, &CAPS);
        if matches!(key, "hearing" | "video") {
            ui.muted("通道尚未接入，可以先设置偏好和顺序。");
        } else {
            ui.muted("优先使用排在前面的可用模型，不可用时依次尝试。");
        }
        let queue = order(&self.draft, key);
        if queue.is_empty() {
            ui.muted("暂无模型，请先添加提供商和模型。");
        }
        for (i, id) in queue.iter().enumerate() {
            let Some(m) = model(&self.draft, id) else {
                continue;
            };
            let state = if key == "chat" && m["authorized"] == true && wanted(m, key) {
                policy_note(&self.draft, m)
                    .unwrap_or_else(|| capability(m, key, self.report_for(id)))
            } else {
                capability(m, key, self.report_for(id))
            };
            let active = if m["authorized"] == true {
                ""
            } else {
                " · 未启用"
            };
            let pick = format!("model.pick.{id}");
            let up = format!("model.up.{id}");
            let down = format!("model.down.{id}");
            let delete = format!("model.delete.{id}");
            let mut row = vec![(pick.as_str(), "模型信息")];
            if i > 0 {
                row.push((&up, "上移"));
            }
            if i + 1 < queue.len() {
                row.push((&down, "下移"));
            }
            row.push((&delete, "删除"));
            ui.check_row(
                &format!("model.use.{id}"),
                &format!(
                    "{}. {}  ·  {state}{active}",
                    i + 1,
                    model_label(&self.draft, m)
                ),
                wanted(m, key),
                &row,
            );
        }
        ui.button(
            "model.defaults",
            if self.defaults {
                "收起默认与费用"
            } else {
                "默认模型与费用"
            },
        );
        if self.defaults {
            ui.heading("默认文字模型");
            let current = s(&self.draft["default_choice"]["model"]);
            self.tree.picker(ui, &self.draft, current, "", |m| {
                (m["authorized"] == true
                    && wanted(m, "chat")
                    && contains(&m["uses"], "chat")
                    && policy_note(&self.draft, m).is_none())
                    || m["id"] == current
            });
            ui.muted("手动指定只锁定文字，其他能力保持各自的顺序。");
            ui.select(
                "model.strategy",
                "默认策略",
                s(&self.draft["default_choice"]["strategy"]),
                &STRATEGIES,
            );
            ui.check("model.free", "仅免费", self.draft["free_mode"] == true);
            ui.check(
                "model.private",
                "模型请求仅发往本机",
                self.draft["local_only"] == true,
            );
        }
    }

    fn on(&mut self, event: &Event, cx: &mut Ctx) {
        match event {
            Event::Open(arg) => {
                self.verify.clear();
                self.message.clear();
                if cx.message == CONTEXT_ERROR {
                    cx.message.clear();
                }
                self.pending_provider = arg.clone();
                if !self.busy() {
                    self.fetch(cx);
                }
            }
            Event::Action(k) => self.action(k, cx),
            Event::Edited(k)
                if matches!(k.as_str(), "model.name" | "model.quota" | "model.context")
                    && !self.busy() =>
            {
                self.edit(k, cx)
            }
            Event::Tick if self.next_probe.is_some_and(|d| Instant::now() >= d) => {
                self.selected_probe(cx);
                cx.redraw();
            }
            Event::Confirm(tag, true) if tag == "discard" => {
                self.draft = self.base.clone();
                self.message.clear();
                self.fetch(cx);
            }
            Event::Reply(tag, result) if *tag == self.fetching => {
                self.fetching.clear();
                match result {
                    Ok(reply) => self.load(&reply["model_router"], cx),
                    Err(_) => {
                        self.message = "暂时无法读取模型配置，保留原有内容。".into();
                        cx.redraw();
                    }
                }
            }
            Event::Reply(tag, result) if tag.starts_with("model.report.") => {
                if let Some(i) = self.probes.iter().position(|p| &p.tag == tag) {
                    let p = self.probes.swap_remove(i);
                    if model(&self.draft, &p.id).is_some_and(|m| identity(m) == p.identity) {
                        let data = result.as_ref().cloned().unwrap_or_default();
                        let index = index(&self.draft, &p.id).unwrap();
                        let row = &mut self.draft["models"][index];
                        if data["state"] == "available"
                            && contains(&data["names"], s(&row["model"]))
                        {
                            let name = s(&row["model"]).to_owned();
                            apply_catalog(row, &data["reports"][&name]);
                            self.message.clear();
                        } else if p.explicit && reported_window(&data["reported"]).is_some() {
                            let mut facts = json!({
                                "context_window":data["reported"],
                                "max_output_tokens":data["max_output_tokens"]
                            });
                            for key in ["vision", "hearing", "video"] {
                                match s(&data["detection"][key]) {
                                    "supported" => facts[key] = json!(true),
                                    "unsupported" => facts[key] = json!(false),
                                    _ => {}
                                }
                            }
                            apply_catalog(row, &facts);
                            self.message.clear();
                        } else if p.explicit {
                            self.message = if data["state"] == "available" {
                                "服务列表中没有这个模型，保留原设置。"
                            } else {
                                "未能获取模型信息，保留原设置。"
                            }
                            .into();
                        }
                        if p.id == self.selected && !manual(row) && !self.cleared_context {
                            cx.reset("model.context");
                        }
                        self.checks.insert(p.id, data);
                        cx.redraw();
                    }
                }
            }
            Event::Reply(tag, result) if tag == "model.switch" => {
                if let Some((id, changed)) = self.switch.take() {
                    if result.is_ok() {
                        if let Some(i) = index(&self.draft, &id) {
                            self.draft["models"][i] = changed;
                            if self.draft["models"][i]["authorized"] != true
                                && self.draft["classifier"] == id
                            {
                                self.draft["classifier"] = json!("");
                            }
                            self.base = self.draft.clone();
                        }
                        self.message = "已保存开关。".into();
                    } else {
                        self.message = "未能保存开关，已保留原状态。请核对模型和提供商。".into();
                    }
                    self.redraw(cx);
                }
            }
            Event::Reply(tag, result) if tag == "model.fresh" && self.saving => {
                if let Ok(config) = result {
                    if let Some(r) = merge(&self.base, &self.draft, &config["model_router"]) {
                        let mut fresh = config.clone();
                        fresh["model_router"] = r.clone();
                        self.pending = Some(r);
                        cx.save_config("model.commit", fresh);
                        return;
                    }
                }
                self.saving = false;
                self.message = "未写入。请核对其他页面的变更，草稿已保留。".into();
                self.redraw(cx);
            }
            Event::Reply(tag, result) if tag == "model.commit" && self.saving => {
                self.saving = false;
                if let (Ok(response), Some(sent)) = (result, self.pending.take()) {
                    let r = if response["model_router"]["models"].is_array() {
                        &response["model_router"]
                    } else {
                        &sent
                    };
                    self.verify = list(&r["models"])
                        .iter()
                        .filter(|m| {
                            model(&self.base, s(&m["id"]))
                                .is_none_or(|old| identity(old) != identity(m))
                        })
                        .map(|m| s(&m["id"]).to_owned())
                        .collect();
                    self.message = "已保存模型设置。".into();
                    self.base = Value::Null;
                    self.draft = Value::Null;
                    self.load(r, cx);
                } else {
                    self.message =
                        "保存失败，编辑内容已保留。请核对模型、提供商与计费设置。".into();
                    self.redraw(cx);
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn router() -> Value {
        serde_json::to_value(meapet_config::router::RouterConfig::default()).unwrap()
    }

    #[test]
    fn adding_a_chat_model_enables_functions_and_preserves_an_explicit_opt_out() {
        let mut screen = Screen {
            draft: json!({"providers":[{"id":"remote","protocol":"openai_chat",
                "api_base":"https://example.invalid/v1","key_env":""}],"models":[]}),
            ..Default::default()
        };
        screen.add("remote", &mut Ctx::default());
        let m = &mut screen.draft["models"][0];
        assert!(wanted(m, "tools"));
        assert_eq!(m["uses"], json!(["chat", "tool_routing"]));
        m["model"] = json!("example");
        toggle(m, "tools", false);
        let saved: Model = serde_json::from_value(m.clone()).unwrap();
        let mut restored = serde_json::to_value(saved).unwrap();
        assert!(!wanted(&restored, "tools"));
        toggle(&mut restored, "tools", true);
        assert!(wanted(&restored, "tools"));
        assert!(!contains(&restored["uses"], "skill_generation"));
        restored["uses"] = json!(["chat", "skill_generation"]);
        assert!(!wanted(&restored, "tools"));
    }

    #[test]
    fn order_uses_ids_preserves_priorities_and_removes_deleted_entries() {
        let r = router();
        let mut implicit_order = r.clone();
        remove_model(&mut implicit_order, "qwen4");
        assert!(implicit_order.get("capability_order").is_none());
        serde_json::from_value::<meapet_config::router::RouterConfig>(implicit_order)
            .unwrap()
            .validate()
            .unwrap();
        let mut screen = Screen {
            draft: r.clone(),
            ..Default::default()
        };
        for (i, (key, _)) in CAPS.iter().enumerate() {
            screen.category = i;
            screen.move_model("qwen4", -1);
            for (k, _) in CAPS {
                let expected = if *key == k {
                    ["qwen4", "qwen35"]
                } else {
                    ["qwen35", "qwen4"]
                };
                assert_eq!(order(&screen.draft, k), expected);
            }
            screen.move_model("qwen35", -1);
        }
        assert_eq!(screen.draft["models"], r["models"]);
        let mut m = r["models"][0].clone();
        m["id"] = json!("third");
        m["uses"] = json!(["chat"]);
        append_model(&mut screen.draft, m.clone());
        append_model(&mut screen.draft, m);
        assert_eq!(list(&screen.draft["models"]).len(), 3);
        assert_eq!(
            screen.draft["capability_order"]["chat"],
            json!(["qwen35", "qwen4", "third"])
        );
        assert_eq!(
            screen.draft["capability_order"]["vision"],
            json!(["qwen35", "qwen4"])
        );
        screen.draft["default_choice"]["model"] = json!("qwen4");
        remove_model(&mut screen.draft, "qwen4");
        assert_eq!(screen.draft["default_choice"]["model"], "");
        for (k, _) in CAPS {
            assert!(!contains(&screen.draft["capability_order"][k], "qwen4"));
        }
    }

    #[test]
    fn account_tree_never_regroups_the_five_routing_queues() {
        let mut r = router();
        r["providers"] = json!([
            {"id": "first", "name": "同名"},
            {"id": "second", "name": "同名"}
        ]);
        r["models"][0]["provider_id"] = json!("first");
        r["models"][1]["provider_id"] = json!("second");
        let mut screen = Screen {
            draft: r,
            ..Default::default()
        };
        for i in (0..CAPS.len()).step_by(2) {
            screen.category = i;
            screen.move_model("qwen4", -1);
        }
        let queues = screen.draft["capability_order"].clone();
        let mut cx = Ctx::default();
        for k in [
            "model.defaults",
            "branch.close.first",
            "branch.open.second",
            "choose.model.qwen4",
        ] {
            screen.action(k, &mut cx);
        }
        assert_eq!(screen.draft["default_choice"]["model"], "qwen4");
        assert_eq!(screen.draft["capability_order"], queues);
        for (i, (key, _)) in CAPS.iter().enumerate() {
            assert_eq!(
                order(&screen.draft, key)[0],
                if i % 2 == 0 { "qwen4" } else { "qwen35" }
            );
        }
    }

    #[test]
    fn preferences_never_grant_cloud_audio_or_restore_a_disabled_model() {
        let mut m = router()["models"][0].clone();
        m["authorized"] = json!(false);
        m["uses"] = json!(["chat", "skill_generation"]);
        toggle(&mut m, "vision", true);
        assert!(local(&m) && has_use(&m, "vision"));
        assert!(m.get("disabled_capabilities").is_none());
        toggle(&mut m, "tools", false);
        assert!(!has_use(&m, "tools"));
        toggle(&mut m, "tools", true);
        assert!(contains(&m["uses"], "tool_routing"));
        assert!(contains(&m["uses"], "skill_generation"));
        assert_eq!(m["authorized"], false);
        let original = m["uses"].clone();
        for k in ["hearing", "video"] {
            toggle(&mut m, k, false);
            toggle(&mut m, k, true);
        }
        assert_eq!(m["uses"], original);
        assert!(m.get("disabled_capabilities").is_none());
        m["billing"] = json!("pay_as_you_go");
        m["uses"] = json!(["chat"]);
        for (k, _) in CAPS {
            toggle(&mut m, k, false);
            toggle(&mut m, k, true);
        }
        assert_eq!(m["uses"], json!(["chat", "vision", "tool_routing"]));
        assert_eq!(m["authorized"], false);
        assert!(
            capability(&m, "video", &json!({"detection":{"vision":"supported"}}))
                .contains("未接入")
        );
    }

    #[test]
    fn saves_keep_unrelated_provider_changes_and_refuse_stale_account_grants() {
        let mut base = router();
        base["providers"] = json!([{"id":"one","name":"old","api_base":"fixture-a"}]);
        base["models"][0]["provider_id"] = json!("one");
        let mut edit = base.clone();
        edit["models"][0]["authorized"] = json!(false);
        let mut fresh = base.clone();
        fresh["providers"][0]["name"] = json!("renamed");
        fresh["models"][1]["allow_load"] = json!(true);
        let merged = merge(&base, &edit, &fresh).unwrap();
        assert_eq!(merged["providers"], fresh["providers"]);
        assert_eq!(merged["models"][1], fresh["models"][1]);
        assert_eq!(merged["models"][0], edit["models"][0]);
        fresh["providers"][0]["api_base"] = json!("fixture-b");
        assert!(merge(&base, &edit, &fresh).is_none());
        assert_eq!(merge(&base, &base, &fresh), Some(fresh));
    }

    #[test]
    fn explicit_add_starts_enabled_and_old_limits_survive_edits() {
        let mut r = router();
        r["providers"] = json!([{"id":"fixture", "name":"fixture",
            "api_base":"http://127.0.0.1:11434", "protocol":"ollama_chat"}]);
        let mut cx = Ctx::default();
        let mut screen = Screen::default();
        screen.load(&r, &mut cx);
        for name in ["", "other"] {
            cx.set("model.name", name);
            screen.on(&Event::Edited("model.name".into()), &mut cx);
            let m = &screen.draft["models"][0];
            assert_eq!(m["authorized"], true);
            assert_eq!(m["context_mode"], "auto");
        }
        let mut manual = r["models"][0].clone();
        manual["model"] = json!("custom");
        preserve_legacy_limit(&mut manual);
        assert_eq!(manual["context_mode"], "manual");
        screen.add("fixture", &mut cx);
        let new = model(&screen.draft, &screen.selected).unwrap();
        assert!(local_draft(new) && !local(new));
        assert!(CAPS.iter().all(|(key, _)| wanted(new, key)));
        assert_eq!(new["authorized"], true);
        screen.action("model.save", &mut cx);
        assert!(!screen.saving);
        cx.effects.clear();
        let unsaved = screen.selected.clone();
        screen.action("model.remove", &mut cx);
        assert!(model(&screen.draft, &unsaved).is_none() && cx.effects.is_empty());
        let id = s(&screen.base["models"][0]["id"]).to_owned();
        screen.selected = id.clone();
        let before = screen.draft.clone();
        screen.action("model.remove", &mut cx);
        assert!(cx.effects.is_empty());
        assert!(screen.removable_snapshot().is_some());
        assert!(model(&screen.draft, &id).is_none() && model(&screen.base, &id).is_some());
        screen.action("model.undo_remove", &mut cx);
        assert_eq!(screen.draft, before);
        assert!(screen.removed.is_none());
        screen.action("model.remove", &mut cx);
        screen.draft["local_only"] = json!(screen.draft["local_only"] != true);
        assert!(screen.removable_snapshot().is_none());
        screen.action("model.undo_remove", &mut cx);
        assert!(model(&screen.draft, &id).is_none());
    }

    #[test]
    fn editable_context_distinguishes_a_preference_a_report_and_a_default() {
        let mut cfg = meapet_config::router::RouterConfig::default();
        let mut old = cfg.models.remove(0);
        old.context_window = 8192;
        old.context_mode = None;
        old.refresh_auto_context();
        assert_eq!(old.context_window, 1_048_576);
        let mut m = json!(old);
        apply_catalog(&mut m, &json!({"max_output_tokens":393216}));
        assert_eq!(context(&m, &Value::Null), "1048576");
        apply_catalog(
            &mut m,
            &json!({"context_window":32768,"max_output_tokens":6400,"vision":true}),
        );
        assert_eq!(context(&m, &Value::Null), "32768");
        assert_eq!(capability(&m, "vision", &Value::Null), "模型支持");
        for number in ["8192", "1000000", "1048576", "1M"] {
            edit_context(&mut m, number, &Value::Null);
            let typed = if number == "1M" {
                1_048_576
            } else {
                number.parse().unwrap()
            };
            apply_catalog(&mut m, &json!({"context_window":65536}));
            let mut stored: Model = serde_json::from_value(m.clone()).unwrap();
            stored.refresh_auto_context();
            assert!(stored.manual_context());
            assert_eq!(stored.context_window, typed);
            assert_eq!(stored.effective_context(None), typed.min(65536));
            assert_eq!(stored.effective_context(Some(4096)), 4096);
        }
        edit_context(&mut m, "", &Value::Null);
        assert_eq!(context(&m, &Value::Null), "65536");
        apply_catalog(&mut m, &Value::Null);
        assert_eq!(context(&m, &Value::Null), "1048576");
        assert_eq!(context(&m, &json!({"reported":123456})), "123456");
        for invalid in ["0", "-1", "3.1", "16777217", "abc"] {
            edit_context(&mut m, invalid, &Value::Null);
            assert!(reported_window(&m["context_window"]).is_none());
        }
    }

    #[test]
    fn late_context_response_cannot_change_a_new_selection_or_raise_a_manual_limit() {
        let mut screen = Screen::default();
        let mut cx = Ctx::default();
        let mut r = router();
        r["models"][0]["context_mode"] = json!("manual");
        r["models"][0]["context_window"] = json!(4096);
        screen.load(&r, &mut cx);
        let old = screen.probes[0].tag.clone();
        cx.set("model.name", "other");
        screen.on(&Event::Edited("model.name".into()), &mut cx);
        screen.selected_probe(&mut cx);
        let new = screen.probes[0].tag.clone();
        let report = json!({"manual":true,"effective":4096,"reported":131072,
            "detection":{"vision":"unsupported","video":"unknown"}});
        screen.on(&Event::Reply(new, Ok(report.clone())), &mut cx);
        screen.on(&Event::Reply(old, Ok(json!({"effective":16384}))), &mut cx);
        assert_eq!(screen.report_for("qwen35"), &report);
        let m = &screen.draft["models"][0];
        assert_eq!(m["context_window"], 4096);
        let label = context(m, &report);
        assert_eq!(label, "4096");
    }

    #[test]
    fn streamlined_defaults_auto_enable_vision_local_billing_and_skip_subscription_gate() {
        let mut r = router();
        r["free_mode"] = json!(true);
        r["allow_subscription"] = json!(false);
        r["providers"] = json!([
            {"id":"local_o","name":"Ollama","api_base":"http://127.0.0.1:11434","protocol":"ollama_chat"},
            {"id":"cloud_p","name":"Cloud","api_base":"https://api.example.invalid/v1","protocol":"openai_chat"}
        ]);
        let mut screen = Screen {
            base: r.clone(),
            draft: r.clone(),
            defaults: true,
            ..Default::default()
        };
        let mut cx = Ctx::default();
        screen.add("local_o", &mut cx);
        let local_m = model(&screen.draft, &screen.selected).unwrap();
        assert_eq!(local_m["billing"], "local");
        assert_eq!(local_m["allow_load"], true);

        screen.add("cloud_p", &mut cx);
        let cid = screen.selected.clone();
        let ci = index(&screen.draft, &cid).unwrap();
        screen.draft["models"][ci]["model"] = json!("vision-chat");
        apply_catalog(
            &mut screen.draft["models"][ci],
            &json!({"vision": true, "context_window": 65536}),
        );
        assert!(wanted(&screen.draft["models"][ci], "vision"));

        // Subscription and free_quota without quota_path are no longer blocked by policy_note.
        let mut sub = screen.draft["models"][ci].clone();
        sub["billing"] = json!("subscription");
        assert_eq!(policy_note(&screen.draft, &sub), None);
        sub["billing"] = json!("free_quota");
        assert_eq!(policy_note(&screen.draft, &sub), None);

        // No model.subscription checkbox is rendered in defaults UI.
        screen.draft["models"].as_array_mut().unwrap().push(sub);
        let mut ui = Ui::default();
        screen.render(&mut ui);
        assert!(!ui
            .rows
            .iter()
            .any(|n| matches!(n, crate::ui::Node::Check(k, ..) if k == "model.subscription")));

        // Saving a newly added paid cloud model clears stale free_mode=true.
        screen.draft["models"].as_array_mut().unwrap().pop();
        let merged = merge(&screen.base, &screen.draft, &r).unwrap();
        assert_eq!(merged["free_mode"], false);
    }
}
