//! A provider owns the connection, never a model's permissions or priorities.
//! Existing runtime clients use the model-level mirrors, checked at each rank.
use crate::router::{loopback, Model, RouterConfig};
use crate::{parse_env_var_name, ConfigV2};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use url::Url;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Provider {
    pub id: String,
    pub name: String,
    pub protocol: String,
    pub api_base: String,
    /// Never contains a resolved credential.
    #[serde(default)]
    pub key_env: String,
    /// A user-scoped encrypted value on disk, an opaque revision in panel views.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub sealed_key: String,
    /// Restricted link for legacy direct/override credentials. Only this
    /// original model at its original destination may read the old account.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub legacy_model: String,
}

/// Pin the common localhost spelling before a URL is saved. Never treat
/// arbitrary host names as local or forward credentials with the URL.
pub fn normalize_base(raw: &str) -> String {
    let raw = raw.trim().trim_end_matches('/');
    if let Ok(mut url) = Url::parse(raw) {
        if url.host_str() == Some("localhost") && url.set_host(Some("127.0.0.1")).is_ok() {
            return url.as_str().trim_end_matches('/').to_owned();
        }
    }
    raw.to_owned()
}

fn ident(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.'))
}

fn same_target(a: &str, b: &str) -> bool {
    a.trim_end_matches('/') == b.trim_end_matches('/')
}

fn same_variable(a: &str, b: &str) -> bool {
    if cfg!(windows) {
        a.eq_ignore_ascii_case(b)
    } else {
        a == b
    }
}

impl Provider {
    /// Resolve a read-only catalog request. A draft may carry its own protected
    /// input, but may never name an arbitrary environment variable or reuse
    /// another account's saved credentials.
    pub fn catalog_connection(self, saved: Option<&Self>) -> Result<Self, &'static str> {
        if !self.valid() {
            return Err("invalid");
        }
        if self.sealed_key.starts_with("saved:")
            || !self.key_env.is_empty()
            || !self.legacy_model.is_empty()
        {
            let saved = saved.ok_or("stale")?;
            let mut reference = saved.clone();
            reference.mask_key();
            if self.id != reference.id
                || self.protocol != reference.protocol
                || !same_target(&self.api_base, &reference.api_base)
                || self.key_env != reference.key_env
                || self.legacy_model != reference.legacy_model
                || self.sealed_key != reference.sealed_key
            {
                return Err("stale");
            }
            return Ok(saved.clone());
        }
        // open_api_key checks the ID, protocol and address of a new sealed key.
        Ok(self)
    }

    fn valid(&self) -> bool {
        let Ok(url) = Url::parse(&self.api_base) else {
            return false;
        };
        ident(&self.id)
            && ident(&self.protocol)
            && (1..=64).contains(&self.name.chars().count())
            && self.name.trim() == self.name
            && !self.name.chars().any(char::is_control)
            && self.api_base.len() <= 512
            && self.api_base.trim() == self.api_base
            && !self.api_base.contains(['\\', '?', '#'])
            && !self.api_base.chars().any(char::is_control)
            && url.username().is_empty()
            && url.password().is_none()
            && url.host().is_some()
            && (loopback(&self.api_base) || matches!(url.scheme(), "https" | "wss"))
            && (self.key_env.is_empty()
                || (self.key_env.len() <= 96
                    && parse_env_var_name(&format!("${}", self.key_env))
                        == Some(self.key_env.as_str())))
            && (self.sealed_key.is_empty()
                || (self.key_env.is_empty()
                    && self.legacy_model.is_empty()
                    && self.key_format_ok()))
            && (self.legacy_model.is_empty()
                || (self.key_env.is_empty() && ident(&self.legacy_model)))
    }

    fn mirrors(&self, m: &Model) -> bool {
        self.protocol == m.protocol && self.api_base == m.api_base && self.key_env == m.key_env
    }

    fn bind(&self, m: &mut Model) {
        m.protocol.clone_from(&self.protocol);
        m.api_base.clone_from(&self.api_base);
        m.key_env.clone_from(&self.key_env);
    }
}

impl RouterConfig {
    pub(crate) fn validate_providers(&self) -> Result<(), String> {
        let mut ids = BTreeSet::new();
        if self
            .providers
            .iter()
            .any(|p| !ids.insert(&p.id) || !p.valid())
        {
            return Err(
                "请检查模型提供商的名称、地址和密钥设置。云服务需使用 HTTPS 或 WSS。".into(),
            );
        }
        if self.models.iter().any(|m| !self.binding_matches(m)) {
            return Err("模型的提供商已移除或连接信息已变化，请重新选择提供商。".into());
        }
        Ok(())
    }

    pub(crate) fn binding_matches(&self, model: &Model) -> bool {
        model.provider_id.is_empty()
            || self
                .providers
                .iter()
                .any(|p| p.id == model.provider_id && p.mirrors(model) && p.valid())
    }

    /// Never borrow a direct account based on host/model names alone.
    pub fn uses_legacy_credentials(&self, model: &Model) -> bool {
        model.key_env.is_empty()
            && !model.local_controls()
            && ((model.provider_id.is_empty() && self.providers.is_empty())
                || self.providers.iter().any(|p| {
                    p.id == model.provider_id && p.legacy_model == model.id && p.mirrors(model)
                }))
    }
}

impl ConfigV2 {
    /// Opening settings neither updates the user's file nor resolves a key.
    pub fn redacted_for_panel(&self) -> Self {
        let mut out = self.redacted();
        self.add_legacy_providers(&mut out.model_router);
        out
    }

    fn add_legacy_providers(&self, pool: &mut RouterConfig) {
        let direct = &self.llm.direct;
        let memory = &self.memory.sleep_consolidation.model_override;
        let mut next = 1;
        for m in &mut pool.models {
            if !m.provider_id.is_empty() {
                continue;
            }
            let legacy = m.key_env.is_empty()
                && !m.local_controls()
                && (m.matches(&direct.protocol, &direct.api_base, &direct.model)
                    || (memory.enabled
                        && m.matches(&memory.protocol, &memory.api_base, &memory.model)));
            // Keyless remote entries may represent unrelated old accounts.
            // Only coalesce known local servers and identical named accounts.
            if !legacy && (m.local_controls() || !m.key_env.is_empty()) {
                if let Some(p) = pool
                    .providers
                    .iter()
                    .find(|p| p.legacy_model.is_empty() && p.sealed_key.is_empty() && p.mirrors(m))
                {
                    m.provider_id.clone_from(&p.id);
                    continue;
                }
            }
            let id = loop {
                let id = format!("imported-{next}");
                next += 1;
                if !pool.providers.iter().any(|p| p.id == id) {
                    break id;
                }
            };
            let name = if m.strata() {
                "Strata".into()
            } else if m.protocol == "ollama_chat" && m.local_controls() {
                "Ollama".into()
            } else {
                format!("服务 · {}", m.id).chars().take(64).collect()
            };
            m.provider_id.clone_from(&id);
            pool.providers.push(Provider {
                id,
                name,
                protocol: m.protocol.clone(),
                api_base: m.api_base.clone(),
                key_env: m.key_env.clone(),
                sealed_key: String::new(),
                legacy_model: if legacy { m.id.clone() } else { String::new() },
            });
        }
    }

    /// Apply provider edits under the host's config lock.
    pub fn prepare_provider_edits(&mut self, current: &Self) -> Result<(), String> {
        let mut previous = current.model_router.clone();
        current.add_legacy_providers(&mut previous);
        let pool = &mut self.model_router;
        for p in &mut pool.providers {
            let old = previous.providers.iter().find(|old| old.id == p.id);
            p.restore_key(old)?;
            let requested_legacy = !p.legacy_model.is_empty();
            p.legacy_model.clear();
            if let Some(old) = old {
                if p.protocol != old.protocol || !same_target(&p.api_base, &old.api_base) {
                    if same_variable(&p.key_env, &old.key_env) {
                        p.key_env.clear();
                    }
                } else if requested_legacy && old.key_env == p.key_env && p.sealed_key.is_empty() {
                    // The UI cannot nominate a legacy account.
                    p.legacy_model.clone_from(&old.legacy_model);
                }
            } else if !p.key_env.is_empty()
                && pool.models.iter().any(|m| {
                    m.provider_id == p.id
                        && previous.models.iter().any(|old| {
                            old.id == m.id
                                && same_variable(&old.key_env, &p.key_env)
                                && (old.protocol != p.protocol
                                    || !same_target(&old.api_base, &p.api_base))
                        })
                })
            {
                // A newly generated provider ID must not turn an edited
                // address into an implicit transfer of the old account.
                p.key_env.clear();
            }
        }
        let mut added_paid_model = false;
        for m in &mut pool.models {
            let confirmed = std::mem::take(&mut m.provider_reconfirmed);
            if m.provider_id.is_empty() {
                continue;
            }
            let p = pool
                .providers
                .iter_mut()
                .find(|p| p.id == m.provider_id)
                .ok_or("这个模型仍在使用已删除的提供商，请先为它选择其他提供商。")?;
            p.bind(m);
            if let Some(old) = previous.models.iter().find(|old| old.id == m.id) {
                let endpoint_changed =
                    old.protocol != m.protocol || !same_target(&old.api_base, &m.api_base);
                let legacy_moved = endpoint_changed
                    || old.provider_id != m.provider_id
                    || old.model != m.model
                    || old.key_env != m.key_env
                    || previous.uses_legacy_credentials(old) != (p.legacy_model == m.id);
                if legacy_moved && p.legacy_model == m.id {
                    p.legacy_model.clear();
                }
                if endpoint_changed && old.authorized && !m.local_controls() && !confirmed {
                    m.authorized = false;
                }
            } else {
                // Newly added model: auto-enable Vision if catalog explicitly reports vision support,
                // normalize Unknown billing, and ensure local Ollama models can load on demand.
                if m.catalog_info.as_ref().and_then(|c| c.vision) == Some(true)
                    && !m.uses.contains(&crate::router::Use::Agent)
                    && !m.uses.contains(&crate::router::Use::Vision)
                    && m.capability_enabled(crate::router::Capability::Vision)
                {
                    m.uses.push(crate::router::Use::Vision);
                }
                if m.billing == crate::router::Billing::Unknown {
                    m.billing = if loopback(&m.api_base)
                        && !m.model.to_ascii_lowercase().contains("cloud")
                    {
                        crate::router::Billing::Local
                    } else {
                        crate::router::Billing::PayAsYouGo
                    };
                }
                if m.authorized && m.billing == crate::router::Billing::PayAsYouGo {
                    added_paid_model = true;
                }
            }
        }
        // If the user explicitly added an authorized paid model and didn't just toggle
        // free_mode ON in this save, clear stale free_mode so the new model works right away.
        if added_paid_model && pool.free_mode && current.model_router.free_mode {
            pool.free_mode = false;
            pool.default_choice.free_mode = false;
        }
        for p in &mut pool.providers {
            if !p.legacy_model.is_empty()
                && !pool
                    .models
                    .iter()
                    .any(|m| m.provider_id == p.id && m.id == p.legacy_model)
            {
                p.legacy_model.clear();
            }
        }
        pool.validate_providers()
    }

    pub(crate) fn restore_provider_secrets(&mut self, existing: &Self) {
        fn restore(next: &mut String, previous: &str, same: bool) {
            if next.trim() == "***" {
                *next = if same {
                    previous.to_owned()
                } else {
                    String::new()
                };
            } else if !same
                && (next.trim() == previous.trim()
                    || parse_env_var_name(next)
                        .zip(parse_env_var_name(previous))
                        .is_some_and(|(a, b)| same_variable(a, b)))
            {
                next.clear();
            }
        }
        let next = &mut self.llm.direct;
        let old = &existing.llm.direct;
        let same = next.protocol == old.protocol && same_target(&next.api_base, &old.api_base);
        restore(&mut next.api_key, &old.api_key, same);
        if same {
            for (name, value) in &mut next.extra_headers {
                restore(
                    value,
                    old.extra_headers.get(name).map_or("", String::as_str),
                    true,
                );
            }
        } else {
            // Opaque legacy headers may contain account tokens.
            next.extra_headers.clear();
        }
        let next = &mut self.memory.sleep_consolidation.model_override;
        let old = &existing.memory.sleep_consolidation.model_override;
        let same = next.protocol == old.protocol && same_target(&next.api_base, &old.api_base);
        restore(&mut next.api_key, &old.api_key, same);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse_or_migrate_value;
    use crate::router::{Billing, Capability, Choice, Use};
    use serde_json::json;

    fn fixture() -> ConfigV2 {
        let mut cfg = ConfigV2::default();
        let mut m = cfg.model_router.models.remove(1);
        m.id = "first".into();
        m.protocol = "openai_chat".into();
        m.model = "fixture".into();
        m.api_base = "https://one.invalid/v1".into();
        m.key_env = "SYNTHETIC_ACCOUNT".into();
        m.billing = Billing::Free;
        m.uses = vec![Use::Chat];
        let mut second = m.clone();
        second.id = "second".into();
        second.model = "second-model".into();
        second.authorized = false;
        second.uses = vec![Use::Vision];
        let mut third = m.clone();
        third.id = "third".into();
        third.key_env = "SYNTHETIC_OTHER_ACCOUNT".into();
        let mut fourth = m.clone();
        fourth.id = "fourth".into();
        fourth.api_base = "https://two.invalid/v1".into();
        cfg.model_router.models = vec![m, second, third, fourth];
        cfg
    }

    #[test]
    fn catalog_can_only_reuse_the_stored_account_on_its_original_service() {
        let saved = Provider {
            id: "first".into(),
            name: "Example".into(),
            api_base: "https://one.invalid/v1".into(),
            protocol: "openai_chat".into(),
            key_env: "SYNTHETIC_ACCOUNT".into(),
            sealed_key: String::new(),
            legacy_model: String::new(),
        };
        let mut draft = saved.clone();
        draft.name = "Local note".into();
        assert!(draft.clone().catalog_connection(Some(&saved)).is_ok());
        assert!(draft.clone().catalog_connection(None).is_err());
        for field in ["id", "protocol", "api_base", "key_env"] {
            let mut changed = draft.clone();
            match field {
                "id" => changed.id = "other".into(),
                "protocol" => changed.protocol = "openai_responses".into(),
                "api_base" => changed.api_base = "https://two.invalid/v1".into(),
                _ => changed.key_env = "SYNTHETIC_OTHER".into(),
            }
            assert!(matches!(
                changed.catalog_connection(Some(&saved)),
                Err("stale")
            ));
        }
        draft.key_env.clear();
        assert!(draft
            .catalog_connection(Some(&saved))
            .is_ok_and(|p| p.key_env.is_empty()));
    }

    #[test]
    fn old_models_share_only_matching_accounts_without_sharing_grants() {
        let origin = fixture();
        let mut saved = origin.redacted_for_panel();
        assert!(origin.model_router.providers.is_empty());
        let providers = &mut saved.model_router.providers;
        assert_eq!(providers.len(), 3);
        for p in providers {
            p.name = "同名服务".into();
        }
        saved.prepare_provider_edits(&origin).unwrap();
        let model = &saved.model_router.models;
        assert_eq!(model[0].provider_id, model[1].provider_id);
        assert_ne!(model[0].provider_id, model[2].provider_id);
        assert_ne!(model[0].provider_id, model[3].provider_id);
        assert!(model[0].authorized && !model[1].authorized);
        assert_eq!(model[0].uses, [Use::Chat]);
        assert_eq!(model[1].uses, [Use::Vision]);
        saved.model_router.validate().unwrap();
        let loaded = parse_or_migrate_value(serde_json::to_value(&saved).unwrap())
            .unwrap()
            .config;
        assert_eq!(loaded.model_router, saved.model_router);
        assert_eq!(loaded.redacted_for_panel().model_router, saved.model_router);
    }

    #[test]
    fn changing_address_or_protocol_drops_credentials_and_stale_grants() {
        let origin = fixture().redacted_for_panel();
        for protocol in [false, true] {
            let mut next = origin.clone();
            let p = &mut next.model_router.providers[0];
            if protocol {
                p.protocol = "openai_responses".into();
            } else {
                p.api_base = "https://new.invalid/v1".into();
            }
            next.prepare_provider_edits(&origin).unwrap();
            let p = &next.model_router.providers[0];
            assert!(p.key_env.is_empty());
            for m in &next.model_router.models[..2] {
                assert!(p.mirrors(m));
                assert!(m.key_env.is_empty());
                assert!(!m.authorized);
            }
            assert_eq!(
                origin.model_router.models[2..],
                next.model_router.models[2..]
            );
            next.model_router.validate().unwrap();
        }
    }

    #[test]
    fn changed_account_needs_deliberate_new_grant_not_another_save() {
        let origin = fixture().redacted_for_panel();
        // Changing endpoint (api_base / protocol) still requires reconfirmation.
        for confirmed in [true, false] {
            let mut next = origin.clone();
            let m = &mut next.model_router.models[0];
            m.provider_id = origin.model_router.providers[2].id.clone();
            m.provider_reconfirmed = confirmed;
            next.prepare_provider_edits(&origin).unwrap();
            let m = &next.model_router.models[0];
            assert_eq!(m.authorized, confirmed);
            assert_eq!(m.api_base, "https://two.invalid/v1");
            assert!(!m.provider_reconfirmed);
            assert!(serde_json::to_value(m)
                .unwrap()
                .get("provider_reconfirmed")
                .is_none());
        }
        // Ordinary non-endpoint edits (e.g. model rename) keep `authorized` intact.
        let mut renamed = origin.clone();
        renamed.model_router.models[0].model = "fixture-v2".into();
        renamed.prepare_provider_edits(&origin).unwrap();
        assert!(renamed.model_router.models[0].authorized);
        assert_eq!(renamed.model_router.models[0].model, "fixture-v2");
    }

    #[test]
    fn newly_added_paid_vision_model_auto_enables_vision_and_clears_stale_free_mode() {
        let mut origin = fixture().redacted_for_panel();
        origin.model_router.free_mode = true;
        let mut next = origin.clone();
        let mut added = next.model_router.models[0].clone();
        added.id = "new-paid-vl".into();
        added.model = "qwen-vl".into();
        added.billing = Billing::PayAsYouGo;
        added.authorized = true;
        added.uses = vec![Use::Chat];
        added.catalog_info = Some(crate::router::CatalogInfo {
            vision: Some(true),
            ..Default::default()
        });
        next.model_router.models.push(added);
        next.prepare_provider_edits(&origin).unwrap();
        let saved = next
            .model_router
            .models
            .iter()
            .find(|m| m.id == "new-paid-vl")
            .unwrap();
        assert!(saved.uses.contains(&Use::Vision));
        assert!(!next.model_router.free_mode);
    }

    #[test]
    fn regenerating_provider_ids_cannot_move_existing_keys() {
        let origin = fixture().redacted_for_panel();
        let mut next = origin.clone();
        let provider = &mut next.model_router.providers[0];
        provider.id = "new-id".into();
        provider.api_base = "https://new.invalid".into();
        for model in &mut next.model_router.models[..2] {
            model.provider_id.clone_from(&provider.id);
        }
        next.prepare_provider_edits(&origin).unwrap();
        assert!(next.model_router.providers[0].key_env.is_empty());
        assert!(next.model_router.models[..2]
            .iter()
            .all(|m| !m.authorized && m.key_env.is_empty()));
    }

    #[test]
    fn provider_only_save_does_not_assign_models_or_enable_capabilities() {
        let origin = fixture().redacted_for_panel();
        let mut next = origin.clone();
        next.model_router.models.clear();
        for c in [
            Capability::Chat,
            Capability::Vision,
            Capability::Hearing,
            Capability::Tools,
            Capability::Video,
        ] {
            next.model_router.capability_order.insert(c, vec![]);
        }
        next.prepare_provider_edits(&origin).unwrap();
        next.model_router.validate().unwrap();
        let saved = serde_json::to_value(&next).unwrap();
        assert_eq!(saved["model_router"]["models"], json!([]));
        let loaded = parse_or_migrate_value(saved).unwrap().config;
        assert!(loaded.model_router.models.is_empty());
        assert_eq!(loaded.model_router.providers.len(), 3);
        assert_eq!(loaded.model_router.capability_order.len(), 5);
        assert!(loaded
            .model_router
            .capability_order
            .values()
            .all(Vec::is_empty));
    }

    #[test]
    fn legacy_account_only_works_for_original_model_until_revocation() {
        let mut origin = fixture();
        let m = &mut origin.model_router.models[0];
        m.key_env.clear();
        origin.llm.direct.protocol = m.protocol.clone();
        origin.llm.direct.api_base = m.api_base.clone();
        origin.llm.direct.model = m.model.clone();
        origin.llm.direct.api_key = "private-fake-fixture".into();
        origin
            .llm
            .direct
            .extra_headers
            .insert("x-account".into(), "private-fake-header".into());
        let mut next = origin.redacted_for_panel();
        let serialized = serde_json::to_string(&next).unwrap();
        assert!(!serialized.contains("private-fake"));
        let mut another = next.model_router.models[0].clone();
        another.id = "other".into();
        assert!(!next.model_router.uses_legacy_credentials(&another));
        next.restore_redacted_secrets(&origin);
        assert_eq!(next.llm.direct, origin.llm.direct);
        next.prepare_provider_edits(&origin).unwrap();
        assert!(next
            .model_router
            .uses_legacy_credentials(&next.model_router.models[0]));
        next.model_router.providers[0].legacy_model.clear();
        next.prepare_provider_edits(&origin).unwrap();
        assert!(!next
            .model_router
            .uses_legacy_credentials(&next.model_router.models[0]));
        next.model_router.providers[0].legacy_model = "another".into();
        next.prepare_provider_edits(&origin).unwrap();
        assert_ne!(next.model_router.providers[0].legacy_model, "another");
    }

    #[test]
    fn legacy_direct_and_memory_masks_are_bound_to_their_original_service() {
        for credential in ["fake-key", "$EXAMPLE_VAR"] {
            let mut origin = fixture();
            origin.llm.direct.api_key = credential.into();
            origin
                .llm
                .direct
                .extra_headers
                .insert("x-fixture".into(), "private-marker".into());
            origin.memory.sleep_consolidation.model_override.api_key = credential.into();
            let mut next = origin.redacted_for_panel();
            next.llm.direct.api_base = "https://new.invalid/v1".into();
            next.memory.sleep_consolidation.model_override.protocol = "different".into();
            next.restore_redacted_secrets(&origin);
            assert!(next.llm.direct.api_key.is_empty());
            assert!(next.llm.direct.extra_headers.is_empty());
            assert!(next
                .memory
                .sleep_consolidation
                .model_override
                .api_key
                .is_empty());
        }
    }

    #[test]
    fn stale_connection_mirrors_and_invalid_references_cannot_route() {
        let origin = fixture().redacted_for_panel();
        let mut next = origin.clone();
        next.model_router.models[0].api_base = "https://substituted.invalid".into();
        let r = &next.model_router;
        assert!(r.validate().is_err());
        assert_eq!(r.rank(&r.models[0], Use::Chat, &Choice::default()), None);
        next.model_router.providers.remove(0);
        assert!(next.prepare_provider_edits(&origin).is_err());
        for value in [
            "https://example.invalid?token=private",
            "http://example.invalid",
            "https://name:private@example.invalid",
            "file:///etc",
        ] {
            let mut next = origin.clone();
            next.model_router.providers[0].api_base = value.into();
            let message = next.prepare_provider_edits(&origin).unwrap_err();
            assert!(!message.contains("private"));
        }
        let mut next = origin.clone();
        next.model_router.providers[0].key_env = "sk-private-credential".into();
        assert!(!next
            .prepare_provider_edits(&origin)
            .unwrap_err()
            .contains("private"));
        next.model_router.providers[0] = origin.model_router.providers[1].clone();
        assert!(next.model_router.validate().is_err());
    }
}
