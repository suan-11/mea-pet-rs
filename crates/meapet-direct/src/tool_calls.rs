//! Native tool envelopes. Never inspect assistant text for instructions.
//! Only publish a call at an explicit protocol boundary. A partial EOF,
//! truncated argument, or invalid ID must not execute part of a batch.
use super::*;

#[derive(Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct FunctionCall {
    pub id: String,
    pub name: String,
    pub arguments: Value,
    // Private wire continuation for providers requiring the reasoning from
    // this same turn. It never enters the transcript or a different provider.
    #[serde(skip)]
    reasoning: String,
    #[serde(skip)]
    response_items: Vec<Value>,
}
impl std::fmt::Debug for FunctionCall {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FunctionCall").finish_non_exhaustive()
    }
}

impl CanonicalChatRequest {
    // Keep previous calls and their results together within this turn. In
    // particular, a connector chosen after a status lookup needs both IDs.
    fn take_history(
        &mut self,
        key: &str,
        render: impl FnOnce(&[CanonicalMessage]) -> Vec<Value>,
    ) -> Vec<Value> {
        match self.extra.remove(key) {
            Some(Value::Array(history)) => history,
            _ => render(&self.messages),
        }
    }

    /// Definitions use OpenAI's inner {name, description, parameters} shape.
    pub fn offer_functions(&mut self, protocol: DirectProtocol, definitions: &[Value]) {
        self.extra.remove("tools");
        self.extra.remove("tool_choice");
        if definitions.is_empty() {
            return;
        }
        let tools=definitions.iter().map(|d| match protocol {
            DirectProtocol::OpenaiChat | DirectProtocol::OllamaChat => json!({"type":"function","function": d}),
            DirectProtocol::OpenaiResponses => json!({"type":"function","name":d["name"],"description":d["description"],"parameters":d["parameters"],"strict":false}),
            DirectProtocol::AnthropicMessages => json!({"name":d["name"],"description":d["description"],"input_schema":d["parameters"]}),
        }).collect();
        self.extra.insert("tools".into(), Value::Array(tools));
    }

    pub fn answer_function(
        &mut self,
        protocol: DirectProtocol,
        call: &FunctionCall,
        result: &Value,
    ) {
        self.answer_functions(protocol, &[(call.clone(), result.clone())]);
    }

    /// One assistant message per model response, with all results paired by ID.
    pub fn answer_functions(
        &mut self,
        protocol: DirectProtocol,
        answers: &[(FunctionCall, Value)],
    ) {
        let Some((first, _)) = answers.first() else {
            return;
        };
        let definitions = self.extra.remove("tools");
        self.extra.remove("tool_choice");
        let messages = match protocol {
            DirectProtocol::OpenaiChat => {
                let mut msgs = self.take_history("messages", render_openai_messages);
                let calls: Vec<_> = answers
                    .iter()
                    .map(|(c, _)| {
                        json!({"id":c.id,"type":"function",
                    "function":{"name":c.name,"arguments":c.arguments.to_string()}})
                    })
                    .collect();
                let mut reply = json!({"role":"assistant","content":null,"tool_calls":calls});
                if !first.reasoning.is_empty() {
                    reply["reasoning_content"] = json!(first.reasoning);
                }
                msgs.push(reply);
                msgs.extend(answers.iter().map(
                    |(c, r)| json!({"role":"tool","tool_call_id":c.id,"content":r.to_string()}),
                ));
                msgs
            }
            DirectProtocol::OpenaiResponses => {
                let mut input = self.take_history("input", render_responses_input);
                input.extend(first.response_items.clone());
                input.extend(answers.iter().map(|(c,_)|json!({"type":"function_call","call_id":c.id,"name":c.name,"arguments":c.arguments.to_string()})));
                input.extend(answers.iter().map(|(c,r)|json!({"type":"function_call_output","call_id":c.id,"output":r.to_string()})));
                self.extra.insert("input".into(), Value::Array(input));
                return;
            }
            DirectProtocol::AnthropicMessages => {
                let mut msgs = self.take_history("messages", |m| render_anthropic_messages(m).1);
                let calls:Vec<_>=answers.iter().map(|(c,_)|json!({"type":"tool_use","id":c.id,"name":c.name,"input":c.arguments})).collect();
                let results:Vec<_>=answers.iter().map(|(c,r)|json!({"type":"tool_result","tool_use_id":c.id,"content":r.to_string()})).collect();
                msgs.push(json!({"role":"assistant","content":calls}));
                msgs.push(json!({"role":"user","content":results}));
                if let Some(defs) = definitions {
                    self.extra.insert("tools".into(), defs);
                    self.extra
                        .insert("tool_choice".into(), json!({"type":"none"}));
                }
                msgs
            }
            DirectProtocol::OllamaChat => {
                let mut msgs = self.take_history("messages", render_ollama_messages);
                let calls: Vec<_> = answers
                    .iter()
                    .map(|(c, _)| json!({"function":{"name":c.name,"arguments":c.arguments}}))
                    .collect();
                msgs.push(json!({"role":"assistant","content":"","tool_calls":calls}));
                msgs.extend(answers.iter().map(
                    |(c, r)| json!({"role":"tool","tool_name":c.name,"content":r.to_string()}),
                ));
                msgs
            }
        };
        self.extra.insert("messages".into(), Value::Array(messages));
    }
}

fn invalid() -> DirectError {
    DirectError::new(
        ErrorCategory::Protocol,
        "模型返回的工具参数不完整，无法读取。",
        false,
    )
}

#[derive(Default)]
struct Part {
    id: String,
    name: String,
    args: String,
}

#[derive(Default)]
pub(super) struct Collector {
    parts: std::collections::BTreeMap<u64, Part>,
    reasoning: String,
    items: Vec<Value>,
    stop: Option<String>,
}
fn text(v: &Value) -> &str {
    v.as_str().unwrap_or("")
}

impl Part {
    fn begin(&mut self, id: &Value, name: &Value) -> Result<(), DirectError> {
        for (s, val) in [(&mut self.id, text(id)), (&mut self.name, text(name))] {
            if !val.is_empty() {
                if val.len() > 256 || (!s.is_empty() && val != s) {
                    return Err(invalid());
                }
                if s.is_empty() {
                    s.push_str(val)
                }
            }
        }
        Ok(())
    }
    fn argument(&mut self, v: &Value) -> Result<(), DirectError> {
        if let Some(piece) = v.as_str() {
            self.args.push_str(piece)
        } else if v.is_object() {
            self.args.push_str(&v.to_string())
        } else if !v.is_null() {
            return Err(invalid());
        }
        if self.args.len() > 128 * 1024 {
            return Err(invalid());
        }
        Ok(())
    }
}

impl Collector {
    fn part(&mut self, idx: u64) -> Result<&mut Part, DirectError> {
        if self.parts.len() >= 128 && !self.parts.contains_key(&idx) {
            return Err(invalid());
        }
        Ok(self.parts.entry(idx).or_default())
    }
    fn chat(&mut self, v: &Value) -> Result<(), DirectError> {
        if let Some(r) = v["reasoning_content"].as_str() {
            if self.reasoning.len() + r.len() <= MAX_SSE_LINE_BYTES {
                self.reasoning.push_str(r)
            }
        }
        if let Some(calls) = v["tool_calls"].as_array() {
            for (pos, c) in calls.iter().enumerate() {
                if !c["type"].is_null() && c["type"] != "function" {
                    return Err(invalid());
                }
                let idx = c["index"]
                    .as_u64()
                    .or_else(|| c["function"]["index"].as_u64())
                    .unwrap_or(pos as u64);
                let part = self.part(idx)?;
                part.begin(&c["id"], &c["function"]["name"])?;
                part.argument(&c["function"]["arguments"])?;
            }
        }
        Ok(())
    }
    fn response_item(&mut self, idx: u64, item: &Value, full: bool) -> Result<(), DirectError> {
        if item["type"] == "function_call" {
            let part = self.part(idx)?;
            part.begin(&item["call_id"], &item["name"])?;
            if full && !item["arguments"].is_null() {
                part.args.clear();
                part.argument(&item["arguments"])?;
            }
        } else if full && item["type"] == "reasoning" && self.items.len() < 8 {
            self.items.push(item.clone())
        }
        Ok(())
    }
    fn response(&mut self, v: &Value) -> Result<(), DirectError> {
        if let Some(out) = v["output"].as_array() {
            if out.iter().any(|item| item["type"] == "function_call") {
                self.items.clear();
                for (idx, item) in out.iter().enumerate() {
                    self.response_item(idx as u64, item, true)?;
                }
            }
        }
        Ok(())
    }
    fn anthropic(&mut self, idx: u64, b: &Value) -> Result<(), DirectError> {
        if b["type"] == "tool_use" {
            let part = self.part(idx)?;
            part.begin(&b["id"], &b["name"])?;
            if b["input"] != json!({}) {
                part.argument(&b["input"])?
            }
        }
        Ok(())
    }
    fn finish(
        &mut self,
        p: DirectProtocol,
        reason: &str,
    ) -> Result<Vec<FunctionCall>, DirectError> {
        if self.parts.is_empty() {
            if matches!(reason, "tool_calls" | "tool_use" | "function_call") {
                return Err(invalid());
            }
            return Ok(vec![]);
        }
        let ok = match p {
            DirectProtocol::OpenaiChat => matches!(reason, "tool_calls" | "stop" | "function_call"),
            DirectProtocol::OpenaiResponses => reason == "completed",
            DirectProtocol::AnthropicMessages => {
                self.stop.as_deref().unwrap_or(reason) == "tool_use"
            }
            DirectProtocol::OllamaChat => matches!(reason, "" | "stop" | "tool_calls"),
        };
        if !ok {
            return Err(invalid());
        }
        let mut calls = Vec::with_capacity(self.parts.len());
        let mut ids = std::collections::HashSet::new();
        for (_, part) in std::mem::take(&mut self.parts) {
            if part.name.is_empty()
                || (p != DirectProtocol::OllamaChat
                    && (part.id.is_empty() || !ids.insert(part.id.clone())))
            {
                return Err(invalid());
            }
            let arguments = if part.args.trim().is_empty() {
                json!({})
            } else {
                serde_json::from_str::<Value>(&part.args).map_err(|_| invalid())?
            };
            if !arguments.is_object() {
                return Err(invalid());
            }
            calls.push(FunctionCall {
                id: part.id,
                name: part.name,
                arguments,
                reasoning: std::mem::take(&mut self.reasoning),
                response_items: std::mem::take(&mut self.items),
            });
        }
        Ok(calls)
    }
    pub(super) fn full(
        &mut self,
        p: DirectProtocol,
        v: &Value,
    ) -> Result<Vec<FunctionCall>, DirectError> {
        let reason = match p {
            DirectProtocol::OpenaiChat => {
                self.chat(&v["choices"][0]["message"])?;
                text(&v["choices"][0]["finish_reason"])
            }
            DirectProtocol::OpenaiResponses => {
                self.response(v)?;
                text(&v["status"])
            }
            DirectProtocol::AnthropicMessages => {
                for (idx, b) in v["content"].as_array().into_iter().flatten().enumerate() {
                    self.anthropic(idx as u64, b)?
                }
                text(&v["stop_reason"])
            }
            DirectProtocol::OllamaChat => return Ok(vec![]),
        };
        self.finish(p, reason)
    }
    pub(super) fn frame(
        &mut self,
        p: DirectProtocol,
        event: &str,
        data: &str,
    ) -> Result<Vec<DirectStreamEvent>, DirectError> {
        let mut events = if p == DirectProtocol::OllamaChat {
            parse_ollama_line(data)?
        } else {
            parse_sse_frame(p, event, data)?
        };
        if data.trim() != "[DONE]"
            && (p != DirectProtocol::OpenaiChat
                || data.contains("tool_calls")
                || data.contains("reasoning_content"))
        {
            let v: Value = serde_json::from_str(data).map_err(|_| invalid())?;
            let kind = v["type"].as_str().unwrap_or(event);
            let idx = v["output_index"]
                .as_u64()
                .or_else(|| v["index"].as_u64())
                .unwrap_or(0);
            match p {
                DirectProtocol::OpenaiChat => self.chat(&v["choices"][0]["delta"])?,
                DirectProtocol::OllamaChat => self.chat(&v["message"])?,
                DirectProtocol::OpenaiResponses => match kind {
                    "response.output_item.added" | "response.output_item.done" => {
                        self.response_item(idx, &v["item"], kind.ends_with("done"))?
                    }
                    "response.function_call_arguments.delta" => {
                        self.part(idx)?.argument(&v["delta"])?;
                    }
                    "response.function_call_arguments.done" => {
                        let part = self.part(idx)?;
                        part.begin(&Value::Null, &v["name"])?;
                        part.args.clear();
                        part.argument(&v["arguments"])?;
                    }
                    "response.completed" => self.response(&v["response"])?,
                    _ => {}
                },
                DirectProtocol::AnthropicMessages => match kind {
                    "content_block_start" => self.anthropic(idx, &v["content_block"])?,
                    "content_block_delta" if v["delta"]["type"] == "input_json_delta" => {
                        self.parts
                            .get_mut(&idx)
                            .ok_or_else(invalid)?
                            .argument(&v["delta"]["partial_json"])?;
                    }
                    "message_delta" => {
                        self.stop = v["delta"]["stop_reason"].as_str().map(String::from)
                    }
                    _ => {}
                },
            }
        }
        if let Some(at) = events
            .iter()
            .position(|e| matches!(e, DirectStreamEvent::StreamDone { .. }))
        {
            if let DirectStreamEvent::StreamDone { finish_reason } = &events[at] {
                let calls = self.finish(p, finish_reason)?;
                events.splice(
                    at..at,
                    calls.into_iter().map(DirectStreamEvent::FunctionCall),
                );
            }
        }
        Ok(events)
    }
    pub(super) fn check_eof(&self) -> Result<(), DirectError> {
        if !self.parts.is_empty() {
            return Err(invalid());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use DirectProtocol::*;

    #[test]
    fn interleaved_openai_arguments_are_complete_before_dispatch() {
        let mut c = Collector::default();
        let first = json!({"choices":[{"delta":{"reasoning_content":"private","tool_calls":[
            {"index":0,"id":"a","function":{"name":"tools_status","arguments":""}},
            {"index":1,"id":"b","function":{"name":"connector_request","arguments":"{\"index\":"}}
        ]}}]});
        let end = json!({"choices":[{"delta":{"tool_calls":[
            {"index":1,"function":{"arguments":"1,\"purpose\":\"connect\"}"}},
            {"index":0,"function":{"arguments":"{}"}}
        ]},"finish_reason":"tool_calls"}]});
        let early = c.frame(OpenaiChat, "message", &first.to_string()).unwrap();
        assert!(!early
            .iter()
            .any(|e| matches!(e, DirectStreamEvent::FunctionCall(_))));
        assert!(c.check_eof().is_err());
        let events = c.frame(OpenaiChat, "message", &end.to_string()).unwrap();
        let results: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                DirectStreamEvent::FunctionCall(f) => Some(f),
                _ => None,
            })
            .collect();
        assert_eq!(results.len(), 2);
        assert_eq!((results[0].id.as_str(), results[1].id.as_str()), ("a", "b"));
        assert_eq!(results[0].arguments, json!({}));
        assert_eq!(results[1].arguments, json!({"index":1,"purpose":"connect"}));
        assert_eq!(results[0].reasoning, "private");
        assert!(results[1].reasoning.is_empty());
        assert!(c.check_eof().is_ok());
    }

    #[test]
    fn incomplete_batch_is_never_partially_executed() {
        let mut c = Collector::default();
        let truncated = json!({"choices":[{"message":{"tool_calls":[
            {"id":"a","function":{"name":"tools_status","arguments":"{}"}},
            {"id":"b","function":{"name":"onebot_private","arguments":"{\"to\":"}}
        ]},"finish_reason":"tool_calls"}]});
        assert!(c.full(OpenaiChat, &truncated).is_err());
    }

    #[test]
    fn batch_history_carries_each_result_once_on_every_protocol() {
        for proto in [OpenaiChat, OpenaiResponses, AnthropicMessages, OllamaChat] {
            let mut req = CanonicalChatRequest::new(
                "model",
                vec![CanonicalMessage::text("user", "unique-draft")],
            );
            let mut c = Collector::default();
            let calls = match proto {
                OpenaiChat | OllamaChat => {
                    c.chat(&json!({"tool_calls":[{"id":"one","function":{"name":"a","arguments":{}}},{"id":"two","function":{"name":"b","arguments":"{}"}}]})).unwrap();
                    c.finish(proto, "tool_calls").unwrap()
                }
                OpenaiResponses => c
                    .full(
                        proto,
                        &json!({"status":"completed","output":[
                            {"type":"function_call","name":"a","call_id":"one","arguments":"{}"},
                            {"type":"function_call","name":"b","call_id":"two","arguments":"{}"}
                        ]}),
                    )
                    .unwrap(),
                AnthropicMessages => c
                    .full(
                        proto,
                        &json!({"stop_reason":"tool_use","content":[
                            {"type":"tool_use","name":"a","id":"one","input":{}},
                            {"type":"tool_use","name":"b","id":"two","input":{}}
                        ]}),
                    )
                    .unwrap(),
            };
            assert_eq!(calls.len(), 2);
            let results: Vec<_> = calls
                .into_iter()
                .zip([json!("first-answer"), json!("second-answer")])
                .collect();
            req.answer_functions(proto, &results);
            let body = serde_json::to_string(&req.extra).unwrap();
            for value in ["unique-draft", "first-answer", "second-answer"] {
                assert_eq!(body.matches(value).count(), 1);
            }
        }
    }
}
