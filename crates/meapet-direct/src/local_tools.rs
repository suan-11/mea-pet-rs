//! One bounded function call through an approved route. No parsing tool commands from prose, streaming
//! fragments or reasoning, and no retry or second request to narrate the result.
use super::*;
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Arguments {
    adapter: String,
}

fn invalid() -> DirectError {
    DirectError::new(
        ErrorCategory::Protocol,
        "模型没有返回唯一且符合授权范围的工具调用。本次没有执行工具。",
        false,
    )
}

fn parse(
    protocol: DirectProtocol,
    payload: &Value,
    expected: &str,
    allowed: &[String],
) -> Result<String, DirectError> {
    if !payload["error"].is_null() {
        return Err(invalid());
    }
    let message = match protocol {
        DirectProtocol::OpenaiChat => {
            let [choice] = payload["choices"]
                .as_array()
                .ok_or_else(invalid)?
                .as_slice()
            else {
                return Err(invalid());
            };
            if choice["finish_reason"] != "tool_calls" {
                return Err(invalid());
            }
            &choice["message"]
        }
        DirectProtocol::OllamaChat
            if payload["done"] == true
                && (payload["done_reason"].is_null() || payload["done_reason"] == "stop") =>
        {
            &payload["message"]
        }
        _ => return Err(invalid()),
    };
    if message["role"] != "assistant"
        || !(message["content"].is_null()
            || message["content"]
                .as_str()
                .is_some_and(|s| s.trim().is_empty()))
        || !message["function_call"].is_null()
        || !message["refusal"].is_null()
    {
        return Err(invalid());
    }
    let [call] = message["tool_calls"]
        .as_array()
        .ok_or_else(invalid)?
        .as_slice()
    else {
        return Err(invalid());
    };
    let function = &call["function"];
    if function["name"] != expected
        || !(call["type"] == "function"
            || (protocol == DirectProtocol::OllamaChat && call["type"].is_null()))
    {
        return Err(invalid());
    }
    let args = &function["arguments"];
    let args: Arguments = match protocol {
        DirectProtocol::OpenaiChat => serde_json::from_str(args.as_str().ok_or_else(invalid)?),
        DirectProtocol::OllamaChat => serde_json::from_value(args.clone()),
        _ => return Err(invalid()),
    }
    .map_err(|_| invalid())?;
    allowed
        .contains(&args.adapter)
        .then_some(args.adapter)
        .ok_or_else(invalid)
}

impl DirectClient {
    /// The host supplies a fixed function and a short, closed list of adapters.
    /// Never pass the normal conversation, attachments or credentials as context.
    pub async fn local_tool_call(
        &self,
        model: &str,
        purpose: &str,
        name: &str,
        adapters: &[String],
        cancel: CancellationToken,
    ) -> Result<String, DirectError> {
        if cancel.is_cancelled() {
            return Err(DirectError::new(
                ErrorCategory::Cancelled,
                "请求已取消。",
                false,
            ));
        }
        if !is_loopback(&self.config.base_url) {
            return Err(invalid());
        }
        self.tool_request(model, purpose, name, adapters, cancel)
            .await
    }

    /// Only used after an explicit ToolRouting grant and a cost/availability
    /// check by Model Router. No plugin IDs, paths, prompts or user history are
    /// sent to a remote selector. Translate back through this request's slots.
    pub async fn routed_tool_call(
        &self,
        model: &str,
        purpose: &'static str,
        name: &'static str,
        adapters: &[String],
        cancel: CancellationToken,
    ) -> Result<String, DirectError> {
        let base = &self.config.base_url;
        if !self.config.verify_tls
            || !(1..=16).contains(&adapters.len())
            || !(is_loopback(base)
                || url::Url::parse(base).is_ok_and(|u| {
                    u.scheme() == "https"
                        && u.username().is_empty()
                        && u.password().is_none()
                        && u.host().is_some()
                        && u.query().is_none()
                        && u.fragment().is_none()
                }))
        {
            return Err(invalid());
        }
        let slots: Vec<_> = (0..adapters.len())
            .map(|i| format!("option_{}", i + 1))
            .collect();
        let chosen = self
            .tool_request(model, purpose, name, &slots, cancel)
            .await?;
        let pos = slots
            .iter()
            .position(|s| s == &chosen)
            .ok_or_else(invalid)?;
        Ok(adapters[pos].clone())
    }

    async fn tool_request(
        &self,
        model: &str,
        purpose: &str,
        name: &str,
        adapters: &[String],
        cancel: CancellationToken,
    ) -> Result<String, DirectError> {
        if cancel.is_cancelled() {
            return Err(DirectError::new(
                ErrorCategory::Cancelled,
                "请求已取消。",
                false,
            ));
        }
        if !matches!(
            self.config.protocol,
            DirectProtocol::OpenaiChat | DirectProtocol::OllamaChat
        ) || !matches!(
            name,
            "meapet_cli_status" | "meapet_prepare_skill" | "meapet_consult"
        ) || !(1..=16).contains(&adapters.len())
            || purpose.len() > 768
            || adapters.iter().any(|s| {
                s.is_empty()
                    || s.len() > 64
                    || !s
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
            })
        {
            return Err(invalid());
        }
        let mut req = CanonicalChatRequest::new(model, vec![
            CanonicalMessage::text("system",
                "只能从本次提供的连接器中选择一个，调用指定函数一次。不要输出文字。不能执行命令或授权。"),
            CanonicalMessage::text("user", purpose),
        ]);
        req.temperature = 0.0;
        req.max_tokens = 192;
        req.extra.insert("tools".into(), json!([{"type":"function","function":{
            "name":name,"description":purpose,
            "parameters":{"type":"object","properties":{"adapter":{"type":"string","enum":adapters}},
                "required":["adapter"],"additionalProperties":false}
        }}]));
        if self.config.protocol == DirectProtocol::OpenaiChat {
            // Use the same bounded non-thinking mode as the local Strata skill
            // generator. Do not pass vendor extensions to remote selectors.
            if matches!(
                self.config.base_url.trim_end_matches('/'),
                "http://127.0.0.1:8085" | "http://127.0.0.1:8085/v1"
            ) {
                req.extra.insert(
                    "chat_template_kwargs".into(),
                    json!({"enable_thinking":false}),
                );
            }
            req.extra.insert(
                "tool_choice".into(),
                json!({"type":"function","function":{"name":name}}),
            );
            req.extra.insert("parallel_tool_calls".into(), json!(false));
        }
        let payload = self.complete_json(&req, cancel, Some(32 * 1024)).await?;
        parse(self.config.protocol, &payload, name, adapters)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const NAME: &str = "meapet_prepare_skill";
    fn call() -> Value {
        json!({"type":"function","function":{"name":NAME,"arguments":{"adapter":"checked"}}})
    }
    fn message() -> Value {
        json!({"role":"assistant","content":"","tool_calls":[call()]})
    }
    #[test]
    fn both_wire_formats_require_explicit_completion_and_one_closed_argument() {
        let allowed = ["checked".to_owned()];
        let mut o = json!({"done":true,"message":message()});
        let ollama = |p: &Value| parse(DirectProtocol::OllamaChat, p, NAME, &allowed);
        assert_eq!(ollama(&o).unwrap(), "checked");
        for bad in [
            json!({"adapter":"checked","cmd":"ignored"}),
            json!({"adapter":"other"}),
            json!({"adapter":"checked","approved":true}),
            json!({"adapter":"checked","input":"private"}),
            json!("checked"),
        ] {
            o["message"]["tool_calls"][0]["function"]["arguments"] = bad;
            assert!(ollama(&o).is_err());
        }
        o["message"] = message();
        o["done"] = json!(false);
        assert!(ollama(&o).is_err());
        o["done"] = json!(true);
        o["message"]["tool_calls"] = json!([call(), call()]);
        assert!(ollama(&o).is_err());
        o["message"] = message();
        o["message"]["content"] = json!("approved");
        assert!(ollama(&o).is_err());
        o["message"]["content"] = Value::Null;
        o["message"]["tool_calls"][0]["function"]["name"] = json!("confirm_author");
        assert!(ollama(&o).is_err());
        let mut a = json!({"choices":[{"finish_reason":"tool_calls","message":message()}]});
        let openai = |p: &Value| parse(DirectProtocol::OpenaiChat, p, NAME, &allowed);
        assert!(openai(&a).is_err());
        a["choices"][0]["message"]["tool_calls"][0]["function"]["arguments"] =
            json!(r#"{"adapter":"checked"}"#);
        assert_eq!(openai(&a).unwrap(), "checked");
        a["choices"][0]["finish_reason"] = json!("length");
        assert!(openai(&a).is_err());
        a["choices"][0]["finish_reason"] = json!("tool_calls");
        a["choices"][0]["message"]["tool_calls"][0]["function"]["arguments"] =
            json!(r#"{"adapter":"checked","adapter":"other"}"#);
        assert!(openai(&a).is_err());
    }

    #[tokio::test]
    async fn routing_over_loopback_exposes_only_ephemeral_slots_and_rejects_invented_ids() {
        use axum::{routing::post, Json, Router};
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/v1", listener.local_addr().unwrap());
        let router = Router::new().route(
            "/v1/chat/completions",
            post(move |Json(req): Json<Value>| {
                let tx = tx.clone();
                async move {
                    let chosen = if req["model"] == "fixture" {
                        "option_2"
                    } else {
                        "private-b"
                    };
                    let args = json!({"adapter":chosen}).to_string();
                    tx.send(req).unwrap();
                    Json(json!({"choices":[{"finish_reason":"tool_calls","message":{
                    "role":"assistant","content":null,"tool_calls":[{"type":"function","function":{
                        "name":"meapet_consult","arguments":args}}]}}]}))
                }
            }),
        );
        let task = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let mut config = DirectClientConfig::new(DirectProtocol::OpenaiChat, &base, "").unwrap();
        let client = DirectClient::new(config.clone()).unwrap().single_attempt();
        let ids = ["private-a".into(), "private-b".into()];
        let chosen = client
            .routed_tool_call(
                "fixture",
                "diagnose",
                "meapet_consult",
                &ids,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(chosen, "private-b");
        let req = rx.recv().await.unwrap();
        assert_eq!(
            req["tools"][0]["function"]["parameters"]["properties"]["adapter"]["enum"],
            json!(["option_1", "option_2"])
        );
        assert_eq!(req["messages"].as_array().unwrap().len(), 2);
        assert_eq!(req["messages"][1]["content"], "diagnose");
        assert!(!req.to_string().contains("private-"));
        assert_eq!(req["parallel_tool_calls"], false);
        assert!(client
            .routed_tool_call(
                "unknown",
                "diagnose",
                "meapet_consult",
                &ids,
                CancellationToken::new()
            )
            .await
            .is_err());
        rx.recv().await.unwrap();
        config.verify_tls = false;
        let client = DirectClient::new(config).unwrap();
        assert_eq!(
            client
                .routed_tool_call(
                    "fixture",
                    "diagnose",
                    "meapet_consult",
                    &ids,
                    CancellationToken::new()
                )
                .await
                .unwrap_err(),
            invalid()
        );
        assert!(rx.try_recv().is_err());
        task.abort();
    }

    #[tokio::test]
    async fn nonlocal_or_unsupported_tools_fail_before_transport() {
        for (proto, url) in [
            (DirectProtocol::OpenaiChat, "https://example.invalid"),
            (DirectProtocol::AnthropicMessages, "http://127.0.0.1:1"),
        ] {
            let client =
                DirectClient::new(DirectClientConfig::new(proto, url, "").unwrap()).unwrap();
            let err = client
                .local_tool_call(
                    "m",
                    "query",
                    NAME,
                    &["checked".into()],
                    CancellationToken::new(),
                )
                .await
                .unwrap_err();
            assert_eq!(err, invalid());
        }
    }
}
