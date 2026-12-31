//! A user can exchange a still-valid manual skill preview for one explicit,
//! local-model CLI handoff. Same input, adapter, deadline and test contract.
//! No consultation lease, automatic retry, raw task input or Rhai.
use super::*;
use crate::chat_tools::{HandoffScope, State, Workflow};

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
#[allow(clippy::enum_variant_names)]
enum Handoff {
    StartCliHandoff {
        seal: String,
        model_id: String,
        input: Value,
        #[serde(default)]
        connection_job_id: Option<String>,
    },
    ConfirmChatHandoff {
        seal: String,
        connection_job_id: String,
        model_id: String,
        model: String,
        provider: String,
        allow_load: bool,
        approved: bool,
        input: Value,
    },
    PreviewCliHandoff {
        seal: String,
        connection_job_id: String,
        model_id: String,
    },
    ConfirmCliHandoff {
        seal: String,
        approved: bool,
        input: Value,
        model_id: String,
    },
}

impl TaskService {
    pub(super) fn prepare_handoff(
        &self,
        state: &State,
        grant: &Grant,
        job_id: Option<&str>,
        key: &str,
        local: LocalModel,
    ) -> Result<Workflow, String> {
        let Target::Manual { id, digest } = &grant.target else {
            return Err("只接受手动交接预览".into());
        };
        match grant.chat.as_ref().map(|c| &c.handoff) {
            Some(HandoffScope::Blocked) => return Err("本轮不允许启动第三方程序".into()),
            Some(HandoffScope::Model(expected)) if expected != key => {
                return Err("请使用本轮指定的模型".into());
            }
            _ => {}
        }
        match job_id.filter(|s| !s.is_empty()) {
            Some(job_id) => {
                Workflow::prepare(self, state, job_id, id, digest, key.to_owned(), local)
            }
            None => {
                Workflow::prepare_direct(self, id, digest, grant.expires, key.to_owned(), local)
            }
        }
    }

    /// Only the owner's panel has access. Core resolves the same pool entry
    /// under current model and privacy rules on BOTH preview and confirmation.
    pub fn dispatch_cli_handoff(
        &self,
        request: Value,
        pool_id: &str,
        server: LocalWorkflowServer,
        model: String,
        allow_load: bool,
    ) -> Result<Value, String> {
        let local = LocalModel::new(server, model, allow_load)?;
        let action: Handoff = serde_json::from_value(request).map_err(|_| "交接参数无效")?;
        match action {
            Handoff::StartCliHandoff {
                seal,
                model_id,
                input,
                connection_job_id,
            } if model_id == pool_id => {
                let mode = match connection_job_id.filter(|s| !s.is_empty()) {
                    Some(job_id) => HandoffMode::Connection(job_id),
                    None => HandoffMode::Direct,
                };
                self.author_request(Request::Confirm {
                    seal,
                    approved: true,
                    input,
                    reply: None,
                    handoff: Some((model_id, local, mode)),
                })
            }
            Handoff::ConfirmChatHandoff {
                seal,
                connection_job_id,
                model_id,
                model,
                provider,
                allow_load,
                approved: true,
                input,
            } if model_id == pool_id
                && model == local.model
                && allow_load == local.allow_load
                && provider == local.description()["mode"] =>
            {
                self.author_request(Request::Confirm {
                    seal,
                    approved: true,
                    input,
                    reply: None,
                    handoff: Some((model_id, local, HandoffMode::Connection(connection_job_id))),
                })
            }
            Handoff::ConfirmCliHandoff {
                seal,
                approved,
                input,
                model_id,
            } if model_id == pool_id => self.author_request(Request::Confirm {
                seal,
                approved,
                input,
                reply: None,
                handoff: Some((model_id, local, HandoffMode::Existing)),
            }),
            Handoff::PreviewCliHandoff {
                seal,
                connection_job_id,
                model_id,
            } if model_id == pool_id => {
                let state = self.chat.lock().unwrap();
                let mut pending = self.pending.lock().unwrap();
                let grant = pending
                    .as_mut()
                    .filter(|g| {
                        g.seal == seal
                            && g.expires > Instant::now()
                            && g.workflow.is_none()
                            && !g.allow_rhai
                    })
                    .ok_or("请先预览有效的手动 JSON 工作流")?;
                let Target::Manual { digest, .. } = &grant.target else {
                    return Err("只接受手动交接预览".into());
                };
                let workflow = self.prepare_handoff(
                    &state,
                    grant,
                    Some(&connection_job_id),
                    &model_id,
                    local,
                )?;
                let mut random = [0u8; 24];
                getrandom::fill(&mut random).map_err(|_| "无法生成本次交接凭据")?;
                let prompt = meapet_skills::recipe(grant.contract, false)?;
                grant.expires = grant.expires.min(workflow.until);
                let review = grant.chat.get_or_insert_with(|| ChatReview {
                    turn_id: None,
                    until: grant.expires,
                    adapter_digest: Some(digest.clone()),
                    handoff: HandoffScope::Pool,
                });
                grant.seal = format!("{:x}", Sha256::digest(random));
                let result = json!({"state":"confirm_cli_handoff","seal":grant.seal,
                    "review_id":crate::chat_tools::review_id(&grant.seal),
                    "turn_id":review.turn_id,"route":workflow.describe(),"prompt":prompt,
                    "expires_in_ms":grant.expires.saturating_duration_since(Instant::now()).as_millis(),
                    "permissions":["input.read","output.preview"],"allow_rhai":false,
                    "input_format":if grant.chat_input {"body_text"} else {"typed"}});
                grant.workflow = Some(workflow);
                Ok(result)
            }
            _ => Err("本机模型没有获得本轮授权".into()),
        }
    }

    pub(crate) fn cancel_cli_handoff(&self, state: &mut State) {
        let mut pending = self.pending.lock().unwrap();
        if pending.as_ref().is_some_and(|p| p.workflow.is_some()) {
            pending.take();
        }
        drop(pending);
        self.revoke_cli_generation(state);
    }
}
