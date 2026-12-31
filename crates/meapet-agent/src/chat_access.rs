//! Just-in-time access for one *named* request. A request never creates an
//! entry in the session/once grant map and can never start an executable.
use super::{aliases, consult, nonce, Destination, Goal, Intent, State, Step, TaskService};
use crate::{
    cli::{CliSpec, Execution},
    cli_process,
    discovery::Harness,
};
use serde_json::{json, Value};

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Gate {
    /// Already approved for preparation only. Execution needs a different seal.
    Granted,
    /// Inspect a shipped program's presence, not the account.
    Inspect,
    /// Verify installed files for an explicitly requested ACP check.
    Connect,
    /// Shipped template is not yet installed and approved.
    Setup,
    /// A reviewed adapter lacks permission for this particular request.
    Ask,
}

impl Gate {
    pub(super) fn describe(self, card: &mut Value) {
        let step = match self {
            Self::Granted => return,
            Self::Inspect => "inspect",
            Self::Connect => "connect",
            Self::Setup => "setup",
            Self::Ask => "allow",
        };
        card["request_kind"] = card["kind"].take();
        if self == Self::Connect || (self == Self::Setup && card["request_kind"] == "status") {
            card["request_kind"] = json!("connection");
        }
        card["kind"] = json!("access");
        card["step"] = json!(step);
        card["scope"] = json!("this_request");
        card["requires_reply"] = json!(false);
        card["automatic"] = json!(false);
        if self == Self::Setup {
            if let Some(h) = card["adapter"].as_str().and_then(Harness::named) {
                card["template"] = json!(h.template());
            }
        }
    }
}

impl Destination {
    pub(super) fn needs_access(&self) -> bool {
        matches!(self, Self::Adapter { gate, .. } if *gate != Gate::Granted)
    }
}

impl TaskService {
    pub(super) fn permission_mode(
        &self,
        id: &str,
        spec: &CliSpec,
        goal: Goal,
    ) -> Result<Execution, String> {
        aliases(id, spec)?;
        let mode = spec.execution();
        let offline = mode == Execution::Offline;
        if let Goal::Consult(purpose) = goal {
            if !spec
                .consult
                .as_ref()
                .is_some_and(|c| c.purposes.contains(&purpose))
            {
                return Err("该连接器没有声明此咨询用途".into());
            }
            if offline
                && !consult::supports_offline_text(
                    spec,
                    cli_process::binding(&self.data, id, spec).ok().as_ref(),
                )
            {
                return Err("请先核对离线执行器和独立会话绑定".into());
            }
        } else if offline {
            cli_process::binding(&self.data, id, spec)?;
        }
        Ok(mode)
    }

    pub(super) fn request_access(
        &self,
        state: &mut State,
        intent: &Intent,
        id: &str,
    ) -> Result<Option<Step>, String> {
        if !intent.explicit
            || intent.origin.is_none()
            || state.proposal.is_some()
            || state.permissions.has_preview()
            || self.has_author_preview()
        {
            return Ok(None);
        }
        let builtin = Harness::named(id).filter(|h| h.id == id);
        let (gate, mode, digest, reason) = if intent.wants_connection() {
            let Some(h) = builtin.filter(|h| h.supports_connection()) else {
                return Ok(None);
            };
            match (self.resolve)(&self.data, id) {
                Ok((spec, sha)) if !spec.is_offline() && sha == h.digest() => (
                    Gate::Connect,
                    Execution::Manual,
                    sha,
                    if id == "claude-code" {
                        "先核对 Claude Code 程序。启动一次版本检查还需单独确认"
                    } else {
                        "先核对本机程序。启动临时会话检查还需单独确认"
                    },
                ),
                Ok(_) => return Ok(None),
                Err(_) => (
                    Gate::Setup,
                    Execution::Manual,
                    h.digest(),
                    "请先核对并启用此版本。安装和启用不会自动连接",
                ),
            }
        } else if intent.goal == Goal::Status {
            let Some(h) = builtin else { return Ok(None) };
            (
                Gate::Inspect,
                Execution::Manual,
                h.digest(),
                "可核对是否安装，仅检查本机入口，不验证登录",
            )
        } else if let Ok((spec, digest)) = (self.resolve)(&self.data, id) {
            // A stale grant must never be interpreted as consent for a new revision.
            if state.access.get(id).is_some_and(|g| g.sha256 != digest) {
                self.forget(state, id);
                return Ok(None);
            }
            let mode = self.permission_mode(id, &spec, intent.goal)?;
            (
                Gate::Ask,
                mode,
                digest,
                "需要允许本次提议。核对内容后再决定是否处理",
            )
        } else if let Some(h) = builtin {
            (
                Gate::Setup,
                Execution::Manual,
                h.digest(),
                "可在下方或「插件」核对并启用这个工具，当前未启动程序",
            )
        } else {
            return Ok(None);
        };
        let response = state.stage(
            Destination::Adapter {
                adapter: id.to_owned(),
                digest,
                goal: intent.goal,
                mode,
                gate,
                handoff: intent.handoff.clone(),
            },
            intent.origin.clone(),
            format!("{id} {reason}。未启动程序或发送任务。"),
        )?;
        state.permissions.note(id, "access_requested");
        Ok(Some(Step::Review(response)))
    }

    /// Called after the registry transaction. Preserve only the *unapproved*
    /// request for these exact shipped bytes. Revoke any old execution authority.
    pub fn cli_setup_changed(&self, id: &str, reviewed: &str, enabled: bool) {
        let mut state = self.chat.lock().unwrap();
        state.expire();
        let same = state.proposal.as_ref().is_some_and(|p| {
            matches!(
                &p.route, Destination::Adapter {adapter,digest,gate:Gate::Setup,..}
                if adapter == id && digest.eq_ignore_ascii_case(reviewed)
            )
        });
        let setup = if same { state.proposal.take() } else { None };
        self.forget(&mut state, id);
        let _ = self.sync_chat_registry(&mut state);
        if let Some(mut p) = setup {
            if enabled {
                // A click sent before the adapter was enabled cannot be replayed
                // as a consent to the newly available operation.
                let Ok(next) = nonce() else { return };
                p.token = next;
                if let Destination::Adapter { gate, goal, .. } = &mut p.route {
                    *gate = if *goal == Goal::Status {
                        Gate::Connect
                    } else if state
                        .access
                        .get(id)
                        .is_some_and(|a| a.sha256 == reviewed && a.allows(*goal))
                        || (self.resolve)(&self.data, id)
                            .is_ok_and(|(_, actual)| actual.eq_ignore_ascii_case(reviewed))
                    {
                        Gate::Granted
                    } else {
                        Gate::Ask
                    };
                }
            }
            state.proposal = Some(p);
        }
    }

    pub(super) fn allow_request(
        &self,
        state: &mut State,
        token: &str,
        id: &str,
        sha: &str,
        approved: bool,
    ) -> Result<Value, String> {
        let pending = state
            .reviewable()
            .filter(|p| p.token == token && p.route.needs_access())
            .ok_or("本次申请已失效")?;
        let Destination::Adapter {
            adapter,
            digest,
            gate,
            goal,
            mode,
            ..
        } = &pending.route
        else {
            return Err("申请类型无效".into());
        };
        if adapter != id || digest != sha {
            return Err("与本轮指定的连接器或版本不符".into());
        }
        if !approved {
            state.proposal = None;
            state.permissions.note(id, "access_denied");
            return Ok(json!({"state":"discarded"}));
        }
        match gate {
            Gate::Setup => return Err("请先核对并启用本轮所需的适配器".into()),
            Gate::Connect => {
                #[cfg(windows)]
                {
                    let mut check = self.preview_connection(state, id, sha)?;
                    check["turn_id"] = json!(state.proposal.take().and_then(|p| p.origin));
                    return Ok(check);
                }
                #[cfg(not(windows))]
                return Err("当前系统仅支持检查是否安装".into());
            }
            Gate::Inspect => {
                let h = Harness::named(id)
                    .filter(|h| h.id == id && h.digest() == sha)
                    .ok_or("不支持检测此连接器")?;
                state.proposal = None;
                state.permissions.note(id, "inspected_once");
                return Ok(h.inspect());
            }
            Gate::Ask => {}
            Gate::Granted => return Err("该申请已处理".into()),
        }
        let (spec, actual) = (self.resolve)(&self.data, id)?;
        if actual != sha || self.permission_mode(id, &spec, *goal)? != *mode {
            self.forget(state, id);
            return Err("连接器已变化，请重新核对".into());
        }
        if self.has_author_preview() || !self.host.can_consult() {
            return Err("请先处理当前任务".into());
        }
        let next_token = nonce()?;
        let p = state.proposal.as_mut().unwrap();
        if let Destination::Adapter { gate, .. } = &mut p.route {
            *gate = Gate::Granted;
        }
        p.token = next_token;
        // Keep the original turn and deadline. Approval only unlocks a preview.
        state.permissions.note(id, "proposal_allowed_once");
        Ok(json!({"state":"proposal_prepared","scope":"this_request",
            "can_execute":false,"external_submitted":false,"turn_id":p.origin}))
    }
}
