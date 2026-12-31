//! Model settings may inspect two exact local protocol bindings. These requests
//! never use the profile's credentials, extras, policy grants or inference path.
use meapet_config::router::{ContextMode, Model};
use meapet_direct::{DirectClient, DirectClientConfig, DirectProtocol, ModelMetadata};
use serde::Deserialize;
use serde_json::{json, Value};
use std::time::Duration;

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    ListLocalModels {
        protocol: String,
        api_base: String,
    },
    ContextWindow {
        model: String,
        api_base: String,
        protocol: String,
        context_window: Option<u32>,
        context_mode: Option<ContextMode>,
        model_id: Option<String>,
    },
}

fn client(protocol: &str, base: &str) -> Option<DirectClient> {
    let kind = match (protocol, base.trim_end_matches('/')) {
        ("openai_chat", "http://127.0.0.1:8085" | "http://127.0.0.1:8085/v1") => {
            DirectProtocol::OpenaiChat
        }
        ("ollama_chat", "http://127.0.0.1:11434") => DirectProtocol::OllamaChat,
        _ => return None,
    };
    let config = DirectClientConfig::new(kind, base, "").ok()?;
    DirectClient::new(config)
        .ok()
        .map(DirectClient::single_attempt)
}

fn report(m: &Model, result: Result<ModelMetadata, &'static str>) -> Value {
    let (info, unknown, reason) = match result {
        Ok(info) if info.context().is_some() => (info, "unknown", ""),
        Ok(info) => (info, "unknown", "服务未报告上下文长度"),
        Err("offline") => (ModelMetadata::default(), "offline", "本机服务暂时无法连接"),
        Err("unlisted") => (
            ModelMetadata::default(),
            "unavailable",
            "无法核对所选模型的元数据",
        ),
        Err(_) => (
            ModelMetadata::default(),
            "unavailable",
            "此配置不支持自动探测",
        ),
    };
    let state = |flag| match flag {
        Some(true) => "supported",
        Some(false) => "unsupported",
        None => unknown,
    };
    let reported = info.context();
    let effective = m.effective_context(reported);
    let manual = m.manual_context();
    let source = if manual && reported.is_none_or(|n| m.context_window <= n) {
        "manual"
    } else if info.runtime.is_some() {
        "runtime"
    } else if reported.is_some() {
        "metadata"
    } else {
        "fallback"
    };
    json!({"reported":reported, "effective":effective, "source":source, "manual":manual,
        "max_output_tokens":info.output_limit,
        "reason":reason,"detection":{"vision":state(info.vision),"hearing":state(info.hearing),
        "video":state(info.video)}})
}

pub(super) async fn handle(request: Value) -> Result<Value, String> {
    let req = serde_json::from_value::<Request>(request).map_err(|_| "无法识别模型元数据请求")?;
    let timeout = Duration::from_millis(2200);
    match req {
        Request::ListLocalModels { protocol, api_base } => {
            let Some(client) = client(&protocol, &api_base) else {
                return Ok(
                    json!({"models":[],"state":"unavailable","reason":"此地址不支持自动读取模型列表"}),
                );
            };
            let result = tokio::time::timeout(timeout, client.local_model_list()).await;
            match result {
                Ok(Ok(models)) => Ok(json!({"state":"ready","reason":"",
                    "models":models.into_iter().map(|(model,loaded)|json!({"model":model,"loaded":loaded})).collect::<Vec<_>>()})),
                Ok(Err(err)) if err != DirectClient::METADATA_OFFLINE => Ok(
                    json!({"models":[],"state":"unavailable","reason":"服务未提供可读取的模型列表"}),
                ),
                _ => Ok(json!({"models":[],"state":"offline","reason":"本机服务暂时无法连接"})),
            }
        }
        Request::ContextWindow {
            model,
            api_base,
            protocol,
            context_window,
            context_mode,
            model_id,
        } => {
            let window = context_window
                .filter(|n| (1..=Model::MAX_CONTEXT).contains(n))
                .unwrap_or(Model::DEFAULT_CONTEXT);
            let entry: Model = serde_json::from_value(json!({
                "id": model_id.as_deref().filter(|id|!id.is_empty()).unwrap_or("draft"),
                "model": model, "api_base": api_base, "protocol": protocol,
                "billing":"local","context_window":window,"context_mode":context_mode
            }))
            .map_err(|_| "无法读取模型名称或服务地址")?;
            let Some(c) =
                client(&entry.protocol, &entry.api_base).filter(|_| entry.local_controls())
            else {
                return Ok(report(&entry, Err("unsupported")));
            };
            let result = tokio::time::timeout(
                timeout,
                c.model_metadata(&entry.model, entry.strata(), true),
            )
            .await;
            Ok(report(
                &entry,
                match result {
                    Ok(Ok(metadata)) => Ok(metadata),
                    Ok(Err(err)) if err != DirectClient::METADATA_OFFLINE => Err("unlisted"),
                    _ => Err("offline"),
                },
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use meapet_config::router::RouterConfig;

    #[test]
    fn context_window_accepts_live_settings_without_raising_explicit_caps() {
        let mut m = RouterConfig::default()
            .models
            .into_iter()
            .find(Model::strata)
            .unwrap();
        assert_eq!(m.context_window, 32768);
        let data = ModelMetadata {
            runtime: Some(262144),
            vision: Some(true),
            ..Default::default()
        };
        let r = report(&m, Ok(data.clone()));
        assert_eq!(r["source"], "runtime");
        assert_eq!(r["effective"], 262144);
        assert_eq!(r["detection"]["vision"], "supported");
        assert_eq!(r["detection"]["hearing"], "unknown");
        assert!(m.context_ceiling() >= 262144);
        assert_eq!(m.effective_context(Some(4096)), 4096);
        m.context_mode = Some(ContextMode::Manual);
        assert_eq!(report(&m, Ok(data.clone()))["effective"], 32768);
        m.context_mode = None;
        m.context_window = 16384;
        assert_eq!(report(&m, Ok(data.clone()))["effective"], 16384);
        m.context_mode = Some(ContextMode::Auto);
        assert_eq!(report(&m, Ok(data))["effective"], 262144);
        let missing = report(&m, Err("offline"));
        assert_eq!(missing["source"], "fallback");
        assert!(missing["reported"].is_null());
        assert_eq!(missing["detection"]["hearing"], "offline");
    }

    #[tokio::test]
    async fn draft_context_never_probes_arbitrary_addresses_or_accepts_headers() {
        for base in [
            "http://127.0.0.1:65533",
            "http://127.0.0.1:8085/v1/other",
            "https://remote.example.invalid",
            "http://me:pass@127.0.0.1:8085",
        ] {
            let r=handle(json!({"action":"context_window","model":"demo","api_base":base,"protocol":"openai_chat"})).await.unwrap();
            assert_eq!(r["source"], "fallback");
            assert_eq!(r["effective"], Model::DEFAULT_CONTEXT);
            assert!(r["reported"].is_null());
            assert_eq!(r["detection"]["vision"], "unavailable");
            assert!(!r.to_string().contains(base));
            let list = handle(
                json!({"action":"list_local_models","api_base":base,"protocol":"openai_chat"}),
            )
            .await
            .unwrap();
            assert_eq!(list["state"], "unavailable");
        }
        assert!(handle(json!({"action":"context_window","model":"demo","api_base":"http://127.0.0.1:8085","protocol":"openai_chat","api_key":"never"})).await.is_err());
    }

    #[tokio::test]
    #[ignore = "Read-only; requires the local Strata model already loaded"]
    async fn opt_in_strata_public_context_metadata() {
        let model = "qwen4-35b-a3b-ud-iq4_xs";
        let base = "http://127.0.0.1:8085/v1";
        let list =
            handle(json!({"action":"list_local_models","protocol":"openai_chat","api_base":base}))
                .await
                .unwrap();
        assert!(list["models"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["model"] == model && m["loaded"] == true));
        let r=handle(json!({"action":"context_window","protocol":"openai_chat","api_base":base,"model":model,"context_window":32768})).await.unwrap();
        assert_eq!(r["effective"], r["reported"]);
        assert_eq!(r["source"], "runtime");
        assert_eq!(r["detection"]["vision"], "supported");
        // Metadata selection only. No messages, generation, credentials or
        // fallback model. The old preset must not cap a larger live window.
        let mut cfg = meapet_config::ConfigV2::default();
        cfg.llm.direct.model.clear();
        cfg.model_router.classifier.clear();
        cfg.model_router.models.retain(Model::strata);
        let choice = meapet_config::router::Choice {
            model: "qwen4".into(),
            ..Default::default()
        };
        let tokens = (r["reported"].as_u64().unwrap() as usize).min(65536);
        let selected = super::super::select_for_turn(
            &cfg,
            super::super::Need {
                usage: meapet_config::router::Use::Chat,
                tokens,
                text: "",
                choice: &choice,
                previous: None,
            },
            None,
        )
        .await
        .unwrap();
        assert_eq!(r["effective"], selected.entry.context_window);
        println!("{r}");
    }
}
