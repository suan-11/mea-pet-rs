//! Owner chat gets a narrow view of TaskService, never dispatch(), IPC grants
//! or a general process launcher. Only the authenticated panel changes access.
use crate::{
    cli::{CliSpec, Execution, Purpose},
    cli_process,
    task_service::{ChatReview, TaskService},
};
#[path = "chat_access.rs"]
mod access;
use access::Gate;
#[cfg(windows)]
#[path = "cli_connection.rs"]
mod connection;
#[cfg(windows)]
pub(crate) use connection::{HandoffProgress, Workflow};
#[path = "consult.rs"]
mod consult;
#[path = "chat_generation.rs"]
mod generation;
pub use generation::GenerationOffer;
#[path = "chat_catalog.rs"]
mod catalog;
#[path = "chat_intent.rs"]
mod intent;
pub(crate) use catalog::supports_handoff;
use intent::Goal;
pub use intent::Intent;
#[path = "model_functions.rs"]
mod model_functions;
use meapet_skills::{Contract, ReusePlan};
pub use model_functions::{model_connectors, model_contracts};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::Arc;
use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};
use tokio::sync::oneshot;

const TTL: Duration = Duration::from_secs(300);
const MAX_ADAPTERS: usize = 16;

pub struct LocalJob {
    plan: ReusePlan,
    body: String,
}
impl LocalJob {
    pub fn details(&self) -> &Value {
        self.plan.description()
    }
}

// An opaque reference can dismiss a lost panel review but can never confirm it.
pub(crate) fn review_id(seal: &str) -> String {
    use sha2::{Digest, Sha256};
    format!("review-{:x}", Sha256::digest(seal))
}

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Scope {
    Once,
    Session,
    #[serde(skip_deserializing)]
    Enabled,
}

#[derive(Clone, Serialize)]
struct Access {
    sha256: String,
    scope: Scope,
    propose: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    consult: Vec<Purpose>,
    #[serde(skip)]
    aliases: Vec<String>,
}

/// The blocking resolver may outlive a cancelled turn. Only the owner of a
/// successfully presented reply can release its proposal to the panel.
#[must_use]
pub struct ToolReply {
    /// Local control detail, never an assistant message. Only the closed
    /// set of outcomes below is passed to model narration.
    pub text: String,
    pub phase: &'static str,
    receipt: Option<oneshot::Sender<()>>,
    automatic: Option<consult::Deferred>,
}

impl ToolReply {
    pub fn plain(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            phase: "no_dispatch",
            receipt: None,
            automatic: None,
        }
    }

    pub fn schedules_work(&self) -> bool {
        self.automatic.is_some()
    }

    pub fn delivered(self) {
        if let Some(task) = self.automatic {
            task.commit();
        }
        if let Some(tx) = self.receipt {
            let _ = tx.send(());
        }
    }
}

struct Proposal {
    receipt: Option<oneshot::Receiver<()>>,
    token: String,
    until: Instant,
    origin: Option<String>,
    route: Destination,
}

#[derive(Clone)]
pub(crate) enum HandoffScope {
    Blocked,
    Pool,
    Model(String),
}

enum Destination {
    Pick {
        choices: BTreeMap<String, Access>,
        goal: Goal,
        handoff: HandoffScope,
    },
    Generate(generation::LocalProposal),
    Adapter {
        adapter: String,
        digest: String,
        goal: Goal,
        mode: Execution,
        gate: Gate,
        handoff: HandoffScope,
    },
    Reuse {
        plan: Box<ReusePlan>,
        seal: Option<String>,
    },
}

// Installed workflows run in our worker. They never need a model, CLI or reply.
fn reuse_route() -> Value {
    json!({"mode":"local","billing":"isolated","cost":0,"max_calls":0,
        "history":false,"network":false,"requires_reply":false,
        "can_execute":false,"external_submitted":false})
}

#[derive(Default)]
pub(crate) struct State {
    #[cfg(windows)]
    connection: Option<connection::Connection>,
    version: u64,
    access: BTreeMap<String, Access>,
    catalog: crate::task_service::ChatInventory,
    spent: std::collections::BTreeSet<String>,
    proposal: Option<Proposal>,
    skill_job: Option<generation::ChatJob>,
    permissions: consult::Ledger,
}
impl State {
    fn expire(&mut self) {
        self.permissions.expire();
        let Some(p) = self.proposal.as_mut() else {
            return;
        };
        if p.until <= Instant::now() {
            self.proposal = None;
        } else if let Some(rx) = p.receipt.as_mut() {
            use oneshot::error::TryRecvError;
            match rx.try_recv() {
                Ok(()) => p.receipt = None,
                Err(TryRecvError::Closed) => self.proposal = None,
                Err(TryRecvError::Empty) => {}
            }
        }
    }
    fn reviewable(&self) -> Option<&Proposal> {
        self.proposal.as_ref().filter(|p| p.receipt.is_none())
    }

    /// All proposal types share one pending slot and the same delivery receipt.
    fn stage(
        &mut self,
        route: Destination,
        origin: Option<String>,
        text: String,
    ) -> Result<ToolReply, String> {
        if self.proposal.is_some() || self.permissions.has_preview() {
            return Err("请先处理已有的工具提议".into());
        }
        let (tx, rx) = oneshot::channel();
        let phase = match &route {
            Destination::Pick { .. } => "pick_connector",
            Destination::Generate(_) => "local_generation",
            Destination::Adapter { .. } => "connector_proposal",
            Destination::Reuse { .. } => "local_reuse",
        };
        self.proposal = Some(Proposal {
            token: nonce()?,
            receipt: Some(rx),
            until: Instant::now() + TTL,
            origin,
            route,
        });
        Ok(ToolReply {
            text,
            phase,
            receipt: Some(tx),
            automatic: None,
        })
    }

    fn forget(&mut self, id: &str) -> bool {
        // In-flight once offers have already left access, so still bump the epoch.
        self.version = self.version.wrapping_add(1);
        let mut removed = self.access.remove(id).is_some();
        if self.proposal.as_ref().is_some_and(|p| {
            matches!(&p.route, Destination::Adapter { adapter, .. } if adapter == id)
                || matches!(&p.route, Destination::Pick { choices, .. } if choices.contains_key(id))
        }) {
            self.proposal = None;
            removed = true;
        }
        removed
    }
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Control {
    #[cfg(windows)]
    CheckCliConnection {
        id: String,
        sha256: String,
    },
    #[cfg(windows)]
    PreviewCliConnection {
        id: String,
        sha256: String,
    },
    #[cfg(windows)]
    ConfirmCliConnection {
        job_id: String,
        seal: String,
        approved: bool,
    },
    #[cfg(windows)]
    CancelCliConnection {
        job_id: String,
    },
    InspectHarness {
        id: crate::discovery::Harness,
        approved: bool,
    },
    ChatToolState,
    ChatToolAudit,
    SetChatToolEnabled {
        id: String,
        sha256: String,
        enabled: bool,
    },
    SelectChatTool {
        token: String,
        id: String,
    },
    DescribeChatTool {
        id: String,
    },
    AllowChatRequest {
        token: String,
        id: String,
        sha256: String,
        approved: bool,
    },
    PreviewCliAutomation {
        id: String,
        sha256: String,
        purpose: Purpose,
        max_calls: u8,
        minutes: u16,
        max_bytes: usize,
    },
    ConfirmCliAutomation {
        seal: String,
        approved: bool,
    },
    RevokeCliAutomation {
        id: String,
    },
    ConfirmConsult {
        seal: String,
        input: String,
        approved: bool,
        reply: Option<String>,
    },
    DropConsult {
        seal: String,
    },
    GrantChatTool {
        id: String,
        sha256: String,
        approved: bool,
        scope: Scope,
        #[serde(default)]
        propose: bool,
        #[serde(default)]
        consult: Vec<Purpose>,
    },
    RevokeChatTool {
        id: String,
    },
    PreviewChatProposal {
        token: String,
        input: Value,
    },
    ConfirmChatReuse {
        seal: String,
        input: String,
        approved: bool,
    },
    DiscardChatProposal {
        token: String,
    },
    DiscardChatReview {
        review_id: String,
    },
}

pub(crate) fn is_control(req: &Value) -> bool {
    matches!(
        req["action"].as_str(),
        Some(
            "inspect_harness"
                | "check_cli_connection"
                | "preview_cli_connection"
                | "confirm_cli_connection"
                | "cancel_cli_connection"
                | "chat_tool_state"
                | "chat_tool_audit"
                | "set_chat_tool_enabled"
                | "select_chat_tool"
                | "describe_chat_tool"
                | "allow_chat_request"
                | "preview_cli_automation"
                | "confirm_cli_automation"
                | "revoke_cli_automation"
                | "confirm_consult"
                | "drop_consult"
                | "grant_chat_tool"
                | "revoke_chat_tool"
                | "preview_chat_proposal"
                | "confirm_chat_reuse"
                | "discard_chat_proposal"
                | "discard_chat_review"
        )
    )
}

impl TaskService {
    /// Tightening privacy rules also stops an in-flight vendor connection check.
    /// This leaves unrelated, sandboxed offline grants alone.
    pub fn cancel_connection_check(&self) {
        #[cfg(windows)]
        {
            let mut state = self.chat.lock().unwrap();
            state.connection = None;
            self.cancel_cli_handoff(&mut state);
        }
    }

    pub fn clear_chat_access(&self) {
        let mut state = self.chat.lock().unwrap();
        state.version = state.version.wrapping_add(1);
        state.permissions.clear(&self.host);
        #[cfg(windows)]
        {
            state.connection = None;
        }
        self.revoke_generation(&mut state, None);
        state.access.clear();
        state.spent.clear();
        state.catalog.clear();
        state.proposal = None;
        self.cancel_adapter_preview(None);
    }
    pub fn revoke_adapter(&self, id: &str) {
        let mut state = self.chat.lock().unwrap();
        self.forget(&mut state, id);
        let _ = self.sync_chat_registry(&mut state);
    }

    fn forget(&self, state: &mut State, id: &str) {
        #[cfg(windows)]
        state.cancel_connection_for(id);
        let removed = state.forget(id);
        state.permissions.revoke(id, &self.host, removed);
        self.revoke_generation(state, Some(id));
        self.cancel_adapter_preview(Some(id));
    }

    /// This entry point is only called behind the panel's authenticated skill_task command.
    pub(crate) fn chat_control(&self, request: Value) -> Result<Value, String> {
        let action: Control = serde_json::from_value(request).map_err(|_| "聊天工具参数无效")?;
        if let Control::InspectHarness { id, approved } = action {
            if !approved {
                return Err("检测工具需要本次同意".into());
            }
            return Ok(id.inspect());
        }
        let mut state = self.chat.lock().unwrap();
        state.expire();
        match action {
            Control::InspectHarness { .. } => unreachable!(),
            #[cfg(windows)]
            Control::CheckCliConnection { id, sha256 } => {
                self.check_connection(&mut state, &id, &sha256)
            }
            #[cfg(windows)]
            Control::PreviewCliConnection { id, sha256 } => {
                self.preview_connection(&mut state, &id, &sha256)
            }
            #[cfg(windows)]
            Control::ConfirmCliConnection {
                job_id,
                seal,
                approved,
            } => self.confirm_connection(&mut state, &job_id, &seal, approved),
            #[cfg(windows)]
            Control::CancelCliConnection { job_id } => self.cancel_connection(&mut state, &job_id),
            Control::ChatToolState => self.chat_snapshot(&mut state),
            Control::SetChatToolEnabled {
                id,
                sha256,
                enabled,
            } => self.switch_chat_tool(&mut state, &id, &sha256, enabled),
            Control::SelectChatTool { token, id } => self.select_chat_tool(&mut state, &token, &id),
            Control::DiscardChatReview { review_id } => {
                if !state.permissions.discard_review(&review_id) {
                    self.discard_author_review(&review_id)?;
                }
                Ok(json!({"state":"discarded"}))
            }
            Control::ChatToolAudit => Ok(json!({"events":state.permissions.audit()})),
            Control::DescribeChatTool { id } => self.describe_chat_tool(&id),
            Control::AllowChatRequest {
                token,
                id,
                sha256,
                approved,
            } => self.allow_request(&mut state, &token, &id, &sha256, approved),
            Control::PreviewCliAutomation {
                id,
                sha256,
                purpose,
                max_calls,
                minutes,
                max_bytes,
            } => {
                let limits = consult::Limits {
                    purpose,
                    max_calls,
                    minutes,
                    max_bytes,
                };
                self.preview_automation(&mut state, id, sha256, limits)
            }
            Control::ConfirmCliAutomation { seal, approved } => {
                self.confirm_automation(&mut state, &seal, approved)
            }
            Control::RevokeCliAutomation { id } => {
                if !valid_id(&id) {
                    return Err("工具 ID 无效".into());
                }
                if state.permissions.disarm(&id, &self.host) {
                    state.version = state.version.wrapping_add(1);
                }
                Ok(json!({"state":"revoked","id":id}))
            }
            Control::ConfirmConsult {
                seal,
                input,
                approved,
                reply,
            } => self.confirm_consult(&mut state, &seal, input, approved, reply),
            Control::DropConsult { seal } => state.permissions.drop_preview(&seal),
            Control::GrantChatTool {
                id,
                sha256,
                approved,
                scope,
                propose,
                consult,
            } => {
                if !approved
                    || !valid_id(&id)
                    || sha256.len() != 64
                    || !sha256.bytes().all(|b| b.is_ascii_hexdigit())
                {
                    return Err("需要逐项确认聊天工具及版本".into());
                }
                if !state.access.contains_key(&id) && state.access.len() >= MAX_ADAPTERS {
                    return Err("请先撤销不再使用的工具".into());
                }
                let (spec, digest) = (self.resolve)(&self.data, &id)?;
                if digest != sha256 {
                    return Err("连接器版本已变化，请重新核对".into());
                }
                if consult.len() > 5
                    || consult.iter().enumerate().any(|(i, k)| {
                        consult[..i].contains(k)
                            || !spec
                                .consult
                                .as_ref()
                                .is_some_and(|c| c.purposes.contains(k))
                    })
                {
                    return Err("请求的咨询用途超出该版本的声明".into());
                }
                let aliases = aliases(&id, &spec)?;
                self.forget(&mut state, &id);
                state.spent.remove(&id);
                state.permissions.note(&id, "granted");
                state.access.insert(
                    id.clone(),
                    Access {
                        sha256,
                        scope,
                        propose,
                        consult,
                        aliases,
                    },
                );
                Ok(
                    json!({"state":"granted","id":id,"scope":scope,"propose":propose,"can_execute":false}),
                )
            }
            Control::RevokeChatTool { id } => {
                if !valid_id(&id) {
                    return Err("工具 ID 无效".into());
                }
                if self.chat_registry.is_some() {
                    self.sync_chat_registry(&mut state)?;
                    if let Some(info) = state.catalog.get(&id) {
                        let sha = info.sha256.clone();
                        self.switch_chat_tool(&mut state, &id, &sha, false)?;
                        return Ok(json!({"state":"revoked"}));
                    }
                }
                self.forget(&mut state, &id);
                Ok(json!({"state":"revoked"}))
            }
            Control::ConfirmChatReuse {
                seal,
                input,
                approved,
            } => {
                let Some(p) = state.reviewable().filter(|p| {
                    matches!(
                        &p.route, Destination::Reuse { seal: Some(s), .. } if *s == seal
                    )
                }) else {
                    return Err("本次复用未核对或确认已失效".into());
                };
                let turn_id = p.origin.clone();
                let Destination::Reuse { plan, .. } = state.proposal.take().unwrap().route else {
                    unreachable!()
                };
                if !approved || self.has_author_preview() {
                    return Err("本次复用未获同意或有其他待审核任务，未执行".into());
                }
                let mut result = self.host.run_reuse(*plan, &input)?;
                result["turn_id"] = json!(turn_id);
                result["mode"] = json!("local");
                result["route"] = reuse_route();
                state.track_skill(&result, "reuse", turn_id, None);
                state.permissions.note("", "reuse_started");
                Ok(result)
            }
            Control::PreviewChatProposal { ref token, .. }
            | Control::DiscardChatProposal { ref token } => {
                if !state.reviewable().is_some_and(|p| p.token == *token) {
                    return Err("提议已失效，请重新发起".into());
                }
                if matches!(action, Control::PreviewChatProposal { .. })
                    && state
                        .reviewable()
                        .is_some_and(|p| matches!(p.route, Destination::Pick { .. }))
                {
                    return Err("请先在本轮选择一个工具。".into());
                }
                if matches!(action, Control::PreviewChatProposal { .. })
                    && state.reviewable().is_some_and(|p| p.route.needs_access())
                {
                    return Err("尚未允许本次工具请求，不能预览或执行".into());
                }
                let mut p = state.proposal.take().unwrap();
                if let Control::PreviewChatProposal { input, .. } = action {
                    match p.route {
                        Destination::Pick { .. } => unreachable!(),
                        Destination::Generate(proposal) => self.preview_generation(
                            proposal,
                            ChatReview {
                                turn_id: p.origin,
                                until: p.until,
                                adapter_digest: None,
                                handoff: HandoffScope::Blocked,
                            },
                            input,
                        ),
                        Destination::Reuse {
                            ref plan,
                            ref mut seal,
                        } => {
                            let body = input.as_str().ok_or("请使用本轮粘贴的原文")?;
                            self.host.review_reuse(plan, body)?;
                            *seal = Some(nonce()?);
                            let preview = json!({
                                "state":"confirm_reuse","mode":"local","route":reuse_route(),"turn_id":p.origin,
                                "input_bound":true,"input_format":"body_text",
                                "seal":seal,"skill":plan.description(),
                                "expires_in_ms":p.until.saturating_duration_since(Instant::now()).as_millis(),
                                "external_submitted":false,"can_execute":false
                            });
                            state.proposal = Some(p);
                            Ok(preview)
                        }
                        Destination::Adapter {
                            goal: Goal::Skill(contract),
                            ref adapter,
                            ref digest,
                            ref handoff,
                            ..
                        } => {
                            let preview = self.preview_from_chat(
                                contract,
                                adapter.clone(),
                                ChatReview {
                                    turn_id: p.origin.clone(),
                                    until: p.until,
                                    adapter_digest: Some(digest.clone()),
                                    handoff: handoff.clone(),
                                },
                                input,
                            );
                            // A material error should not consume a still-valid proposal.
                            if preview.is_err()
                                && self.chat_registry.is_some()
                                && (self.resolve)(&self.data, adapter)
                                    .is_ok_and(|(_, sha)| sha == *digest)
                            {
                                state.proposal = Some(p);
                            }
                            preview
                        }
                        Destination::Adapter {
                            goal: Goal::Consult(purpose),
                            ..
                        } => self.preview_consult(&mut state, p, purpose, input),
                        Destination::Adapter {
                            goal: Goal::Status, ..
                        } => unreachable!(),
                    }
                } else {
                    match p.route {
                        Destination::Pick { .. } => state.permissions.note("", "choice_declined"),
                        Destination::Adapter { adapter, .. } => {
                            state.permissions.note(&adapter, "declined")
                        }
                        Destination::Reuse { .. } => state.permissions.note("", "reuse_declined"),
                        Destination::Generate(_) => {
                            state.permissions.note("", "generation_declined")
                        }
                    }
                    Ok(json!({"state":"discarded"}))
                }
            }
        }
    }
}

fn valid_id(id: &str) -> bool {
    (1..=64).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"-_".contains(&b))
}

fn aliases(id: &str, spec: &CliSpec) -> Result<Vec<String>, String> {
    // A retired provider is not a chat candidate. Its name is still reserved
    // so a different manifest cannot claim an existing user's assignment.
    let program_owner = |name: &str| {
        crate::discovery::Harness::named(name)
            .map(|h| h.id)
            .or_else(|| {
                crate::discovery::VALIDATION_ONLY
                    .iter()
                    .find(|h| h.id == name || h.cmd == name)
                    .map(|h| h.id)
            })
    };
    // Accept joined names in utterances, never as a new trusted executable.
    let owner_of = |name: &str| intent::builtin_id(name).or_else(|| program_owner(name));
    let mut all: Vec<_> = spec.detect.iter().map(|s| s.to_ascii_lowercase()).collect();
    if let Some(options) = spec.consult.as_ref() {
        all.extend(options.aliases.iter().cloned());
    }
    if owner_of(id).is_some_and(|owner| {
        owner != id
            || !spec
                .detect
                .iter()
                .any(|name| program_owner(&name.to_ascii_lowercase()) == Some(owner))
    }) || all
        .iter()
        .any(|alias| owner_of(alias).is_some_and(|owner| owner != id))
    {
        return Err("连接器与内置名称不匹配，不能覆盖其他工具的名称".into());
    }
    all.sort();
    all.dedup();
    Ok(all)
}

/// Counts and visible connector labels from the same catalog snapshot.
/// No materials, credentials, executable paths or permission details.
#[derive(Clone)]
pub struct CapabilityCounts {
    pub enabled_local: usize,
    pub can_run_local: bool,
    pub selectable: usize,
    pub display_names: String,
}

pub enum Step {
    Reply(String),
    Review(ToolReply),
    Generate(GenerationOffer),
    Choose(Offer),
}

/// Opaque snapshot. Only adapter IDs and host-owned constant descriptions are
/// exposed to inference. The model can neither invent a capability nor grant it.
pub struct Offer {
    version: u64,
    until: Instant,
    choices: BTreeMap<String, Access>,
    goal: Goal,
    handoff: HandoffScope,
    direct: bool,
    has_material: bool,
    body: Option<String>,
    origin: Option<String>,
}

impl Offer {
    pub fn ids(&self) -> Vec<String> {
        self.choices.keys().cloned().collect()
    }
    pub fn direct_id(&self) -> Option<String> {
        if self.direct {
            self.choices.keys().next().cloned()
        } else {
            None
        }
    }
    pub fn function(&self) -> &'static str {
        match self.goal {
            Goal::Skill(_) => "meapet_prepare_skill",
            Goal::Consult(_) => "meapet_consult",
            Goal::Status => "meapet_cli_status",
        }
    }
    pub fn purpose(&self) -> &'static str {
        match self.goal {
            Goal::Status => "查询一个获准的 CLI 连接器的本机状态，不运行程序。",
            Goal::Skill(Contract::ModuleChecklist) => {
                "为 Git 模块回归清单选择一个连接器，只提出生成建议。"
            }
            Goal::Skill(Contract::SortedUnique) => {
                "为文本逐行去重升序排列选择一个连接器，只提出生成建议。"
            }
            Goal::Skill(_) => "为整数倍率工作流选择一个连接器，只提出生成建议。",
            Goal::Consult(p) => match p {
                Purpose::Review => "为代码审阅选择一个获准的连接器，只提出只读咨询建议。",
                Purpose::Diagnose => {
                    "为报错诊断选择一个获准的连接器，只提出只读咨询建议。无需原始报错。"
                }
                Purpose::Plan => "为方案规划选择一个获准的连接器，只提出只读咨询建议。",
                Purpose::Explain => "为文本解释选择一个获准的连接器，只提出只读咨询建议。",
                Purpose::Ask => "为用户问题选择一个获准的连接器，只提出只读咨询建议。",
            },
        }
    }
}

fn nonce() -> Result<String, String> {
    let mut bytes = [0u8; 24];
    getrandom::fill(&mut bytes).map_err(|_| "无法创建一次性凭据")?;
    Ok(bytes.iter().map(|n| format!("{n:02x}")).collect())
}

impl TaskService {
    fn chat_snapshot(&self, state: &mut State) -> Result<Value, String> {
        self.sync_chat_registry(state)?;
        self.check_generation_binding(state);
        let mut stale: Vec<_> = state
            .access
            .iter()
            .filter(|(id, g)| !(self.resolve)(&self.data, id).is_ok_and(|(_, sha)| g.sha256 == sha))
            .map(|(id, _)| id.clone())
            .collect();
        if let Some(p) = state.proposal.as_ref() {
            match &p.route {
                Destination::Adapter {
                    gate: Gate::Inspect | Gate::Setup,
                    ..
                } => {}
                Destination::Adapter {
                    adapter, digest, ..
                } => {
                    if !(self.resolve)(&self.data, adapter).is_ok_and(|(_, sha)| *digest == sha) {
                        stale.push(adapter.clone());
                    }
                }
                Destination::Reuse { plan, .. } if self.host.reuse_current(plan).is_err() => {
                    state.proposal = None;
                    state.permissions.note("", "reuse_expired");
                }
                _ => {}
            }
        }
        for id in stale {
            self.forget(state, &id);
        }
        for id in state.permissions.stale_bindings(self) {
            state.permissions.disarm(&id, &self.host);
        }
        let proposal = state.reviewable().map(|p| {
            let mut card = json!({"token":p.token,
                "expires_in_ms":p.until.saturating_duration_since(Instant::now()).as_millis(),
                "turn_id":p.origin,"can_execute":false,"external_submitted":false,"allow_rhai":false});
            match &p.route {
                Destination::Pick { choices, .. } => {
                    card["kind"] = json!("choose");
                    card["choices"] = json!(choices.keys().map(|id| json!({
                        "id": id, "label": catalog::label(id)
                    })).collect::<Vec<_>>());
                }
                Destination::Generate(proposal) => proposal.describe(&mut card),
                Destination::Reuse { plan, .. } => {
                    card["kind"] = json!("reuse");
                    card["mode"] = json!("local");
                    card["input_bound"] = json!(true);
                    card["input_format"] = json!("body_text");
                    card["route"] = reuse_route();
                    card["skill"] = plan.description().clone();
                }
                Destination::Adapter {
                    adapter,
                    digest,
                    mode,
                    goal,
                    gate,
                    ..
                } => {
                    card["adapter"] = json!(adapter);
                    card["label"] = json!(catalog::label(adapter));
                    card["supports_handoff"] = json!(catalog::supports_handoff(adapter, digest));
                    if let Destination::Adapter { handoff, .. } = &p.route {
                        card["handoff_blocked"] = json!(matches!(handoff, HandoffScope::Blocked));
                        if let HandoffScope::Model(key) = handoff {
                            card["handoff_model_id"] = json!(key);
                        }
                    }
                    card["sha256"] = json!(digest);
                    mode.describe(&mut card);
                    match goal {
                        Goal::Skill(c) => {
                            card["kind"] = json!("skill");
                            card["contract"] = json!(c);
                        }
                        Goal::Consult(kind) => {
                            card["kind"] = json!("consult");
                            card["purpose"] = json!(kind);
                        }
                        Goal::Status => card["kind"] = json!("status"),
                    }
                    gate.describe(&mut card);
                }
            }
            card
        });
        let muted: Vec<_> = state
            .catalog
            .iter()
            .filter(|(_, v)| v.muted)
            .map(|(id, _)| id)
            .collect();
        let mut view = json!({"access":state.access,"muted":muted,"proposal":proposal});
        state.permissions.describe(&self.host, &mut view);
        view["pending_review"] = state
            .permissions
            .review_summary()
            .or_else(|| self.author_review_summary())
            .unwrap_or(Value::Null);
        view["skill_job"] = self.chat_skill_progress(state);
        #[cfg(windows)]
        {
            view["connection"] = self.connection_snapshot(state);
        }
        Ok(view)
    }

    /// Only an existing local workflow. A new external job still needs its
    /// regular review, separate from the owner's notification request.
    pub fn plan_local_job(&self, text: &str) -> Result<LocalJob, String> {
        let unavailable =
            "没有匹配且已启用的本机任务。可以先在任务页启动，再对正在运行的任务登记通知。";
        let intent = self.panel_intent(text).ok_or(unavailable)?;
        let Goal::Skill(contract) = intent.goal else {
            return Err(unavailable.into());
        };
        if intent.named() {
            return Err("点名的外部工具需要先单独确认任务。未派发或订阅通知。".into());
        }
        let body = intent.body.ok_or("请在任务后附上要处理的材料。")?;
        let plan = self
            .host
            .plan_reuse(contract, &body)?
            .for_chat(&intent.query, &body)?;
        self.host.review_reuse(&plan, &body)?;
        Ok(LocalJob { plan, body })
    }

    pub fn run_confirmed_local_job(&self, job: LocalJob) -> Result<String, String> {
        let mut state = self.chat.lock().unwrap();
        state.expire();
        if state.proposal.is_some() || state.permissions.has_preview() || self.has_author_preview()
        {
            return Err("已有任务待确认，请先处理。未提交新任务。".into());
        }
        let result = self.host.run_reuse(job.plan, &job.body)?;
        state.track_skill(&result, "reuse", None, None);
        result["job_id"]
            .as_str()
            .map(String::from)
            .ok_or_else(|| "本机任务没有返回编号。".into())
    }

    pub fn active_job(&self) -> Option<String> {
        self.host.running_job()
    }

    pub fn on_job_end(
        &self,
        id: &str,
        just_started: bool,
    ) -> Result<oneshot::Receiver<&'static str>, String> {
        let (send, receive) = oneshot::channel();
        self.host.on_finish(id, just_started, move |outcome| {
            let _ = send.send(outcome);
        })?;
        Ok(receive)
    }

    pub fn begin_chat_tool(&self, intent: Intent) -> Result<Step, String> {
        self.begin_chat_tool_with_counts(intent, &mut None)
    }

    pub fn begin_chat_tool_with_counts(
        &self,
        intent: Intent,
        counts: &mut Option<CapabilityCounts>,
    ) -> Result<Step, String> {
        *counts = None;
        if let Goal::Skill(contract) = intent.goal {
            // Never substitute a local shortcut for a named or muted tool.
            if !intent.named() {
                let found = self
                    .host
                    .dispatch(json!({"action":"search","query":intent.query}))?;
                if found["goal"] != json!(contract) {
                    return Err("请先在「工具」明确验收目标。".into());
                }
                if !found["reuse"].is_null() {
                    if found["reuse"]["active"] == true {
                        if let Some(body) = intent.body.as_deref() {
                            let mut state = self.chat.lock().unwrap();
                            state.expire();
                            if state.proposal.is_some()
                                || state.permissions.has_preview()
                                || self.has_author_preview()
                                || !self.host.can_consult()
                            {
                                return Ok(Step::Reply(
                                    "已有任务正在运行或待审核，未提交新的本地任务。".into(),
                                ));
                            }
                            let plan = match self
                                .host
                                .plan_reuse(contract, body)
                                .and_then(|p| p.for_chat(&intent.query, body))
                            {
                                Ok(plan) => plan,
                                Err(message) => {
                                    return Ok(Step::Reply(format!(
                                        "已有本地能力。{message}。没有调用模型或 CLI。"
                                    )))
                                }
                            };
                            let message = match plan.description()["only_module"].as_str() {
                                Some(name) => format!("这次只在本机统计 {name}。"),
                                None => "已找到匹配的本机技能，材料留在本机处理。".into(),
                            };
                            let reply = state.stage(
                                Destination::Reuse {
                                    plan: Box::new(plan),
                                    seal: None,
                                },
                                intent.origin,
                                message,
                            )?;
                            state.permissions.note("", "reuse_proposed");
                            return Ok(Step::Review(reply));
                        }
                    }
                    let message = if found["reuse"]["active"] == true {
                        "已有匹配的本地能力。请在「工具」中核对输入并允许本次运行，无需调用模型或 CLI。"
                    } else {
                        "本地有匹配的草稿或已归档能力。请在「工具」中重新验收，无需重复生成。"
                    };
                    return Ok(Step::Reply(message.into()));
                }
                meapet_skills::recipe(contract, false)?;
            }
        }
        let mut state = self.chat.lock().unwrap();
        state.expire();
        self.sync_chat_registry(&mut state)?;
        if intent.goal != Goal::Status
            && (state.proposal.is_some() || state.permissions.has_preview())
        {
            return Ok(Step::Reply(
                "已有待审核的工具提议。请先处理或丢弃，当前没有启动新任务。".into(),
            ));
        }
        if matches!(intent.goal, Goal::Consult(_))
            && (self.has_author_preview() || !self.host.can_consult())
        {
            return Ok(Step::Reply(
                "已有任务正在运行或待审核。请先处理，当前没有启动新任务。".into(),
            ));
        }
        let mut preferred = std::collections::BTreeSet::new();
        let mut choices = state.access.clone();
        choices.retain(|id, a| {
            a.allows(intent.goal)
                && (self.resolve)(&self.data, id).is_ok_and(|(spec, sha)| {
                    if sha != a.sha256 {
                        return false;
                    }
                    if spec.execution() == Execution::Manual || intent.goal == Goal::Status {
                        if matches!(intent.goal, Goal::Skill(_))
                            && !matches!(intent.handoff, HandoffScope::Blocked)
                            && catalog::supports_handoff(id, &sha)
                        {
                            preferred.insert(id.clone());
                        }
                        return true;
                    }
                    preferred.insert(id.clone());
                    match intent.goal {
                        Goal::Skill(_) => {
                            self.chat_registry.is_none()
                                || cli_process::binding(&self.data, id, &spec).is_ok()
                        }
                        Goal::Consult(_) => consult::supports_offline_text(
                            &spec,
                            cli_process::binding(&self.data, id, &spec).ok().as_ref(),
                        ),
                        Goal::Status => true,
                    }
                })
        });
        if intent.overview {
            // Do not consume a one-shot lookup, reveal private skill names or
            // export permission details to the conversational model.
            let count = choices.len();
            let labels = choices
                .keys()
                .map(|id| catalog::label(id))
                .collect::<Vec<_>>()
                .join("、");
            let names = if labels.is_empty() {
                String::new()
            } else {
                format!("（{labels}）")
            };
            drop(state);
            let catalog = self.host.dispatch(json!({"action":"list"}))?;
            let active = catalog["items"]
                .as_array()
                .ok_or("技能目录不可用")?
                .iter()
                .filter(|item| item["active"] == true)
                .count();
            *counts = Some(CapabilityCounts {
                enabled_local: active,
                can_run_local: active > 0
                    && catalog["worker_present"] == true
                    && catalog["current"].is_null(),
                selectable: count,
                display_names: labels,
            });
            let readiness = if catalog["worker_present"] != true {
                "缺少本机技能工作程序"
            } else if !catalog["current"].is_null() {
                "请先处理当前任务"
            } else {
                "可在「工具」按次使用"
            };
            return Ok(Step::Reply(format!(
                "已启用 {active} 个本机工具，{readiness}。聊天可选 {count} 个 CLI 连接器{names}。可在「工具」看技能，在「插件」接入工具，在「插件 → 聊天权限」改开关。"
            )));
        }
        let names = intent.names(&state.access).ok();
        if self.chat_registry.is_some() {
            if let Some(ids) = &names {
                for id in ids {
                    if !choices.contains_key(id) && state.catalog.contains_key(id) {
                        return Ok(Step::Reply(state.unavailable(Some(id), intent.goal)));
                    }
                }
            } else {
                return Ok(Step::Reply(
                    "无法识别你指的是哪个工具。你想用哪个已接入的工具？未发送任务。".into(),
                ));
            }
        }
        // A list request (including a legacy shortcut with trailing text)
        // cannot probe, open a setup card or consume even a one-shot grant.
        if intent.goal == Goal::Status && intent.list {
            let Some(ids) = names.as_ref() else {
                return Ok(Step::Reply("无法识别指定的工具。未发送任务。".into()));
            };
            if let Some(id) = ids.iter().find(|id| !choices.contains_key(*id)) {
                return Ok(Step::Reply(state.unavailable(Some(id), intent.goal)));
            }
            if choices.is_empty() {
                return Ok(Step::Reply(state.unavailable(None, intent.goal)));
            }
            if !ids.is_empty() {
                choices.retain(|id, _| ids.contains(id));
            }
            return Ok(Step::Reply(catalog::listing(&choices)));
        }
        // No current adapter can inspect an arbitrary project or run tests.
        // Reject before consuming a grant, deferring a consult or staging JSON.
        if intent.workspace {
            let available = names.as_ref().filter(|s| !s.is_empty());
            if let Some(missing) =
                available.and_then(|ids| ids.iter().find(|id| !choices.contains_key(*id)))
            {
                return Ok(Step::Reply(state.unavailable(Some(missing), intent.goal)));
            }
            let tools = available.map_or_else(
                || choices.keys().cloned().collect::<Vec<_>>(),
                |ids| ids.iter().cloned().collect(),
            );
            let label = if tools.len() == 1 {
                format!("已识别 {}。", catalog::label(&tools[0]))
            } else if tools.is_empty() {
                "这项任务需要访问项目。".to_owned()
            } else {
                format!(
                    "{} 都只能处理提供的文本。",
                    tools
                        .iter()
                        .map(|s| catalog::label(s))
                        .collect::<Vec<_>>()
                        .join("、")
                )
            };
            let next = if tools.len() == 1 && tools[0] == "claude-code" {
                "要检查整个项目，请直接在 Claude Code 中打开项目。"
            } else {
                "要检查整个项目，请在能访问该目录的开发工具中打开项目。"
            };
            return Ok(Step::Reply(format!("{label}当前接入无法读取本机项目或运行测试，未发送任务。可以把相关代码或测试输出贴给我分析。{next}")));
        }
        if intent.wants_connection() {
            if matches!(intent.handoff, HandoffScope::Blocked) {
                return Ok(Step::Reply(
                    "本轮仅允许本机推理，未启动可能联网的第三方程序。仍可检查安装状态。".into(),
                ));
            }
            if let Some(id) = names
                .as_ref()
                .filter(|ids| ids.len() == 1)
                .and_then(|ids| ids.first())
            {
                if let Some(step) = self.request_access(&mut state, &intent, id)? {
                    return Ok(step);
                }
            }
            if self.chat_registry.is_some()
                && !state.permissions.has_preview()
                && state.proposal.is_none()
            {
                if let Some(ids) = names.as_ref().filter(|ids| !ids.is_empty()) {
                    if ids.iter().any(|id| !choices.contains_key(id)) {
                        return Ok(Step::Reply(
                            "指定的工具没有全部接入。可在「插件」查看，未改用其他工具。".into(),
                        ));
                    }
                    choices.retain(|id, _| ids.contains(id));
                }
                choices.retain(|id, a| {
                    crate::discovery::Harness::named(id).is_some_and(|h| {
                        h.id == id && h.supports_connection() && h.digest() == a.sha256
                    })
                });
                if let Some(missing) = names
                    .as_ref()
                    .and_then(|ids| ids.iter().find(|id| !choices.contains_key(*id)))
                {
                    return Ok(Step::Reply(format!(
                        "{} 当前不支持连接检查。未改用其他工具。",
                        catalog::label(missing)
                    )));
                }
                if choices.len() == 1 && names.as_ref().is_some_and(|ids| ids.is_empty()) {
                    if let Some(step) =
                        self.request_access(&mut state, &intent, choices.keys().next().unwrap())?
                    {
                        return Ok(step);
                    }
                }
                if choices.len() > 1 {
                    let reply = state.stage(
                        Destination::Pick {
                            choices,
                            goal: Goal::Status,
                            handoff: intent.handoff,
                        },
                        intent.origin,
                        "你想检查哪个工具的连接？选中后可以核对程序，不会自动启动。".into(),
                    )?;
                    return Ok(Step::Review(reply));
                }
            }
            if state.proposal.is_some()
                || state.permissions.has_preview()
                || self.has_author_preview()
            {
                return Ok(Step::Reply(
                    "还有待处理的工具请求。未启动新的连接检查。".into(),
                ));
            }
            if state.catalog.is_empty() && self.chat_registry.is_some() {
                return Ok(Step::Reply(state.unavailable(None, intent.goal)));
            }
            return Ok(Step::Reply("当前没有可直接检查的连接。请在「插件」核对接入状态，在「插件 → 聊天权限」查看聊天开关。未启动工具。".into()));
        }
        if let Some(named) = names.as_ref().filter(|ids| ids.len() == 1) {
            let id = named.first().unwrap();
            if !choices.contains_key(id) {
                if let Some(step) = self.request_access(&mut state, &intent, id)? {
                    return Ok(step);
                }
            }
        }
        let Some(named) = names.filter(|ids| ids.iter().all(|id| choices.contains_key(id))) else {
            state.permissions.note("", "name_unavailable");
            if self.chat_registry.is_some() {
                return Ok(Step::Reply("无法识别或找到你点名的工具，请在「插件」核对接入状态。未发送任务，也没有改用其他工具。".into()));
            }
            return Ok(Step::Reply("指定的连接器未全部获准或版本已变化。请核对工具 ID 和聊天授权。本次没有改用其他工具。".into()));
        };
        if !named.is_empty() {
            choices.retain(|id, _| named.contains(id));
        } else if self.chat_registry.is_some()
            && (intent.implicit_task || matches!(intent.goal, Goal::Skill(_)))
            && choices.keys().any(|id| preferred.contains(id))
        {
            // Prefer a verified transport over a manual-only one. Equal
            // candidates stay visible, never resolve a tie by registry order.
            choices.retain(|id, _| preferred.contains(id));
        }
        if let Goal::Skill(contract) = intent.goal {
            // An explicitly named adapter must never be substituted. A request
            // for on-device generation must not spend any CLI grants either.
            if !named.is_empty() {
                if self.host.reusable(contract)?.is_some() {
                    let target = named
                        .iter()
                        .map(|s| catalog::label(s))
                        .collect::<Vec<_>>()
                        .join("、");
                    return Ok(Step::Reply(format!("已识别 {target}。本机已有可做这件事的技能，可在「工具」查看。没有代你改用本机技能或向外发送任务。")));
                }
                meapet_skills::recipe(contract, false)?;
            }
            if named.is_empty()
                && !intent.explicit
                && intent.origin.is_some()
                && (choices.is_empty()
                    || intent.query.contains("本机")
                    || intent.query.contains("本地"))
            {
                return self.offer_generation(&state, intent, contract);
            }
        }
        if choices.is_empty() {
            if self.chat_registry.is_some() {
                return Ok(Step::Reply(state.unavailable(None, intent.goal)));
            }
            let text = if matches!(intent.goal, Goal::Consult(_)) {
                "没有已授权且可用的咨询连接器，请检查用途授权和程序绑定。没有改用其他工具。"
            } else if intent.explicit {
                "当前宿主没有可用的聊天连接器。请检查接入状态和用途。没有启动 CLI，也没有发送任务。"
            } else {
                "本机还没有可直接复用的技能。可在「工具」中预览生成请求，确认后再生成和测试。"
            };
            return Ok(Step::Reply(text.into()));
        }
        let from_registry = choices.values().any(|g| g.scope == Scope::Enabled);
        if intent.goal == Goal::Status && from_registry && choices.len() > 1 {
            return Ok(Step::Reply(catalog::listing(&choices)));
        }

        // A generic owner request is a choice in chat, not a second LLM call.
        // Keep the same turn and deadline. Selecting a name cannot execute it.
        let interactive = self.chat_registry.is_some()
            && intent.origin.is_some()
            && (intent.explicit || from_registry)
            && intent.goal != Goal::Status;
        if interactive && choices.len() > 1 {
            let labels = choices
                .keys()
                .map(|id| catalog::label(id))
                .collect::<Vec<_>>()
                .join("、");
            let reply = state.stage(
                Destination::Pick {
                    choices,
                    goal: intent.goal,
                    handoff: intent.handoff,
                },
                intent.origin,
                format!("可用工具有 {labels}。请在下方选一个，材料已保留。尚未派发。"),
            )?;
            return Ok(Step::Review(reply));
        }

        // Here a direct lookup or a legacy planner can actually see the
        // candidates. Interactive choices above spend only the selected one.
        for id in choices.keys() {
            state.spend_once(id);
        }
        // An unambiguous assignment doesn't need a model. An ambiguous
        // model-selected consultation is ALWAYS a proposal, never autorun.
        let direct = choices.len() == 1
            && (interactive
                || from_registry
                || !named.is_empty()
                || matches!(intent.goal, Goal::Consult(_)));
        Ok(Step::Choose(Offer {
            version: state.version,
            until: Instant::now() + TTL,
            choices,
            goal: intent.goal,
            has_material: intent.panel_material().is_some(),
            handoff: intent.handoff,
            direct,
            body: if direct && matches!(intent.goal, Goal::Consult(_)) {
                intent.body
            } else {
                None
            },
            origin: intent.origin,
        }))
    }

    pub fn finish_chat_tool(self: &Arc<Self>, offer: Offer, id: &str) -> Result<ToolReply, String> {
        let mut state = self.chat.lock().unwrap();
        state.expire();
        self.sync_chat_registry(&mut state)?;
        let access = offer.choices.get(id).ok_or("所选工具不在本轮授权范围")?;
        if state.version != offer.version || offer.until <= Instant::now() {
            return Err("聊天工具授权已失效".into());
        }
        let (spec, digest) = (self.resolve)(&self.data, id)?;
        if access.sha256 != digest {
            return Err("连接器版本已更改，未执行".into());
        }
        let mode = spec.execution();
        let offline = mode == Execution::Offline;
        let binding = offline
            .then(|| cli_process::binding(&self.data, id, &spec).ok())
            .flatten();
        if offer.goal == Goal::Status {
            let capabilities = if catalog::supports_handoff(id, &digest) {
                "只读咨询需手动交接，支持的技能可在确认后自动收回。"
            } else if offline {
                ""
            } else {
                "仅支持手动交接。"
            };
            #[cfg(windows)]
            if let Some(info) = state
                .connection
                .as_ref()
                .and_then(|c| c.summary(id, &digest))
            {
                return Ok(ToolReply::plain(format!(
                    "{id} {info}。{capabilities}本次未启动 CLI。"
                )));
            }
            let status = if binding.is_some() {
                "已配置离线程序，运行时还需复核摘要和单次授权"
            } else if offline {
                "尚无有效离线绑定"
            } else if !crate::discovery::Harness::named(id)
                .map_or_else(|| !spec.detect_installed().is_empty(), |h| h.detected())
            {
                "未发现匹配程序"
            } else {
                "发现候选程序，尚未验证登录或会话"
            };
            return Ok(ToolReply::plain(format!(
                "{id} 已通过适配器审核。{status}。{capabilities}未启动 CLI。"
            )));
        }
        if state.proposal.is_some() || state.permissions.has_preview() {
            return Err("请先处理已有的工具提议".into());
        }
        if offline && binding.is_none() {
            return Ok(ToolReply::plain(format!(
                "{id} 还没有有效的离线程序绑定。未发出请求。"
            )));
        }
        let title = match offer.goal {
            Goal::Skill(contract) if access.propose => {
                if self.host.reusable(contract)?.is_some() {
                    return Ok(ToolReply::plain("已找到可复用的本机技能，未创建重复提议。"));
                }
                "技能提议"
            }
            Goal::Consult(purpose) if access.consult.contains(&purpose) => {
                if offline && !consult::supports_offline_text(&spec, binding.as_ref()) {
                    return Err("只读咨询需要独立的新会话和标准输入".into());
                }
                if self.has_author_preview() || !self.host.can_consult() {
                    return Err("已有任务正在运行或待审核，未提交新任务".into());
                }
                if let Some(data) = offer.body {
                    if let Some(auto) = self.defer_consult(
                        &mut state,
                        id,
                        purpose,
                        data,
                        binding.as_ref(),
                        offer.origin.clone(),
                    ) {
                        return Ok(ToolReply {
                            phase: "deferred_consult",
                            text: format!("{id} · 已有单次授权，等待在本机处理"),
                            receipt: None,
                            automatic: Some(auto),
                        });
                    }
                }
                "只读咨询"
            }
            _ => return Err("当前授权不允许此用途".into()),
        };
        let how = if matches!(offer.goal, Goal::Skill(_))
            && catalog::supports_handoff(id, &digest)
            && !matches!(offer.handoff, HandoffScope::Blocked)
        {
            "确认后自动收取回执并独立测试"
        } else if offline {
            "隔离离线执行"
        } else {
            "手动交接"
        };
        let next = match offer.goal {
            Goal::Consult(purpose) if !offer.has_material => match purpose {
                Purpose::Review => "要检查哪段代码？可以直接粘贴到下方。",
                Purpose::Diagnose => "可以把报错内容放到下方吗？",
                Purpose::Explain => "想让我解释哪段内容？可以直接粘贴到下方。",
                Purpose::Plan => "想规划什么任务？可以在下方补充需求。",
                Purpose::Ask => "想问什么？在下方补充问题就好。",
            },
            _ => "",
        };
        let reply = state.stage(
            Destination::Adapter {
                adapter: id.into(),
                digest,
                goal: offer.goal,
                mode,
                gate: Gate::Granted,
                handoff: offer.handoff,
            },
            offer.origin,
            format!(
                "已为 {} 准备{title}，方式为{how}。{next}尚未发送任务或启动 CLI。",
                catalog::label(id)
            ),
        )?;
        state.permissions.note(id, "proposed");
        Ok(reply)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn checklist_scope_is_in_the_request_not_the_approved_material() {
        let body = "crates/meapet-pet/src/lib.rs\napps/meapet-ui/src/chat.rs";
        for suffix in [
            "，仅本次只看 meapet-pet",
            "，仅统计 meapet-ui",
            "，限定到 meapet-missing",
            "",
        ] {
            let text = format!("帮我按这些 Git 变更生成模块回归清单{suffix}\n{body}");
            let intent = Intent::recognize(&text).unwrap();
            assert!(matches!(
                intent.goal,
                Goal::Skill(Contract::ModuleChecklist)
            ));
            assert!(!intent.named());
            assert!(intent.query.ends_with(suffix));
            assert_eq!(intent.body.as_deref(), Some(body));
            let [start, end] = intent.panel_material().unwrap();
            let units = text.encode_utf16().collect::<Vec<_>>();
            assert_eq!(String::from_utf16(&units[start..end]).unwrap(), body);
        }
    }

    #[test]
    fn aliases_cannot_occupy_other_provider_names_or_steal_an_assignment() {
        let mut value: Value =
            serde_json::from_str(include_str!("../../../cli-adapters/codex.json")).unwrap();
        value["cli"]["detect"] = json!(["localcmd"]);
        value["cli"]["consult"]["aliases"] = json!(["agy"]);
        let mut spec: CliSpec = serde_json::from_value(value["cli"].clone()).unwrap();
        assert!(aliases("custom", &spec).is_err());
        spec.consult.as_mut().unwrap().aliases = vec!["mycmd".into()];
        assert!(aliases("codex", &spec).is_err());
        assert!(aliases("custom", &spec).is_ok());
        for name in ["claudecodecli", "deepseekharnesscli", "gemini"] {
            let mut bad = value["cli"].clone();
            bad["detect"] = json!([name]);
            bad["consult"]["aliases"] = json!([]);
            let other: CliSpec = serde_json::from_value(bad).unwrap();
            assert!(aliases("custom", &other).is_err());
            assert!(aliases("claude-code", &other).is_err());
        }
        let mut access = BTreeMap::new();
        for id in ["custom", "another"] {
            access.insert(
                id.to_owned(),
                Access {
                    sha256: "a".repeat(64),
                    scope: Scope::Session,
                    propose: false,
                    consult: vec![Purpose::Diagnose],
                    aliases: aliases(id, &spec).unwrap(),
                },
            );
        }
        assert!(Intent::recognize("用 mycmd CLI 排查报错\ntext")
            .unwrap()
            .names(&access)
            .is_err());
    }
}
