//! Explicit discovery only. A model listing does not imply the account can run it.
use super::{provider_headers, DirectClient, DirectClientConfig, DirectError, DirectProtocol};
use meapet_protocol::ErrorCategory;
use reqwest::{header::ACCEPT, redirect::Policy};
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashSet},
    error::Error,
    io,
    time::Duration,
};

const MAX_BYTES: usize = 4 * 1024 * 1024;
const TOO_LARGE: &str = "模型列表过大，可以手填模型名。";
const BAD_FORMAT: &str = "无法识别模型列表，可以手填模型名。";

#[derive(Debug, Default, serde::Serialize)]
pub struct ModelCatalog {
    pub models: Vec<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub limits: BTreeMap<String, ReportedLimits>,
}

#[derive(Debug, Default, PartialEq, Eq, serde::Serialize)]
pub struct ReportedLimits {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u32>,
}

fn positive(n: &Value) -> Option<u32> {
    n.as_u64()
        .and_then(|v| v.try_into().ok())
        .or_else(|| n.as_str()?.trim().parse().ok())
        .filter(|v| *v > 0)
}

impl ReportedLimits {
    fn parse(row: &Value) -> Self {
        // Never substitute an output limit or infer a window from the model ID.
        let context_window = [
            &row["context_window"],
            &row["meta"]["n_ctx"],
            &row["n_ctx"],
            &row["context_length"],
            &row["max_context_length"],
            &row["max_model_len"],
            &row["limit"]["context"],
        ]
        .into_iter()
        .find_map(positive);
        let max_output_tokens = [
            &row["max_output_tokens"],
            &row["max_completion_tokens"],
            &row["top_provider"]["max_completion_tokens"],
            &row["limit"]["output"],
        ]
        .into_iter()
        .find_map(positive);
        Self {
            context_window,
            max_output_tokens,
        }
    }
}

impl DirectClientConfig {
    pub fn catalog_endpoint(&self) -> String {
        self.endpoint(if self.protocol == DirectProtocol::OllamaChat {
            "/api/tags"
        } else {
            "/v1/models"
        })
    }

    /// One GET without following redirects, submitting chat data or retrying.
    pub async fn provider_catalog(&self) -> Result<Vec<String>, DirectError> {
        Ok(self.catalog_with_limits().await?.models)
    }

    pub async fn catalog_with_limits(&self) -> Result<ModelCatalog, DirectError> {
        let headers = provider_headers(self)?;
        let mut response = DirectClient::http_client(self, Policy::none())?
            .get(self.catalog_endpoint())
            .headers(headers)
            .header(ACCEPT, "application/json")
            .timeout(Duration::from_secs(12))
            .send()
            .await
            .map_err(transport_error)?;
        let status = response.status();
        if !status.is_success() {
            use ErrorCategory::*;
            let (category, reason) = match status.as_u16() {
                300..=399 => (Protocol, "服务要求跳转，请检查服务地址。"),
                401 => (Authentication, "请检查 API 密钥。"),
                403 => (Permission, "服务拒绝访问模型列表，请检查账号权限。"),
                404 | 405 | 501 => (Protocol, "此地址不提供模型列表，可以手填模型名。"),
                408 | 504 => (Timeout, "获取模型超时，请稍后重试。"),
                429 => (RateLimit, "请求过于频繁，请稍后重试。"),
                500..=599 => (BackendUnavailable, "模型服务暂时不可用。"),
                _ => (Protocol, "服务拒绝了模型列表请求。"),
            };
            return Err(DirectError::new(
                category,
                format!("{reason} (HTTP {})", status.as_u16()),
                false,
            ));
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(transport_error)? {
            if bytes.len() + chunk.len() > MAX_BYTES {
                return Err(protocol_error(TOO_LARGE));
            }
            bytes.extend_from_slice(&chunk);
        }
        let body = serde_json::from_slice(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes))
            .map_err(|_| protocol_error(BAD_FORMAT))?;
        offered_models(&body, self.protocol == DirectProtocol::OllamaChat)
    }
}

fn protocol_error(message: &str) -> DirectError {
    DirectError::new(ErrorCategory::Protocol, message, false)
}

fn offered_models(body: &Value, ollama: bool) -> Result<ModelCatalog, DirectError> {
    let rows = if ollama {
        body["models"].as_array()
    } else {
        body["data"]
            .as_array()
            .or_else(|| body["models"].as_array())
            .or_else(|| body["data"]["models"].as_array())
            .or_else(|| body.as_array())
    }
    .ok_or_else(|| protocol_error(BAD_FORMAT))?;
    let mut seen = HashSet::new();
    let mut catalog = ModelCatalog::default();
    for row in rows {
        let id = if ollama {
            row["model"].as_str()
        } else {
            row["id"].as_str()
        }
        .or_else(|| row.as_str())
        .or_else(|| row["model"].as_str())
        .or_else(|| row["name"].as_str());
        let Some(id) = id.filter(|s| {
            !s.is_empty() && s.len() <= 160 && s.trim() == *s && !s.chars().any(char::is_control)
        }) else {
            continue;
        };
        if seen.insert(id) {
            if catalog.models.len() == 4096 {
                return Err(protocol_error(TOO_LARGE));
            }
            catalog.models.push(id.to_owned());
            let limits = ReportedLimits::parse(row);
            if limits != ReportedLimits::default() {
                catalog.limits.insert(id.to_owned(), limits);
            }
        }
    }
    if catalog.models.is_empty() && !rows.is_empty() {
        return Err(protocol_error(BAD_FORMAT));
    }
    Ok(catalog)
}

// Never expose reqwest's error text, a URL or an upstream error body to the panel.
fn transport_error(error: reqwest::Error) -> DirectError {
    if error.is_timeout() {
        return DirectError::new(ErrorCategory::Timeout, "获取模型超时，请稍后重试。", false);
    }
    let message = if error.is_builder() {
        "无法构造请求，请检查服务地址和 API 密钥。"
    } else if error.is_body() || error.is_decode() {
        "未能读完模型列表，请重试。"
    } else if error.is_connect() {
        connection_reason(&error)
    } else {
        "未收到服务响应，请检查地址和网络。"
    };
    DirectError::new(ErrorCategory::Connection, message, false)
}

fn connection_reason(error: &(dyn Error + 'static)) -> &'static str {
    let mut source = error.source();
    while let Some(cause) = source {
        if let Some(tls) = cause.downcast_ref::<rustls::Error>() {
            return match tls {
                rustls::Error::InvalidCertificate(_) => "服务证书验证失败，请检查域名和系统时间。",
                _ => "无法与服务建立安全连接。",
            };
        }
        if let Some(io) = cause.downcast_ref::<io::Error>() {
            if io.kind() == io::ErrorKind::ConnectionRefused {
                return "连接被拒绝，请检查服务地址和代理端口。";
            }
            // hyper-rustls can nest a TLS error inside two io::Errors.
            if let Some(inner) = io.get_ref() {
                source = Some(inner);
                continue;
            }
        }
        // hyper-util exposes the DNS stage through a private ConnectError.
        if cause.to_string() == "dns error" {
            return "无法解析服务域名，请检查地址和网络。";
        }
        source = cause.source();
    }
    "无法建立连接，请检查服务地址和网络。"
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::dns::{Name, Resolve, Resolving};

    #[test]
    fn catalog_keeps_only_exact_reported_limits() {
        let catalog = offered_models(
            &serde_json::json!({"data":[
                {"id":"named-1M"},
                {"id":"named","context_window":32768,"max_output_tokens":6144},
                {"id":"output-only","max_output_tokens":393216,"context_window":0},
                {"id":"other","context_length":"1048576","max_completion_tokens":-1},
                {"id":"__proto__","max_tokens":512}
            ]}),
            false,
        )
        .unwrap();
        assert_eq!(catalog.models.len(), 5);
        assert_eq!(catalog.limits.len(), 3);
        assert_eq!(catalog.limits["named"].context_window, Some(32768));
        assert_eq!(catalog.limits["named"].max_output_tokens, Some(6144));
        assert_eq!(catalog.limits["output-only"].context_window, None);
        assert_eq!(catalog.limits["other"].context_window, Some(1_048_576));
        assert_eq!(catalog.limits["other"].max_output_tokens, None);
    }

    #[test]
    fn catalog_paths_never_strip_the_host() {
        for (base, expected) in [
            ("https://models", "https://models/v1/models"),
            (
                "https://chat/completions",
                "https://chat/completions/v1/models",
            ),
            (
                "https://example.invalid/v1/",
                "https://example.invalid/v1/models",
            ),
            (
                "https://example.invalid/chat/completions",
                "https://example.invalid/models",
            ),
        ] {
            let cfg = DirectClientConfig::new(DirectProtocol::OpenaiChat, base, "").unwrap();
            assert_eq!(cfg.catalog_endpoint(), expected);
        }
    }

    #[tokio::test]
    async fn dns_failure_and_invalid_header_have_distinct_safe_messages() {
        struct FailingDns;
        impl Resolve for FailingDns {
            fn resolve(&self, _: Name) -> Resolving {
                Box::pin(async { Err(io::Error::other("synthetic failure").into()) })
            }
        }
        let client = reqwest::Client::builder()
            .no_proxy()
            .dns_resolver(std::sync::Arc::new(FailingDns))
            .build()
            .unwrap();
        let request = || client.get("https://example.invalid/v1/models");
        let dns = transport_error(request().send().await.unwrap_err());
        assert!(dns.safe_message.contains("域名") && !dns.safe_message.contains("example.invalid"));
        let malformed = request()
            .header("x-test", "bad\nvalue")
            .send()
            .await
            .unwrap_err();
        assert!(transport_error(malformed).safe_message.contains("构造请求"));
    }
}
