//! Passive inventories for a conversation. Never register a grant, probe a
//! running program, start a tool, or consume a pending proposal at discovery.
use super::*;
use crate::discovery::Harness;
use crate::task_service::{ChatRegistry, ResolveCli};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

pub fn model_connectors(
    data: &Path,
    registry: ChatRegistry,
    resolve: ResolveCli,
) -> Vec<(String, Value)> {
    let Ok(rows) = (registry.list)(data) else {
        return vec![];
    };
    rows.into_iter()
        .filter(|(id, _)| valid_id(id))
        .take(MAX_ADAPTERS)
        .map(|(id, row)| {
            let enabled = row.enabled && !row.muted;
            let spec = enabled
                .then(|| resolve(data, &id).ok())
                .flatten()
                .filter(|(_, digest)| *digest == row.sha256)
                .map(|(s, _)| s);
            let purposes = spec
                .as_ref()
                .and_then(|s| s.consult.as_ref())
                .map(|c| c.purposes.clone())
                .unwrap_or_default();
            let ready = spec.as_ref().is_some_and(|s| {
                s.execution() == Execution::Offline
                    || Harness::named(&id)
                        .is_some_and(|h| h.supports_connection() && h.digest() == row.sha256)
            });
            let view = json!({"name":catalog::label(&id),"enabled":enabled,"available":ready,
            "purposes":purposes,"running":"unknown","login":"unknown"});
            (id, view)
        })
        .collect()
}

pub fn model_contracts(data: &Path) -> Vec<Value> {
    meapet_skills::conversation_contracts(data)
        .into_iter()
        .map(|c| json!(c))
        .collect()
}
impl TaskService {
    pub fn model_task_state(&self) -> Value {
        json!({"running":self.host.running_job().is_some()})
    }

    /// Only bound, enabled adapters are selectable. The model gets the reply
    /// from this invocation, never a draft or a receipt from an earlier turn.
    pub fn model_connector_request(
        &self,
        id: &str,
        prompt: &str,
        cancel: &AtomicBool,
        budget: Duration,
    ) -> Value {
        let stopped = || json!({"status":"unavailable","submitted":false});
        if cancel.load(Ordering::Acquire) || prompt.trim().is_empty() || prompt.contains('\0') {
            return stopped();
        }
        let Some(registry) = self.chat_registry else {
            return stopped();
        };
        let Ok((spec, hash)) = (self.resolve)(&self.data, id) else {
            return stopped();
        };
        let enabled = || {
            (registry.list)(&self.data).ok().is_some_and(|rows| {
                rows.get(id)
                    .is_some_and(|r| r.enabled && !r.muted && r.sha256 == hash)
            })
        };
        if !enabled() {
            return stopped();
        }
        let submitted = AtomicBool::new(false);
        let result = if spec.execution() == Execution::Offline {
            let Ok(binding) = cli_process::binding(&self.data, id, &spec) else {
                return stopped();
            };
            cli_process::run(&self.host, &binding, &spec, prompt, cancel, budget)
                .map_err(|_| "local_execution_failed")
        } else {
            #[cfg(windows)]
            {
                let Some(h) =
                    Harness::named(id).filter(|h| h.supports_connection() && h.digest() == hash)
                else {
                    return stopped();
                };
                connection::exchange_message(
                    h,
                    prompt,
                    cancel,
                    &submitted,
                    Instant::now() + budget,
                    enabled,
                )
            }
            #[cfg(not(windows))]
            {
                return stopped();
            }
        };
        match result {
            Ok(output) => json!({"status":"completed","submitted":true,"output":output}),
            Err(reason) => {
                json!({"status":"failed","submitted":submitted.load(Ordering::Acquire),"error":reason})
            }
        }
    }

    /// Local typed contracts only. No script, model-originated input, path
    /// lookup, or implicit approval of a previous proposal is accepted here.
    pub fn model_local(&self, contract: &Value, text: &str, input: &str) -> Result<Value, String> {
        if input.is_empty() || input.len() > 32768 || !text.contains(input) {
            return Err("input_not_supplied".into());
        }
        let c: Contract = serde_json::from_value(contract.clone()).map_err(|_| "contract")?;
        if let Some(output) = self.host.direct_text(c, input)? {
            return Ok(json!({"state":"completed","output":output}));
        }
        let plan = self
            .host
            .plan_reuse(c, input)?
            .for_chat(text.split_once(input).map_or("", |p| p.0), input)?;
        self.host.review_reuse(&plan, input)?;
        let job_id = self.run_confirmed_local_job(LocalJob {
            plan,
            body: input.to_owned(),
        })?;
        Ok(json!({"state":"running","job_id":job_id}))
    }
    pub fn model_job_outcome(&self, id: &str, stop: bool) -> Result<Value, String> {
        let v = self
            .host
            .dispatch(json!({"action":if stop{"cancel"}else{"status"},"job_id":id}))?;
        Ok(json!({"state":v["state"],"verified":v["verified"],"output":v["output"]}))
    }
}
