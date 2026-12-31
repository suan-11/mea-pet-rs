//! A route lives for one request. Never change the conversation key, the
//! personality, the saved provider, or resend the request to another service.
use super::{
    json, AppRuntime, Arc, CancellationToken, CanonicalChatRequest, CanonicalMessage, ConfigV2,
    DirectClient, DirectClientConfig, DirectProtocol, Duration, Instant, MemoryScope, Value,
};
use meapet_config::providers::Provider;
use meapet_config::router::{Billing, Capability, Choice, Model, Scene, Strategy, Use};
use meapet_direct::{ContentPart, MessageContent};
use serde::Deserialize;
use std::collections::VecDeque;
#[path = "model_metadata.rs"]
mod metadata;
#[path = "model_priority.rs"]
mod priority;

#[derive(Default)]
pub(super) struct State {
    session: Option<Choice>,
    previous: VecDeque<(String, String, Instant)>,
    last: Option<Value>,
    /// Only the row IDs of the last completed owner image exchange. No media or captions.
    pub(super) owner_image_exchange: Option<(i64, i64)>,
    pub(super) compaction: super::context_compaction::State,
}

impl State {
    pub fn clear(&mut self) {
        *self = Self::default();
    }
    pub fn choice(&self, cfg: &ConfigV2, scope: &MemoryScope, once: Option<Choice>) -> Choice {
        let mut c = cfg.model_router.default_choice.clone();
        if matches!(scope, MemoryScope::Owner) {
            if let Some(session) = &self.session {
                // Legacy default choices can also carry privacy and cost rules.
                // A session picker may only tighten them.
                let mut next = session.clone();
                next.local_only |= c.local_only;
                next.free_mode |= c.free_mode;
                c = next;
            }
        }
        if let Some(mut one) = once {
            one.free_mode |= c.free_mode;
            one.local_only |= c.local_only;
            c = one;
        }
        c
    }
    pub fn prior(&self, scope: &MemoryScope) -> Option<String> {
        self.previous
            .iter()
            .find(|(key, _, at)| {
                key == &scope.as_db_str() && at.elapsed() < Duration::from_secs(600)
            })
            .map(|(_, id, _)| id.clone())
    }
    pub fn success(&mut self, scope: &MemoryScope, selected: &Selection) {
        let key = scope.as_db_str();
        self.previous.retain(|(s, _, _)| *s != key);
        self.previous
            .push_front((key, selected.entry.id.clone(), Instant::now()));
        self.previous.truncate(32);
        if matches!(scope, MemoryScope::Owner) {
            self.last = Some(json!({"id":selected.entry.id,"model":selected.entry.model,
                "billing":selected.entry.billing,"scene":selected.scene,"reason":selected.reason}));
        }
    }
}

const LOCAL_CHOICES: &str = "local_model_switches_v1";

pub(super) fn mark_local_choices(cfg: &mut ConfigV2) {
    cfg.extra.insert(LOCAL_CHOICES.into(), Value::Bool(true));
}

/// The native editor records an explicit opt-out in disabled_capabilities.
/// Older provider forms omitted tool_routing, and old local presets showed
/// the tool checkbox for skill_generation alone.
pub(super) fn upgrade_chat_tool_defaults(cfg: &mut ConfigV2) {
    for m in &mut cfg.model_router.models {
        if !m.authorized
            || !m.capability_enabled(Capability::Tools)
            || !m.allows_usage(Use::Chat)
            || m.uses.contains(&Use::ToolRouting)
        {
            continue;
        }
        let old_form = m.id.starts_with("model-")
            && m.provider_id.starts_with("provider-")
            && m.uses == [Use::Chat];
        let old_local =
            m.local_controls() && m.uses.contains(&Use::SkillGeneration) && m.uses.len() < 12;
        if old_form || old_local {
            m.uses.push(Use::ToolRouting);
        }
    }
}

pub(super) fn upgrade_local_presets(cfg: &mut ConfigV2) {
    if cfg.extra.contains_key(LOCAL_CHOICES) {
        return;
    }
    // Recognize the old out-of-box purpose lists only. A disabled model,
    // a custom host, a restricted subset, and subsequent user edits win.
    for m in &mut cfg.model_router.models {
        if !m.authorized || !m.local_controls() || !m.disabled_capabilities.is_empty() {
            continue;
        }
        if m.strata() && m.model == "qwen4-35b-a3b-ud-iq4_xs" {
            if m.id == "qwen4" && m.uses == [Use::Chat] {
                m.uses.push(Use::Vision);
            }
            if m.uses == [Use::Chat, Use::Vision] {
                m.uses.push(Use::SkillGeneration);
            }
        } else if m.ollama()
            && m.id == "qwen35"
            && m.model == "qwen3.5:4b"
            && m.uses == [Use::Chat, Use::Memory, Use::Vision]
        {
            m.uses.push(Use::SkillGeneration);
        }
    }
    mark_local_choices(cfg);
}

#[derive(Clone, Copy, Deserialize)]
#[serde(untagged)]
enum Preference {
    Group(Capability),
    Legacy(Use),
}

/// The previous single-purpose skill switch stays narrow for older clients.
fn apply_preference(m: &mut Model, pref: Option<Preference>, enabled: bool) -> Result<(), String> {
    let local = m.local_controls();
    let purposes: &[Use] = match pref {
        None if local => {
            m.authorized = enabled;
            return Ok(());
        }
        Some(Preference::Legacy(Use::SkillGeneration)) if local => &[Use::SkillGeneration],
        Some(Preference::Group(group)) => {
            m.disabled_capabilities.retain(|c| *c != group);
            if !enabled {
                m.disabled_capabilities.push(group);
            }
            if !local {
                return Ok(());
            }
            match group {
                Capability::Chat if !enabled => &[Use::Chat, Use::Memory],
                Capability::Chat => &[Use::Chat],
                Capability::Vision => &[Use::Vision],
                Capability::Tools => &[Use::ToolRouting, Use::SkillGeneration],
                Capability::Hearing | Capability::Video => &[],
            }
        }
        _ => return Err("此开关不能更改服务授权，请在模型池核对用途。".into()),
    };
    if enabled {
        for purpose in purposes {
            if !m.uses.contains(purpose) {
                m.uses.push(*purpose);
            }
        }
    } else {
        m.uses.retain(|purpose| !purposes.contains(purpose));
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    Status,
    ProviderCatalog {
        provider_id: String,
        draft: Option<Box<Provider>>,
    },
    Compact,
    CompactStatus {
        job_id: String,
    },
    CancelCompact {
        job_id: String,
    },
    CheckHandoff {
        model_id: String,
    },
    LocalSwitch {
        model_id: String,
        model: String,
        api_base: String,
        protocol: String,
        usage: Option<Preference>,
        enabled: bool,
    },
    Session {
        choice: Option<Choice>,
    },
    Default {
        choice: Choice,
    },
}
impl AppRuntime {
    pub(super) async fn route_control(self: &Arc<Self>, request: Value) -> Result<Value, String> {
        // Unavailable optional services must not hold the settings lock.
        if matches!(
            request["action"].as_str(),
            Some("context_window" | "list_local_models")
        ) {
            return metadata::handle(request).await;
        }
        let action: Request = serde_json::from_value(request).map_err(|_| "模型选择参数无效")?;
        let _lock = self.config_reload.lock().await;
        let mut cfg = self.config_snapshot();
        match action {
            Request::Status => {}
            Request::ProviderCatalog { provider_id, draft } => {
                drop(_lock);
                return Ok(provider_catalog(&cfg, &provider_id, draft).await);
            }
            Request::Compact => return self.start_compaction(cfg),
            Request::CompactStatus { ref job_id } | Request::CancelCompact { ref job_id } => {
                return self
                    .routes
                    .lock()
                    .unwrap()
                    .compaction
                    .status(job_id, matches!(action, Request::CancelCompact { .. }));
            }
            Request::LocalSwitch {
                model_id,
                model,
                api_base,
                protocol,
                usage,
                enabled,
            } => {
                // Apply exactly one switch to the live profile. Do not submit
                // the rest of an unsaved settings form or clear pending jobs.
                {
                    let mut current = self.config.write().unwrap_or_else(|e| e.into_inner());
                    let mut next = current.clone();
                    let m = next
                        .model_router
                        .models
                        .iter_mut()
                        .find(|m| m.id == model_id && m.matches(&protocol, &api_base, &model))
                        .ok_or("模型配置已更改，请刷新模型池后重试。")?;
                    apply_preference(m, usage, enabled)?;
                    if usage.is_none() && !enabled && next.model_router.classifier == model_id {
                        next.model_router.classifier.clear();
                    }
                    next.model_router.validate()?;
                    mark_local_choices(&mut next);
                    if let Some(p) = &self.config_path {
                        next.save(p)?;
                    }
                    cfg = next.clone();
                    *current = next;
                }
                if !enabled && matches!(usage, None | Some(Preference::Group(Capability::Chat))) {
                    self.routes.lock().unwrap().compaction = Default::default();
                }
            }
            Request::CheckHandoff { model_id } => {
                let choice = self
                    .routes
                    .lock()
                    .unwrap()
                    .choice(&cfg, &MemoryScope::Owner, None);
                let entry = super::chat_tools::handoff_model(&cfg, &choice, &model_id)
                    .ok_or("本机模型或隐私规则已更改，请重新核对。")?;
                let client =
                    client_for(&cfg, entry, Use::SkillGeneration).ok_or("请检查本机模型配置。")?;
                drop(_lock);
                let server = if entry.strata() { "Strata" } else { "Ollama" };
                let limit = client
                    .check_ready(&entry.model, entry.strata(), entry.allow_load, false)
                    .await
                    .map_err(|_| {
                        format!(
                            "请在 {server} 启动并加载 {}，然后重试。未提交任务。",
                            entry.model
                        )
                    })?;
                if limit.is_some_and(|n| n < 4096) {
                    return Err("本机模型上下文小于 4096，请增加上下文后重试。".into());
                }
                return Ok(json!({"id":entry.id,"model":entry.model,"ready":true}));
            }
            Request::Session { choice } => {
                if let Some(value) = &choice {
                    cfg.model_router.check_choice(value)?;
                }
                let mut routes = self.routes.lock().unwrap();
                routes.session = choice;
                if routes.choice(&cfg, &MemoryScope::Owner, None).local_only {
                    if let Some(Ok(tasks)) = self.tasks.get() {
                        tasks.cancel_connection_check();
                    }
                }
            }
            Request::Default { mut choice } => {
                cfg.model_router.check_choice(&choice)?;
                // Disabling guardrails requires an explicit settings change.
                choice.free_mode |= cfg.model_router.default_choice.free_mode;
                choice.local_only |= cfg.model_router.default_choice.local_only;
                let tightened = (choice.free_mode && !cfg.model_router.free_mode)
                    || (choice.local_only && !cfg.model_router.local_only);
                cfg.model_router.free_mode |= choice.free_mode;
                cfg.model_router.local_only |= choice.local_only;
                choice.free_mode = false;
                choice.local_only = false;
                cfg.model_router.default_choice = choice;
                cfg.model_router.validate()?;
                {
                    let mut current = self.config.write().unwrap_or_else(|e| e.into_inner());
                    let mut next = current.clone();
                    next.model_router = cfg.model_router.clone();
                    if let Some(p) = &self.config_path {
                        next.save(p)?;
                    }
                    *current = next;
                }
                self.routes.lock().unwrap().session = None;
                if tightened {
                    // Long-lived clients (voice, agents, background memory) must
                    // not keep using a previously granted network/cost policy.
                    self.cancel_current_turn().await;
                    self.clear_chat_access();
                    self.rebuild_backends().await;
                }
            }
        }
        let r = &cfg.model_router;
        let state = self.routes.lock().unwrap();
        let choice = state.choice(&cfg, &MemoryScope::Owner, None);
        // Keep accounts distinct in the picker, even if the display name and
        // endpoint are identical. Never serialize a provider record here.
        let providers: Vec<_> = r
            .providers
            .iter()
            .map(|p| {
                let host = reqwest::Url::parse(&p.api_base).ok().and_then(|url| {
                    let h = url.host_str()?;
                    Some(match url.port() {
                        Some(port) => format!("{h}:{port}"),
                        None => h.to_owned(),
                    })
                });
                json!({"id":p.id, "name":p.name, "host":host})
            })
            .collect();
        let pool: Vec<_> = r
            .models
            .iter()
            .filter(|m| m.uses.contains(&Use::Chat) || m.uses.contains(&Use::Vision))
            .map(|m| {
                let chat_allowed = r.rank(m, Use::Chat, &choice).is_some();
                let vision_allowed = r.rank(m, Use::Vision, &choice).is_some();
                let name = r.providers.iter().find(|p| p.id==m.provider_id).map(|p|p.name.as_str())
                    .unwrap_or_else(|| if m.strata() {"Strata"} else if m.ollama() {"Ollama"} else {""});
                json!({"id":m.id,"model":m.model,"billing":m.billing,"local_inference":m.is_local(),"provider":name,
                    "provider_id":m.provider_id,
                    "chat_allowed":chat_allowed,"vision_allowed":vision_allowed,
                    "allowed":chat_allowed || vision_allowed})
            })
            .collect();
        // Use the same filter as the action gateway. These entries are not
        // necessarily authorized for chat and must not appear in that picker.
        let describe = |m: &meapet_config::router::Model| {
            json!({"id":m.id, "model":m.model, "billing":"local",
                "provider": if m.strata() {"strata"} else {"ollama"},
                "allow_load":m.ollama() && m.allow_load})
        };
        let handoff: Vec<_> = r
            .ordered_indices(meapet_config::router::Capability::Tools)
            .into_iter()
            .filter_map(|i| super::chat_tools::handoff_model(&cfg, &choice, &r.models[i].id))
            .map(describe)
            .collect();
        Ok(
            json!({"mode":cfg.llm.mode,"free_mode":r.free_mode,"local_only":r.local_only,
            "handoff_models":handoff, "providers":providers,
            "strategies":["fast","balanced","deep","custom"],
            "rules":{"local_only":r.local_only || choice.local_only,
                "free_mode":r.free_mode || choice.free_mode,"tool_routing":"separate_grant"},
            "default_choice":r.default_choice,
            "session":state.session,"last":state.last,"models":pool}),
        )
    }
}

pub(super) fn agent_permitted(cfg: &ConfigV2) -> bool {
    let a = &cfg.llm.agent;
    cfg.model_router.permits(
        Use::Agent,
        &a.kind,
        &a.base_url,
        if a.model.trim().is_empty() {
            "default"
        } else {
            &a.model
        },
    )
}

fn rules(text: &str) -> Option<Scene> {
    let s = text.trim().to_lowercase();
    let has = |terms: &[&str]| terms.iter().any(|word| s.contains(word));
    if has(&[
        "代码",
        "编程",
        "调试",
        "修复",
        "插件",
        "重构",
        "脚本",
        "报错",
        "函数",
        "编译",
        "rust",
        "debug",
        "sql ",
        "python",
        "typescript",
        "git ",
    ]) {
        Some(Scene::Code)
    } else if has(&[
        "扮演",
        "人设",
        "角色",
        "抱抱",
        "陪陪",
        "难过",
        "心情",
        "想你",
        "委屈",
        "安慰",
        "焦虑",
        "压力好大",
        "开心",
        "喜欢你",
        "roleplay",
    ]) {
        Some(Scene::Role)
    } else if s.chars().count() >= 160
        || has(&[
            "为什么",
            "原理",
            "推理",
            "分析",
            "解释",
            "论证",
            "如何",
            "比较",
            "规划",
            "方案",
            "证明",
            "推导",
            "设计",
            "区别",
            "是什么",
            "怎么",
            "why ",
            "explain",
            "compare ",
        ])
    {
        Some(Scene::Deep)
    } else if s.chars().count() < 18 || has(&["你好", "早安", "晚安", "谢谢", "hello", "hi "])
    {
        Some(Scene::Quick)
    } else {
        None
    }
}
fn follow_up(text: &str) -> bool {
    let t = text.trim().to_lowercase();
    t.chars().count() <= 96
        && [
            "继续",
            "刚才",
            "然后",
            "那",
            "再",
            "接着",
            "上一",
            "它",
            "具体呢",
            "展开",
            "还有",
            "上面",
            "please continue",
            "and ",
            "what about",
            "more",
        ]
        .iter()
        .any(|s| t.starts_with(s))
}

pub(super) fn budget(messages: &[CanonicalMessage]) -> usize {
    messages
        .iter()
        .map(|m| {
            8 + match &m.content {
                MessageContent::Text(t) => super::attachments::estimate(t),
                MessageContent::Parts(parts) => parts
                    .iter()
                    .map(|p| match p {
                        ContentPart::Text { text } => super::attachments::estimate(text),
                        ContentPart::Image { .. } => 1024,
                    })
                    .sum::<usize>(),
            }
        })
        .sum()
}

pub(super) struct Selection {
    pub entry: Model,
    pub output_limit: Option<u32>,
    pub client: DirectClient,
    pub scene: Scene,
    pub reason: &'static str,
}
async fn provider_catalog(cfg: &ConfigV2, id: &str, draft: Option<Box<Provider>>) -> Value {
    let router = &cfg.model_router;
    let saved = router.providers.iter().find(|p| p.id == id);
    let p = match draft {
        Some(draft) if draft.id != id => return json!({"state":"invalid"}),
        Some(draft) => match draft.catalog_connection(saved) {
            Ok(p) => p,
            Err(state) => return json!({"state":state}),
        },
        None => match saved {
            Some(p) => p.clone(),
            None => return json!({"state":"save_first"}),
        },
    };
    if (router.local_only || router.default_choice.local_only)
        && !meapet_config::router::loopback(&p.api_base)
    {
        return json!({"state":"private"});
    }
    let Ok(protocol) = DirectProtocol::parse(&p.protocol) else {
        return json!({"state":"unsupported"});
    };
    let key = if !p.sealed_key.is_empty() {
        match p.open_api_key() {
            Ok(k) => k,
            Err(_) => return json!({"state":"protected"}),
        }
    } else if !p.key_env.is_empty() {
        match std::env::var(&p.key_env) {
            Ok(k) if !k.trim().is_empty() => k,
            _ => return json!({"state":"env"}),
        }
    } else if !p.legacy_model.is_empty() {
        // A legacy account is bound to the exact original model, never the catalog.
        return json!({"state":"legacy"});
    } else {
        String::new()
    };
    let client =
        match DirectClientConfig::new(protocol, &p.api_base, key).and_then(DirectClient::new) {
            Ok(client) => client,
            Err(e) if e.category == meapet_protocol::ErrorCategory::Authentication => {
                return json!({"state":"key_format"});
            }
            Err(e) if e.category == meapet_protocol::ErrorCategory::InternalError => {
                return json!({"state":"client_init"});
            }
            Err(_) => return json!({"state":"invalid"}),
        };
    match client.catalog_details().await {
        Ok(rows) => {
            use meapet_config::router::CatalogInfo;
            let mut names = Vec::with_capacity(rows.len());
            let mut reports = serde_json::Map::new();
            for (name, m) in rows {
                let report = CatalogInfo {
                    context_window: m.context(),
                    max_output_tokens: m.output_limit,
                    vision: m.vision,
                    hearing: m.hearing,
                    video: m.video,
                };
                if report != CatalogInfo::default() {
                    reports.insert(name.clone(), json!(report));
                }
                names.push(name);
            }
            json!({"state":"available","names":names,"reports":reports})
        }
        Err(state) => json!({"state":state}),
    }
}

fn client_for(cfg: &ConfigV2, m: &Model, usage: Use) -> Option<DirectClient> {
    checked_client(cfg, m, usage).ok()
}

fn checked_client(cfg: &ConfigV2, m: &Model, usage: Use) -> Result<DirectClient, &'static str> {
    let invalid = "请在「模型提供商」检查服务地址和协议。";
    let proto = DirectProtocol::parse(&m.protocol).map_err(|_| invalid)?;
    if usage == Use::SkillGeneration {
        // A local generator never inherits credentials, custom headers or
        // provider settings from ordinary chat, including during readiness checks.
        if !m.workflow_server() {
            return Err(invalid);
        }
        let config = DirectClientConfig::new(proto, &m.api_base, "").map_err(|_| invalid)?;
        return DirectClient::new(config)
            .map_err(|_| invalid)
            .map(DirectClient::single_attempt);
    }
    let current = &cfg.llm.direct;
    let memory = &cfg.memory.sleep_consolidation.model_override;
    let legacy = cfg.model_router.uses_legacy_credentials(m);
    let dedicated = legacy
        && usage == Use::Memory
        && memory.enabled
        && m.matches(&memory.protocol, &memory.api_base, &memory.model);
    let primary = legacy && m.matches(&current.protocol, &current.api_base, &current.model);
    let provider =
        cfg.model_router.providers.iter().find(|p| {
            p.id == m.provider_id && p.api_base == m.api_base && p.protocol == m.protocol
        });
    let key = if let Some(p) = provider.filter(|p| !p.sealed_key.is_empty()) {
        p.open_api_key()?
    } else if !m.key_env.is_empty() {
        std::env::var(&m.key_env)
            .ok()
            .filter(|v| !v.trim().is_empty())
            .ok_or("没有读到这家服务的旧密钥，请到「模型提供商」填写 API 密钥。")?
    } else if dedicated {
        memory.resolved_api_key()
    } else if primary {
        current.resolved_api_key()
    } else {
        String::new()
    };
    let mut c = DirectClientConfig::new(proto, &m.api_base, key).map_err(|_| invalid)?;
    // Waiting time belongs to the person, not to a particular credential.
    // This includes pooled local models, dedicated vision rows and fallbacks.
    c.timeout_seconds = current.timeout_seconds;
    // Test the real readiness, request and streaming paths without ever
    // connecting to a user's running Strata or Ollama instance.
    #[cfg(test)]
    if m.id == "compact-loopback-fixture" {
        let port = m
            .model
            .strip_prefix("fixture-")
            .ok_or(invalid)?
            .parse::<u16>()
            .map_err(|_| invalid)?;
        c.base_url = format!("http://127.0.0.1:{port}/v1");
    }
    if dedicated {
        c.verify_tls = memory.verify_tls;
        c.timeout_seconds = memory.timeout_seconds;
        c.ca_file = memory.ca_file.clone();
    } else if primary {
        c.verify_tls = current.verify_tls;
        c.ca_file = current.ca_file.clone();
        c.extra_headers = current.extra_headers.clone();
    }
    if !c.verify_tls && !m.is_local() {
        return Err(invalid);
    }
    DirectClient::new(c)
        .map_err(|e| {
            if e.category == meapet_protocol::ErrorCategory::Authentication {
                "API 密钥含有无效字符，请在「模型提供商」检查粘贴内容。"
            } else {
                invalid
            }
        })
        .map(DirectClient::single_attempt)
}

/// Never passes history, files or memory to the optional local classifier.
async fn classify(cfg: &ConfigV2, text: &str) -> Option<Scene> {
    let r = &cfg.model_router;
    let m = r.models.iter().find(|m| {
        m.id == r.classifier
            && m.ollama()
            && r.rank(m, Use::Classifier, &Choice::default()).is_some()
    })?;
    let client = client_for(cfg, m, Use::Classifier)?;
    client
        .check_ready(&m.model, false, false, false)
        .await
        .ok()?;
    let mut req = CanonicalChatRequest::new(
        &m.model,
        vec![
            CanonicalMessage::text(
                "system",
                "仅对文本分类。只输出 quick、deep、role、code 中的一个英文单词。",
            ),
            CanonicalMessage::text("user", text.chars().take(128).collect::<String>()),
        ],
    );
    req.temperature = 0.0;
    req.max_tokens = 8;
    req.stream = false;
    match client
        .complete_text(&req, CancellationToken::new())
        .await
        .ok()?
        .trim()
    {
        "quick" => Some(Scene::Quick),
        "role" => Some(Scene::Role),
        "code" => Some(Scene::Code),
        "deep" => Some(Scene::Deep),
        _ => None,
    }
}

pub(super) struct Need<'a> {
    pub usage: Use,
    pub text: &'a str,
    pub tokens: usize,
    pub choice: &'a Choice,
    pub previous: Option<String>,
}

/// Reject a statically impossible chat before acknowledging the panel draft
/// or interrupting an existing turn. No inference, probes or classifier here.
/// Dynamic availability and quota checks still run just before inference.
pub(super) fn preflight_chat(
    cfg: &ConfigV2,
    choice: &Choice,
    text: &str,
    image: bool,
) -> Result<(), String> {
    cfg.model_router.validate()?;
    if cfg.llm.mode == "agent" {
        let mut effective = cfg.clone();
        effective.model_router.free_mode |= choice.free_mode;
        effective.model_router.local_only |= choice.local_only;
        if !agent_permitted(&effective) {
            return Err("本轮费用或隐私限制不允许调用该 Agent。消息未提交。".into());
        }
        return Ok(());
    }
    let n = Need {
        usage: if image { Use::Vision } else { Use::Chat },
        text,
        tokens: super::attachments::estimate(text)
            .saturating_add(cfg.llm.direct.reply_reserve() as usize),
        choice,
        previous: None,
    };
    if !ranks(cfg, &n, Scene::Quick)
        .into_iter()
        .any(|index| DirectProtocol::parse(&cfg.model_router.models[index].protocol).is_ok())
    {
        if image {
            return Err(vision_refusal(cfg, &n, false));
        }
        return Err(chat_refusal(cfg, &n));
    }
    Ok(())
}

fn chat_refusal(cfg: &ConfigV2, n: &Need<'_>) -> String {
    let router = &cfg.model_router;
    let selected: Vec<_> = router
        .models
        .iter()
        .filter(|m| !priority::locked(n) || n.choice.model == m.id)
        .collect();
    let enabled: Vec<_> = selected.iter().copied().filter(|m| m.authorized).collect();
    let text: Vec<_> = enabled
        .iter()
        .copied()
        .filter(|m| m.allows_usage(Use::Chat))
        .collect();
    let why = if router.models.is_empty() {
        "还没有聊天模型，请到「设置 → 模型与费用 → 模型提供商」填写服务地址和模型名。"
    } else if selected.is_empty() {
        "选定的模型已移除，请重新选择文字模型。"
    } else if enabled.is_empty() {
        "聊天模型已停用，请在「模型顺序与费用 → 模型信息」打开「启用模型」。"
    } else if text.is_empty() {
        "没有开启文字对话的模型，请在「模型顺序与费用」勾选「文字」。"
    } else if (router.local_only || n.choice.local_only) && !text.iter().any(|m| m.is_local()) {
        "当前只允许本机模型，外部服务不会收到消息。请选本机文字模型，或检查「仅本机」设置。"
    } else if text.iter().any(|m| {
        router.rank(m, Use::Chat, n.choice).is_some() && n.tokens > m.context_ceiling() as usize
    }) {
        "文字超出模型上下文，请缩短消息或选择更大上下文的模型。"
    } else if text.iter().any(|m| m.billing == Billing::PayAsYouGo)
        && (router.free_mode || n.choice.free_mode)
    {
        "已开启「仅免费」。请切换到标为免费的模型，或在「模型顺序与费用」关闭这项限制。"
    } else {
        "当前文字模型不可用，请在「模型信息」检查服务协议和可用范围。"
    };
    format!("{why}消息未提交。")
}

/// Explain only local policy and known probe outcomes. Never expose an endpoint,
/// an API response, attachment content or an untrusted model name in a failure.
fn vision_refusal(cfg: &ConfigV2, n: &Need<'_>, cold_ollama: bool) -> String {
    let pool = &cfg.model_router.models;
    let selected = |m: &Model| !priority::locked(n) || m.id == n.choice.model;
    let vision = |m: &Model| selected(m) && m.allows_usage(Use::Vision);
    let cold = if cold_ollama {
        "Ollama 模型未加载，且未允许按需加载。"
    } else {
        ""
    };
    let action = if let Some(i) = pool.iter().position(|m| vision(m) && !m.authorized) {
        let which = if pool[i].local_controls() {
            "本机模型"
        } else {
            "模型"
        };
        format!(
            "{which}已关闭，请在「模型顺序与费用」第 {} 项的「模型信息」打开「启用模型」。",
            i + 1
        )
    } else if !pool.iter().any(vision) {
        "请在「模型顺序与费用」为支持图片的模型打开「视觉」。".into()
    } else if (cfg.model_router.local_only || n.choice.local_only)
        && !pool.iter().any(|m| vision(m) && m.is_local())
    {
        "当前开启了仅本机模式，没有允许接收图片的本机模型。".into()
    } else if cold_ollama {
        "请先加载支持图片的模型，或在「模型信息」允许按需加载。".into()
    } else {
        "请在「模型顺序与费用」检查视觉模型是否可用。".into()
    };
    format!("图片未发送。{cold}{action}发送图片无需开启屏幕识图。")
}

fn ranks(cfg: &ConfigV2, n: &Need<'_>, scene: Scene) -> Vec<usize> {
    let r = &cfg.model_router;
    let c = n.choice;
    let mut eligible = Vec::new();
    let ordered = priority::fixed_order(r, n.usage);
    for (position, i) in priority::indices(r, n.usage).into_iter().enumerate() {
        let m = &r.models[i];
        if priority::locked(n) && c.model != m.id || n.tokens > m.context_ceiling() as usize {
            continue;
        }
        let rank = match n.usage {
            Use::Memory => super::memory_worker::consolidation_rank(cfg, m, c),
            _ => r.rank(m, n.usage, c),
        };
        let Some(rank) = rank else {
            continue;
        };
        let preferred = match (c.strategy, scene) {
            (_, Scene::Vision | Scene::Memory | Scene::Role) => scene,
            (Strategy::Fast, _) => Scene::Quick,
            (Strategy::Deep, _) => Scene::Deep,
            _ => scene,
        };
        let sticky = !matches!(n.usage, Use::Chat | Use::Vision)
            && c.model.is_empty()
            && n.previous.as_ref() == Some(&m.id)
            && follow_up(n.text);
        let tier = if r.free_mode || c.free_mode { rank } else { 0 };
        let score = if ordered || sticky {
            0
        } else if c.strategy == Strategy::Custom || m.preferred.contains(&preferred) {
            1
        } else {
            2
        };
        eligible.push(((tier, score, position), i));
    }
    eligible.sort_unstable_by_key(|item| item.0);
    eligible.into_iter().map(|(_, i)| i).collect()
}

pub(super) async fn select(cfg: &ConfigV2, n: Need<'_>) -> Result<Selection, String> {
    select_for_turn(cfg, n, None).await
}

/// Only an eligible local chat can replace old turns before submission.
/// All other routes continue to require space for the full original request.
pub(super) async fn select_for_turn(
    cfg: &ConfigV2,
    mut n: Need<'_>,
    compact_floor: Option<usize>,
) -> Result<Selection, String> {
    let full = n.tokens;
    if let Some(floor) = compact_floor {
        n.tokens = n.tokens.min(floor);
    }
    let r = &cfg.model_router;
    r.validate()?;
    r.check_choice(n.choice)?;
    let inferred = match n.usage {
        Use::Vision => Some(Scene::Vision),
        Use::Memory => Some(Scene::Memory),
        Use::SkillGeneration => Some(Scene::Code),
        // Chat selection follows the user's model and priorities. No prompt
        // classifier (local or remote) runs ahead of the conversation.
        Use::Chat => Some(Scene::Quick),
        _ => rules(n.text),
    };
    let scene = if inferred.is_none()
        && !priority::fixed_order(r, n.usage)
        && n.choice.model.is_empty()
        && !r.classifier.is_empty()
        && n.choice.strategy == Strategy::Balanced
        && !follow_up(n.text)
        && !ranks(cfg, &n, Scene::Quick).is_empty()
    {
        tokio::time::timeout(Duration::from_secs(3), classify(cfg, n.text))
            .await
            .ok()
            .flatten()
    } else {
        inferred
    }
    .unwrap_or(Scene::Quick);
    let candidates = ranks(cfg, &n, scene);
    if candidates.is_empty() {
        if n.usage == Use::Vision {
            return Err(vision_refusal(cfg, &n, false));
        }
        if n.usage == Use::Memory {
            return Err(super::memory_worker::consolidation_refusal(
                cfg, n.choice, n.tokens,
            ));
        }
        if n.usage == Use::Chat {
            return Err(chat_refusal(cfg, &n));
        }
        return Err("没有符合当前用途、费用、隐私和上下文要求的模型。请检查模型池。".into());
    }
    let mut cold_ollama = false;
    // Report the first (highest-priority) blocked candidate without exposing
    // addresses, credentials, provider bodies or memory contents.
    let mut unavailable = None;
    let mut configured_failure = None;
    for i in candidates {
        let m = &r.models[i];
        let required = if super::context_compaction::eligible(m) {
            n.tokens
        } else {
            full
        };
        let mut record = |why: &'static str| {
            unavailable.get_or_insert(why);
            if !matches!(m.id.as_str(), "qwen35" | "qwen4") || !m.local_controls() {
                configured_failure.get_or_insert(why);
            }
        };
        if required > m.context_ceiling() as usize {
            record("当前对话超过了模型上下文，请缩短内容或更换模型。");
            continue;
        }
        let client = match checked_client(cfg, m, n.usage) {
            Ok(client) => client,
            Err(reason) => {
                record(reason);
                continue;
            }
        };
        let (limit, output_limit) = match client
            .ready_limits(
                &m.model,
                m.strata(),
                m.allow_load && m.ollama(),
                n.usage == Use::Vision,
            )
            .await
        {
            Ok(limit) => limit,
            Err(reason) => {
                let cold = m.ollama() && !m.allow_load && reason == DirectClient::OLLAMA_NOT_LOADED;
                cold_ollama |= cold;
                record(match reason.as_str() {
                    _ if cold => "Ollama 模型还没运行，请先加载它或在「模型信息」打开按需加载。",
                    DirectClient::API_AUTH => {
                        "服务没有接受 API 密钥，请在「模型提供商」检查密钥和服务地址。"
                    }
                    DirectClient::NOT_LISTED => {
                        "服务中没有找到这个模型，请核对模型名和所选提供商。"
                    }
                    DirectClient::MODEL_IDLE => "服务报告所选模型还没就绪，请先在服务里加载它。",
                    DirectClient::METADATA_OFFLINE => {
                        "连不上模型服务，请检查服务地址和网络，或确认本机服务已启动。"
                    }
                    _ if m.ollama() => "无法读取 Ollama 模型信息，请检查模型名和安装状态。",
                    _ => "无法读取模型信息，请检查服务地址、协议和模型名。",
                });
                continue;
            }
        };
        let window = m.effective_context(limit);
        let output_limit = output_limit.or_else(|| m.catalog_info.as_ref()?.max_output_tokens);
        let mut resolved = m.clone();
        // A live reading affects this invocation only. Keep the saved override
        // separate even if the endpoint now advertises a smaller window.
        if let Some(n) = limit {
            resolved
                .catalog_info
                .get_or_insert_with(Default::default)
                .context_window = Some(n);
        }
        if resolved.context_mode.is_none() {
            resolved.context_mode = Some(if m.manual_context() {
                meapet_config::router::ContextMode::Manual
            } else {
                meapet_config::router::ContextMode::Auto
            });
        }
        resolved.context_window = window;
        if required > window as usize {
            record(if n.usage == Use::Memory {
                "模型当前可用上下文不足，请减少单批整理条数或增加上下文。"
            } else {
                "当前对话超过了模型上下文，请缩短内容或更换模型。"
            });
            continue;
        }
        if m.billing == Billing::FreeQuota
            && !m.quota_path.is_empty()
            && !client.verify_zero_cap(&m.model, &m.quota_path).await
        {
            record("无法确认可用的免费额度和零费用上限。");
            continue;
        }
        let reason = if priority::locked(&n) {
            "手动指定"
        } else if priority::fixed_order(r, n.usage) {
            "按能力优先级"
        } else if !matches!(n.usage, Use::Chat | Use::Vision)
            && n.previous.as_ref() == Some(&m.id)
            && follow_up(n.text)
        {
            "沿用上一轮"
        } else if n.choice.strategy == Strategy::Custom {
            "自定义顺序"
        } else {
            "本地路由"
        };
        return Ok(Selection {
            client,
            output_limit,
            entry: resolved,
            scene,
            reason,
        });
    }
    if n.usage == Use::Vision {
        return Err(vision_refusal(cfg, &n, cold_ollama));
    }
    if n.usage == Use::Memory {
        let reason = unavailable.unwrap_or("请检查记忆模型的上下文和连接状态。");
        return Err(format!("记忆整理未执行，{reason}未发送记忆。"));
    }
    let why = configured_failure
        .or(unavailable)
        .unwrap_or("当前没有可用模型，请检查模型设置。");
    Err(format!("{why}未提交对话。"))
}

pub(super) fn allow_translation(cfg: &ConfigV2, provider: &str) -> bool {
    let custom = cfg.tts.translation.custom_endpoint.trim();
    let name = provider.trim().to_ascii_lowercase();
    let base = match name.as_str() {
        "mymemory" => "https://api.mymemory.translated.net/get",
        "custom" | "libretranslate" if !custom.is_empty() => custom,
        "custom" | "libretranslate" => "https://libretranslate.com/translate",
        value if value.starts_with("https://") || value.starts_with("http://") => value,
        _ => return false,
    };
    if cfg.model_router.local_only || cfg.model_router.default_choice.local_only {
        meapet_config::router::loopback(base)
    } else {
        true
    }
}

pub(super) fn check_relay(cfg: &ConfigV2) -> Result<(), String> {
    let base = meapet_vision::effective_relay_endpoint(&cfg.vision);
    if (cfg.model_router.local_only || cfg.model_router.default_choice.local_only)
        && !meapet_config::router::loopback(&base)
    {
        return Err("仅本机模式已阻止云端视觉中转服务。".into());
    }
    Ok(())
}

#[cfg(test)]
mod guard_tests {
    use super::*;
    use crate::RuntimeOptions;

    #[cfg(windows)]
    #[tokio::test]
    async fn external_same_name_accounts_with_mock_transport() {
        use axum::{
            http::{HeaderMap, StatusCode},
            routing::post,
            Json, Router,
        };
        let mut cfg = ConfigV2::default();
        cfg.model_router.models.clear();
        cfg.model_router.free_mode = false;
        cfg.llm.direct.api_key.clear();
        let key = format!("synthetic-{}", std::process::id());
        for site in ["a", "b"] {
            let addr = format!("https://{site}.invalid/v1");
            let mut p: meapet_config::providers::Provider = serde_json::from_value(json!({
                "id":site,"name":site,"api_base":addr,"protocol":"openai_chat","key_env":""
            }))
            .unwrap();
            if site == "a" {
                p.protect_api_key(&key).unwrap();
            }
            cfg.model_router.providers.push(p);
            cfg.model_router.models.push(serde_json::from_value(json!({
                "id":site,"model":"shared","provider_id":site,"api_base":addr,
                "protocol":"openai_chat","billing":"pay_as_you_go","authorized":true,"uses":["chat"]
            })).unwrap());
        }
        cfg.model_router.validate().unwrap();
        let handler = post(move |headers: HeaderMap, Json(req): Json<Value>| {
            let key = key.clone();
            async move {
                let account = req["messages"][0]["content"].as_str().unwrap_or_default();
                let header = headers.get("authorization").and_then(|h| h.to_str().ok());
                let correct = if account == "a" {
                    header == Some(format!("Bearer {key}").as_str())
                } else {
                    header.is_none()
                };
                let status = if correct && req["model"] == "shared" {
                    StatusCode::OK
                } else {
                    StatusCode::UNAUTHORIZED
                };
                (
                    status,
                    Json(json!({"choices":[{"message":{"content":account}}]})),
                )
            }
        });
        let app = Router::new().route("/v1/chat/completions", handler);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        for site in ["a", "b", "a"] {
            let choice = Choice {
                model: site.into(),
                ..Default::default()
            };
            let need = Need {
                choice: &choice,
                usage: Use::Chat,
                tokens: 600,
                text: "hi",
                previous: None,
            };
            let ranked = ranks(&cfg, &need, Scene::Quick);
            assert_eq!(ranked.len(), 1);
            let m = &cfg.model_router.models[ranked[0]];
            assert_eq!(m.id, site);
            assert!(!m.is_local());
            for restriction in [
                Choice {
                    local_only: true,
                    ..choice.clone()
                },
                Choice {
                    free_mode: true,
                    ..choice.clone()
                },
            ] {
                assert!(cfg.model_router.rank(m, Use::Chat, &restriction).is_none());
            }
            let remote = checked_client(&cfg, m, Use::Chat).unwrap();
            let mut wire = remote.config().clone();
            assert_eq!(wire.base_url, format!("https://{site}.invalid/v1"));
            assert!(wire.verify_tls);
            // Only the socket destination is changed, after policy checks
            // and decryption, so no test ever contacts a real cloud account.
            wire.base_url = format!("http://{addr}/v1");
            let client = DirectClient::new(wire).unwrap();
            assert!(client
                .check_ready("shared", false, false, false)
                .await
                .is_ok());
            let req =
                CanonicalChatRequest::new("shared", vec![CanonicalMessage::text("user", site)]);
            assert_eq!(
                client
                    .complete_text(&req, CancellationToken::new())
                    .await
                    .unwrap(),
                site
            );
        }
        server.abort();
    }

    #[test]
    fn model_reply_wait_reaches_nonlegacy_chat_and_vision_clients() {
        let mut cfg = ConfigV2::default();
        cfg.llm.direct.api_key.clear();
        let mut row = cfg
            .model_router
            .models
            .iter()
            .find(|m| m.strata())
            .unwrap()
            .clone();
        row.api_base = "http://127.0.0.1:1/v1".into();
        row.key_env.clear();
        assert_ne!(cfg.llm.direct.api_base, row.api_base);
        for n in [1, 60, 120, 180, 300, 600, 1800, 86400] {
            cfg.llm.direct.timeout_seconds = n;
            for kind in [Use::Chat, Use::Vision] {
                let client = client_for(&cfg, &row, kind).unwrap();
                assert_eq!(client.config().timeout_seconds, n);
            }
        }
    }

    #[test]
    fn legacy_chat_defaults_respect_disabled_models_and_tool_opt_outs() {
        let mut cfg = ConfigV2::default();
        let m = &mut cfg.model_router.models[0];
        m.id = "model-existing".into();
        m.provider_id = "provider-existing".into();
        m.uses = vec![Use::Chat];
        cfg.model_router.models[1]
            .uses
            .retain(|u| *u != Use::ToolRouting);
        let mut off = cfg.model_router.models[0].clone();
        off.disabled_capabilities.push(Capability::Tools);
        let mut disabled = cfg.model_router.models[0].clone();
        disabled.authorized = false;
        cfg.model_router
            .models
            .extend([off.clone(), disabled.clone()]);
        upgrade_chat_tool_defaults(&mut cfg);
        upgrade_chat_tool_defaults(&mut cfg);
        let models = &cfg.model_router.models;
        assert_eq!(models[0].uses, [Use::Chat, Use::ToolRouting]);
        assert!(models[1].allows_usage(Use::ToolRouting));
        assert_eq!(models[2], off);
        assert_eq!(models[3], disabled);
    }

    #[test]
    fn preferences_never_authorize_remote_or_connect_hearing_video() {
        let mut m = ConfigV2::default().model_router.models.remove(1);
        let group = |g| Some(Preference::Group(g));
        let uses = m.uses.clone();
        for cap in [Capability::Hearing, Capability::Video] {
            for enabled in [false, true] {
                apply_preference(&mut m, group(cap), enabled).unwrap();
                assert_eq!(m.capability_enabled(cap), enabled);
                assert_eq!(m.uses, uses);
            }
        }
        m.api_base = "https://example.invalid/v1".into();
        m.billing = Billing::PayAsYouGo;
        m.authorized = false;
        m.uses = vec![Use::Vision, Use::Chat];
        let uses = m.uses.clone();
        for cap in [Capability::Chat, Capability::Tools, Capability::Vision] {
            for enabled in [false, true] {
                apply_preference(&mut m, group(cap), enabled).unwrap();
                assert_eq!(m.capability_enabled(cap), enabled);
                assert_eq!(m.uses, uses);
                assert!(!m.authorized);
            }
        }
        assert!(apply_preference(&mut m, None, true).is_err());
        assert!(
            apply_preference(&mut m, Some(Preference::Legacy(Use::SkillGeneration)), true).is_err()
        );
    }

    #[test]
    fn preferences_text_reuses_trusted_model_only_for_enabled_consolidation() {
        let mut cfg = ConfigV2::default();
        cfg.llm.mode = "direct".into();
        cfg.memory.enabled = true;
        cfg.memory.sleep_consolidation.enabled = true;
        cfg.model_router.models.remove(0);
        let choice = Choice::default();
        let n = Need {
            usage: Use::Memory,
            tokens: 2300,
            choice: &choice,
            text: "",
            previous: None,
        };
        let candidates = |cfg: &ConfigV2| ranks(cfg, &n, Scene::Memory);
        let group = |g| Some(Preference::Group(g));
        let clean = cfg.clone();
        assert_eq!(candidates(&cfg), vec![0]);
        let m = &cfg.model_router.models[0];
        assert!(m.strata() && !m.uses.contains(&Use::Memory));
        assert_eq!(cfg.model_router.rank(m, Use::Memory, &choice), None);
        apply_preference(
            &mut cfg.model_router.models[0],
            group(Capability::Chat),
            false,
        )
        .unwrap();
        assert!(candidates(&cfg).is_empty());
        let mut cfg: ConfigV2 = serde_json::from_value(serde_json::to_value(cfg).unwrap()).unwrap();
        assert!(candidates(&cfg).is_empty());
        apply_preference(
            &mut cfg.model_router.models[0],
            group(Capability::Chat),
            true,
        )
        .unwrap();
        assert_eq!(candidates(&cfg), vec![0]);
        apply_preference(
            &mut cfg.model_router.models[0],
            group(Capability::Tools),
            false,
        )
        .unwrap();
        assert_eq!(candidates(&cfg), vec![0]);
        let m = &mut cfg.model_router.models[0];
        assert!(!m.allows_usage(Use::SkillGeneration) && !m.allows_usage(Use::ToolRouting));
        apply_preference(m, group(Capability::Tools), true).unwrap();
        assert!(m.allows_usage(Use::SkillGeneration) && m.allows_usage(Use::ToolRouting));
        assert!(!m.uses.contains(&Use::Agent));
        for change in [
            |cfg: &mut ConfigV2| cfg.memory.enabled = false,
            |cfg: &mut ConfigV2| cfg.memory.sleep_consolidation.enabled = false,
            |cfg: &mut ConfigV2| cfg.model_router.models[0].authorized = false,
            |cfg: &mut ConfigV2| cfg.model_router.models[0].uses = vec![Use::Vision],
            |cfg: &mut ConfigV2| cfg.memory.sleep_consolidation.model_override.enabled = true,
            |cfg: &mut ConfigV2| {
                cfg.model_router.models[0].api_base = "https://example.invalid/v1".into();
                cfg.model_router.models[0].billing = Billing::Free;
                cfg.model_router.local_only = true;
            },
            |cfg: &mut ConfigV2| {
                cfg.model_router.models[0].api_base = "https://example.invalid/v1".into();
                cfg.model_router.models[0].billing = Billing::PayAsYouGo;
                cfg.model_router.free_mode = true;
            },
        ] {
            let mut cfg = clean.clone();
            change(&mut cfg);
            assert!(candidates(&cfg).is_empty());
        }
        // Authorized cloud chat models are now eligible for enabled sleep consolidation
        // when local_only and free_mode allow them.
        let mut cloud = clean.clone();
        cloud.model_router.free_mode = false;
        cloud.model_router.models[0].api_base = "https://example.invalid/v1".into();
        cloud.model_router.models[0].billing = Billing::PayAsYouGo;
        assert_eq!(candidates(&cloud), vec![0]);
    }

    #[tokio::test]
    async fn preferences_memory_refusal_is_actionable_before_any_network_request() {
        let mut cfg = ConfigV2::default();
        cfg.llm.mode = "direct".into();
        cfg.memory.enabled = true;
        cfg.memory.sleep_consolidation.enabled = true;
        cfg.model_router.models.remove(0);
        let choice = Choice::default();
        let n = || Need {
            usage: Use::Memory,
            tokens: 2300,
            choice: &choice,
            text: "",
            previous: None,
        };
        cfg.model_router.models[0].authorized = false;
        let msg = select(&cfg, n()).await.err().unwrap();
        assert!(msg.contains("已停用") && !msg.contains("图片"));
        let m = &mut cfg.model_router.models[0];
        m.authorized = true;
        m.disabled_capabilities.push(Capability::Chat);
        let msg = select(&cfg, n()).await.err().unwrap();
        assert!(msg.contains("文字") && !msg.contains("图片"));
        let m = &mut cfg.model_router.models[0];
        m.disabled_capabilities.clear();
        m.context_mode = Some(meapet_config::router::ContextMode::Manual);
        m.context_window = 1024;
        let msg = select(&cfg, n()).await.err().unwrap();
        assert!(msg.contains("2300") && msg.contains("上下文") && !msg.contains("图片"));
    }

    #[tokio::test]
    async fn local_switches_are_atomic_and_do_not_reopen_after_a_profile_restart() {
        let dir =
            std::env::temp_dir().join(format!("mea-purpose-{}", super::super::generate_hex_id(10)));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("config.json");
        let mut cfg = ConfigV2::default();
        cfg.vision.enabled = false;
        cfg.vision.allow_cloud = false;
        cfg.model_router.models[1].uses = vec![Use::Chat, Use::Vision];
        cfg.model_router.models[0].authorized = false;
        let mut paid = cfg.model_router.models[1].clone();
        paid.id = "metered".into();
        paid.billing = Billing::PayAsYouGo;
        paid.authorized = false;
        cfg.model_router.models.push(paid);
        cfg.save(&path).unwrap();
        let opts = || RuntimeOptions {
            config_path: Some(path.clone()),
            ..RuntimeOptions::headless_in_memory()
        };
        let rt = AppRuntime::start(opts()).await.unwrap();
        let m = &cfg.model_router.models[1];
        let set = |id: &str, usage: Option<Use>, enabled| {
            json!({"action":"local_switch",
            "model_id":id,"model":m.model,"api_base":m.api_base,"protocol":m.protocol,"usage":usage,"enabled":enabled})
        };
        let group = |id: &str, capability: &str, enabled| {
            let mut request = set(id, None, enabled);
            request["usage"] = json!(capability);
            request
        };
        assert!(rt.config_snapshot().model_router.models[1]
            .uses
            .contains(&Use::SkillGeneration));
        assert!(rt.route_control(set("metered", None, true)).await.is_err());
        rt.route_control(group("metered", "vision", false))
            .await
            .unwrap();
        rt.route_control(group("qwen4", "hearing", false))
            .await
            .unwrap();
        rt.route_control(group("qwen4", "video", false))
            .await
            .unwrap();
        for usage in [
            Use::Agent,
            Use::Memory,
            Use::Classifier,
            Use::ToolRouting,
            Use::Tts,
        ] {
            assert!(rt
                .route_control(set("qwen4", Some(usage), true))
                .await
                .is_err());
        }
        let mut stale = set("qwen4", None, false);
        stale["api_base"] = json!("http://127.0.0.1:9999/v1");
        assert!(rt.route_control(stale).await.is_err());
        for u in [Use::Chat, Use::Vision, Use::SkillGeneration] {
            rt.route_control(set("qwen4", Some(u), false))
                .await
                .unwrap();
            assert!(!rt.config_snapshot().model_router.models[1]
                .uses
                .contains(&u));
            if u != Use::SkillGeneration {
                rt.route_control(set("qwen4", Some(u), true)).await.unwrap();
            }
        }
        for enabled in [true, false] {
            rt.route_control(group("qwen4", "tools", enabled))
                .await
                .unwrap();
            let current = rt.config_snapshot();
            let model = &current.model_router.models[1];
            for usage in [Use::SkillGeneration, Use::ToolRouting] {
                assert_eq!(model.allows_usage(usage), enabled);
            }
        }
        rt.shutdown().await;
        drop(rt);
        let rt = AppRuntime::start(opts()).await.unwrap();
        let saved = rt.config_snapshot();
        assert!(!saved.vision.enabled && !saved.vision.allow_cloud);
        assert!(saved.model_router.models[1].authorized);
        for capability in [Capability::Hearing, Capability::Video, Capability::Tools] {
            assert!(!saved.model_router.models[1].capability_enabled(capability));
        }
        assert!(!saved.model_router.models[2].capability_enabled(Capability::Vision));
        assert_eq!(
            saved.model_router.models[2].uses,
            cfg.model_router.models[2].uses
        );
        assert_eq!(
            saved.model_router.models[1].uses,
            vec![Use::Chat, Use::Vision]
        );
        assert!(
            !saved.model_router.models[0].authorized && !saved.model_router.models[2].authorized
        );
        rt.route_control(set("qwen4", None, false)).await.unwrap();
        assert!(
            !ConfigV2::load_or_migrate(&path)
                .unwrap()
                .0
                .model_router
                .models[1]
                .authorized
        );
        rt.shutdown().await;
        drop(rt);
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn images_distinguish_local_switches_from_remote_grants_and_cold_models() {
        let mut cfg = ConfigV2::default();
        cfg.llm.mode = "direct".into();
        cfg.vision.enabled = false;
        let choice = Choice::default();
        let n = Need {
            usage: Use::Vision,
            text: "private",
            choice: &choice,
            tokens: 128,
            previous: None,
        };
        cfg.model_router.models[1].authorized = false;
        let mixed = vision_refusal(&cfg, &n, true);
        assert!(
            mixed.contains("Ollama 模型未加载")
                && mixed.contains("第 2 项")
                && mixed.contains("启用模型")
        );
        assert!(!mixed.contains("private") && !mixed.contains("127.0.0.1"));
        cfg.model_router.models[0]
            .uses
            .retain(|usage| *usage != Use::Vision);
        let reason = preflight_chat(&cfg, &choice, "测试", true).unwrap_err();
        assert!(
            reason.contains("本机模型已关闭")
                && !reason.contains("保存设置")
                && reason.contains("无需开启屏幕识图")
        );
        assert!(!cfg.model_router.models[1].authorized);
        let mut proxy = cfg.clone();
        proxy.model_router.models[1].api_base = "https://example.invalid/v1".into();
        proxy.model_router.models[1].billing = Billing::Free;
        let denied = preflight_chat(&proxy, &choice, "测试", true).unwrap_err();
        assert!(denied.contains("启用模型") && !denied.contains("重新勾选"));
        cfg.model_router.models[1].authorized = true;
        assert!(preflight_chat(&cfg, &choice, "测试", true).is_ok());
        let locked = Choice {
            model: cfg.model_router.models[0].id.clone(),
            ..choice
        };
        assert!(preflight_chat(&cfg, &locked, "测试", true).is_ok());
        cfg.model_router.models[1]
            .uses
            .retain(|u| *u != Use::Vision);
        assert!(preflight_chat(&cfg, &locked, "测试", true)
            .unwrap_err()
            .contains("视觉"));
    }
    #[test]
    fn preflight_preserves_impossible_drafts_but_does_not_require_a_running_model() {
        let mut cfg = ConfigV2::default();
        cfg.llm.mode = "direct".into();
        let c = Choice::default();
        assert!(preflight_chat(&cfg, &c, "聊天", false).is_ok());
        let named = Choice {
            model: "qwen4".into(),
            ..c.clone()
        };
        assert!(preflight_chat(&cfg, &named, "图片", true).is_ok());
        cfg.model_router.models[1]
            .uses
            .retain(|u| *u != Use::Vision);
        // The text lock has no image permission. Only the other visual
        // candidate can serve this attachment, and no caption is forwarded.
        assert!(preflight_chat(&cfg, &named, "图片", true).is_ok());
        cfg.model_router.models[0]
            .uses
            .retain(|u| *u != Use::Vision);
        assert!(preflight_chat(&cfg, &named, "图片", true).is_err());
        assert!(preflight_chat(&cfg, &named, "聊天", false).is_ok());
        // Legacy Unknown on loopback normalizes to local; remote Unknown/PayAsYouGo respects free_mode.
        cfg.model_router.models[1].billing = Billing::Unknown;
        assert!(preflight_chat(&cfg, &named, "聊天", false).is_ok());
        cfg.model_router.models[1].api_base = "https://example.invalid/v1".into();
        assert!(preflight_chat(&cfg, &named, "聊天", false).is_err());
        cfg.model_router.models[0].billing = Billing::PayAsYouGo;
        assert!(preflight_chat(&cfg, &c, "聊天", false).is_err());
        cfg.model_router.free_mode = false;
        assert!(preflight_chat(&cfg, &c, "聊天", false).is_ok());
        let restricted = Choice {
            free_mode: true,
            ..c.clone()
        };
        assert!(preflight_chat(&cfg, &restricted, "聊天", false).is_err());
        for m in &mut cfg.model_router.models {
            m.authorized = false;
        }
        assert!(preflight_chat(&cfg, &c, "聊天", false).is_err());
        cfg.model_router.models.clear();
        assert!(preflight_chat(&cfg, &c, "聊天", false).is_err());
    }

    #[tokio::test]
    async fn local_only_is_an_optional_rule_independent_of_the_picker() {
        let rt = AppRuntime::start(RuntimeOptions::headless_in_memory())
            .await
            .unwrap();
        let status = rt.route_control(json!({"action":"status"})).await.unwrap();
        assert_eq!(status["rules"]["local_only"], false);
        assert_eq!(status["rules"]["free_mode"], true);
        assert_eq!(
            status["strategies"],
            json!(["fast", "balanced", "deep", "custom"])
        );
        let session = rt
            .route_control(
                json!({"action":"session","choice":{"strategy":"deep","local_only":true}}),
            )
            .await
            .unwrap();
        assert_eq!(session["local_only"], false);
        assert_eq!(session["rules"]["local_only"], true);
        assert_eq!(session["session"]["strategy"], "deep");
        let reset = rt
            .route_control(json!({"action":"session","choice":null}))
            .await
            .unwrap();
        assert_eq!(reset["rules"]["local_only"], false);
        assert!(rt
            .route_control(json!({"action":"session","choice":{"strategy":"local_only"}}))
            .await
            .is_err());
        let mut old = rt.config_snapshot();
        old.model_router.default_choice.local_only = true;
        let state = State {
            session: Some(Choice::default()),
            ..State::default()
        };
        assert!(
            state
                .choice(&old, &MemoryScope::Owner, Some(Choice::default()))
                .local_only
        );
        rt.shutdown().await;
    }

    #[tokio::test]
    async fn tightening_defaults_rebuilds_long_lived_clients_and_cannot_be_undone_by_picker() {
        let rt = AppRuntime::start(RuntimeOptions::headless_in_memory())
            .await
            .unwrap();
        let mut cfg = rt.config_snapshot();
        cfg.tts.enabled = false;
        cfg.model_router.free_mode = false;
        cfg.model_router.local_only = false;
        rt.reload_config(cfg).await.unwrap();
        let old = rt.tts.read().unwrap().clone();
        let choice = |local: bool| {
            json!({"action":"default","choice":{
                "model":"","strategy":"balanced","free_mode":local,"local_only":local
            }})
        };
        rt.route_control(choice(false)).await.unwrap();
        assert!(Arc::ptr_eq(&old, &rt.tts.read().unwrap()));
        rt.route_control(choice(true)).await.unwrap();
        assert!(!Arc::ptr_eq(&old, &rt.tts.read().unwrap()));
        let result = rt.route_control(choice(false)).await.unwrap();
        assert_eq!(result["free_mode"], true);
        assert_eq!(result["local_only"], true);
        rt.shutdown().await;
    }
}
