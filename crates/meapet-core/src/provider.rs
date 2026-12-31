//! Direct settings used by chat, saved probes and read-only model discovery.
use meapet_config::{is_env_placeholder, DirectLlmConfig};
use meapet_direct::{
    CanonicalChatRequest, ContentPart, DirectClientConfig, DirectError, DirectProtocol,
    MessageContent,
};
use meapet_protocol::{messages::ProviderDraft, ErrorCategory};

pub(super) fn client_config(direct: &DirectLlmConfig) -> Result<DirectClientConfig, DirectError> {
    let mut cfg = DirectClientConfig::new(
        DirectProtocol::parse(&direct.protocol)?,
        &direct.api_base,
        direct.resolved_api_key(),
    )?;
    cfg.timeout_seconds = direct.timeout_seconds;
    cfg.verify_tls = direct.verify_tls;
    cfg.ca_file = direct.ca_file.clone();
    cfg.extra_headers = direct.extra_headers.clone();
    Ok(cfg)
}

// Compare the actual endpoint, including any gateway prefix, before resolving a key.
// Opening an unchanged legacy configuration must not discard its credentials.
fn same_provider(saved: &DirectLlmConfig, protocol: &str, base: &str) -> bool {
    if protocol != saved.protocol {
        return false;
    }
    if base == saved.api_base {
        return true;
    }
    let Ok(proto) = DirectProtocol::parse(protocol) else {
        return false;
    };
    let endpoint = |url| {
        let cfg = DirectClientConfig::new(proto, url, "").ok()?;
        reqwest::Url::parse(&cfg.catalog_endpoint()).ok()
    };
    matches!((endpoint(base), endpoint(&saved.api_base)), (Some(a), Some(b)) if a == b)
}

const DEFAULT_CONTEXT: u32 = 1_048_576;

/// Keep the provider's hard ceiling separate from the user's preference. Do
/// not turn a fallback context size into an output request or KV allocation.
pub(super) fn apply_model_limits(direct: &DirectLlmConfig, req: &mut CanonicalChatRequest) {
    let limits = direct
        .model_limits
        .iter()
        .find(|row| row.model == req.model && same_provider(direct, &row.protocol, &row.api_base));
    let manual = limits.and_then(|row| row.manual_context).filter(|v| *v > 0);
    let reported = limits
        .and_then(|row| row.reported_context)
        .filter(|v| *v > 0);
    let window = manual
        .or(reported)
        .unwrap_or(DEFAULT_CONTEXT)
        .min(reported.unwrap_or(u32::MAX));
    let output = limits
        .and_then(|row| row.max_output_tokens)
        .filter(|v| *v > 0);
    req.max_tokens = req.max_tokens.min(output.unwrap_or(u32::MAX)).min(window);

    // No tokenizer is shared across protocols. Reserve UTF-8 bytes for text
    // when retaining prior turns. Never truncate the system or current input,
    // or count encoded image bytes as tokens. Only the provider knows exact usage.
    let text_bytes = |msg: &meapet_direct::CanonicalMessage| match &msg.content {
        MessageContent::Text(text) => text.len(),
        MessageContent::Parts(parts) => parts
            .iter()
            .map(|part| match part {
                ContentPart::Text { text } => text.len(),
                ContentPart::Image { .. } => 0,
            })
            .sum(),
    };
    let mut bytes = req.messages.iter().map(text_bytes).sum::<usize>();
    let mut start = 1;
    while start + 1 < req.messages.len() && bytes > (window - req.max_tokens) as usize {
        bytes -= text_bytes(&req.messages[start]);
        start += 1;
        if start + 1 < req.messages.len() && req.messages[start].role == "assistant" {
            bytes -= text_bytes(&req.messages[start]);
            start += 1;
        }
    }
    if start > 1 {
        req.messages.drain(1..start);
    }
    if bytes < window as usize {
        req.max_tokens = req.max_tokens.min(window - bytes as u32);
    }
    if direct.protocol == "ollama_chat" && (manual.is_some() || reported.is_some()) {
        req.extra.insert(
            "options".into(),
            serde_json::json!({
                "temperature":req.temperature, "num_predict":req.max_tokens, "num_ctx":window
            }),
        );
    }
}

pub(super) fn detach_old_credentials(next: &mut DirectLlmConfig, saved: &DirectLlmConfig) {
    if !same_provider(saved, &next.protocol, &next.api_base) {
        if next.api_key.trim() == "***"
            || (is_env_placeholder(&next.api_key) && next.api_key == saved.api_key)
        {
            next.api_key.clear();
        }
        if next.extra_headers == saved.extra_headers {
            next.extra_headers.clear();
        }
    }
}

pub(super) async fn list_models(
    saved: &DirectLlmConfig,
    draft: ProviderDraft,
) -> Result<meapet_direct::ModelCatalog, DirectError> {
    let same = same_provider(saved, &draft.protocol, &draft.api_base);
    let key = draft.api_key.trim();
    // A draft cannot read arbitrary environment variables or transfer a masked key.
    let key = if key == "***" || is_env_placeholder(key) {
        if !same || (key != "***" && key != saved.api_key.trim()) {
            return Err(DirectError::new(
                ErrorCategory::Authentication,
                "请填写当前服务的 API 密钥。",
                false,
            ));
        }
        saved.resolved_api_key()
    } else {
        key.to_owned()
    };
    let mut cfg = DirectClientConfig::new(
        DirectProtocol::parse(&draft.protocol)?,
        &draft.api_base,
        key,
    )?;
    if same {
        cfg.ca_file = saved.ca_file.clone();
        cfg.extra_headers = saved.extra_headers.clone();
    }
    cfg.catalog_with_limits().await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AppRuntime, PanelCommand, PanelToPet, PetToPanel, RuntimeOptions};
    use axum::{http::HeaderMap, routing::get, Json, Router};
    use serde_json::json;

    #[test]
    fn saved_secrets_are_scoped_to_the_same_protocol_and_gateway() {
        for key in ["fixture", "$FIXTURE_KEY"] {
            let mut saved = DirectLlmConfig {
                api_base: "https://example.invalid/a/v1".into(),
                api_key: key.into(),
                ..Default::default()
            };
            saved
                .extra_headers
                .insert("X-Test".into(), "fixture".into());
            let mut next = saved.clone();
            next.api_key = meapet_config::redact_secret_for_display(key);
            next.api_base.push_str("/chat/completions");
            detach_old_credentials(&mut next, &saved);
            assert_eq!(next.api_key, meapet_config::redact_secret_for_display(key));
            let mut changed = next.clone();
            changed.protocol = "anthropic_messages".into();
            detach_old_credentials(&mut changed, &saved);
            assert!(changed.api_key.is_empty());
            next.api_base = "https://example.invalid/b/v1".into();
            detach_old_credentials(&mut next, &saved);
            assert!(next.api_key.is_empty() && next.extra_headers.is_empty());
            next.api_key = "replacement".into();
            detach_old_credentials(&mut next, &saved);
            assert!(next.api_key == "replacement");
        }
    }

    #[test]
    fn preferences_round_trip_and_do_not_override_provider_limits() {
        let mut direct: DirectLlmConfig = serde_json::from_value(json!({
            "protocol":"ollama_chat", "api_base":"http://localhost:11434", "model":"a",
            "model_limits":[
                {"model":"a", "protocol":"ollama_chat", "api_base":"http://localhost:11435",
                 "manual_context":100},
                {"model":"a", "protocol":"ollama_chat", "api_base":"http://localhost:11434",
                 "manual_context":1_000_000, "reported_context":32768, "max_output_tokens":512},
                {"model":"b", "protocol":"ollama_chat", "api_base":"http://localhost:11434",
                 "manual_context":8192}
            ]
        }))
        .unwrap();
        direct = serde_json::from_str(&serde_json::to_string(&direct).unwrap()).unwrap();
        let request = |model| {
            let mut req = CanonicalChatRequest::new(model, vec![]);
            apply_model_limits(&direct, &mut req);
            req
        };
        assert_eq!(request("a").extra["options"]["num_ctx"], 32768);
        assert_eq!(request("a").max_tokens, 512);
        assert_eq!(request("b").extra["options"]["num_ctx"], 8192);
        assert_eq!(request("b").max_tokens, direct.max_tokens);
        assert!(!request("unreported").extra.contains_key("options"));
        assert_eq!(direct.model_limits[1].manual_context, Some(1_000_000));

        use meapet_direct::CanonicalMessage as Message;
        let mut req = CanonicalChatRequest::new(
            "b",
            vec![
                Message::text("system", "system"),
                Message::text("user", "x".repeat(8300)),
                Message::text("assistant", "old"),
                Message::text("user", "current"),
            ],
        );
        apply_model_limits(&direct, &mut req);
        assert_eq!(
            req.messages,
            vec![
                Message::text("system", "system"),
                Message::text("user", "current")
            ]
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn panel_discovers_models_without_saving_the_draft_or_exporting_a_key() {
        let app = Router::new().route(
            "/v1/models",
            get(|headers: HeaderMap| async move {
                let name = match headers["authorization"].to_str().unwrap() {
                    "Bearer saved" => "saved-model",
                    "Bearer draft" => "draft-model",
                    _ => panic!("unexpected credential"),
                };
                Json(json!({"data":[{"id":name,"context_window":32768,"max_output_tokens":768}]}))
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let rt = AppRuntime::start(RuntimeOptions::headless_in_memory())
            .await
            .unwrap();
        let mut config = rt.config_snapshot();
        config.llm.direct.api_base = format!("{base}/v1/");
        config.llm.direct.api_key = "saved".into();
        config.tts.enabled = false;
        rt.reload_config(config).await.unwrap();
        let original = rt.config_snapshot();
        let fetch = |address: &str, key: &str| {
            let draft = ProviderDraft {
                protocol: "openai_chat".into(),
                api_base: address.into(),
                api_key: key.into(),
            };
            let req = PanelToPet::new(1, PanelCommand::ListProviderModels { draft });
            tokio::task::block_in_place(|| {
                let result = rt.handle_ipc_request(
                    req,
                    &tokio::runtime::Handle::current(),
                    || unreachable!(),
                );
                let PetToPanel::JsonResponse { ok, payload, .. } = result else {
                    panic!()
                };
                (ok, payload)
            })
        };
        for (key, expected) in [
            ("***", "saved-model"),
            ("\u{feff}Bearer draft\u{200b}", "draft-model"),
        ] {
            let (ok, payload) = fetch(&base, key);
            assert!(ok);
            assert_eq!(payload["models"], json!([expected]));
            assert_eq!(
                payload["limits"][expected],
                json!({"context_window":32768,"max_output_tokens":768})
            );
        }
        assert!(!fetch(&format!("{base}/other"), "***").0);
        assert!(!fetch(&base, "$UNRELATED_VARIABLE").0);
        assert!(rt.config_snapshot() == original);
        rt.shutdown().await;
    }
}
