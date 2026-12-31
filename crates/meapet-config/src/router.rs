//! Host-owned routing grants. A profile plugin can replace the direct model,
//! but can never create or transplant a billing grant.
pub use crate::providers::Provider;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use url::Url;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Billing {
    Local,
    Free,
    FreeQuota,
    Subscription,
    PayAsYouGo,
    #[default]
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Use {
    Chat,
    Vision,
    Memory,
    Embedding,
    Agent,
    Tts,
    Asr,
    Search,
    Translation,
    Classifier,
    /// Optional remote tool selection. Chat permission alone never includes it.
    ToolRouting,
    /// Suggest a local, separately confirmed JSON workflow from owner chat.
    SkillGeneration,
}

/// Preferences can restrict a granted purpose. They never grant a new one.
/// Hearing and video are reserved preferences, independent of the ASR client.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Capability {
    Chat,
    Vision,
    Hearing,
    Video,
    Tools,
}

pub fn capability_for(usage: Use) -> Option<Capability> {
    match usage {
        Use::Chat | Use::Memory | Use::Translation | Use::Classifier => Some(Capability::Chat),
        Use::Vision => Some(Capability::Vision),
        Use::ToolRouting | Use::SkillGeneration => Some(Capability::Tools),
        // Standalone services don't claim a model's native capabilities.
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scene {
    Quick,
    Role,
    Deep,
    Code,
    Vision,
    Memory,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Strategy {
    Fast,
    #[default]
    Balanced,
    Deep,
    Custom,
}

/// Per-turn and session overrides can tighten either guard, never relax it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Choice {
    pub strategy: Strategy,
    pub model: String,
    pub free_mode: bool,
    pub local_only: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContextMode {
    Auto,
    Manual,
}

/// Facts returned for this provider account and exact model. The owner's
/// editable preference stays separate, including when the limit is smaller.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CatalogInfo {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vision: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hearing: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub video: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Model {
    pub id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub provider_id: String,
    /// A user rechecked the grant for a changed destination in this save.
    /// Never persist or reuse this signal.
    #[serde(default, skip_serializing)]
    pub provider_reconfirmed: bool,
    pub protocol: String,
    pub api_base: String,
    pub model: String,
    #[serde(default)]
    pub billing: Billing,
    /// Inference location is independent of the owner’s price selection.
    /// Existing "local" records retain their original location and cost policy.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub local_inference: bool,
    #[serde(default)]
    pub authorized: bool,
    #[serde(default)]
    pub uses: Vec<Use>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub disabled_capabilities: Vec<Capability>,
    #[serde(default)]
    pub preferred: Vec<Scene>,
    #[serde(default = "context")]
    pub context_window: u32,
    /// None preserves old profiles. A manual limit remains binding even when
    /// its value happens to equal an earlier form's default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_mode: Option<ContextMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalog_info: Option<CatalogInfo>,
    /// Environment variable name only. Never store an API key in the pool.
    #[serde(default)]
    pub key_env: String,
    /// Relative read-only endpoint on the same provider. No static quota claims.
    #[serde(default)]
    pub quota_path: String,
    /// Only an explicit opt-in may wake a downloaded Ollama model.
    #[serde(default)]
    pub allow_load: bool,
}
fn context() -> u32 {
    Model::DEFAULT_CONTEXT
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RouterConfig {
    pub free_mode: bool,
    /// Advanced privacy rule, independent of cost and strategy. The wire key
    /// is retained so an upgrade cannot silently lift an existing restriction.
    pub local_only: bool,
    pub allow_subscription: bool,
    pub default_choice: Choice,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub providers: Vec<Provider>,
    pub models: Vec<Model>,
    /// Only IDs. Missing groups and omitted entries inherit pool order.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub capability_order: BTreeMap<Capability, Vec<String>>,
    /// Optional local classifier. Empty means rules only.
    pub classifier: String,
}

impl Default for RouterConfig {
    fn default() -> Self {
        let local =
            |id: &str, protocol: &str, api_base: &str, model: &str, uses, preferred| Model {
                id: id.into(),
                provider_id: String::new(),
                provider_reconfirmed: false,
                local_inference: false,
                protocol: protocol.into(),
                api_base: api_base.into(),
                model: model.into(),
                billing: Billing::Local,
                authorized: true,
                uses,
                disabled_capabilities: vec![],
                preferred,
                context_window: 32768,
                context_mode: None,
                catalog_info: None,
                key_env: String::new(),
                quota_path: String::new(),
                allow_load: protocol == "ollama_chat",
            };
        Self {
            free_mode: true,
            local_only: false,
            allow_subscription: false,
            default_choice: Choice::default(),
            providers: Vec::new(),
            capability_order: BTreeMap::new(),
            classifier: String::new(),
            models: vec![
                local(
                    "qwen35",
                    "ollama_chat",
                    "http://127.0.0.1:11434",
                    "qwen3.5:4b",
                    vec![
                        Use::Chat,
                        Use::Memory,
                        Use::Vision,
                        Use::ToolRouting,
                        Use::SkillGeneration,
                    ],
                    vec![Scene::Quick, Scene::Memory, Scene::Vision],
                ),
                local(
                    "qwen4",
                    "openai_chat",
                    "http://127.0.0.1:8085/v1",
                    "qwen4-35b-a3b-ud-iq4_xs",
                    vec![
                        Use::Chat,
                        Use::Vision,
                        Use::ToolRouting,
                        Use::SkillGeneration,
                    ],
                    vec![Scene::Deep, Scene::Code],
                ),
            ],
        }
    }
}

/// Do not infer cost from a URL. A loopback proxy can still bill the user.
pub fn loopback(base: &str) -> bool {
    Url::parse(base).is_ok_and(|u| {
        matches!(u.scheme(), "http" | "https" | "ws" | "wss")
            && u.username().is_empty()
            && u.password().is_none()
            && u.query().is_none()
            && u.fragment().is_none()
            && match u.host() {
                Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
                Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
                _ => false,
            }
    })
}

impl Model {
    pub const DEFAULT_CONTEXT: u32 = 1_048_576;
    pub const MAX_CONTEXT: u32 = 16_777_216;

    pub fn manual_context(&self) -> bool {
        match self.context_mode {
            Some(ContextMode::Manual) => true,
            Some(ContextMode::Auto) => false,
            None => {
                let preset = self.workflow_server()
                    && matches!(
                        (self.protocol.as_str(), self.model.as_str()),
                        ("openai_chat", "qwen4-35b-a3b-ud-iq4_xs") | ("ollama_chat", "qwen3.5:4b")
                    );
                !matches!(self.context_window, 8192 | Self::DEFAULT_CONTEXT)
                    && !(preset && self.context_window == 32768)
            }
        }
    }

    /// Upper bound for preflight only. The selected request is always checked
    /// again against the live model and never sent at this speculative limit.
    pub fn context_ceiling(&self) -> u32 {
        if self.manual_context() {
            self.context_window
        } else {
            Self::MAX_CONTEXT
        }
    }

    pub fn effective_context(&self, reported: Option<u32>) -> u32 {
        let valid = |n: &u32| (1..=Self::MAX_CONTEXT).contains(n);
        let limit = reported
            .filter(valid)
            .or_else(|| self.catalog_info.as_ref()?.context_window.filter(valid));
        if self.manual_context() {
            self.context_window.min(limit.unwrap_or(Self::MAX_CONTEXT))
        } else {
            limit.unwrap_or(Self::DEFAULT_CONTEXT)
        }
    }

    pub fn refresh_auto_context(&mut self) {
        if !self.manual_context() {
            self.context_mode = Some(ContextMode::Auto);
            self.context_window = self.effective_context(None);
        }
    }

    pub fn capability_enabled(&self, capability: Capability) -> bool {
        !self.disabled_capabilities.contains(&capability)
    }
    pub fn allows_usage(&self, usage: Use) -> bool {
        self.uses.contains(&usage)
            && capability_for(usage).is_none_or(|c| self.capability_enabled(c))
    }
    pub fn matches(&self, protocol: &str, base: &str, model: &str) -> bool {
        self.protocol == protocol
            && self.api_base.trim_end_matches('/') == base.trim_end_matches('/')
            && self.model == model
    }
    pub fn is_local(&self) -> bool {
        (self.local_inference || self.billing == Billing::Local)
            && loopback(&self.api_base)
            && !self.model.to_ascii_lowercase().contains("cloud")
    }
    pub fn ollama(&self) -> bool {
        self.protocol == "ollama_chat" && self.is_local()
    }
    pub fn strata(&self) -> bool {
        self.protocol == "openai_chat"
            && self.is_local()
            && matches!(
                self.api_base.trim_end_matches('/'),
                "http://127.0.0.1:8085" | "http://127.0.0.1:8085/v1"
            )
    }
    pub fn workflow_server(&self) -> bool {
        self.key_env.is_empty()
            && (self.strata()
                || (self.ollama()
                    && self.api_base.trim_end_matches('/') == "http://127.0.0.1:11434"))
    }
    /// Only pinned, keyless, locally billed inference servers qualify. A
    /// loopback URL on its own could also be a forwarding or metered proxy.
    pub fn local_controls(&self) -> bool {
        self.workflow_server() && self.valid()
    }

    fn valid(&self) -> bool {
        let ident = |s: &str| {
            !s.is_empty()
                && s.len() <= 64
                && s.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.'))
        };
        let Ok(url) = Url::parse(&self.api_base) else {
            return false;
        };
        let direct = !self.uses.contains(&Use::Agent);
        ident(&self.id)
            && ident(&self.protocol)
            && self.api_base.len() <= 512
            && self.api_base.trim() == self.api_base
            && !self.api_base.contains(['\\', '?', '#'])
            && url.username().is_empty()
            && url.password().is_none()
            && url.host().is_some()
            && if direct {
                matches!(url.scheme(), "https" | "http")
            } else {
                matches!(url.scheme(), "wss" | "ws") && self.uses.len() == 1
            }
            && (loopback(&self.api_base) || matches!(url.scheme(), "https" | "wss"))
            && ((!self.local_inference && self.billing != Billing::Local) || self.is_local())
            && (1..=Self::MAX_CONTEXT).contains(&self.context_window)
            && self.catalog_info.as_ref().is_none_or(|c| {
                [c.context_window, c.max_output_tokens]
                    .into_iter()
                    .flatten()
                    .all(|n| (1..=Self::MAX_CONTEXT).contains(&n))
            })
            && !self.model.trim().is_empty()
            && self.model.trim() == self.model
            && self.model.len() <= 160
            && !self.model.chars().any(char::is_control)
            && self.uses.len() <= 12
            && self.disabled_capabilities.len() <= 5
            && self.preferred.len() <= 6
            && (self.key_env.is_empty()
                || (self.key_env.len() <= 96
                    && self
                        .key_env
                        .starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
                    && self
                        .key_env
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'_')))
            && (self.quota_path.is_empty()
                || (self.quota_path.starts_with('/')
                    && !self.quota_path.contains("//")
                    && self.quota_path.len() <= 128
                    && self
                        .quota_path
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_'))))
    }
}
impl RouterConfig {
    pub fn ordered_indices(&self, capability: Capability) -> Vec<usize> {
        let mut indices: Vec<_> = (0..self.models.len()).collect();
        if let Some(ids) = self.capability_order.get(&capability) {
            indices.sort_by_key(|i| {
                ids.iter()
                    .position(|id| *id == self.models[*i].id)
                    .unwrap_or(ids.len())
            });
        }
        indices
    }
    pub fn validate(&self) -> Result<(), String> {
        self.validate_providers()?;
        let mut ids = BTreeSet::new();
        if self.models.len() > 24 || self.models.iter().any(|m| !m.valid() || !ids.insert(&m.id)) {
            return Err("请检查模型池，最多 24 条，标识不得重复。本地服务需要数字回环地址，云服务需要 HTTPS 或 WSS。".into());
        }
        for order in self.capability_order.values() {
            let mut seen = BTreeSet::new();
            if order.iter().any(|id| !ids.contains(id) || !seen.insert(id)) {
                return Err("请检查模型顺序，列表中有重复或已移除的模型。".into());
            }
        }
        if !self.classifier.is_empty()
            && !self.models.iter().any(|m| {
                m.id == self.classifier
                    && m.authorized
                    && m.is_local()
                    && m.uses.contains(&Use::Classifier)
                    && m.ollama()
            })
        {
            return Err("分类器必须是单独授权的本机 Ollama 模型".into());
        }
        self.check_choice(&self.default_choice)
    }
    pub fn check_choice(&self, c: &Choice) -> Result<(), String> {
        if !c.model.is_empty() && !self.models.iter().any(|m| m.id == c.model) {
            return Err("所选模型不在模型池中，请重新选择。".into());
        }
        Ok(())
    }
    /// Smaller values are tried first.
    pub fn rank(&self, m: &Model, usage: Use, choice: &Choice) -> Option<u8> {
        if !m.authorized || !m.allows_usage(usage) || !m.valid() || !self.binding_matches(m) {
            return None;
        }
        if usage == Use::SkillGeneration && !m.workflow_server() {
            return None;
        }
        if (self.local_only || choice.local_only) && !m.is_local() {
            return None;
        }
        match m.billing {
            Billing::Local => Some(0),
            Billing::Free => Some(1),
            Billing::FreeQuota => Some(2),
            Billing::Subscription => Some(3),
            Billing::PayAsYouGo if !(self.free_mode || choice.free_mode) => Some(4),
            Billing::Unknown => {
                if loopback(&m.api_base) && !m.model.to_ascii_lowercase().contains("cloud") {
                    Some(0)
                } else if !(self.free_mode || choice.free_mode) {
                    Some(4)
                } else {
                    None
                }
            }
            _ => None,
        }
    }
    /// Never transfer a chat grant to a different model, URL, protocol or background purpose.
    pub fn permits(&self, usage: Use, proto: &str, base: &str, model: &str) -> bool {
        self.validate().is_ok()
            && self.models.iter().any(|m| {
                m.matches(proto, base, model) && self.rank(m, usage, &Choice::default()).is_some()
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fee_does_not_decide_inference_location() {
        let mut r = RouterConfig::default();
        let mut m = r.models[0].clone();
        m.billing = Billing::PayAsYouGo;
        m.local_inference = true;
        assert!(m.is_local() && m.ollama() && m.local_controls());
        let c = Choice::default();
        r.local_only = true;
        assert_eq!(r.rank(&m, Use::Chat, &c), None);
        r.free_mode = false;
        assert!(r.rank(&m, Use::Chat, &c).is_some());
        m.billing = Billing::Free;
        r.free_mode = true;
        assert!(r.rank(&m, Use::Chat, &c).is_some());
        m.api_base = "https://remote.invalid/v1".into();
        assert!(!m.is_local());
        assert!(r.rank(&m, Use::Chat, &c).is_none());
    }
    #[test]
    fn capability_orders_inherit_pool_and_remain_independent_after_restart() {
        let mut cfg: RouterConfig = serde_json::from_str("{}").unwrap();
        for capability in [
            Capability::Chat,
            Capability::Vision,
            Capability::Tools,
            Capability::Hearing,
            Capability::Video,
        ] {
            assert_eq!(cfg.ordered_indices(capability), vec![0, 1]);
            assert!(cfg.models.iter().all(|m| m.capability_enabled(capability)));
        }
        cfg.capability_order
            .insert(Capability::Chat, vec!["qwen4".into()]);
        cfg.capability_order
            .insert(Capability::Video, vec!["qwen4".into(), "qwen35".into()]);
        cfg.models[0].disabled_capabilities.push(Capability::Video);
        cfg.validate().unwrap();
        let saved = serde_json::to_value(&cfg).unwrap();
        assert_eq!(saved["capability_order"]["chat"][0], "qwen4");
        let mut cfg: RouterConfig = serde_json::from_value(saved).unwrap();
        assert_eq!(cfg.ordered_indices(Capability::Chat), vec![1, 0]);
        assert_eq!(cfg.ordered_indices(Capability::Video), vec![1, 0]);
        assert_eq!(cfg.ordered_indices(Capability::Vision), vec![0, 1]);
        assert_eq!(cfg.ordered_indices(Capability::Tools), vec![0, 1]);
        assert!(!cfg.models[0].capability_enabled(Capability::Video));
        assert_eq!(cfg.models[0].id, "qwen35");
        for invalid in [vec!["missing".into()], vec!["qwen4".into(), "qwen4".into()]] {
            cfg.capability_order.insert(Capability::Chat, invalid);
            assert!(cfg.validate().is_err());
        }
    }

    #[test]
    fn capability_preferences_restrict_only_their_granted_model_purposes() {
        let cfg = RouterConfig::default();
        let mut model = cfg.models[0].clone();
        assert!(model.allows_usage(Use::ToolRouting));
        model.uses.push(Use::Classifier);
        let allowed = |m: &Model, usage| cfg.rank(m, usage, &Choice::default()).is_some();
        for (group, blocked, kept) in [
            (Capability::Chat, Use::Chat, Use::Vision),
            (Capability::Chat, Use::Memory, Use::ToolRouting),
            (Capability::Chat, Use::Classifier, Use::Vision),
            (Capability::Vision, Use::Vision, Use::Chat),
            (Capability::Tools, Use::ToolRouting, Use::Memory),
            (Capability::Tools, Use::SkillGeneration, Use::Chat),
        ] {
            model.disabled_capabilities.clear();
            assert!(allowed(&model, blocked));
            model.disabled_capabilities.push(group);
            assert!(!allowed(&model, blocked));
            assert!(allowed(&model, kept));
        }
        model.disabled_capabilities.clear();
        assert!(!allowed(&model, Use::Asr));
        assert!(!allowed(&model, Use::Agent));
        model.uses.push(Use::Asr);
        model.disabled_capabilities = vec![Capability::Hearing, Capability::Video];
        assert!(allowed(&model, Use::Asr));
    }

    #[test]
    fn local_interactive_defaults_are_switchable_and_pinned() {
        let mut cfg = RouterConfig::default();
        let user = Choice::default();
        cfg.free_mode = false;
        for mut m in cfg.models.clone() {
            let rank = |m: &Model| cfg.rank(m, Use::SkillGeneration, &user);
            assert_eq!(rank(&m), Some(0));
            assert_eq!(cfg.rank(&m, Use::Vision, &user), Some(0));
            assert_eq!(cfg.rank(&m, Use::ToolRouting, &user), Some(0));
            assert!(m.local_controls());
            m.uses.retain(|u| *u != Use::SkillGeneration);
            assert_eq!(rank(&m), None);
            m.uses.push(Use::SkillGeneration);
            assert_eq!(rank(&m), Some(0));
            m.authorized = false;
            assert_eq!(rank(&m), None);
            m.authorized = true;
            m.key_env = "TOKEN".into();
            assert_eq!(rank(&m), None);
            m.key_env.clear();
            for billing in [Billing::Unknown, Billing::PayAsYouGo, Billing::Free] {
                m.billing = billing;
                assert_eq!(rank(&m), None);
            }
            m.billing = Billing::Local;
            for address in [
                "http://127.0.0.1:9999",
                "http://127.0.0.1:11434/proxy",
                "https://example.invalid",
            ] {
                m.api_base = address.into();
                assert_eq!(rank(&m), None);
            }
        }
    }

    #[test]
    fn free_and_local_are_independent_and_unknown_never_wins() {
        let mut cfg = RouterConfig::default();
        cfg.validate().unwrap();
        let mut m = cfg.models[0].clone();
        let user = Choice::default();
        assert_eq!(cfg.rank(&m, Use::Chat, &user), Some(0));
        assert!(!cfg.permits(Use::Agent, &m.protocol, &m.api_base, &m.model));
        assert!(!cfg.permits(Use::Chat, &m.protocol, "http://127.0.0.1:9191", &m.model));
        m.api_base = "https://example.invalid/v1".into();
        assert_eq!(cfg.rank(&m, Use::Chat, &user), None);
        // Remote Unknown & PayAsYouGo are blocked under free_mode, while FreeQuota & Subscription work directly.
        for b in [Billing::Unknown, Billing::PayAsYouGo] {
            m.billing = b;
            assert_eq!(cfg.rank(&m, Use::Chat, &user), None);
        }
        m.billing = Billing::FreeQuota;
        assert_eq!(cfg.rank(&m, Use::Chat, &user), Some(2));
        m.billing = Billing::Subscription;
        assert_eq!(cfg.rank(&m, Use::Chat, &user), Some(3));
        m.billing = Billing::Free;
        assert_eq!(cfg.rank(&m, Use::Chat, &user), Some(1));
        m.authorized = false;
        assert_eq!(cfg.rank(&m, Use::Chat, &user), None);
        m.authorized = true;
        m.billing = Billing::Subscription;
        assert_eq!(cfg.rank(&m, Use::Chat, &user), Some(3));
        cfg.local_only = true;
        assert_eq!(cfg.rank(&m, Use::Chat, &user), None);
        cfg.local_only = false;
        cfg.free_mode = false;
        m.billing = Billing::PayAsYouGo;
        assert_eq!(cfg.rank(&m, Use::Chat, &user), Some(4));
        m.billing = Billing::Unknown;
        assert_eq!(cfg.rank(&m, Use::Chat, &user), Some(4));
        m.billing = Billing::PayAsYouGo;
        assert_eq!(
            cfg.rank(
                &m,
                Use::Chat,
                &Choice {
                    free_mode: true,
                    ..user
                }
            ),
            None
        );
    }
    #[test]
    fn empty_config_is_free_and_cannot_authorize_by_typo() {
        let cfg: crate::ConfigV2 = serde_json::from_str("{}").unwrap();
        assert!(cfg.model_router.free_mode && !cfg.model_router.allow_subscription);
        assert!(serde_json::from_str::<RouterConfig>(r#"{"free_mod":false}"#).is_err());
        for url in [
            "http://localhost.invalid",
            "http://127.0.0.1@outside.invalid",
            "https://127.0.0.1?to=x",
            "file:///a",
        ] {
            assert!(!loopback(url));
        }
        let mut cfg = cfg.model_router;
        cfg.models[0].quota_path = "//outside.invalid".into();
        assert!(cfg.validate().is_err());
    }
}
