//! Non-generating metadata checks. None of these requests carries a conversation.
use super::local_skill::{bounded, bounded_json, downloaded_model, MetadataError};
use super::*;
use std::time::{SystemTime, UNIX_EPOCH};

fn catalog_id(row: &Value, ollama: bool) -> Option<&str> {
    let id = if ollama {
        row["model"].as_str().or_else(|| row["name"].as_str())
    } else {
        row["id"].as_str()
    }?;
    (!id.is_empty() && id.len() <= 160 && id.trim() == id && !id.chars().any(char::is_control))
        .then_some(id)
}

// Discovery is for an explicit selection only. A returned name does not
// establish that a model is loaded, free, or supports any particular input.
fn catalog_rows(
    result: &Value,
    ollama: bool,
) -> Result<Vec<(String, ModelMetadata)>, &'static str> {
    let rows = if ollama {
        result["models"].as_array()
    } else {
        result["data"]
            .as_array()
            .or_else(|| result["models"].as_array())
            .or_else(|| result["data"]["models"].as_array())
            .or_else(|| result.as_array())
    }
    .ok_or("format")?;
    let mut seen = std::collections::HashSet::new();
    let mut names = Vec::new();
    for row in rows {
        let id = catalog_id(row, ollama)
            .or_else(|| row.as_str())
            .or_else(|| row.get("model")?.as_str())
            .or_else(|| row.get("name")?.as_str());
        let Some(id) = id.filter(|s| {
            !s.is_empty() && s.len() <= 160 && s.trim() == *s && !s.chars().any(char::is_control)
        }) else {
            continue;
        };
        if seen.insert(id) {
            if names.len() == 4096 {
                return Err("too_large");
            }
            names.push((id.to_owned(), ModelMetadata::listed(row)));
        }
    }
    if names.is_empty() && !rows.is_empty() {
        return Err("format");
    }
    Ok(names)
}

#[cfg(test)]
fn offered_models(result: &Value, ollama: bool) -> Result<Vec<String>, &'static str> {
    Ok(catalog_rows(result, ollama)?
        .into_iter()
        .map(|(name, _)| name)
        .collect())
}

pub(super) fn running_ollama<'a>(
    active: &'a Value,
    model: &str,
) -> Result<Option<&'a Value>, String> {
    Ok(active["models"]
        .as_array()
        .ok_or("无法读取模型状态")?
        .iter()
        .find(|row| row["model"] == model || row["name"] == model))
}

impl DirectClient {
    /// A host-authored reason, never a server's response text.
    pub const NO_CATALOG: &'static str = "服务不提供模型列表";
    pub const API_AUTH: &'static str = "服务没有接受 API 密钥";
    pub const NOT_LISTED: &'static str = "服务未列出所选模型";
    pub const MODEL_IDLE: &'static str = "所选模型尚未就绪";
    pub const OLLAMA_NOT_LOADED: &'static str = "Ollama 模型未加载";
    pub const METADATA_OFFLINE: &'static str = "本机模型服务未响应，未重试";

    fn metadata(&self, path: &str) -> reqwest::RequestBuilder {
        let mut get = self
            .http
            .get(self.config.endpoint(path))
            .timeout(Duration::from_secs(2));
        if !self.config.api_key.is_empty() {
            get = if self.config.protocol == DirectProtocol::AnthropicMessages {
                get.header("x-api-key", &self.config.api_key)
                    .header("anthropic-version", "2023-06-01")
            } else {
                get.bearer_auth(&self.config.api_key)
            };
        }
        get
    }

    /// Return the live context limit if the server publishes one. An unknown
    /// model, non-local Ollama model or unloaded Strata model is ineligible.
    pub async fn check_ready(
        &self,
        model: &str,
        strata: bool,
        allow_load: bool,
        vision: bool,
    ) -> Result<Option<u32>, String> {
        Ok(self
            .ready_limits(model, strata, allow_load, vision)
            .await?
            .0)
    }

    /// Context and output limits must come from the very same model record.
    pub async fn ready_limits(
        &self,
        model: &str,
        strata: bool,
        allow_load: bool,
        vision: bool,
    ) -> Result<(Option<u32>, Option<u32>), String> {
        let info = match self.model_metadata(model, strata, allow_load).await {
            Ok(info) => info,
            // A manually named chat endpoint need not implement a model catalog.
            // Never infer "loaded" or retry an inference from this fallback.
            Err(e)
                if !strata
                    && self.config.protocol != DirectProtocol::OllamaChat
                    && e == Self::NO_CATALOG =>
            {
                return Ok((None, None))
            }
            Err(e) => return Err(e),
        };
        if vision
            && (info.vision == Some(false)
                || (self.config.protocol == DirectProtocol::OllamaChat
                    && info.vision != Some(true)))
        {
            return Err("无法确认本机模型及所需能力".into());
        }
        Ok((info.context(), info.output_limit))
    }

    /// Read metadata only. Even when include_cold is true, /api/show is
    /// descriptive and no generation, pull, load or keep-alive is requested.
    pub async fn model_metadata(
        &self,
        model: &str,
        strata: bool,
        include_cold: bool,
    ) -> Result<ModelMetadata, String> {
        if self.config.protocol == DirectProtocol::OllamaChat {
            let active = bounded(self.metadata("/api/ps"), 512 * 1024).await?;
            let running = running_ollama(&active, model)?;
            if running.is_none() && !include_cold {
                return Err(Self::OLLAMA_NOT_LOADED.into());
            }
            let info = bounded(
                self.http
                    .post(self.config.endpoint("/api/show"))
                    .timeout(Duration::from_secs(2))
                    .json(&json!({"model":model})),
                1024 * 1024,
            )
            .await?;
            if !downloaded_model(&info) {
                return Err("无法确认本机模型及所需能力".into());
            }
            return Ok(ModelMetadata::ollama(running, &info));
        }
        let listing = bounded(self.metadata("/v1/models"), 1024 * 1024)
            .await
            .map_err(|e| match e.as_str() {
                "本地模型返回 HTTP 401，未重试" => Self::API_AUTH.into(),
                "本地模型返回 HTTP 403，未重试"
                | "本地模型返回 HTTP 404，未重试"
                | "本地模型返回 HTTP 405，未重试"
                | "本地模型返回 HTTP 501，未重试"
                | "本地响应不是 JSON" => Self::NO_CATALOG.into(),
                _ => e,
            })?;
        // Some compatible gateways expose /models but return an empty list
        // for the current account. This is no evidence against a typed ID.
        if !strata
            && !listing["data"]
                .as_array()
                .is_some_and(|rows| rows.iter().any(|row| catalog_id(row, false).is_some()))
        {
            return Err(Self::NO_CATALOG.into());
        }
        let row = listing["data"]
            .as_array()
            .and_then(|rows| rows.iter().find(|item| item["id"] == model))
            .ok_or(Self::NOT_LISTED)?;
        if strata
            && row["owned_by"] == "strata"
            && row["loaded"] != true
            && !matches!(row["status"]["value"].as_str(), Some("loaded" | "ready"))
        {
            return Err(Self::MODEL_IDLE.into());
        }
        if row["loaded"] == false
            || row["status"]["value"]
                .as_str()
                .is_some_and(|v| v != "loaded" && v != "ready")
        {
            return Err(Self::MODEL_IDLE.into());
        }
        let mut info = ModelMetadata::listed(row);
        // Older Strata builds may only publish the running limit or image
        // support on /health. Never forward chat credentials to that endpoint.
        if strata
            && (info.runtime.is_none() || info.vision.is_none())
            && matches!(
                self.config.base_url.trim_end_matches('/'),
                "http://127.0.0.1:8085" | "http://127.0.0.1:8085/v1"
            )
        {
            let health = self
                .http
                .get("http://127.0.0.1:8085/health")
                .timeout(Duration::from_millis(800));
            if let Ok(data) = bounded(health, 65536).await {
                info.merge_strata_health(&data, model);
            }
        }
        Ok(info)
    }

    /// Explicit catalog action on a saved provider or a draft. This never generates text
    /// or treats an advertised model as evidence of a running model.
    pub async fn provider_catalog(&self) -> Result<Vec<String>, &'static str> {
        Ok(self
            .catalog_details()
            .await?
            .into_iter()
            .map(|(name, _)| name)
            .collect())
    }

    pub async fn catalog_details(&self) -> Result<Vec<(String, ModelMetadata)>, &'static str> {
        let ollama = self.config.protocol == DirectProtocol::OllamaChat;
        let path = if ollama { "/api/tags" } else { "/v1/models" };
        // Manual discovery may take longer than a background readiness check.
        // Never probe a second endpoint or follow a redirect with credentials.
        let request = self.metadata(path).timeout(Duration::from_secs(12));
        let result = bounded_json(request, 4 * 1024 * 1024)
            .await
            .map_err(|e| match e {
                MetadataError::Transport(reason) => reason,
                MetadataError::Timeout | MetadataError::Http(408 | 504) => "timeout",
                MetadataError::Http(401) => "key",
                MetadataError::Http(403) => "restricted",
                MetadataError::Http(429) => "rate_limited",
                MetadataError::Http(404 | 405 | 501) => "unsupported",
                MetadataError::Http(300..=399) => "redirect",
                MetadataError::Http(500..=599) => "service_error",
                MetadataError::Http(_) => "rejected",
                MetadataError::Incomplete => "incomplete",
                MetadataError::Format => "format",
                MetadataError::TooLarge => "too_large",
            })?;
        catalog_rows(&result, ollama)
    }

    /// For the local settings picker only. Never enumerate another host or
    /// attach keys, chat history or preconfigured provider headers.
    pub async fn local_model_list(&self) -> Result<Vec<(String, bool)>, String> {
        if !self.config.api_key.is_empty() || !self.config.extra_headers.is_empty() {
            return Err("只允许读取公开模型列表".into());
        }
        let base = self.config.base_url.trim_end_matches('/');
        match (self.config.protocol, base) {
            (DirectProtocol::OllamaChat, "http://127.0.0.1:11434") => {
                let ps = bounded(self.metadata("/api/ps"), 512 * 1024).await?;
                let tags = bounded(self.metadata("/api/tags"), 1024 * 1024).await.ok();
                Ok(model_metadata::local_names(&ps, tags.as_ref(), true))
            }
            (DirectProtocol::OpenaiChat, "http://127.0.0.1:8085" | "http://127.0.0.1:8085/v1") => {
                let listing = bounded(self.metadata("/v1/models"), 1024 * 1024).await?;
                Ok(model_metadata::local_names(&listing, None, false))
            }
            _ => Err("不支持自动读取该地址的模型列表".into()),
        }
    }

    /// No generic API can prove a quota. Accept only an explicit, fresh receipt
    /// for this model from a preconfigured read-only path on the same service.
    pub async fn verify_zero_cap(&self, model: &str, path: &str) -> bool {
        if !self.config.verify_tls
            || !path.starts_with('/')
            || path.contains("//")
            || !path
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_'))
        {
            return false;
        }
        let Ok(data) = bounded(self.metadata(path).query(&[("model", model)]), 8192).await else {
            return false;
        };
        let Ok(now) = SystemTime::now().duration_since(UNIX_EPOCH) else {
            return false;
        };
        quota_proven(&data, model, now.as_secs())
    }
}
fn quota_proven(v: &Value, model: &str, now: u64) -> bool {
    v["model"] == model
        && v["hard_limit"] == true
        && v["max_extra_cost_micros"].as_u64() == Some(0)
        && v["remaining_requests"].as_u64().is_some_and(|n| n > 0)
        && v["checked_at"]
            .as_u64()
            .is_some_and(|t| t <= now && now - t <= 30)
        && v["valid_until"].as_u64().is_some_and(|t| t > now)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn catalog_and_chat_share_the_same_pasted_credential() {
        for raw in [
            "sample-test-only",
            " \u{feff}sample-test-only\u{200b} ",
            "bEaReR  sample-test-only\r\n",
        ] {
            let cfg =
                DirectClientConfig::new(DirectProtocol::OpenaiChat, "https://fixture.invalid", raw)
                    .unwrap();
            let client = DirectClient::new(cfg).unwrap();
            let get = client.metadata("/v1/models").build().unwrap();
            let (_, headers, _) =
                build_request_spec(&client.config, &CanonicalChatRequest::new("m", vec![]))
                    .unwrap();
            assert!(get.headers()[AUTHORIZATION] == "Bearer sample-test-only");
            assert!(headers[AUTHORIZATION] == get.headers()[AUTHORIZATION]);
        }
        for bad in ["sample\u{200b}test", "\u{feff}", "a\nb"] {
            let cfg =
                DirectClientConfig::new(DirectProtocol::OpenaiChat, "https://fixture.invalid", bad)
                    .unwrap();
            assert!(
                matches!(DirectClient::new(cfg), Err(e) if e.category == ErrorCategory::Authentication)
            );
        }
        assert!(
            wire_key(DirectProtocol::AnthropicMessages, "Bearer sample").unwrap()
                == "Bearer sample"
        );
        assert!(wire_key(DirectProtocol::OpenaiChat, "").unwrap().is_empty());
    }

    #[tokio::test]
    async fn catalog_dns_and_header_failures_are_distinct_without_real_dns() {
        struct FailingDns;
        impl reqwest::dns::Resolve for FailingDns {
            fn resolve(&self, _: reqwest::dns::Name) -> reqwest::dns::Resolving {
                Box::pin(async { Err(std::io::Error::other("synthetic resolver").into()) })
            }
        }
        let cfg =
            DirectClientConfig::new(DirectProtocol::OpenaiChat, "https://fixture.invalid", "")
                .unwrap();
        let mut client = DirectClient::new(cfg).unwrap();
        client.http = reqwest::Client::builder()
            .no_proxy()
            .dns_resolver(std::sync::Arc::new(FailingDns))
            .build()
            .unwrap();
        assert_eq!(client.provider_catalog().await, Err("dns"));
        let malformed = client
            .metadata("/v1/models")
            .header("x-fixture", "invalid\nvalue");
        assert!(matches!(
            bounded_json(malformed, 256).await,
            Err(MetadataError::Transport("request_build"))
        ));
    }

    #[test]
    fn catalog_endpoints_keep_the_gateway_and_never_duplicate_a_version() {
        use crate::{DirectClientConfig, DirectProtocol};
        for (base, prefix) in [
            ("", "/v1"),
            ("/v1/", "/v1"),
            ("/proxy/v1/chat/completions", "/proxy/v1"),
            ("/proxy/v2/models/", "/proxy/v2"),
            ("/chat/completions", ""),
        ] {
            let host = "https://fixture.invalid";
            let cfg =
                DirectClientConfig::new(DirectProtocol::OpenaiChat, &format!("{host}{base}"), "")
                    .unwrap();
            assert_eq!(cfg.endpoint("/v1/models"), format!("{host}{prefix}/models"));
            assert_eq!(
                cfg.endpoint("/v1/chat/completions"),
                format!("{host}{prefix}/chat/completions")
            );
        }
        let cfg = DirectClientConfig::new(
            DirectProtocol::OllamaChat,
            "http://127.0.0.1:11434/api/chat",
            "",
        )
        .unwrap();
        assert_eq!(cfg.endpoint("/api/tags"), "http://127.0.0.1:11434/api/tags");
    }

    #[test]
    fn catalog_distinguishes_empty_from_malformed_and_preserves_order() {
        for list in [
            json!({"data":[{"id":"b"},{"id":"a"},{"id":"b"}]}),
            json!({"models":["b",{"name":"a"}]}),
            json!({"data":{"models":[{"model":"b"},"a"]}}),
            json!(["b", "a", "b"]),
        ] {
            assert_eq!(offered_models(&list, false).unwrap(), ["b", "a"]);
        }
        assert!(offered_models(&json!({"data":[]}), false)
            .unwrap()
            .is_empty());
        for value in [
            json!({"error":"untrusted"}),
            json!({"data":[{}]}),
            json!("wrong"),
        ] {
            assert_eq!(offered_models(&value, false), Err("format"));
        }
        let names: Vec<_> = (0..500).map(|i| format!("model-{i}")).collect();
        assert_eq!(
            offered_models(&json!({"data":names}), false).unwrap(),
            names
        );
        assert_eq!(
            offered_models(&json!({"models":[{"model":"test:1"}]}), true).unwrap(),
            ["test:1"]
        );
    }

    #[test]
    fn quota_must_be_recent_positive_model_bound_and_hard_capped() {
        let receipt = json!({"model":"x","hard_limit":true,"max_extra_cost_micros":0,"remaining_requests":1,"checked_at":99,"valid_until":140});
        assert!(quota_proven(&receipt, "x", 100));
        assert!(!quota_proven(&receipt, "y", 100));
        for (field, wrong) in [
            ("hard_limit", json!(false)),
            ("max_extra_cost_micros", json!(1)),
            ("remaining_requests", json!(0)),
            ("checked_at", json!(68)),
            ("checked_at", json!(101)),
            ("valid_until", json!(100)),
        ] {
            let mut v = receipt.clone();
            v[field] = wrong;
            assert!(!quota_proven(&v, "x", 100));
            v[field] = Value::Null;
            assert!(!quota_proven(&v, "x", 100));
        }
    }
}
