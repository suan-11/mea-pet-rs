//! A missing capability can be authored locally only after the router has
//! checked an explicit generation grant. No user payload enters a model prompt.
use super::{Destination, Intent, State, Step, TaskService, ToolReply, TTL};
use crate::task_service::{ChatReview, GenerationSource, LocalModel};
use meapet_direct::LocalWorkflowServer;
use meapet_skills::Contract;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::time::Instant;

/// Pending router decision. Binding a digest instead of the body keeps private
/// material out of snapshots, status replies and readiness probes.
pub struct GenerationOffer {
    version: u64,
    until: Instant,
    origin: Option<String>,
    contract: Contract,
    tag: Option<[u8; 32]>,
}

pub(super) struct LocalProposal {
    contract: Contract,
    tag: Option<[u8; 32]>,
    generator: LocalModel,
}

impl LocalProposal {
    pub(super) fn describe(&self, card: &mut Value) {
        card["kind"] = json!("generate");
        card["mode"] = json!("local");
        card["contract"] = json!(self.contract);
        card["route"] = self.generator.description();
        card["input_format"] = json!("body_text");
        card["input_bound"] = json!(self.tag.is_some());
    }
}

fn body_tag(body: &str) -> [u8; 32] {
    Sha256::digest(body.as_bytes()).into()
}

/// The host owns the job. This is only a revocation link for the one active
/// skill slot, never a second queue or a retained copy of the reviewed input.
pub(super) struct ChatJob {
    id: String,
    kind: &'static str,
    turn_id: Option<String>,
    adapter: Option<GenerationSource>,
}

impl State {
    #[cfg(windows)]
    pub(crate) fn describe_handoff(&self, status: &mut Value) {
        // The skill host also serves consultations and local reuse. Never attach
        // the latest CLI's request accounting to another job or a stale result.
        if let Some(gate) = self
            .skill_job
            .as_ref()
            .filter(|j| status["job_id"] == j.id)
            .and_then(|j| j.adapter.as_ref()?.handoff.as_ref())
        {
            gate.describe(status);
        }
    }

    pub(crate) fn track_skill(
        &mut self,
        result: &Value,
        kind: &'static str,
        turn_id: Option<String>,
        adapter: Option<GenerationSource>,
    ) {
        if let Some(id) = result["job_id"].as_str() {
            self.skill_job = Some(ChatJob {
                id: id.into(),
                kind,
                turn_id,
                adapter,
            });
        }
    }
}

impl TaskService {
    #[cfg(windows)]
    pub(crate) fn revoke_cli_generation(&self, state: &mut State) {
        if state
            .skill_job
            .as_ref()
            .is_some_and(|j| j.kind == "cli_handoff")
        {
            self.revoke_generation(state, None);
        }
    }

    pub(super) fn revoke_generation(&self, state: &mut State, adapter: Option<&str>) {
        let Some(j) = state.skill_job.as_ref() else {
            return;
        };
        if j.kind == "reuse"
            || adapter.is_some_and(|id| j.adapter.as_ref().is_none_or(|a| a.id != id))
        {
            return;
        }
        // Cancel by exact job ID. This also invalidates a pending review. It
        // cannot uninstall an accepted skill or stop an unrelated later job.
        if self
            .host
            .dispatch(json!({"action":"cancel","job_id":j.id}))
            .is_ok()
        {
            state
                .permissions
                .note(adapter.unwrap_or(""), "generation_revoked");
        }
        state.skill_job = None;
    }

    pub(crate) fn decide_skill(&self, request: Value) -> Result<Value, String> {
        let mut state = self.chat.lock().unwrap();
        if state
            .skill_job
            .as_ref()
            .is_some_and(|j| request["job_id"] == j.id)
            && !self.check_generation_binding(&mut state)
        {
            return Err("生成器或本机绑定已变化，旧结果不能再接受或安装".into());
        }
        let accepted = self.host.dispatch(request)?;
        if state
            .skill_job
            .as_ref()
            .is_some_and(|j| accepted["job_id"] == j.id)
        {
            state.skill_job = None;
        }
        Ok(accepted)
    }

    pub(super) fn check_generation_binding(&self, state: &mut State) -> bool {
        let Some(source) = state.skill_job.as_ref().and_then(|j| j.adapter.as_ref()) else {
            return true;
        };
        if !source.current(self) {
            let id = source.id.clone();
            self.forget(state, &id);
            return false;
        }
        true
    }

    pub(super) fn chat_skill_progress(&self, state: &mut State) -> Value {
        let Some(j) = state.skill_job.as_ref() else {
            return Value::Null;
        };
        if let Some(progress) = self.host.progress(&j.id) {
            if matches!(
                progress["state"].as_str(),
                Some("running" | "review" | "failed" | "error" | "cancelled")
            ) {
                let status = json!({"kind":j.kind, "turn_id":j.turn_id, "job_id":j.id,
                    "adapter":j.adapter.as_ref().map(|a| &a.id), "state":progress["state"],
                    "stage":progress["stage"], "can_execute":false, "external_submitted":false});
                #[cfg(windows)]
                let status = {
                    let mut status = status;
                    state.describe_handoff(&mut status);
                    status
                };
                return status;
            }
        }
        state.skill_job = None;
        Value::Null
    }

    pub(super) fn offer_generation(
        &self,
        state: &State,
        intent: Intent,
        contract: Contract,
    ) -> Result<Step, String> {
        if self.has_author_preview() || !self.host.can_consult() {
            return Ok(Step::Reply("已有任务正在运行或待审核，未启动生成。".into()));
        }
        let tag = if let Some(body) = intent.body.as_deref() {
            if let Err(message) = contract.chat_input(body) {
                return Ok(Step::Reply(format!("{message}。没有调用模型或 CLI。")));
            }
            Some(body_tag(body))
        } else {
            None
        };
        Ok(Step::Generate(GenerationOffer {
            version: state.version,
            until: Instant::now() + TTL,
            origin: intent.origin,
            contract,
            tag,
        }))
    }

    /// Called only after checking the actual local model and endpoint. The
    /// panel receives a preview opportunity, not a grant to execute anything.
    pub fn finish_generation(
        &self,
        offer: GenerationOffer,
        server: LocalWorkflowServer,
        model: String,
        allow_load: bool,
    ) -> Result<ToolReply, String> {
        let mut state = self.chat.lock().unwrap();
        state.expire();
        if state.version != offer.version || offer.until <= Instant::now() {
            return Err("本机模型选择已失效，请重新发起。".into());
        }
        if self.has_author_preview() || !self.host.can_consult() {
            return Err("已有任务正在运行或待审核，未启动生成。".into());
        }
        if self.host.reusable(offer.contract)?.is_some() {
            return Ok(ToolReply::plain(
                "已有匹配的本地能力，请先检查复用。没有重复生成。",
            ));
        }
        let generator = LocalModel::new(server, model, allow_load)?;
        let proposal = LocalProposal {
            contract: offer.contract,
            tag: offer.tag,
            generator,
        };
        let reply = state.stage(
            Destination::Generate(proposal),
            offer.origin,
            if offer.tag.is_some() {
                "将用本机模型生成并测试技能，原材料留在本机。安装由你决定。".into()
            } else {
                "请在任务页补充要处理的材料，生成和测试都在本机完成。".into()
            },
        )?;
        state.permissions.note("", "generation_proposed");
        Ok(reply)
    }

    pub(super) fn preview_generation(
        &self,
        proposal: LocalProposal,
        review: ChatReview,
        input: Value,
    ) -> Result<Value, String> {
        let body = input.as_str().ok_or("请粘贴本次输入原文")?;
        if proposal.tag.is_some_and(|tag| tag != body_tag(body)) {
            return Err("输入与本轮原文不一致，请重新发起。".into());
        }
        self.preview_local_from_chat(proposal.contract, proposal.generator, review, input)
    }
}
