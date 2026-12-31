//! Optional dense vector embedding client supporting OpenAI-compatible `/v1/embeddings`
//! and Ollama `/api/embed` endpoints. Strictly UI-free with safe secret redaction.

use std::fmt;
use std::fs;
use std::time::Duration;

use meapet_protocol::ErrorCategory;
use reqwest::header::{HeaderMap, HeaderValue, AUTHORIZATION, CONTENT_TYPE};
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use crate::types::{validate_base_url, DirectError};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EmbeddingProtocol {
    Openai,
    Ollama,
}

impl EmbeddingProtocol {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "ollama" | "ollama_embed" => EmbeddingProtocol::Ollama,
            _ => EmbeddingProtocol::Openai,
        }
    }
}

#[derive(Clone)]
pub struct EmbeddingClientConfig {
    pub protocol: EmbeddingProtocol,
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    pub timeout_seconds: u64,
    pub verify_tls: bool,
    pub ca_file: String,
}

impl fmt::Debug for EmbeddingClientConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EmbeddingClientConfig")
            .field("protocol", &self.protocol)
            .field("base_url", &self.base_url)
            .field("api_key", &if self.api_key.is_empty() { "" } else { "***" })
            .field("model", &self.model)
            .field("timeout_seconds", &self.timeout_seconds)
            .finish()
    }
}

impl EmbeddingClientConfig {
    pub fn new(
        protocol: EmbeddingProtocol,
        base_url: &str,
        api_key: impl Into<String>,
        model: impl Into<String>,
    ) -> Result<Self, DirectError> {
        let normalized = validate_base_url(base_url)?;
        let model_clean = model.into().trim().to_string();
        if model_clean.is_empty() {
            return Err(DirectError::new(
                ErrorCategory::Protocol,
                "Embedding 模型名称不能为空。",
                false,
            ));
        }
        Ok(Self {
            protocol,
            base_url: normalized,
            api_key: api_key.into().trim().to_string(),
            model: model_clean,
            timeout_seconds: 30,
            verify_tls: true,
            ca_file: String::new(),
        })
    }

    pub fn endpoint(&self, path: &str) -> String {
        let mut target = format!("/{}", path.trim_start_matches('/'));
        if self.base_url.to_ascii_lowercase().ends_with("/v1")
            && target.to_ascii_lowercase().starts_with("/v1/")
        {
            target = target[3..].to_string();
        }
        format!("{}{}", self.base_url, target)
    }
}

pub struct EmbeddingClient {
    config: EmbeddingClientConfig,
    http: reqwest::Client,
}

impl EmbeddingClient {
    pub fn new(config: EmbeddingClientConfig) -> Result<Self, DirectError> {
        let mut builder = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(config.timeout_seconds.max(5)))
            .user_agent("MeaPet-Rust/0.1");

        if crate::is_loopback(&config.base_url) {
            builder = builder.no_proxy();
        }
        if !config.verify_tls {
            builder = builder.danger_accept_invalid_certs(true);
        }
        if !config.ca_file.is_empty() {
            let pem = fs::read(&config.ca_file).map_err(|_| {
                DirectError::new(
                    ErrorCategory::Protocol,
                    "Embedding 接口 CA 证书文件不存在或无法读取。",
                    false,
                )
            })?;
            let cert = reqwest::Certificate::from_pem(&pem).map_err(|_| {
                DirectError::new(
                    ErrorCategory::Protocol,
                    "Embedding 接口 CA 证书文件格式无效。",
                    false,
                )
            })?;
            builder = builder.add_root_certificate(cert);
        }

        let http = builder.build().map_err(|_| {
            DirectError::new(
                ErrorCategory::InternalError,
                "初始化 Embedding HTTP 客户端失败。",
                false,
            )
        })?;
        Ok(Self { config, http })
    }

    /// Generates dense `f32` embeddings for one or more texts.
    pub async fn embed_texts(
        &self,
        inputs: &[String],
        cancel: CancellationToken,
    ) -> Result<Vec<Vec<f32>>, DirectError> {
        if inputs.is_empty() {
            return Ok(Vec::new());
        }
        let mut headers = HeaderMap::new();
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        if !self.config.api_key.is_empty() {
            if let Ok(val) = HeaderValue::from_str(&format!("Bearer {}", self.config.api_key)) {
                headers.insert(AUTHORIZATION, val);
            }
        }

        let (url, body) = match self.config.protocol {
            EmbeddingProtocol::Openai => (
                self.config.endpoint("/v1/embeddings"),
                json!({
                    "model": self.config.model,
                    "input": inputs,
                }),
            ),
            EmbeddingProtocol::Ollama => (
                self.config.endpoint("/api/embed"),
                json!({
                    "model": self.config.model,
                    "input": inputs,
                }),
            ),
        };

        let send_fut = self.http.post(&url).headers(headers).json(&body).send();
        let response = tokio::select! {
            _ = cancel.cancelled() => {
                return Err(DirectError::new(ErrorCategory::Cancelled, "Embedding 请求已取消。", false));
            }
            res = send_fut => res.map_err(|e| {
                if e.is_timeout() {
                    DirectError::new(ErrorCategory::Timeout, "Embedding 接口超时。", true)
                } else {
                    DirectError::new(ErrorCategory::Connection, "无法连接 Embedding 接口。", true)
                }
            })?,
        };

        let status = response.status().as_u16();
        if status >= 400 {
            let cat = match status {
                401 => ErrorCategory::Authentication,
                403 => ErrorCategory::Permission,
                429 => ErrorCategory::RateLimit,
                500..=599 => ErrorCategory::BackendUnavailable,
                _ => ErrorCategory::Protocol,
            };
            return Err(DirectError::new(
                cat,
                format!("Embedding 接口返回错误状态码 HTTP {status}。"),
                matches!(status, 429 | 500..=599),
            ));
        }

        let payload: Value = response.json().await.map_err(|_| {
            DirectError::new(
                ErrorCategory::Protocol,
                "Embedding 响应 JSON 解析失败。",
                false,
            )
        })?;

        parse_embedding_response(self.config.protocol, &payload, inputs.len())
    }
}

fn parse_f32_array(val: &Value) -> Option<Vec<f32>> {
    let arr = val.as_array()?;
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        out.push(item.as_f64()? as f32);
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

fn parse_embedding_response(
    protocol: EmbeddingProtocol,
    payload: &Value,
    expected_len: usize,
) -> Result<Vec<Vec<f32>>, DirectError> {
    match protocol {
        EmbeddingProtocol::Openai => {
            let data = payload
                .get("data")
                .and_then(Value::as_array)
                .ok_or_else(|| {
                    DirectError::new(
                        ErrorCategory::Protocol,
                        "OpenAI Embedding 响应缺少 data 数组。",
                        false,
                    )
                })?;
            let mut indexed: Vec<(usize, Vec<f32>)> = Vec::with_capacity(data.len());
            for (pos, item) in data.iter().enumerate() {
                let idx = item
                    .get("index")
                    .and_then(Value::as_u64)
                    .map(|n| n as usize)
                    .unwrap_or(pos);
                let vec = item
                    .get("embedding")
                    .and_then(parse_f32_array)
                    .ok_or_else(|| {
                        DirectError::new(
                            ErrorCategory::Protocol,
                            "OpenAI Embedding 条目缺少有效向量。",
                            false,
                        )
                    })?;
                indexed.push((idx, vec));
            }
            indexed.sort_by_key(|(idx, _)| *idx);
            let vectors: Vec<Vec<f32>> = indexed.into_iter().map(|(_, v)| v).collect();
            if vectors.len() != expected_len {
                return Err(DirectError::new(
                    ErrorCategory::Protocol,
                    "Embedding 返回数量与输入条数不匹配。",
                    false,
                ));
            }
            Ok(vectors)
        }
        EmbeddingProtocol::Ollama => {
            if let Some(arr) = payload.get("embeddings").and_then(Value::as_array) {
                let mut vectors = Vec::with_capacity(arr.len());
                for item in arr {
                    let vec = parse_f32_array(item).ok_or_else(|| {
                        DirectError::new(
                            ErrorCategory::Protocol,
                            "Ollama Embedding 返回了无效向量。",
                            false,
                        )
                    })?;
                    vectors.push(vec);
                }
                if vectors.len() != expected_len {
                    return Err(DirectError::new(
                        ErrorCategory::Protocol,
                        "Ollama Embedding 返回数量与输入条数不匹配。",
                        false,
                    ));
                }
                return Ok(vectors);
            }
            if let Some(single) = payload.get("embedding").and_then(parse_f32_array) {
                if expected_len == 1 {
                    return Ok(vec![single]);
                }
            }
            Err(DirectError::new(
                ErrorCategory::Protocol,
                "Ollama Embedding 响应缺少 embeddings 字段。",
                false,
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_openai_and_ollama_embedding_responses() {
        let openai = json!({
            "data": [
                {"index": 1, "embedding": [0.0, 1.0]},
                {"index": 0, "embedding": [1.0, 0.0]}
            ]
        });
        let vecs = parse_embedding_response(EmbeddingProtocol::Openai, &openai, 2).unwrap();
        assert_eq!(vecs[0], vec![1.0, 0.0]);
        assert_eq!(vecs[1], vec![0.0, 1.0]);

        let ollama = json!({
            "embeddings": [[0.25, 0.75]]
        });
        let vecs2 = parse_embedding_response(EmbeddingProtocol::Ollama, &ollama, 1).unwrap();
        assert_eq!(vecs2[0], vec![0.25, 0.75]);
    }
}
