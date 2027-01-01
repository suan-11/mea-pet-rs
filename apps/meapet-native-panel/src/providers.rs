//! Native connection editor. One provider may serve multiple models, but never
//! supplies their authorizations. All metadata and saves go through panel IPC.
use crate::ui::{Ctx, Event, Page, Ui};
use meapet_config::{
    providers::Provider,
    router::{Model, RouterConfig},
};
use meapet_protocol::PanelCommand;
use serde_json::{json, Value};
use std::collections::{BTreeMap, VecDeque};
use std::sync::OnceLock;

const PRESETS_TAG: &str = "providers-presets";
const PRESET_KEY_PREFIX: &str = "preset:";

const PROTOCOLS: [(&str, &str); 4] = [
    ("openai_chat", "OpenAI 兼容 / 自定义"),
    ("ollama_chat", "Ollama"),
    ("openai_responses", "OpenAI Responses"),
    ("anthropic_messages", "Anthropic Messages"),
];

// Templates supply connection details only. Model availability is account-specific.
struct Template {
    id: &'static str,
    label: &'static str,
    base: &'static str,
}
const TEMPLATES: &[Template] = &[
    Template {
        id: "deepseek",
        label: "DeepSeek",
        base: "https://api.deepseek.com",
    },
    Template {
        id: "qwen",
        label: "阿里云百炼（中国内地）",
        base: "https://dashscope.aliyuncs.com/compatible-mode/v1",
    },
    Template {
        id: "siliconflow",
        label: "硅基流动（中国站）",
        base: "https://api.siliconflow.cn/v1",
    },
    Template {
        id: "openai",
        label: "OpenAI（官方）",
        base: "https://api.openai.com/v1",
    },
];

#[derive(Clone, Debug, PartialEq, Eq)]
struct Preset {
    id: String,
    label: String,
    base: String,
    protocol: String,
    requires_key: bool,
    note: String,
}

fn fallback_presets() -> &'static [Preset] {
    static FALLBACK: OnceLock<Vec<Preset>> = OnceLock::new();
    FALLBACK.get_or_init(|| {
        TEMPLATES
            .iter()
            .map(|t| Preset {
                id: t.id.to_owned(),
                label: t.label.to_owned(),
                base: t.base.to_owned(),
                protocol: "openai_chat".to_owned(),
                requires_key: true,
                note: String::new(),
            })
            .collect()
    })
}

fn parse_presets(payload: &Value) -> Vec<Preset> {
    let mut out = Vec::new();
    for item in rows(payload, "presets") {
        let id = item["id"].as_str().unwrap_or("").trim();
        let name = item["name"].as_str().unwrap_or("").trim();
        if id.is_empty() || name.is_empty() || out.iter().any(|p: &Preset| p.id == id) {
            continue;
        }
        let protocol = item["protocol"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("openai_chat");
        let base = item["api_base"].as_str().unwrap_or("").trim();
        let requires_key = item["requires_key"].as_bool().unwrap_or(true);
        let note = item["note"].as_str().unwrap_or("").trim();
        out.push(Preset {
            id: id.to_owned(),
            label: name.to_owned(),
            base: base.to_owned(),
            protocol: protocol.to_owned(),
            requires_key,
            note: note.to_owned(),
        });
    }
    out
}

fn normalize_base_root(addr: &str) -> String {
    let base = addr.trim().trim_end_matches('/');
    let base = base
        .strip_suffix("/chat/completions")
        .or_else(|| base.strip_suffix("/responses"))
        .or_else(|| base.strip_suffix("/models"))
        .unwrap_or(base);
    let base = base.strip_suffix("/v1").unwrap_or(base);
    base.to_ascii_lowercase()
}

fn preset_for_base<'a>(presets: &'a [Preset], protocol: &str, addr: &str) -> Option<&'a Preset> {
    let target = normalize_base_root(addr);
    if target.is_empty() {
        return None;
    }
    presets.iter().find(|p| {
        !p.base.is_empty() && p.protocol == protocol && normalize_base_root(&p.base) == target
    })
}

fn preset_by_pick<'a>(presets: &'a [Preset], pick: &str) -> Option<&'a Preset> {
    if let Some(id) = pick.strip_prefix(PRESET_KEY_PREFIX) {
        return presets.iter().find(|p| p.id == id);
    }
    let target = normalize_base_root(pick);
    if target.is_empty() {
        return None;
    }
    presets
        .iter()
        .find(|p| !p.base.is_empty() && normalize_base_root(&p.base) == target)
}

#[cfg(test)]
fn template_at(base: &str) -> Option<&'static Template> {
    let target = normalize_base_root(base);
    if target.is_empty() {
        return None;
    }
    TEMPLATES
        .iter()
        .find(|t| normalize_base_root(t.base) == target)
}

fn matched_preset<'a>(presets: &'a [Preset], p: &Provider) -> Option<&'a Preset> {
    preset_for_base(presets, &p.protocol, &p.api_base)
}
fn rows<'a>(r: &'a Value, k: &str) -> &'a [Value] {
    r[k].as_array().map_or(&[], Vec::as_slice)
}
fn find(r: &Value, id: &str) -> Option<Provider> {
    let item = rows(r, "providers").iter().find(|p| p["id"] == id)?;
    serde_json::from_value(item.clone()).ok()
}
fn linked(r: &Value, id: &str) -> usize {
    rows(r, "models")
        .iter()
        .filter(|m| m["provider_id"] == id)
        .count()
}
fn fresh_id(prefix: &str) -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    // Only a profile record identifier. Never a permission or session token.
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!("{prefix}-{nanos:x}")
}
fn same_target(p: &Provider, proto: &str, base: &str) -> bool {
    p.protocol == proto && p.api_base.trim_end_matches('/') == base.trim_end_matches('/')
}
fn credential(p: &Provider) -> bool {
    !p.key_env.is_empty() || !p.legacy_model.is_empty() || !p.sealed_key.is_empty()
}
fn local(p: &Provider) -> bool {
    !credential(p)
        && (same_target(p, "ollama_chat", "http://127.0.0.1:11434")
            || same_target(p, "openai_chat", "http://127.0.0.1:8085")
            || same_target(p, "openai_chat", "http://127.0.0.1:8085/v1"))
}
fn direct(p: &Provider) -> bool {
    !p.api_base.to_ascii_lowercase().starts_with("ws")
}

fn host(p: &Provider) -> &str {
    p.api_base
        .split_once("://")
        .map(|(_, s)| s.split(['/', '?', '#']).next().unwrap_or_default())
        .filter(|h| !h.contains('@') && !h.is_empty())
        .unwrap_or("自定义服务")
}
fn linked_model<'a>(r: &'a Value, id: &str) -> Option<&'a Value> {
    rows(r, "models").iter().find(|m| m["id"] == id)
}
fn text_ready(m: &Value) -> bool {
    m["authorized"] == true
        && rows(m, "uses").iter().any(|u| u == "chat")
        && !rows(m, "disabled_capabilities").iter().any(|c| c == "chat")
}
fn routing_note(r: &Value, m: &Value) -> String {
    if !text_ready(m) {
        return if m["authorized"] != true {
            "已停用"
        } else {
            "文字未开启"
        }
        .into();
    }
    if let Some(note) = crate::models::policy_note(r, m) {
        return note.to_owned();
    }
    if r["default_choice"]["model"] == m["id"] || rows(r, "models").len() == 1 {
        "默认文字模型"
    } else {
        "文字已开启"
    }
    .to_owned()
}

#[derive(Clone)]
struct Editor {
    original: Option<Provider>,
    value: Provider,
    active_preset: Option<String>,
    removed_saved_key: bool,
    typed_key: bool,
    model: String,
    model_free: bool,
    // Unsaved template switches are local to one editor, never to an account.
    other_templates: BTreeMap<String, (String, String, bool)>,
    // A typed credential used for discovery must not follow address edits.
    // Inactive drafts use the same in-memory protection as stashed editors.
    draft_keys: BTreeMap<String, Provider>,
    queried: bool,
    advanced: bool,
    free: Option<bool>,
}
impl Editor {
    #[cfg(test)]
    fn new(original: Option<Provider>) -> Self {
        Self::with_presets(original, fallback_presets())
    }
    fn with_presets(original: Option<Provider>, presets: &[Preset]) -> Self {
        let value = original.clone().unwrap_or_else(|| Provider {
            id: fresh_id("provider"),
            name: String::new(),
            protocol: "openai_chat".into(),
            api_base: String::new(),
            key_env: String::new(),
            sealed_key: String::new(),
            legacy_model: String::new(),
        });
        let active_preset = matched_preset(presets, &value).map(|p| p.id.clone());
        Self {
            original,
            value,
            active_preset,
            removed_saved_key: false,
            typed_key: false,
            model: String::new(),
            model_free: false,
            other_templates: BTreeMap::new(),
            draft_keys: BTreeMap::new(),
            queried: false,
            advanced: false,
            free: None,
        }
    }
    fn current_preset<'a>(&self, presets: &'a [Preset]) -> Option<&'a Preset> {
        self.active_preset
            .as_deref()
            .and_then(|id| presets.iter().find(|p| p.id == id))
            .or_else(|| matched_preset(presets, &self.value))
    }
    fn clear_key(&mut self) {
        self.value.sealed_key.clear();
        self.value.key_env.clear();
        self.value.legacy_model.clear();
    }
    fn swap_secret(
        &mut self,
        cx: &mut Ctx,
        next_protocol: &str,
        base: &str,
        next_preset: Option<&str>,
        presets: &[Preset],
    ) -> Result<(), &'static str> {
        let slot = |protocol: &str, addr: &str, preset_id: Option<&str>| {
            if let Some(id) = preset_id {
                return format!("{PRESET_KEY_PREFIX}{id}");
            }
            if let Some(p) = preset_for_base(presets, protocol, addr) {
                return format!("{PRESET_KEY_PREFIX}{}", p.id);
            }
            let normalized = meapet_config::providers::normalize_base(addr);
            if normalized.is_empty() {
                return format!("custom:{protocol}");
            }
            let root = ["/v1/chat/completions", "/v1/responses", "/v1/models", "/v1"]
                .into_iter()
                .find_map(|suffix| normalized.strip_suffix(suffix))
                .unwrap_or(&normalized);
            root.to_owned()
        };
        let from_preset = self.current_preset(presets).map(|p| p.id.as_str());
        let from = slot(&self.value.protocol, &self.value.api_base, from_preset);
        let to = slot(next_protocol, base, next_preset);
        if from == to {
            return Ok(());
        }
        let raw = self
            .draft_keys
            .get(&to)
            .map(Provider::open_api_key)
            .transpose()?;
        if self.typed_key {
            let mut key = self.value.clone();
            key.protect_api_key(&cx.get("provider_secret"))?;
            self.draft_keys.insert(from, key);
        }
        self.draft_keys.remove(&to);
        self.typed_key = raw.is_some();
        self.queried = self.typed_key;
        cx.set("provider_secret", raw.as_deref().unwrap_or_default());
        Ok(())
    }
    fn choose_service(
        &mut self,
        cx: &mut Ctx,
        pick: &str,
        presets: &[Preset],
    ) -> Result<(String, String), &'static str> {
        let prev = self
            .current_preset(presets)
            .map(|p| p.id.clone())
            .unwrap_or_default();
        let picked = preset_by_pick(presets, pick);
        let next = picked.map_or("", |p| p.id.as_str());
        let protocol = picked.map_or(pick, |p| p.protocol.as_str());
        if prev == next {
            // Protocol choices describe a custom endpoint, not a new vendor.
            return Ok((protocol.to_owned(), self.value.api_base.clone()));
        }
        let saved = self.other_templates.get(next).cloned();
        let base = saved
            .as_ref()
            .map(|d| d.0.clone())
            .unwrap_or_else(|| picked.map_or_else(String::new, |p| p.base.clone()));
        let first_target = self.value.api_base.is_empty()
            && self.active_preset.is_none()
            && saved.is_none()
            && !self.queried;
        if !first_target {
            self.swap_secret(cx, protocol, &base, picked.map(|p| p.id.as_str()), presets)?;
            self.other_templates.insert(
                prev,
                (
                    self.value.api_base.clone(),
                    self.model.clone(),
                    self.model_free,
                ),
            );
            let (_, model, free) = self.other_templates.remove(next).unwrap_or_default();
            self.model = model;
            self.model_free = free;
            cx.set("provider_model", &self.model);
            cx.set("provider_model_free", if free { "true" } else { "false" });
        }
        self.active_preset = picked.map(|p| p.id.clone());
        cx.set("provider_base", &base);
        Ok((protocol.to_owned(), base))
    }
    // The password field contains only this editor's input. A reference to
    // an existing credential stays bound to its original endpoint.
    fn restore_saved_key(&mut self) {
        self.clear_key();
        if self.removed_saved_key {
            return;
        }
        if let Some(p) = self
            .original
            .as_ref()
            .filter(|p| same_target(p, &self.value.protocol, &self.value.api_base))
        {
            self.value.sealed_key.clone_from(&p.sealed_key);
            self.value.key_env.clone_from(&p.key_env);
            self.value.legacy_model.clone_from(&p.legacy_model);
        }
    }
    fn target(&mut self, proto: String, base: String) -> bool {
        let changed = !same_target(&self.value, &proto, &base);
        self.value.protocol = proto;
        self.value.api_base = base;
        if changed {
            self.restore_saved_key();
        }
        changed
    }
    fn moved(&self) -> bool {
        let p = &self.value;
        self.typed_key
            || self.original.as_ref().is_none_or(|old| {
                !same_target(old, &p.protocol, &p.api_base)
                    || old.sealed_key != p.sealed_key
                    || old.key_env != p.key_env
                    || old.legacy_model != p.legacy_model
            })
    }
    fn set_secret(&mut self, cx: &Ctx) -> Result<(), &'static str> {
        self.restore_saved_key();
        let raw = cx.get("provider_secret");
        if !raw.trim().is_empty() {
            self.value.protect_api_key(&raw)?;
            self.typed_key = true;
        } else {
            self.typed_key = false;
        }
        Ok(())
    }
    fn prepare(&mut self, cx: &mut Ctx) -> Result<(), &'static str> {
        self.value.api_base = meapet_config::providers::normalize_base(&self.value.api_base);
        if self.value.name.is_empty() {
            self.value.name = host(&self.value).chars().take(64).collect();
        }
        self.set_secret(cx)?;
        self.validate()
    }
    fn loopback(&self) -> bool {
        meapet_config::router::loopback(&meapet_config::providers::normalize_base(
            &self.value.api_base,
        ))
    }
    fn local_inference(&self, model: &str) -> bool {
        !model.to_ascii_lowercase().contains("cloud")
            && (local(&self.value)
                || (self.loopback()
                    && self.value.protocol == "ollama_chat"
                    && !credential(&self.value)))
    }
    fn append_chat(
        &self,
        r: &mut Value,
        catalog_facts: Option<&Value>,
    ) -> Result<(), &'static str> {
        let name = self.model.trim();
        if name.is_empty() {
            return Ok(());
        }
        let p = &self.value;
        if !direct(p) {
            return Err("这个连接用于外部智能体，请另选聊天服务。");
        }
        if name.len() > 160 || name.chars().any(char::is_control) {
            return Err("模型名过长或含有换行，请使用服务中的模型名。");
        }
        if let Some(m) = r["models"].as_array_mut().and_then(|ms| {
            ms.iter_mut()
                .find(|m| m["provider_id"] == p.id && m["model"] == name)
        }) {
            // An alpha.1 entry may have never acquired a price class. Only
            // update the exact row entered here; never lift an opt-out.
            if m["billing"] == "unknown" {
                m["billing"] = json!(if self.local_inference(name) {
                    "local"
                } else if self.model_free {
                    "free"
                } else {
                    "pay_as_you_go"
                });
            }
            return Ok(());
        }
        if rows(r, "models").len() >= 24 {
            return Err("模型池已满，请先删除不用的模型。");
        }
        let local_inference = self.local_inference(name);
        let billing = if local_inference {
            "local"
        } else if self.model_free {
            "free"
        } else {
            "pay_as_you_go"
        };
        let mut m = json!({"id":fresh_id("model"),"provider_id":p.id,"model":name,
            "api_base":p.api_base,"protocol":p.protocol,"key_env":p.key_env,"billing":billing,
            "local_inference":local_inference,
            "authorized":true,"uses":crate::models::new_chat_uses(local(p) && local_inference),
            "context_mode":"auto","context_window":Model::DEFAULT_CONTEXT,
            "preferred":[],"allow_load":p.protocol=="ollama_chat" && local_inference});
        if let Some(facts) = catalog_facts {
            crate::models::apply_catalog(&mut m, facts);
        }
        crate::models::append_model(r, m);
        if billing == "pay_as_you_go" && self.free.is_none() && r["free_mode"] == true {
            r["free_mode"] = json!(false);
        }
        Ok(())
    }
    fn validate(&self) -> Result<(), &'static str> {
        let p = &self.value;
        if p.name.is_empty() || p.name.chars().count() > 64 || p.name.chars().any(char::is_control)
        {
            return Err("请给提供商填一个 64 字以内的名称。");
        }
        let trial = RouterConfig {
            providers: vec![p.clone()],
            models: Vec::new(),
            ..RouterConfig::default()
        };
        trial
            .validate()
            .map_err(|_| "请填写完整的服务地址，远程服务需用加密连接。地址中不能带账号或密钥。")
    }
    // Applied only to a freshly read config. Unrelated pages' changes survive.
    #[allow(dead_code)]
    fn merge(&self, r: &mut Value, remove: bool) -> Result<(), &'static str> {
        self.merge_with_catalog(r, remove, None)
    }
    fn merge_with_catalog(
        &self,
        r: &mut Value,
        remove: bool,
        catalog_facts: Option<&Value>,
    ) -> Result<(), &'static str> {
        let p = &self.value;
        if find(r, &p.id) != self.original {
            return Err("这个连接已在别处改变。请返回列表重新读取，当前内容尚未保存。");
        }
        if remove && linked(r, &p.id) > 0 {
            return Err("还有模型使用这个提供商，请先在模型页更换连接。");
        }
        if !r["providers"].is_array() {
            r["providers"] = json!([]);
        }
        let providers = r["providers"]
            .as_array_mut()
            .ok_or("无法读取提供商列表。")?;
        if remove {
            providers.retain(|row| row["id"] != p.id);
            return Ok(());
        }
        self.validate()?;
        if let Some(old) = providers.iter_mut().find(|row| row["id"] == p.id) {
            *old = json!(p);
        } else {
            providers.push(json!(p));
        }
        if let Some(free) = self.free {
            r["free_mode"] = json!(free);
        }
        let classifier = r["classifier"].as_str().unwrap_or_default().to_owned();
        let mut clear_classifier = false;
        let models = r["models"]
            .as_array_mut()
            .ok_or("无法读取模型，请重新读取设置。")?;
        for m in models.iter_mut().filter(|m| m["provider_id"] == p.id) {
            let agent = rows(m, "uses").iter().any(|u| u == "agent");
            if agent == direct(p) {
                return Err("提供商与已关联模型的连接方式不符，请另建提供商。");
            }
            m["protocol"] = json!(p.protocol);
            m["api_base"] = json!(p.api_base);
            m["key_env"] = json!(p.key_env);
            if self.moved() {
                crate::models::apply_catalog(m, &Value::Null);
                let endpoint_changed = self
                    .original
                    .as_ref()
                    .is_some_and(|old| !same_target(old, &p.protocol, &p.api_base));
                // A key rotation on the same service keeps purpose switches and pricing.
                // A different endpoint must not inherit a prior provider's cost label.
                if endpoint_changed {
                    m["billing"] = json!("pay_as_you_go");
                    m["local_inference"] =
                        json!(self.local_inference(m["model"].as_str().unwrap_or_default()));
                    m["quota_path"] = json!("");
                    m["allow_load"] = json!(false);
                    clear_classifier |= !classifier.is_empty() && m["id"] == classifier;
                }
                if m["authorized"] == true {
                    m["provider_reconfirmed"] = json!(true);
                }
            }
        }
        if clear_classifier {
            r["classifier"] = json!("");
        }
        self.append_chat(r, catalog_facts)
    }
}

fn exists(r: &Value, p: &Provider, name: &str) -> bool {
    rows(r, "models").iter().any(|m| {
        // Never revive a disabled Strata entry via the second spelling of
        // this local endpoint. This equivalence cannot transfer credentials.
        let prior_base = m["api_base"].as_str().unwrap_or("").trim_end_matches('/');
        let same_strata = local(p)
            && p.protocol == "openai_chat"
            && m["protocol"] == "openai_chat"
            && matches!(
                prior_base,
                "http://127.0.0.1:8085" | "http://127.0.0.1:8085/v1"
            );
        (m["provider_id"] == p.id
            || same_strata
            || same_target(p, m["protocol"].as_str().unwrap_or(""), prior_base))
            && m["model"]
                .as_str()
                .is_some_and(|n| n.eq_ignore_ascii_case(name))
    })
}
fn new_local(p: &Provider, name: &str, report: &Value) -> Option<Value> {
    if !local(p)
        || !matches!(report["source"].as_str(), Some("metadata" | "runtime"))
        || matches!(
            report["detection"]["vision"].as_str(),
            Some("offline" | "unavailable")
        )
    {
        return None;
    }
    let window = report["reported"].as_u64()?;
    let mut uses = vec!["chat", "tool_routing", "skill_generation"];
    if report["detection"]["vision"] == "supported" {
        uses.push("vision");
    }
    let model = json!({
     "id":fresh_id("model"),"provider_id":p.id,"model":name,"api_base":p.api_base,
     "protocol":p.protocol,"key_env":"","billing":"local","local_inference":true,"authorized":true,
     "uses":uses,"context_mode":"auto","context_window":window,
     "catalog_info":{"context_window":window,"max_output_tokens":report["max_output_tokens"],
         "vision":report["detection"]["vision"]=="supported"},
     "disabled_capabilities":[],"allow_load":p.protocol == "ollama_chat","preferred":[],"quota_path":""
    });
    let parsed: Model = serde_json::from_value(model.clone()).ok()?;
    parsed.local_controls().then_some(model)
}

#[derive(Default)]
struct Discovery {
    names: VecDeque<String>,
    models: Vec<Value>,
    warnings: Vec<String>,
}
impl Discovery {
    fn load(&mut self, r: &Value, p: &Provider, result: &Value) {
        *self = Self::default();
        if result["state"] != "ready" || !local(p) {
            return;
        }
        for item in rows(result, "models") {
            if item["loaded"] != true {
                continue;
            }
            let Some(name) = item["model"].as_str() else {
                continue;
            };
            if name.is_empty()
                || name.len() > 160
                || name.chars().any(char::is_control)
                || name.to_ascii_lowercase().contains("cloud")
                || exists(r, p, name)
                || self.names.iter().any(|n| n.eq_ignore_ascii_case(name))
            {
                continue;
            }
            self.names.push_back(name.to_string());
            if self.names.len() >= 24 {
                break;
            }
        }
    }
    fn accept(&mut self, p: &Provider, name: &str, report: &Value) {
        let Some(model) = new_local(p, name, report) else {
            return;
        };
        let vision = report["detection"]["vision"] == "supported";
        if self.models.is_empty() || vision {
            let missing = [
                ("vision", "视觉"),
                ("hearing", "听力"),
                ("video", "视频理解"),
            ]
            .into_iter()
            .filter_map(|(k, label)| (report["detection"][k] == "unsupported").then_some(label))
            .collect::<Vec<_>>();
            if !missing.is_empty() {
                self.warnings.push(format!(
                    "{name} 不支持{}，可在模型页调整。",
                    missing.join("、")
                ));
            }
            self.models.push(model);
        }
        if vision {
            self.names.clear();
        }
    }
    fn append(&self, p: &Provider, r: &mut Value) -> Result<(), &'static str> {
        if self.models.is_empty() {
            return Err("没有可自动配置的模型。");
        }
        if rows(r, "models").len() + self.models.len() > 24 {
            return Err("已达到模型数量上限，请先在模型页整理已添加的模型。");
        }
        for m in &self.models {
            if exists(r, p, m["model"].as_str().unwrap_or(""))
                || rows(r, "models").iter().any(|x| x["id"] == m["id"])
            {
                return Err("模型列表刚刚有变化。为保留现有选择，请重新检测。");
            }
            crate::models::append_model(r, m.clone());
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
enum Save {
    Plain,
    Auto,
    Delete,
    RemoveModel,
    Prefer,
}
enum Job {
    Read(String),
    Test,
    Catalog(String, String),
    Discover,
    Inspect(String),
    Merge(Save),
    Write(Save),
}
#[derive(Default)]
pub struct Screen {
    router: Value,
    presets: Vec<Preset>,
    presets_requested: bool,
    tree: crate::model_tree::Tree,
    editor: Option<Editor>,
    drafts: BTreeMap<String, Editor>,
    catalog: Vec<String>,
    reports: Value,
    target_model: String,
    job: Option<Job>,
    seq: u64,
    question: bool,
    discovery: Discovery,
    note: String,
    warning: String,
    probe: String,
}
impl Screen {
    fn active_presets(&self) -> &[Preset] {
        if self.presets.is_empty() {
            fallback_presets()
        } else {
            &self.presets
        }
    }
    fn tag(&self) -> String {
        format!("providers-{}", self.seq)
    }
    fn begin(&mut self, job: Job, cx: &mut Ctx) -> String {
        self.seq += 1;
        self.job = Some(job);
        self.warning.clear();
        cx.redraw();
        self.tag()
    }
    fn read(&mut self, cx: &mut Ctx, target: String) {
        let tag = self.begin(Job::Read(target), cx);
        cx.request(&tag, PanelCommand::GetConfig);
    }
    fn edit(&mut self, cx: &mut Ctx, p: Option<Provider>) {
        let id = p.as_ref().map_or("", |p| p.id.as_str());
        let stored = self.drafts.remove(id).filter(|e| e.original == p);
        self.catalog.clear();
        self.reports = Value::Null;
        self.question = false;
        self.warning.clear();
        self.note.clear();
        self.probe.clear();
        cx.clear_form();
        self.editor = Some(if let Some(mut draft) = stored {
            // Only reopen input sealed by stash for this exact draft.
            // Existing provider keys stay masked and never enter a text box.
            if draft.typed_key {
                match draft.value.open_api_key() {
                    Ok(key) => cx.set("provider_secret", &key),
                    Err(msg) => {
                        self.warning = msg.into();
                        draft.typed_key = false;
                    }
                }
            }
            draft.restore_saved_key();
            draft
        } else {
            Editor::with_presets(p, self.active_presets())
        });
        cx.redraw();
    }
    fn stash(&mut self, cx: &mut Ctx) -> bool {
        if let Some(e) = &mut self.editor {
            if let Err(reason) = e.set_secret(cx) {
                self.warning = reason.into();
                cx.redraw();
                return false;
            }
        }
        if let Some(e) = self.editor.take() {
            let id = e.original.as_ref().map_or("", |p| p.id.as_str()).to_owned();
            if e.original.as_ref() != Some(&e.value)
                || !e.model.is_empty()
                || !e.other_templates.is_empty()
                || !e.draft_keys.is_empty()
                || e.model_free
                || e.free.is_some()
            {
                self.drafts.insert(id, e);
            }
        }
        self.catalog.clear();
        self.reports = Value::Null;
        self.probe.clear();
        cx.clear_form();
        true
    }
    fn fetch_catalog(&mut self, cx: &mut Ctx, pid: &str, test: &str, draft: Option<&Provider>) {
        self.catalog.clear();
        self.reports = Value::Null;
        self.probe.clear();
        let tag = self.begin(Job::Catalog(pid.to_owned(), test.to_owned()), cx);
        cx.route(
            &tag,
            json!({"action":"provider_catalog","provider_id":pid,"draft":draft}),
        );
    }
    fn fetching(&self) -> bool {
        matches!(&self.job, Some(Job::Catalog(id, _))
            if self.editor.as_ref().is_some_and(|e| e.value.id == *id))
    }
    fn merge(&mut self, cx: &mut Ctx, how: Save) {
        let tag = self.begin(Job::Merge(how), cx);
        cx.request(&tag, PanelCommand::GetConfig);
    }
    fn list(&mut self, cx: &mut Ctx, automatic: bool) {
        let Some(e) = &self.editor else { return };
        if !local(&e.value) {
            self.warning = "此连接不能无凭据读取本机模型。可以先保存，再到模型页手动配置。".into();
            cx.redraw();
            return;
        }
        let query = json!({"action":"list_local_models","protocol":e.value.protocol,"api_base":e.value.api_base});
        let tag = self.begin(if automatic { Job::Discover } else { Job::Test }, cx);
        cx.route(&tag, query);
    }
    fn inspect(&mut self, cx: &mut Ctx) {
        let Some(e) = &self.editor else { return };
        if rows(&self.router, "models").len() + self.discovery.models.len() < 24 {
            if let Some(name) = self.discovery.names.pop_front() {
                let query = json!({"action":"context_window","context_mode":"auto","model":name,
       "api_base":e.value.api_base,"protocol":e.value.protocol});
                let tag = self.begin(Job::Inspect(name), cx);
                cx.route(&tag, query);
                return;
            }
        }
        if self.discovery.models.is_empty() {
            self.warning =
                "未找到可自动配置的本机模型。请检查服务是否已启动，或选择「仍然保存」。".into();
            cx.redraw();
        } else {
            self.merge(cx, Save::Auto);
        }
    }
    fn reply(
        &mut self,
        job: Job,
        result: &Result<Value, String>,
        cx: &mut Ctx,
    ) -> Result<(), &'static str> {
        let Ok(data) = result else {
            return Err(match job {
                Job::Read(_) | Job::Merge(_) => "暂时读不到设置，请检查桌宠连接后重试。",
                Job::Write(_) => "未能保存，请核对服务地址和模型配置后重试。已保留输入。",
                Job::Catalog(_, _) => "没能获取模型列表。请检查桌宠连接，或直接填模型名保存。",
                _ => "未能读取本机服务信息，请稍后重试。没有发送对话。",
            });
        };
        match job {
            Job::Read(target) => {
                if !data["model_router"]["models"].is_array() {
                    return Err("没有读到模型设置，请重新读取。");
                }
                self.router = data["model_router"].clone();
                if !target.is_empty() {
                    let p =
                        find(&self.router, &target).ok_or("这个提供商已不存在，请重新选择。")?;
                    self.edit(cx, Some(p));
                }
            }
            Job::Catalog(pid, test) => {
                if self.editor.as_ref().is_some_and(|e| e.value.id != pid) {
                    return Ok(());
                }
                self.catalog.clear();
                self.reports = Value::Null;
                if data["state"] == "available" {
                    self.reports = data["reports"].clone();
                    self.catalog.extend(
                        rows(data, "names")
                            .iter()
                            .filter_map(Value::as_str)
                            .filter(|name| !name.trim().is_empty())
                            .map(str::to_owned),
                    );
                }
                self.probe = match data["state"].as_str() {
                    Some("available") if self.catalog.is_empty() => {
                        "服务返回了空列表，可以手填模型名。".into()
                    }
                    Some("available") if test.is_empty() => String::new(),
                    Some("available") if self.catalog.contains(&test) => {
                        "已连上服务，列表中有这个模型。尚未发送对话。".into()
                    }
                    Some("available") => {
                        "服务能连接，但列表里没找到这个模型，请核对模型名。".into()
                    }
                    Some("key_format") => "API 密钥含有无效字符，请检查粘贴内容。".into(),
                    Some("client_init") => "网络组件未能启动，请重开桌宠。".into(),
                    Some("request_build") => "请求未能发出，请检查地址和密钥格式。".into(),
                    Some("dns") => "无法解析域名，请检查服务地址或代理。".into(),
                    Some("certificate") => "证书验证失败，请核对服务域名和系统时间。".into(),
                    Some("tls") => "加密连接失败，请检查服务地址和代理。".into(),
                    Some("refused") => "连接被拒绝，请检查代理或服务地址和端口。".into(),
                    Some("connect" | "offline") => {
                        "连接未建立，请检查服务地址、网络或代理。".into()
                    }
                    Some("no_response") => "没有收到有效响应，请稍后重试。".into(),
                    Some("key")
                        if self
                            .editor
                            .as_ref()
                            .map(|e| !e.typed_key && !credential(&e.value))
                            .unwrap_or_else(|| {
                                find(&self.router, &pid).is_some_and(|p| !credential(&p))
                            }) =>
                    {
                        "服务要求身份验证。请在 API 密钥框填入这家服务的密钥。".into()
                    }
                    Some("key") => "服务没有接受 API 密钥，请检查密钥和服务地址。".into(),
                    Some("env") => "没能读取已保存的密钥，请直接填入 API 密钥。".into(),
                    Some("stale") => "这家服务的设置已变化，请重新打开提供商或填入新密钥。".into(),
                    Some("timeout") => {
                        "获取模型列表超时了。可以重试，也可以直接填模型名保存。".into()
                    }
                    Some("format") => "服务返回的列表格式无法识别，可以直接填模型名保存。".into(),
                    Some("too_large") => "服务返回的列表过大，请直接填模型名保存。".into(),
                    Some("incomplete") => "模型列表没有接收完整。可以重试或手填模型名。".into(),
                    Some("redirect") => "服务要求跳转，请填入最终服务地址再获取。".into(),
                    Some("rejected") => "服务拒绝了列表请求，请检查地址或手填模型名。".into(),
                    Some("private") => "仅本机模式已开启，未连接外部服务。".into(),
                    Some("protected") => {
                        "当前 Windows 账户无法读取原密钥，请更新 API 密钥。".into()
                    }
                    Some("restricted") => {
                        "服务拒绝了读取列表的请求。可直接填模型名，试试能否聊天。".into()
                    }
                    Some("rate_limited") => {
                        "服务暂时限制了请求次数。稍后再获取，或先手填模型名保存。".into()
                    }
                    Some("service_error") => {
                        "服务暂时出错。稍后再获取列表，或先手填模型名保存。".into()
                    }
                    Some("unsupported") => {
                        "服务没有提供可用的模型列表。可直接填模型名保存。".into()
                    }
                    Some("legacy") => {
                        "原有密钥只供原模型使用。可直接填模型名，或更新密钥后再获取列表。".into()
                    }
                    Some("invalid") => "请检查服务类型和地址，修正后再获取模型。".into(),
                    Some("save_first") => "没有找到这家服务，请重新选择提供商。".into(),
                    _ => "暂时没拿到模型列表。可直接填模型名保存。".into(),
                };
                if self.editor.is_none() {
                    self.note = std::mem::take(&mut self.probe);
                }
            }
            Job::Test => {
                self.probe = match data["state"].as_str() {
                    Some("ready") => {
                        let models = rows(data, "models");
                        let loaded = models.iter().filter(|m| m["loaded"] == true).count();
                        format!(
                            "服务已响应，报告 {} 个模型，已加载 {loaded} 个。尚未测试对话。",
                            models.len()
                        )
                    }
                    Some("offline") => "本机服务未响应，请检查服务是否启动。".into(),
                    _ => "服务未提供可读取的模型列表。".into(),
                }
            }
            Job::Discover => {
                if let Some(e) = &self.editor {
                    self.discovery.load(&self.router, &e.value, data);
                    self.inspect(cx);
                }
            }
            Job::Inspect(name) => {
                if let Some(e) = &self.editor {
                    self.discovery.accept(&e.value, &name, data);
                    self.inspect(cx);
                }
            }
            Job::Merge(how) => {
                let mut config = data.clone();
                let router = &mut config["model_router"];
                if !router["models"].is_array() {
                    return Err("未读到最新模型设置，请重试。");
                }
                if matches!(how, Save::RemoveModel | Save::Prefer) {
                    let id = &self.target_model;
                    let item = linked_model(router, id).ok_or("模型已移除，请刷新列表。")?;
                    if Some(item) != linked_model(&self.router, id) {
                        return Err("模型已更改，请刷新后重试。");
                    }
                    if matches!(how, Save::RemoveModel) {
                        crate::models::remove_model(router, id);
                    } else {
                        if !text_ready(item) {
                            return Err("这个模型未启用文字对话。");
                        }
                        if let Some(note) = crate::models::policy_note(router, item) {
                            return Err(note);
                        }
                        router["default_choice"]["model"] = json!(id);
                    }
                } else {
                    let e = self.editor.as_ref().ok_or("请重新选择提供商。")?;
                    let name = e.model.trim();
                    let catalog_facts = self
                        .catalog
                        .iter()
                        .any(|n| n == name)
                        .then(|| &self.reports[name]);
                    e.merge_with_catalog(router, matches!(how, Save::Delete), catalog_facts)?;
                    // Only rows actually listed in this still-current form are refreshed.
                    // A name-only row intentionally clears facts from the previous listing.
                    if let Some(models) = router["models"].as_array_mut() {
                        for m in models.iter_mut().filter(|m| m["provider_id"] == e.value.id) {
                            let id = m["model"].as_str().unwrap_or_default();
                            if self.catalog.iter().any(|n| n == id) {
                                let facts = &self.reports[id];
                                crate::models::apply_catalog(m, facts);
                            }
                        }
                    }
                    if matches!(how, Save::Auto) {
                        if e.model_free {
                            for m in &mut self.discovery.models {
                                m["billing"] = json!("free");
                            }
                        }
                        self.discovery.append(&e.value, router)?;
                    }
                }
                let tag = self.begin(Job::Write(how), cx);
                cx.save_config(&tag, config);
            }
            Job::Write(how) => {
                self.note = match how {
                    Save::Auto => format!(
                        "已保存，为 {} 个本机模型配置了可用能力。",
                        self.discovery.models.len()
                    ),
                    Save::Delete => "已移除提供商。".into(),
                    Save::RemoveModel => "已从列表删除，电脑上的模型文件未改动。".into(),
                    Save::Prefer => "已切换默认文字模型。".into(),
                    Save::Plain => {
                        let saved = self.editor.as_ref().and_then(|e| {
                            rows(&data["model_router"], "models")
                                .iter()
                                .find(|m| m["provider_id"] == e.value.id && m["model"] == e.model)
                        });
                        if let Some(m) = saved {
                            let r = &data["model_router"];
                            if !text_ready(m) || crate::models::policy_note(r, m).is_some() {
                                format!("已保存。{}。", routing_note(r, m))
                            } else {
                                "已保存文字模型。".into()
                            }
                        } else {
                            "已保存提供商。".into()
                        }
                    }
                };
                if matches!(how, Save::Auto) {
                    self.warning = self.discovery.warnings.join(" ");
                }
                if let Some(e) = &self.editor {
                    self.drafts.remove(&e.value.id);
                    if !matches!(how, Save::Delete) {
                        self.tree.reveal(&e.value.id);
                    }
                }
                self.editor = None;
                self.question = false;
                self.discovery = Discovery::default();
                cx.clear_form();
                if data["model_router"]["models"].is_array() {
                    self.router = data["model_router"].clone();
                } else {
                    self.read(cx, String::new());
                }
            }
        }
        Ok(())
    }

    fn edited(&mut self, key: &str, cx: &mut Ctx) {
        let presets = if matches!(key, "provider_base" | "provider_protocol") {
            self.active_presets().to_vec()
        } else {
            Vec::new()
        };
        let Some(e) = &mut self.editor else { return };
        match key {
            "provider_name" => e.value.name = cx.get(key).trim().into(),
            "provider_model" => {
                let was_empty = e.model.is_empty();
                let was_listed = self.catalog.contains(&e.model);
                e.model = cx.get(key).trim().into();
                if was_empty != e.model.is_empty() || was_listed != self.catalog.contains(&e.model)
                {
                    cx.redraw();
                }
            }
            "provider_secret" => {
                let was_edited = e.typed_key;
                let stale =
                    !self.catalog.is_empty() || !self.probe.is_empty() || !self.warning.is_empty();
                self.probe.clear();
                self.catalog.clear();
                self.reports = Value::Null;
                self.warning.clear();
                e.restore_saved_key();
                e.typed_key = !cx.get(key).trim().is_empty();
                if stale || was_edited != e.typed_key {
                    cx.redraw();
                }
            }
            "provider_base" | "provider_protocol" => {
                let had_saved_key = credential(&e.value);
                let had_catalog =
                    !self.catalog.is_empty() || !self.probe.is_empty() || !self.warning.is_empty();
                let was_local = e.loopback();
                let was_moved = e.moved();
                // An untouched control can still display its initial value.
                // Never reset it from an absent entry in the form cache.
                let old_preset = e.current_preset(&presets).map(|p| p.id.clone());
                let (proto, base) = if key == "provider_protocol" {
                    match e.choose_service(cx, &cx.get(key), &presets) {
                        Ok(target) => target,
                        Err(reason) => {
                            self.warning = reason.into();
                            cx.reset(key);
                            return;
                        }
                    }
                } else {
                    let base = cx.get(key).trim().to_owned();
                    let matched =
                        preset_for_base(&presets, &e.value.protocol, &base).map(|p| p.id.as_str());
                    let keep_blank_base_preset = matched.is_none()
                        && e.active_preset.as_deref().is_some_and(|id| {
                            presets.iter().find(|p| p.id == id).is_some_and(|p| {
                                p.base.is_empty() && p.protocol == e.value.protocol
                            })
                        });
                    let next_preset: Option<String> = if keep_blank_base_preset {
                        e.active_preset.clone()
                    } else {
                        matched.map(str::to_owned)
                    };
                    // A new unbound entry can be filled in either order. Once
                    // a key has a known service, stash it when leaving that service.
                    if e.queried || old_preset.is_some() || !e.draft_keys.is_empty() && !e.typed_key
                    {
                        let proto_now = e.value.protocol.clone();
                        if let Err(reason) =
                            e.swap_secret(cx, &proto_now, &base, next_preset.as_deref(), &presets)
                        {
                            self.warning = reason.into();
                            cx.set(key, &e.value.api_base);
                            return;
                        }
                    }
                    e.active_preset = next_preset;
                    (e.value.protocol.clone(), base)
                };
                let new_preset = e.current_preset(&presets).map(|p| p.id.clone());
                let changed = e.target(proto, base);
                if changed || old_preset != new_preset {
                    if key == "provider_base" && new_preset != old_preset {
                        cx.reset("provider_protocol");
                    }
                    self.probe.clear();
                    self.catalog.clear();
                    self.reports = Value::Null;
                    self.warning.clear();
                    if had_saved_key != credential(&e.value)
                        || had_catalog
                        || was_local != e.loopback()
                        || key == "provider_protocol"
                        || was_moved != e.moved()
                        || old_preset != new_preset
                    {
                        cx.redraw();
                    }
                }
            }
            _ => {}
        }
    }
    fn action(&mut self, key: &str, cx: &mut Ctx) {
        self.warning.clear();
        self.note.clear();
        if self.question {
            match key {
                "cancel" => {
                    self.question = false;
                    self.discovery = Discovery::default();
                }
                "auto" => self.list(cx, true),
                "keep" => self.merge(cx, Save::Plain),
                _ => return,
            }
            cx.redraw();
            return;
        }
        if let Some(e) = &mut self.editor {
            match key {
                "provider_protocol" | "provider_model" => self.edited(key, cx),
                "provider_switch" => {
                    let id = cx.get(key);
                    let next = find(&self.router, &id);
                    if id != e.value.id && (id.is_empty() || next.is_some()) && self.stash(cx) {
                        self.edit(cx, next);
                    }
                }
                "provider_advanced" => e.advanced = !e.advanced,
                "provider_model_free" => e.model_free = cx.checked(key),
                "provider_free" => e.free = Some(cx.checked(key)),
                "provider_clear" => {
                    e.removed_saved_key = true;
                    e.typed_key = false;
                    e.clear_key();
                    cx.reset("provider_secret");
                    self.probe.clear();
                    self.catalog.clear();
                    self.reports = Value::Null;
                }
                "test" => {
                    // A lookup does not commit, replace or normalize the form.
                    // Only the protected credential is included in owner IPC.
                    let mut draft = e.clone();
                    if let Err(reason) = draft.prepare(cx) {
                        self.warning = reason.into();
                    } else {
                        e.queried = true;
                        self.fetch_catalog(cx, &draft.value.id, "", Some(&draft.value));
                    }
                }
                "save" => {
                    if let Err(reason) = e.prepare(cx) {
                        self.warning = reason.into();
                    } else if e.model.is_empty()
                        && e.moved()
                        && local(&e.value)
                        && linked(&self.router, &e.value.id) == 0
                    {
                        self.question = true;
                    } else {
                        self.merge(cx, Save::Plain);
                    }
                }
                "remove" => cx.confirm(
                    "remove_provider",
                    "删除提供商？",
                    "只移除这个服务的连接设置。",
                ),
                "back" => {
                    if self.stash(cx) {
                        self.read(cx, String::new());
                    }
                }
                "discard" => {
                    self.editor = None;
                    self.catalog.clear();
                    self.reports = Value::Null;
                    cx.clear_form();
                    self.read(cx, String::new());
                }
                "models" => {
                    if self.stash(cx) {
                        cx.go("models", "");
                    }
                }
                _ => return,
            }
        } else {
            match key {
                _ if self.tree.fold(key) => {}
                "add" => self.edit(cx, None),
                "reload" => self.read(cx, String::new()),
                "models" => cx.go("models", ""),
                _ => {
                    if let Some(id) = key
                        .strip_prefix("edit_")
                        .or_else(|| key.strip_prefix("add_model_"))
                    {
                        if let Some(p) = find(&self.router, id) {
                            self.edit(cx, Some(p));
                            if key.starts_with("add_model_") {
                                cx.focus("provider_model");
                            }
                        }
                    } else if let Some(id) = key.strip_prefix("remove_provider_") {
                        if let Some(p) = find(&self.router, id) {
                            if linked(&self.router, id) > 0 {
                                self.warning =
                                    "请先删除下方的关联模型，或点「模型信息」切换它的提供商。"
                                        .into();
                            } else {
                                self.editor =
                                    Some(Editor::with_presets(Some(p), self.active_presets()));
                                self.merge(cx, Save::Delete);
                            }
                        }
                    } else if let Some(id) = key
                        .strip_prefix("info_")
                        .or_else(|| key.strip_prefix("details_"))
                    {
                        cx.go("models", &format!("pick:{id}"));
                    } else if let Some(id) = key.strip_prefix("test_") {
                        if let Some(m) = linked_model(&self.router, id) {
                            let pid = m["provider_id"].as_str().unwrap_or_default().to_string();
                            let model = m["model"].as_str().unwrap_or_default().to_string();
                            self.fetch_catalog(cx, &pid, &model, None);
                        }
                    } else if let Some(id) = key
                        .strip_prefix("drop_")
                        .or_else(|| key.strip_prefix("prefer_"))
                        .or_else(|| key.strip_prefix("choose.model."))
                    {
                        self.target_model = id.to_owned();
                        self.merge(
                            cx,
                            if key.starts_with("drop_") {
                                Save::RemoveModel
                            } else {
                                Save::Prefer
                            },
                        );
                    }
                }
            }
        }
        cx.redraw();
    }
}

impl Page for Screen {
    fn render(&self, ui: &mut Ui) {
        if !self.note.is_empty() {
            ui.text(&self.note);
        }
        if !self.warning.is_empty() {
            ui.warn(&self.warning);
        }
        if let Some(job) = self.job.as_ref().filter(|_| !self.fetching()) {
            ui.progress(match job {
                Job::Read(_) => "正在读取提供商…",
                Job::Catalog(_, _) => "正在获取模型列表…",
                Job::Test => "正在读取本机模型列表…",
                Job::Discover | Job::Inspect(_) => "正在核对已加载的本机模型和支持的能力…",
                Job::Merge(_) | Job::Write(_) => "正在保存提供商…",
            });
            if matches!(
                job,
                Job::Test | Job::Catalog(_, _) | Job::Discover | Job::Inspect(_)
            ) {
                ui.button("stop", "取消检测");
            }
            return;
        }
        if let Some(e) = &self.editor {
            let p = &e.value;
            if self.question {
                ui.heading("你还没有配置模型能力");
                ui.text(&format!("{} 还没有可用的文字模型。", p.name));
                ui.muted("自动配置只使用已加载的本机模型，保留现有顺序和关闭的选项。也可以先保存连接，稍后再选。");
                ui.actions(&[
                    ("cancel", "取消"),
                    ("auto", "自动配置"),
                    ("keep", "仍然保存"),
                ]);
                return;
            }
            let current = if e.original.is_some() {
                p.id.as_str()
            } else {
                ""
            };
            if !rows(&self.router, "providers").is_empty() {
                let mut providers = vec![(String::new(), "+ 新增提供商".to_owned())];
                for row in rows(&self.router, "providers") {
                    if let Ok(other) = serde_json::from_value::<Provider>(row.clone()) {
                        providers.push((
                            other.id.clone(),
                            crate::model_tree::caption(&self.router, row),
                        ));
                    }
                }
                let items = providers
                    .iter()
                    .map(|(id, label)| (id.as_str(), label.as_str()))
                    .collect::<Vec<_>>();
                ui.select("provider_switch", "切换提供商", current, &items);
            } else {
                ui.heading("添加提供商");
            }
            let presets = self.active_presets();
            let preset_entries: Vec<(String, &str)> = presets
                .iter()
                .map(|t| (format!("{PRESET_KEY_PREFIX}{}", t.id), t.label.as_str()))
                .collect();
            let mut items = vec![
                ("openai_chat", "自定义 · OpenAI 兼容"),
                ("ollama_chat", "自定义 · Ollama"),
                ("openai_responses", "自定义 · OpenAI Responses"),
                ("anthropic_messages", "自定义 · Anthropic"),
            ];
            if !items.iter().any(|(k, _)| *k == p.protocol) {
                items.push((p.protocol.as_str(), p.protocol.as_str()));
            }
            items.extend(preset_entries.iter().map(|(k, l)| (k.as_str(), *l)));
            let current_preset = e.current_preset(presets);
            let selected_key = current_preset.map(|t| format!("{PRESET_KEY_PREFIX}{}", t.id));
            let selected = selected_key.as_deref().unwrap_or(p.protocol.as_str());
            ui.select("provider_protocol", "服务类型", selected, &items);
            if let Some(preset) = current_preset {
                if !preset.note.is_empty() {
                    ui.muted(&preset.note);
                } else if !preset.requires_key {
                    ui.muted("本地服务无需填写 API 密钥。");
                }
            }
            ui.input("provider_base", "服务地址", &p.api_base);
            ui.password("provider_secret", "API 密钥", "");
            if direct(p) {
                let options = self.catalog.iter().map(String::as_str).collect::<Vec<_>>();
                ui.combo("provider_model", "模型", &e.model, &options);
                ui.check("provider_model_free", "这个模型免费", e.model_free);
                if !e.model.is_empty()
                    && !e.local_inference(&e.model)
                    && self.router["local_only"] == true
                {
                    ui.warn("已设置仅本机。可先保存，外部服务不会收到对话。");
                }
            }
            let save = if e.model.is_empty() {
                "保存提供商"
            } else if self.catalog.contains(&e.model) {
                "+ 添加模型"
            } else {
                "保存模型"
            };
            let fetch = if self.fetching() {
                ("stop", "取消获取")
            } else {
                ("test", "获取模型")
            };
            ui.toolbar(&[("back", "返回列表")], &[fetch, ("save", save)]);
            if self.fetching() {
                ui.progress("正在获取模型列表…");
            } else if !self.probe.is_empty() {
                ui.text(&self.probe);
            }
            if direct(p)
                && !e.model.is_empty()
                && !e.model_free
                && !e.local_inference(&e.model)
                && (e.free.unwrap_or(self.router["free_mode"] == true)
                    || self.router["default_choice"]["free_mode"] == true)
            {
                if e.free == Some(true) {
                    ui.warn("当前仅用免费模型。付费模型可保存，关闭「仅免费」后可用。");
                } else {
                    ui.muted("保存付费模型时会自动关闭「仅免费」开关。");
                }
            }
            let n = linked(&self.router, &p.id);
            if n > 0
                && e.original
                    .as_ref()
                    .is_some_and(|old| !same_target(old, &p.protocol, &p.api_base))
            {
                ui.warn(&format!("新地址将用于 {n} 个关联模型，默认按付费处理。"));
            }
            let show_rule = self.router["free_mode"] == true || e.free.is_some();
            if show_rule || e.advanced {
                ui.check(
                    "provider_free",
                    "仅免费（所有服务）",
                    e.free.unwrap_or(self.router["free_mode"] == true),
                );
            }
            ui.actions(&[
                (
                    "provider_advanced",
                    if e.advanced {
                        "收起更多选项"
                    } else {
                        "更多选项"
                    },
                ),
                ("discard", "放弃编辑"),
            ]);
            if e.advanced {
                ui.input("provider_name", "服务备注", &p.name);
                if credential(p) || e.typed_key {
                    ui.button("provider_clear", "清除密钥");
                }
            }
            return;
        }
        if !self.router["models"].is_array() {
            ui.button("reload", "重新读取");
            return;
        }
        ui.toolbar(
            &[("add", "+ 添加提供商")],
            &[("models", "模型顺序与费用"), ("reload", "刷新")],
        );
        use crate::ui::TreeRole;
        let current = self.router["default_choice"]["model"]
            .as_str()
            .unwrap_or("");
        let groups = self.tree.groups(&self.router, current, true, |_| true);
        if groups.is_empty() {
            ui.text("还没有连接。添加提供商，填好服务地址和模型名就能试着聊天。");
            return;
        }
        for group in groups {
            let pid = group.id;
            let service = find(&self.router, pid);
            let n = group.models.len();
            let edit = format!("edit_{pid}");
            let add = format!("add_model_{pid}");
            let delete = format!("remove_provider_{pid}");
            let mut actions = Vec::new();
            let mut title = group.title.clone();
            let detail = if let Some(p) = &service {
                actions.push((edit.as_str(), "编辑"));
                if direct(p) {
                    actions.push((add.as_str(), "+ 模型"));
                }
                if n == 0 {
                    actions.push((delete.as_str(), "删除"));
                }
                if self.drafts.contains_key(pid) {
                    title.push_str(" · 有草稿");
                }
                matched_preset(self.active_presets(), p)
                    .map(|t| t.label.as_str())
                    .unwrap_or_else(|| {
                        PROTOCOLS
                            .iter()
                            .find(|(k, _)| *k == p.protocol)
                            .map_or(p.protocol.as_str(), |x| x.1)
                    })
            } else {
                "旧模型仍可从「模型信息」选择提供商"
            };
            let status = if !group.open && group.contains(current) {
                format!("含默认模型 · {n} 个")
            } else {
                format!("{n} 个模型")
            };
            ui.tree_entry(
                &group.key(),
                TreeRole::Provider(group.open),
                &title,
                detail,
                &status,
                &actions,
            );
            if !group.open {
                continue;
            }
            if n == 0 {
                ui.muted("尚未添加模型。");
            }
            for model in group.models {
                let Some(id) = model["id"].as_str() else {
                    continue;
                };
                let name = model["model"].as_str().unwrap_or_default();
                let info = format!("info_{id}");
                let test = format!("test_{id}");
                let remove = format!("drop_{id}");
                let pick = format!("prefer_{id}");
                let selectable =
                    text_ready(model) && crate::models::policy_note(&self.router, model).is_none();
                let selected =
                    selectable && (current == id || rows(&self.router, "models").len() == 1);
                let key = if selectable && !selected {
                    format!("choose.model.{id}")
                } else {
                    format!("details_{id}")
                };
                let mut actions = vec![(info.as_str(), "模型信息")];
                if selectable && !selected {
                    actions.push((&pick, "用它聊天"));
                }
                if service.as_ref().is_some_and(direct) {
                    actions.push((&test, "检测"));
                }
                actions.push((&remove, "删除模型"));
                ui.tree_entry(
                    &key,
                    TreeRole::Model(selected),
                    name,
                    &routing_note(&self.router, model),
                    crate::models::fee_label(model),
                    &actions,
                );
            }
        }
    }

    fn on(&mut self, event: &Event, cx: &mut Ctx) {
        // Keep the editor usable while the list is in flight. Invalidate the
        // old tag before changing the destination, saving or leaving the form.
        if self.fetching()
            && (matches!(event, Event::Open(target) if !target.is_empty())
                || matches!(event,
            Event::Action(k) | Event::Edited(k) if matches!(k.as_str(),
                "provider_base" | "provider_protocol" | "provider_secret" |
                "provider_clear" | "provider_switch" | "save" | "back" |
                "discard" | "remove" | "models")))
        {
            self.seq += 1;
            self.job = None;
            cx.redraw();
        }
        match event {
            Event::Open(target) if self.job.is_none() => {
                if !self.presets_requested {
                    self.presets_requested = true;
                    cx.request(PRESETS_TAG, PanelCommand::ListProviderPresets);
                }
                if self.editor.is_none() || (!target.is_empty() && self.stash(cx)) {
                    self.read(cx, target.clone());
                }
            }
            Event::Reply(tag, result) if tag == PRESETS_TAG => match result {
                Ok(data) => {
                    let parsed = parse_presets(data);
                    if !parsed.is_empty() {
                        self.presets = parsed;
                        if let Some(e) = &mut self.editor {
                            if e.active_preset.is_none() {
                                e.active_preset =
                                    matched_preset(&self.presets, &e.value).map(|p| p.id.clone());
                            }
                        }
                        cx.redraw();
                    }
                }
                Err(_) => {
                    self.presets_requested = false;
                }
            },
            Event::Reply(tag, result) if tag == &self.tag() => {
                if let Some(job) = self.job.take() {
                    if let Err(reason) = self.reply(job, result, cx) {
                        self.warning = reason.into();
                    }
                    cx.redraw();
                }
            }
            Event::Action(key)
                if key == "stop"
                    && matches!(
                        self.job,
                        Some(Job::Test | Job::Catalog(_, _) | Job::Discover | Job::Inspect(_))
                    ) =>
            {
                self.seq += 1;
                self.job = None;
                self.discovery = Discovery::default();
                self.note = "已停止检测。".into();
                cx.redraw();
            }
            Event::Action(key) if self.job.is_none() || self.fetching() => self.action(key, cx),
            Event::Edited(key) if (self.job.is_none() || self.fetching()) && !self.question => {
                self.edited(key, cx)
            }
            Event::Confirm(key, true)
                if key == "remove_provider" && self.job.is_none() && self.editor.is_some() =>
            {
                self.merge(cx, Save::Delete)
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::Effect;

    fn local_service() -> Provider {
        Provider {
            id: "p".into(),
            name: "测试连接".into(),
            api_base: "http://127.0.0.1:8085/v1".into(),
            protocol: "openai_chat".into(),
            key_env: String::new(),
            sealed_key: String::new(),
            legacy_model: String::new(),
        }
    }
    fn initial() -> Value {
        json!({"model_router":{"providers":[],"models":[]},"unrelated":"preserve"})
    }
    fn reply(page: &mut Screen, cx: &mut Ctx, value: Value) {
        let key = page.tag();
        page.on(&Event::Reply(key, Ok(value)), cx);
    }
    fn click(page: &mut Screen, cx: &mut Ctx, button: &str) {
        page.on(&Event::Action(button.into()), cx);
    }
    fn enter(page: &mut Screen, cx: &mut Ctx, key: &str, text: &str) {
        cx.set(key, text);
        page.on(&Event::Edited(key.into()), cx);
    }

    #[cfg(windows)]
    #[test]
    fn offline_templates_preserve_drafts_without_provisioning_or_probing() {
        let mut page = Screen::default();
        let mut cx = Ctx::default();
        page.router = initial()["model_router"].clone();
        page.edit(&mut cx, None);
        enter(&mut page, &mut cx, "provider_secret", "fixture-first");
        let choose = |page: &mut Screen, cx: &mut Ctx, i: usize| {
            cx.set("provider_protocol", TEMPLATES[i].base);
            click(page, cx, "provider_protocol");
        };
        choose(&mut page, &mut cx, 0);
        let choices = |page: &Screen| {
            let mut ui = Ui::default();
            page.render(&mut ui);
            ui.rows
                .into_iter()
                .find_map(|node| match node {
                    crate::ui::Node::Select(key, label, _, values, true)
                        if key == "provider_model" =>
                    {
                        assert_eq!(label, "模型");
                        Some(values.into_iter().map(|(name, _)| name).collect::<Vec<_>>())
                    }
                    _ => None,
                })
                .expect("editable model field")
        };
        assert!(choices(&page).is_empty());
        assert!(cx.get("provider_model").is_empty());
        assert_eq!(cx.get("provider_secret"), "fixture-first");
        assert!(cx.effects.is_empty());
        cx.set("provider_model", "deepseek-flash");
        click(&mut page, &mut cx, "provider_model");
        for reason in [
            "timeout",
            "key",
            "refused",
            "tls",
            "certificate",
            "format",
            "available",
        ] {
            click(&mut page, &mut cx, "test");
            assert!(page.fetching());
            reply(&mut page, &mut cx, json!({"state":reason, "names":[]}));
            assert!(choices(&page).is_empty());
            assert_eq!(cx.get("provider_model"), "deepseek-flash");
            assert_eq!(cx.get("provider_secret"), "fixture-first");
        }
        click(&mut page, &mut cx, "test");
        enter(&mut page, &mut cx, "provider_model", "typed-while-loading");
        reply(
            &mut page,
            &mut cx,
            json!({"state":"available","names":["from-service"]}),
        );
        assert_eq!(choices(&page), ["from-service"]);
        assert_eq!(cx.get("provider_model"), "typed-while-loading");
        click(&mut page, &mut cx, "test");
        assert!(choices(&page).is_empty());
        reply(
            &mut page,
            &mut cx,
            json!({"state":"refused","names":["stale"]}),
        );
        assert!(choices(&page).is_empty());
        assert_eq!(cx.get("provider_model"), "typed-while-loading");
        click(&mut page, &mut cx, "test");
        let stale = page.tag();
        let count = cx.effects.len();
        choose(&mut page, &mut cx, 3);
        assert!(cx.get("provider_secret").is_empty());
        assert!(cx.get("provider_model").is_empty());
        page.on(
            &Event::Reply(stale, Ok(json!({"state":"available","names":["wrong"]}))),
            &mut cx,
        );
        assert!(choices(&page).is_empty());
        choose(&mut page, &mut cx, 0);
        assert_eq!(cx.get("provider_secret"), "fixture-first");
        assert_eq!(cx.get("provider_model"), "typed-while-loading");
        assert_eq!(cx.effects.len(), count);
        assert_eq!(page.router, initial()["model_router"]);
        assert!(template_at("https://api.deepseek.com.evil.invalid").is_none());
        assert!(template_at("https://api.deepseek.com@other.invalid").is_none());
        assert!(template_at("https://api.deepseek.com/v1/models/").is_some());
    }

    #[cfg(windows)]
    #[test]
    fn catalog_only_probes_the_draft_and_ignores_superseded_replies() {
        let mut page = Screen::default();
        let mut cx = Ctx::default();
        page.router = initial()["model_router"].clone();
        page.edit(&mut cx, None);
        enter(&mut page, &mut cx, "provider_secret", "fixture-first");
        enter(
            &mut page,
            &mut cx,
            "provider_base",
            "https://one.invalid/v1/",
        );
        click(&mut page, &mut cx, "test");
        let Some(Effect::Request(tag, PanelCommand::ModelRoute { request })) = cx.effects.last()
        else {
            panic!("expected one catalog request")
        };
        let first = tag.clone();
        assert_eq!(cx.effects.len(), 1);
        assert_eq!(request["action"], "provider_catalog");
        assert!(!request.to_string().contains("fixture-first"));
        let p: Provider = serde_json::from_value(request["draft"].clone()).unwrap();
        assert_eq!(p.api_base, "https://one.invalid/v1");
        assert!(p.open_api_key().is_ok_and(|v| v == "fixture-first"));

        enter(&mut page, &mut cx, "provider_secret", "fixture-next");
        enter(&mut page, &mut cx, "provider_model", "manual");
        for state in [
            "key",
            "timeout",
            "unsupported",
            "service_error",
            "format",
            "available",
        ] {
            click(&mut page, &mut cx, "test");
            page.on(
                &Event::Reply(
                    first.clone(),
                    Ok(json!({"state":"available","names":["old"]})),
                ),
                &mut cx,
            );
            assert!(page.fetching() && page.catalog.is_empty());
            reply(&mut page, &mut cx, json!({"state":state,"names":[]}));
            assert_eq!(cx.get("provider_model"), "manual");
            assert_eq!(cx.get("provider_secret"), "fixture-next");
            assert_eq!(cx.get("provider_base"), "https://one.invalid/v1/");
            assert_eq!(page.router, initial()["model_router"]);
        }
        click(&mut page, &mut cx, "test");
        reply(
            &mut page,
            &mut cx,
            json!({"state":"available","names":["new"]}),
        );
        cx.set("provider_model", "new");
        click(&mut page, &mut cx, "provider_model");
        assert_eq!(page.editor.as_ref().unwrap().model, "new");
        assert_eq!(cx.get("provider_model"), "new");
        assert!(cx.effects.iter().all(|e| matches!(e,
            Effect::Request(_, PanelCommand::ModelRoute { request }) if request["action"] == "provider_catalog"
        )));
    }

    #[cfg(windows)]
    #[test]
    fn custom_endpoint_and_vendor_drafts_do_not_exchange_credentials() {
        let mut page = Screen::default();
        let mut cx = Ctx::default();
        page.edit(&mut cx, None);
        let select = |page: &mut Screen, cx: &mut Ctx, value: &str| {
            cx.set("provider_protocol", value);
            click(page, cx, "provider_protocol");
        };
        select(&mut page, &mut cx, TEMPLATES[0].base);
        enter(&mut page, &mut cx, "provider_secret", "first-draft");
        select(&mut page, &mut cx, "openai_responses");
        assert!(cx.get("provider_base").is_empty() && cx.get("provider_secret").is_empty());
        enter(
            &mut page,
            &mut cx,
            "provider_base",
            "https://practice.invalid/v1",
        );
        enter(&mut page, &mut cx, "provider_secret", "custom-draft");
        click(&mut page, &mut cx, "test");
        enter(
            &mut page,
            &mut cx,
            "provider_base",
            "https://practice.invalid/v1/chat/completions",
        );
        assert!(cx.get("provider_secret") == "custom-draft");
        enter(
            &mut page,
            &mut cx,
            "provider_base",
            "https://another.invalid/v1",
        );
        assert!(cx.get("provider_secret").is_empty());
        enter(
            &mut page,
            &mut cx,
            "provider_base",
            "https://practice.invalid/v1",
        );
        assert!(cx.get("provider_secret") == "custom-draft");
        select(&mut page, &mut cx, TEMPLATES[0].base);
        assert_eq!(cx.get("provider_base"), TEMPLATES[0].base);
        assert!(cx.get("provider_secret") == "first-draft");
        select(&mut page, &mut cx, "openai_chat");
        assert_eq!(cx.get("provider_base"), "https://practice.invalid/v1");
        assert!(cx.get("provider_secret") == "custom-draft");
    }

    #[cfg(windows)]
    #[test]
    fn key_before_address_and_corrections_wait_for_explicit_save() {
        let mut page = Screen::default();
        let mut cx = Ctx::default();
        page.edit(&mut cx, None);
        enter(
            &mut page,
            &mut cx,
            "provider_secret",
            "synthetic-replacement",
        );
        enter(&mut page, &mut cx, "provider_base", "https://");
        click(&mut page, &mut cx, "save");
        assert!(page.job.is_none() && !page.warning.is_empty());
        enter(
            &mut page,
            &mut cx,
            "provider_base",
            "https://first.invalid/v1",
        );
        enter(&mut page, &mut cx, "provider_model", "shared");
        cx.set("provider_protocol", "openai_responses");
        click(&mut page, &mut cx, "provider_protocol");
        enter(
            &mut page,
            &mut cx,
            "provider_base",
            "https://second.invalid/v1",
        );
        cx.set("provider_model_free", "true");
        click(&mut page, &mut cx, "provider_model_free");
        assert!(page.warning.is_empty() && cx.effects.is_empty());
        assert!(!cx.get("provider_secret").is_empty());
        click(&mut page, &mut cx, "save");
        reply(&mut page, &mut cx, initial());
        let Some(Effect::Request(_, PanelCommand::SaveConfig { config_json })) = cx.effects.last()
        else {
            panic!("missing save")
        };
        assert!(!config_json.contains("synthetic-replacement"));
        let saved: Value = serde_json::from_str(config_json).unwrap();
        let r = &saved["model_router"];
        assert_eq!(r["models"][0]["uses"], json!(["chat", "tool_routing"]));
        assert_eq!(r["capability_order"]["tools"][0], r["models"][0]["id"]);
        let p: Provider = serde_json::from_value(r["providers"][0].clone()).unwrap();
        assert_eq!(p.api_base, "https://second.invalid/v1");
        assert_eq!(p.protocol, "openai_responses");
        assert!(p.open_api_key().is_ok_and(|v| v == "synthetic-replacement"));
        assert_eq!(r["models"][0]["billing"], "free");
    }

    #[cfg(windows)]
    #[test]
    fn replacement_is_scoped_to_editor_and_discard_drops_it() {
        let mut page = Screen::default();
        let mut cx = Ctx::default();
        let mut a = local_service();
        a.key_env = "OLD_ENV".into();
        let mut b = a.clone();
        b.id = "second".into();
        b.key_env = "OTHER_ENV".into();
        page.edit(&mut cx, Some(a.clone()));
        enter(&mut page, &mut cx, "provider_secret", "only-a");
        assert!(page.stash(&mut cx));
        assert!(cx.get("provider_secret").is_empty());
        assert!(page.drafts[&a.id].value.sealed_key.starts_with("dpapi1:"));
        page.edit(&mut cx, Some(b));
        assert!(cx.get("provider_secret").is_empty());
        assert!(page.stash(&mut cx));
        page.edit(&mut cx, Some(a.clone()));
        assert!(cx.get("provider_secret") == "only-a");
        enter(
            &mut page,
            &mut cx,
            "provider_base",
            "https://other.invalid/v1",
        );
        let e = page.editor.as_mut().unwrap();
        e.prepare(&mut cx).unwrap();
        assert!(e.value.key_env.is_empty() && e.value.open_api_key().is_ok_and(|v| v == "only-a"));
        click(&mut page, &mut cx, "discard");
        reply(&mut page, &mut cx, initial());
        page.edit(&mut cx, Some(a));
        assert!(cx.get("provider_secret").is_empty());
        assert_eq!(page.editor.as_ref().unwrap().value.key_env, "OLD_ENV");
    }

    #[test]
    fn returning_to_original_target_restores_only_uncleared_reference() {
        let mut p = local_service();
        p.key_env = "OLD_ENV".into();
        let mut page = Screen::default();
        let mut cx = Ctx::default();
        page.edit(&mut cx, Some(p.clone()));
        enter(
            &mut page,
            &mut cx,
            "provider_base",
            "https://different.invalid/v1",
        );
        assert!(!credential(&page.editor.as_ref().unwrap().value));
        enter(&mut page, &mut cx, "provider_base", &p.api_base);
        assert_eq!(page.editor.as_ref().unwrap().value.key_env, "OLD_ENV");
        click(&mut page, &mut cx, "provider_clear");
        enter(
            &mut page,
            &mut cx,
            "provider_base",
            "https://different.invalid/v1",
        );
        enter(&mut page, &mut cx, "provider_base", &p.api_base);
        assert!(!credential(&page.editor.as_ref().unwrap().value));
        enter(
            &mut page,
            &mut cx,
            "provider_base",
            "https://final.invalid/v1",
        );
        let e = page.editor.as_mut().unwrap();
        e.prepare(&mut cx).unwrap();
        assert!(e.value.key_env.is_empty());
        assert!(cx.effects.is_empty());
    }
    fn add() -> (Screen, Ctx) {
        let mut page = Screen::default();
        let mut cx = Ctx::default();
        page.on(&Event::Open(String::new()), &mut cx);
        reply(&mut page, &mut cx, initial());
        click(&mut page, &mut cx, "add");
        for (k, v) in [
            ("provider_name", "测试连接"),
            ("provider_base", "http://127.0.0.1:8085/v1"),
        ] {
            cx.set(k, v);
            page.on(&Event::Edited(k.into()), &mut cx);
        }
        click(&mut page, &mut cx, "save");
        assert!(page.question);
        (page, cx)
    }

    #[test]
    fn cancel_or_keep_preserves_draft_and_does_not_make_models() {
        let (mut page, mut cx) = add();
        click(&mut page, &mut cx, "cancel");
        assert!(!page.question);
        assert_eq!(page.editor.as_ref().unwrap().value.name, "测试连接");
        click(&mut page, &mut cx, "save");
        click(&mut page, &mut cx, "keep");
        reply(&mut page, &mut cx, initial());
        let Some(Effect::Request(_, PanelCommand::SaveConfig { config_json })) = cx.effects.last()
        else {
            panic!("missing save")
        };
        let saved: Value = serde_json::from_str(config_json).unwrap();
        assert_eq!(saved["unrelated"], "preserve");
        assert_eq!(saved["model_router"]["models"], json!([]));
        assert_eq!(saved["model_router"]["providers"][0]["name"], "测试连接");
        let id = saved["model_router"]["providers"][0]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        reply(&mut page, &mut cx, saved);
        click(&mut page, &mut cx, &format!("edit_{id}"));
        click(&mut page, &mut cx, "save");
        assert!(!page.question);
        assert!(matches!(page.job, Some(Job::Merge(Save::Plain))));
    }

    #[test]
    fn automatic_configuration_stages_only_verified_loaded_local_models() {
        let (mut page, mut cx) = add();
        click(&mut page, &mut cx, "auto");
        let stale = page.tag();
        click(&mut page, &mut cx, "stop");
        click(&mut page, &mut cx, "auto");
        page.on(
            &Event::Reply(stale, Ok(json!({"state":"offline"}))),
            &mut cx,
        );
        assert!(matches!(page.job, Some(Job::Discover)));
        reply(
            &mut page,
            &mut cx,
            json!({"state":"ready","models":[
                {"model":"sleeping","loaded":false},{"model":"cloud-only","loaded":true},
                {"model":"unknown","loaded":true},{"model":"local-text","loaded":true},{"model":"local-image","loaded":true}
            ]}),
        );
        reply(
            &mut page,
            &mut cx,
            json!({"reported":null,"source":"fallback"}),
        );
        for state in ["unsupported", "supported"] {
            reply(
                &mut page,
                &mut cx,
                json!({"reported":262144,"source":"runtime","detection":{"vision":state,"hearing":"unknown","video":"unsupported"}}),
            );
        }
        assert!(matches!(page.job, Some(Job::Merge(Save::Auto))));
        reply(&mut page, &mut cx, initial());
        let Some(Effect::Request(_, PanelCommand::SaveConfig { config_json })) = cx.effects.last()
        else {
            panic!("missing save")
        };
        let saved: Value = serde_json::from_str(config_json).unwrap();
        let rows = saved["model_router"]["models"].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["model"], "local-text");
        assert_eq!(rows[1]["context_window"], 262144);
        assert_eq!(rows[1]["model"], "local-image");
        assert!(rows[1]["uses"]
            .as_array()
            .unwrap()
            .contains(&json!("vision")));
        assert!(!rows[0]["uses"]
            .as_array()
            .unwrap()
            .contains(&json!("vision")));
    }

    #[test]
    fn cannot_reactivate_disabled_model_using_strata_alias() {
        let mut search = Discovery::default();
        let old = json!({"models":[{
            "id":"existing","provider_id":"other","protocol":"openai_chat",
            "api_base":"http://127.0.0.1:8085","model":"untouched",
            "authorized":false,"uses":["chat"]
        }]});
        search.load(
            &old,
            &local_service(),
            &json!({"state":"ready","models":[
                {"model":"untouched","loaded":true}
            ]}),
        );
        assert!(search.names.is_empty());
    }

    #[test]
    fn moved_account_drops_credentials_and_cannot_clobber_another_account() {
        let mut a = local_service();
        a.api_base = "https://a.example/v1".into();
        a.key_env = "FIRST_ACCOUNT".into();
        let mut b = a.clone();
        b.id = "q".into();
        b.key_env = "SECOND_ACCOUNT".into();
        let router = json!({"providers":[a,b],"models":[
            {"id":"first","provider_id":"p","uses":["chat"],"key_env":"FIRST_ACCOUNT","authorized":true,"billing":"free"},
            {"id":"second","provider_id":"q","uses":["chat"],"key_env":"SECOND_ACCOUNT","authorized":true}
        ]});
        let mut e = Editor::new(Some(a));
        e.target("openai_chat".into(), "https://new.example/v1".into());
        assert!(e.value.key_env.is_empty());
        let mut merged = router.clone();
        e.merge(&mut merged, false).unwrap();
        assert_eq!(merged["models"][0]["authorized"], true);
        assert_eq!(merged["models"][0]["billing"], "pay_as_you_go");
        assert_eq!(merged["models"][0]["key_env"], "");
        assert_eq!(merged["models"][1], router["models"][1]);
        assert_eq!(merged["providers"][1], router["providers"][1]);
        assert!(e.merge(&mut merged, false).is_err());
    }

    #[test]
    fn local_discovery_and_cloud_vision_model_creation_use_frictionless_defaults() {
        let ollama = Provider {
            id: "ollama".into(),
            name: "Ollama".into(),
            api_base: "http://127.0.0.1:11434".into(),
            protocol: "ollama_chat".into(),
            key_env: String::new(),
            sealed_key: String::new(),
            legacy_model: String::new(),
        };
        let discovered = new_local(
            &ollama,
            "qwen3.5:4b",
            &json!({"reported":32768,"source":"runtime","detection":{"vision":"supported"}}),
        )
        .unwrap();
        assert_eq!(discovered["billing"], "local");
        assert_eq!(discovered["allow_load"], true);
        assert!(discovered["uses"]
            .as_array()
            .unwrap()
            .contains(&json!("vision")));

        let mut cloud = local_service();
        cloud.id = "cloud".into();
        cloud.api_base = "https://api.example.invalid/v1".into();
        let mut e = Editor::new(Some(cloud));
        e.model = "gpt-vision".into();
        let mut router = json!({"free_mode":true,"providers":[e.value.clone()],"models":[]});
        e.merge_with_catalog(
            &mut router,
            false,
            Some(&json!({"vision":true,"context_window":128000})),
        )
        .unwrap();
        assert_eq!(router["free_mode"], false);
        assert_eq!(router["models"][0]["billing"], "pay_as_you_go");
        assert!(router["models"][0]["uses"]
            .as_array()
            .unwrap()
            .contains(&json!("vision")));
        assert!(router["capability_order"]["vision"]
            .as_array()
            .unwrap()
            .contains(&router["models"][0]["id"]));
    }

    #[cfg(windows)]
    #[test]
    fn list_provider_presets_loads_all_builtin_vendors_and_preserves_secret_isolation() {
        let mut page = Screen::default();
        let mut cx = Ctx::default();
        page.on(&Event::Open(String::new()), &mut cx);
        assert!(cx.effects.iter().any(|e| matches!(
            e,
            Effect::Request(tag, PanelCommand::ListProviderPresets) if tag == PRESETS_TAG
        )));
        assert!(cx
            .effects
            .iter()
            .any(|e| matches!(e, Effect::Request(_, PanelCommand::GetConfig))));

        // Deliver presets while GetConfig is still in flight; job stays intact.
        let builtin = meapet_config::builtin_provider_presets();
        assert_eq!(builtin.len(), 22);
        page.on(
            &Event::Reply(PRESETS_TAG.into(), Ok(json!({ "presets": builtin }))),
            &mut cx,
        );
        assert_eq!(page.presets.len(), 22);
        reply(
            &mut page,
            &mut cx,
            json!({
                "model_router": {
                    "providers": [
                        {
                            "id": "p-zhipu",
                            "name": "我的智谱",
                            "protocol": "openai_chat",
                            "api_base": "https://open.bigmodel.cn/api/paas/v4",
                            "key_env": "",
                            "sealed_key": "",
                            "legacy_model": ""
                        }
                    ],
                    "models": []
                }
            }),
        );

        // Tree view displays the friendly vendor name from the loaded presets.
        let mut list_ui = Ui::default();
        page.render(&mut list_ui);
        assert!(list_ui.rows.iter().any(|node| matches!(
            node,
            crate::ui::Node::TreeEntry(_, _, _, detail, _, _) if detail == "智谱 GLM"
        )));

        // Open editor for new provider: all 22 presets are listed alongside 4 custom protocols.
        page.edit(&mut cx, None);
        let mut editor_ui = Ui::default();
        page.render(&mut editor_ui);
        let service_options = editor_ui
            .rows
            .iter()
            .find_map(|node| match node {
                crate::ui::Node::Select(key, _, _, opts, false) if key == "provider_protocol" => {
                    Some(opts.clone())
                }
                _ => None,
            })
            .expect("provider_protocol select");
        assert_eq!(service_options.len(), 4 + 22);
        assert!(service_options
            .iter()
            .any(|(k, label)| k == "preset:anthropic" && label == "Anthropic Claude"));
        assert!(service_options
            .iter()
            .any(|(k, label)| k == "preset:azure" && label == "Azure OpenAI"));

        // Selecting Anthropic sets anthropic_messages + api_base, never auto-populates models.
        cx.set("provider_protocol", "preset:anthropic");
        click(&mut page, &mut cx, "provider_protocol");
        let e = page.editor.as_ref().unwrap();
        assert_eq!(e.value.protocol, "anthropic_messages");
        assert_eq!(e.value.api_base, "https://api.anthropic.com/v1");
        assert!(e.model.is_empty() && page.catalog.is_empty());
        enter(&mut page, &mut cx, "provider_secret", "anthropic-key");

        // Switching to Ollama clears typed secret, sets ollama_chat, and shows preset note.
        cx.set("provider_protocol", "preset:ollama");
        click(&mut page, &mut cx, "provider_protocol");
        let e = page.editor.as_ref().unwrap();
        assert_eq!(e.value.protocol, "ollama_chat");
        assert_eq!(e.value.api_base, "http://127.0.0.1:11434");
        assert!(cx.get("provider_secret").is_empty());
        let mut ollama_ui = Ui::default();
        page.render(&mut ollama_ui);
        assert!(ollama_ui.rows.iter().any(|node| matches!(
            node,
            crate::ui::Node::Label(_, text) if text.contains("Ollama") && text.contains("无需 API Key")
        )));

        // Switching to Azure (blank api_base) keeps Azure active when typing a custom deployment URL.
        cx.set("provider_protocol", "preset:azure");
        click(&mut page, &mut cx, "provider_protocol");
        assert_eq!(page.editor.as_ref().unwrap().value.api_base, "");
        enter(
            &mut page,
            &mut cx,
            "provider_base",
            "https://demo.openai.azure.com/openai/deployments/gpt4",
        );
        enter(&mut page, &mut cx, "provider_secret", "azure-key");
        assert_eq!(
            page.editor.as_ref().unwrap().active_preset.as_deref(),
            Some("azure")
        );

        // Switching back to Anthropic restores Anthropic's secret without leaking Azure's.
        cx.set("provider_protocol", "preset:anthropic");
        click(&mut page, &mut cx, "provider_protocol");
        assert_eq!(cx.get("provider_secret"), "anthropic-key");
        cx.set("provider_protocol", "preset:azure");
        click(&mut page, &mut cx, "provider_protocol");
        assert_eq!(cx.get("provider_secret"), "azure-key");
        assert_eq!(
            cx.get("provider_base"),
            "https://demo.openai.azure.com/openai/deployments/gpt4"
        );
    }

    #[test]
    fn list_provider_presets_failure_falls_back_and_retries_on_reopen() {
        let mut page = Screen::default();
        let mut cx = Ctx::default();
        page.on(&Event::Open(String::new()), &mut cx);
        page.on(
            &Event::Reply(PRESETS_TAG.into(), Err("offline".into())),
            &mut cx,
        );
        assert!(!page.presets_requested);
        assert_eq!(page.active_presets().len(), TEMPLATES.len());
        reply(&mut page, &mut cx, initial());

        cx.effects.clear();
        page.on(&Event::Open(String::new()), &mut cx);
        assert!(cx.effects.iter().any(|e| matches!(
            e,
            Effect::Request(tag, PanelCommand::ListProviderPresets) if tag == PRESETS_TAG
        )));
    }
}
