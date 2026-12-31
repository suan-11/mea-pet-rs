//! Independent task entry point. Chat, MCP and OneBot do not own this service.
//! A user reviews a typed route and a synthetic request before any generator runs.
use super::{
    cli::{CliSpec, Execution},
    cli_process::{self, Binding},
};
pub use meapet_direct::LocalWorkflowServer;
use meapet_skills::{Author, Contract, SkillHost};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

pub type ResolveCli = fn(&Path, &str) -> Result<(CliSpec, String), String>;

/// The add-on registry owns installation, approval and the per-profile opt-out.
/// No executable or execution permission is stored in this inventory.
#[derive(Clone, PartialEq)]
pub struct ChatAdapter {
    pub sha256: String,
    pub enabled: bool,
    pub muted: bool,
}

pub type ChatInventory = std::collections::BTreeMap<String, ChatAdapter>;

#[derive(Clone, Copy)]
pub struct ChatRegistry {
    pub list: fn(&Path) -> Result<ChatInventory, String>,
    pub switch: fn(&Path, &str, &str, bool) -> Result<(), String>,
}

#[cfg(windows)]
#[path = "cli_handoff.rs"]
mod handoff;

pub struct TaskService {
    pub(crate) data: PathBuf,
    pub(crate) host: Arc<SkillHost>,
    pub(crate) resolve: ResolveCli,
    pub(crate) chat_registry: Option<ChatRegistry>,
    generation_seconds: AtomicU64,
    pending: Mutex<Option<Grant>>,
    pub(crate) chat: Mutex<crate::chat_tools::State>,
}

#[cfg(windows)]
enum HandoffMode {
    Existing,
    Connection(String),
    Direct,
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    #[serde(rename = "preview_author")]
    Preview {
        contract: Contract,
        route: Route,
        allow_rhai: bool,
        input: Value,
    },
    #[serde(rename = "confirm_author")]
    Confirm {
        seal: String,
        approved: bool,
        input: Value,
        reply: Option<String>,
        #[cfg(windows)]
        #[serde(skip)]
        handoff: Option<(String, LocalModel, HandoffMode)>,
    },
    #[serde(rename = "drop_author")]
    Cancel { seal: Option<String> },
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Route {
    Ollama {
        model: String,
    },
    Strata {
        model: String,
    },
    Adapter {
        id: String,
    },
    // The model router constructs this variant. It is not a wire format.
    #[serde(skip)]
    ChatModel(LocalModel),
}

/// A chat approval retains the original deadline and owner turn. The task
/// editor's unscoped cancel/replace operations cannot act on this approval.
pub(crate) struct ChatReview {
    pub turn_id: Option<String>,
    pub until: Instant,
    pub adapter_digest: Option<String>,
    pub handoff: crate::chat_tools::HandoffScope,
}

/// Pin the same local configuration at review as at execution. This never
/// leaves the host, including via the metadata-only progress API.
pub(crate) struct GenerationSource {
    pub id: String,
    digest: String,
    binding: Option<Binding>,
    #[cfg(windows)]
    pub(crate) handoff: Option<Arc<crate::chat_tools::HandoffProgress>>,
}

impl GenerationSource {
    fn from_target(target: &Target) -> Option<Self> {
        match target {
            Target::Model(_) => None,
            Target::Manual { id, digest } => Some(Self {
                id: id.clone(),
                digest: digest.clone(),
                binding: None,
                #[cfg(windows)]
                handoff: None,
            }),
            Target::Offline { binding, digest } => Some(Self {
                id: binding.adapter.clone(),
                digest: digest.clone(),
                binding: Some(binding.clone()),
                #[cfg(windows)]
                handoff: None,
            }),
        }
    }

    pub(crate) fn current(&self, svc: &TaskService) -> bool {
        (svc.resolve)(&svc.data, &self.id).is_ok_and(|(spec, digest)| {
            self.digest == digest
                && match &self.binding {
                    Some(b) => {
                        cli_process::binding(&svc.data, &self.id, &spec).is_ok_and(|now| now == *b)
                    }
                    None => spec.execution() == Execution::Manual,
                }
        })
    }
}

struct Grant {
    seal: String,
    expires: Instant,
    contract: Contract,
    allow_rhai: bool,
    input_tag: String,
    chat_input: bool,
    chat: Option<ChatReview>,
    target: Target,
    #[cfg(windows)]
    workflow: Option<crate::chat_tools::Workflow>,
}

enum Target {
    Model(LocalModel),
    Offline { binding: Binding, digest: String },
    Manual { id: String, digest: String },
}

impl TaskService {
    pub fn start(data: &Path, worker: &Path, resolve: ResolveCli) -> Result<Arc<Self>, String> {
        Self::open(data, worker, resolve, None)
    }

    pub fn with_chat_registry(
        data: &Path,
        worker: &Path,
        resolve: ResolveCli,
        registry: ChatRegistry,
    ) -> Result<Arc<Self>, String> {
        Self::open(data, worker, resolve, Some(registry))
    }

    fn open(
        data: &Path,
        worker: &Path,
        resolve: ResolveCli,
        chat_registry: Option<ChatRegistry>,
    ) -> Result<Arc<Self>, String> {
        let host = SkillHost::open(data, worker)?;
        let service = Arc::new(Self {
            data: data.to_owned(),
            host,
            resolve,
            chat_registry,
            generation_seconds: AtomicU64::new(60),
            pending: Mutex::new(None),
            chat: Mutex::default(),
        });
        // A broken or busy plugin store must not prevent local skills from working.
        let _ = service.sync_chat_registry(&mut service.chat.lock().unwrap());
        Ok(service)
    }

    // Only the host profile sets this. Neither a tool nor a generated
    // workflow can lengthen its own execution window.
    pub fn set_model_wait(&self, seconds: u64) {
        self.generation_seconds
            .store(seconds.clamp(1, 86400), Ordering::Relaxed);
    }

    pub fn shutdown(&self) {
        self.clear_chat_access();
        self.host.shutdown();
    }

    pub fn dispatch(&self, request: Value) -> Result<Value, String> {
        if crate::chat_tools::is_control(&request) {
            return self.chat_control(request);
        }
        if request["action"] == "list" {
            let mut list = self.host.dispatch(request)?;
            list["harness_templates"] = json!(crate::discovery::templates());
            list["connectors"] = self.connector_summary().unwrap_or(Value::Null);
            return Ok(list);
        }
        // Approval can arrive without an intervening poll. Never trust the
        // panel to have re-read the adapter after an out-of-band replacement.
        if request["action"] == "decide" && request["decision"] != "discard" {
            return self.decide_skill(request);
        }
        #[cfg(windows)]
        if request["action"] == "status" {
            // Snapshot only after releasing the host's task lock. Progress and
            // the detailed review must agree on the actual CLI/model boundary.
            let mut status = self.host.dispatch(request)?;
            self.chat.lock().unwrap().describe_handoff(&mut status);
            return Ok(status);
        }
        if !matches!(
            request["action"].as_str(),
            Some("preview_author" | "confirm_author" | "drop_author")
        ) {
            return self.host.dispatch(request);
        }
        self.author_request(serde_json::from_value(request).map_err(|_| "执行器参数无效")?)
    }

    fn author_request(&self, request: Request) -> Result<Value, String> {
        match request {
            Request::Preview {
                contract,
                route,
                allow_rhai,
                input,
            } => self.preview(contract, route, allow_rhai, input, None),
            Request::Cancel { seal } => {
                let mut pending = self.pending.lock().unwrap();
                if let Some(seal) = seal {
                    if !pending.as_ref().is_some_and(|g| g.seal == seal) {
                        return Err("此预览已失效，未更改当前审核".into());
                    }
                } else if pending
                    .as_ref()
                    .is_some_and(|p| p.chat.is_some() && p.expires > Instant::now())
                {
                    return Err("请使用聊天预览对应的凭据取消".into());
                }
                pending.take();
                Ok(json!({"state":"discarded"}))
            }
            Request::Confirm {
                seal,
                approved,
                input,
                reply,
                #[cfg(windows)]
                handoff,
            } => {
                // The same lock serializes revocation and the short admission
                // step. Worker execution never holds this lock.
                let mut state = self.chat.lock().unwrap();
                self.sync_chat_registry(&mut state)?;
                let grant = {
                    let mut pending = self.pending.lock().unwrap();
                    if !pending.as_ref().is_some_and(|g| g.seal == seal) {
                        return Err("本次授权已失效，请重新预览".into());
                    }
                    #[cfg(windows)]
                    if let Some((key, model, mode)) = &handoff {
                        let job_opt = match mode {
                            HandoffMode::Connection(job) => Some(Some(job.as_str())),
                            HandoffMode::Direct => Some(None),
                            HandoffMode::Existing => None,
                        };
                        if let Some(job) = job_opt {
                            let g = pending.as_mut().unwrap();
                            if !approved
                                || reply.is_some()
                                || g.expires <= Instant::now()
                                || g.allow_rhai
                                || g.workflow.is_some()
                                || g.input_tag != format!("{:x}", Sha256::digest(input.to_string()))
                                || (matches!(mode, HandoffMode::Connection(_))
                                    && g.chat_input
                                    && !g.chat.as_ref().is_some_and(|c| c.turn_id.is_some()))
                            {
                                return Err("请重新核对本轮材料和工具。没有发送任务。".into());
                            }
                            g.workflow =
                                Some(self.prepare_handoff(&state, g, job, key, model.clone())?);
                        }
                    }
                    pending.take().unwrap()
                };
                if !approved
                    || grant.expires <= Instant::now()
                    || grant.input_tag != format!("{:x}", Sha256::digest(input.to_string()))
                {
                    return Err("本次授权已失效，请重新预览".into());
                }
                let input = if grant.chat_input {
                    grant
                        .contract
                        .chat_input(input.as_str().ok_or("请核对本轮原文")?)?
                } else {
                    input
                };
                let adapter = GenerationSource::from_target(&grant.target);
                let kind = if matches!(&grant.target, Target::Model(_)) {
                    "generate"
                } else {
                    "skill"
                };
                #[cfg(windows)]
                let (cli, adapter, kind) = match (grant.workflow, handoff) {
                    (Some(workflow), Some((key, model, _)))
                        if reply.is_none() && workflow.matches(&state, &key, &model) =>
                    {
                        let mut source = adapter.ok_or("交接目标已失效")?;
                        source.handoff = Some(workflow.progress.clone());
                        (
                            Some(Box::new(workflow) as Box<dyn Author>),
                            Some(source),
                            "cli_handoff",
                        )
                    }
                    (None, None) => (None, adapter, kind),
                    _ => return Err("交接方式或本机模型已变化，请重新核对".into()),
                };
                #[cfg(not(windows))]
                let cli: Option<Box<dyn Author>> = None;
                let manual =
                    |id: String, reply: Option<String>| -> Result<Box<dyn Author>, String> {
                        if let Some(workflow) = cli {
                            return Ok(workflow);
                        }
                        let text = reply
                            .filter(|s| s.len() <= 64 * 1024 && !s.trim().is_empty())
                            .ok_or("请粘贴外部返回的工作流 JSON")?;
                        Ok(Box::new(HandOff(id, text)))
                    };
                let author: Box<dyn Author> = match grant.target {
                    Target::Model(model) if reply.is_none() => Box::new(model),
                    Target::Offline { binding, digest } if reply.is_none() => Box::new(Offline {
                        binding,
                        digest,
                        resolve: self.resolve,
                        data: self.data.clone(),
                        host: self.host.clone(),
                    }),
                    Target::Manual { id, digest } => {
                        let (_, active) = (self.resolve)(&self.data, &id)?;
                        if active != digest {
                            return Err("连接器版本变化，需重新确认".into());
                        }
                        manual(id, reply)?
                    }
                    _ => return Err("执行方式与已审核内容不同".into()),
                };
                let mut job = if matches!(kind, "generate" | "cli_handoff") {
                    let seconds = self.generation_seconds.load(Ordering::Relaxed);
                    self.host.generate_with_budget(
                        grant.contract,
                        input,
                        grant.allow_rhai,
                        author,
                        Duration::from_secs(seconds),
                    )?
                } else {
                    self.host
                        .generate(grant.contract, input, grant.allow_rhai, author)?
                };
                if let Some(chat) = grant.chat {
                    job["turn_id"] = json!(chat.turn_id);
                    job["external_submitted"] = json!(false);
                    #[cfg(windows)]
                    if let Some(progress) = adapter.as_ref().and_then(|a| a.handoff.as_ref()) {
                        progress.describe(&mut job);
                    }
                    state.track_skill(&job, kind, chat.turn_id, adapter);
                }
                Ok(job)
            }
        }
    }

    pub(crate) fn preview_from_chat(
        &self,
        contract: Contract,
        id: String,
        review: ChatReview,
        input: Value,
    ) -> Result<Value, String> {
        self.preview(contract, Route::Adapter { id }, false, input, Some(review))
    }

    pub(crate) fn preview_local_from_chat(
        &self,
        contract: Contract,
        generator: LocalModel,
        review: ChatReview,
        input: Value,
    ) -> Result<Value, String> {
        self.preview(
            contract,
            Route::ChatModel(generator),
            false,
            input,
            Some(review),
        )
    }

    /// Only disclose the server identity bound to this exact seal to the host.
    /// The input and the workflow stay in the normal single-use review path.
    pub fn pending_local_model(&self, seal: &str) -> Option<(LocalWorkflowServer, String, bool)> {
        let pending = self.pending.lock().unwrap();
        let g = pending.as_ref().filter(|g| g.seal == seal)?;
        let Target::Model(model) = &g.target else {
            return None;
        };
        Some((model.server, model.model.clone(), g.chat.is_some()))
    }

    pub(crate) fn has_author_preview(&self) -> bool {
        let mut pending = self.pending.lock().unwrap();
        if pending
            .as_ref()
            .is_some_and(|g| g.expires <= Instant::now())
        {
            pending.take();
        }
        pending.is_some()
    }

    pub(crate) fn cancel_adapter_preview(&self, adapter: Option<&str>) {
        let mut pending = self.pending.lock().unwrap();
        if pending.as_ref().is_some_and(|p| match &p.target {
            Target::Offline { binding, .. } => adapter.is_none_or(|id| binding.adapter == id),
            Target::Manual { id, .. } => adapter.is_none_or(|s| s == id),
            Target::Model(..) => adapter.is_none(),
        }) {
            pending.take();
        }
    }

    pub(crate) fn author_review_summary(&self) -> Option<Value> {
        let pending = self.pending.lock().unwrap();
        let g = pending.as_ref().filter(|p| p.expires > Instant::now())?;
        let review = g.chat.as_ref()?;
        let kind = "author";
        #[cfg(windows)]
        let kind = if g.workflow.is_some() {
            "cli_handoff"
        } else {
            kind
        };
        Some(
            json!({"kind":kind,"turn_id":review.turn_id,"review_id":crate::chat_tools::review_id(&g.seal),
            "expires_in_ms":g.expires.saturating_duration_since(Instant::now()).as_millis()}),
        )
    }

    pub(crate) fn discard_author_review(&self, id: &str) -> Result<(), String> {
        let mut pending = self.pending.lock().unwrap();
        if !pending.as_ref().is_some_and(|g| {
            g.chat.is_some()
                && g.expires > Instant::now()
                && crate::chat_tools::review_id(&g.seal) == id
        }) {
            return Err("审核已失效，未更改其他任务".into());
        }
        pending.take();
        Ok(())
    }

    fn preview(
        &self,
        contract: Contract,
        route: Route,
        allow_rhai: bool,
        input: Value,
        chat: Option<ChatReview>,
    ) -> Result<Value, String> {
        // The chat composer always supplies text. Preserve the raw value for
        // confirmation and use the installed-skill parser for its typed input.
        // Existing task-editor clients may still send an already typed value.
        let chat_input =
            matches!(route, Route::ChatModel(_)) || (chat.is_some() && input.is_string());
        if chat_input {
            contract.chat_input(input.as_str().ok_or("请粘贴本次输入原文")?)?;
        }
        if let Some(reuse) = self.host.reusable(contract)? {
            return Ok(reuse);
        }
        let prompt = meapet_skills::recipe(contract, allow_rhai)?;
        let (target, description) = match route {
            Route::Ollama { model } => {
                LocalModel::new(LocalWorkflowServer::Ollama, model, true)?.target()
            }
            Route::Strata { model } => {
                LocalModel::new(LocalWorkflowServer::Strata, model, false)?.target()
            }
            Route::ChatModel(local) => local.target(),
            Route::Adapter { id } => {
                let (spec, digest) = (self.resolve)(&self.data, &id)?;
                if chat
                    .as_ref()
                    .is_some_and(|c| c.adapter_digest.as_ref() != Some(&digest))
                {
                    return Err("连接器版本变化，提议已失效".into());
                }
                let mode = spec.execution();
                let mut preview = json!({"adapter":id,"sha256":digest});
                mode.describe(&mut preview);
                if let Some(c) = &chat {
                    use crate::chat_tools::HandoffScope;
                    preview["supports_handoff"] =
                        json!(crate::chat_tools::supports_handoff(&id, &digest));
                    preview["handoff_blocked"] = json!(matches!(c.handoff, HandoffScope::Blocked));
                    if let HandoffScope::Model(key) = &c.handoff {
                        preview["handoff_model_id"] = json!(key);
                    }
                }
                if mode == Execution::Offline {
                    let binding = cli_process::binding(&self.data, &id, &spec)?;
                    preview["binding"] = json!(binding);
                    preview["rules"] = spec.preview();
                    preview["max_calls"] = json!(2);
                    preview["workspace"] = json!("一次性隔离工作区，不提供账号、网络和原始文件");
                    (Target::Offline { binding, digest }, preview)
                } else {
                    (Target::Manual { id, digest }, preview)
                }
            }
        };
        let mut nonce = [0u8; 24];
        getrandom::fill(&mut nonce).map_err(|_| "无法创建单次授权")?;
        let seal = format!("{:x}", Sha256::digest(nonce));
        let mut pending = self.pending.lock().unwrap();
        let now = Instant::now();
        if pending
            .as_ref()
            .is_some_and(|p| p.expires > now && (chat.is_some() || p.chat.is_some()))
        {
            return Err("已有生成请求待确认，请先处理".into());
        }
        let expires = chat
            .as_ref()
            .map_or_else(|| now + Duration::from_secs(300), |c| c.until);
        if expires <= now {
            return Err("本轮提议已过期，请重新发起".into());
        }
        let preview = json!({"state":"confirm_author","prompt":prompt,"route":description,
            "review_id":crate::chat_tools::review_id(&seal),
            "turn_id":chat.as_ref().and_then(|c| c.turn_id.as_deref()),
            "expires_in_ms": expires.duration_since(now).as_millis(),
            "allow_rhai":allow_rhai,"seal":seal,"permissions":["input.read","output.preview"],
            "input_format":if chat_input {"body_text"}else{"typed"}});
        *pending = Some(Grant {
            seal,
            expires,
            target,
            #[cfg(windows)]
            workflow: None,
            contract,
            allow_rhai,
            chat_input,
            chat,
            input_tag: format!("{:x}", Sha256::digest(input.to_string())),
        });
        Ok(preview)
    }
}

#[derive(Clone, PartialEq)]
pub(crate) struct LocalModel {
    pub(crate) server: LocalWorkflowServer,
    pub(crate) model: String,
    pub(crate) allow_load: bool,
}

impl LocalModel {
    pub(crate) fn new(
        server: LocalWorkflowServer,
        model: String,
        allow_load: bool,
    ) -> Result<Self, String> {
        server.validate_model(&model)?;
        Ok(Self {
            server,
            model,
            allow_load: allow_load && server == LocalWorkflowServer::Ollama,
        })
    }
    pub(crate) fn description(&self) -> Value {
        let mode = match self.server {
            LocalWorkflowServer::Ollama => "ollama",
            LocalWorkflowServer::Strata => "strata",
        };
        json!({"mode":mode,"model":self.model,"endpoint":self.server.endpoint(),"max_calls":2,
            "allow_load":self.allow_load,"cost":0,"billing":"local","can_execute":false,
            "input_sent":false,"external_submitted":false})
    }
    fn target(self) -> (Target, Value) {
        let preview = self.description();
        (Target::Model(self), preview)
    }
}

impl Author for LocalModel {
    fn name(&self) -> &str {
        &self.model
    }
    fn propose(
        &self,
        prompt: &str,
        cancel: &AtomicBool,
        budget: Duration,
    ) -> Result<String, String> {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|_| "无法启动本机生成器")?;
        rt.block_on(async{
            tokio::select!{
                biased;
                _=async{while !cancel.load(Ordering::Acquire){tokio::time::sleep(Duration::from_millis(40)).await;}}=>Err("已停止跟踪本机请求，未重发".into()),
                result=tokio::time::timeout(budget,self.server.propose_with_budget(&self.model,prompt,self.allow_load,budget))=>
                    result.map_err(|_|"本机模型超时，请求可能仍在运行，未重发")?,
            }
        })
    }
}

struct HandOff(String, String);
impl Author for HandOff {
    fn pasted_reply(&self) -> bool {
        true
    }
    fn name(&self) -> &str {
        &self.0
    }
    fn can_repair(&self) -> bool {
        false
    }
    fn propose(&self, _: &str, _: &AtomicBool, _: Duration) -> Result<String, String> {
        Ok(self.1.clone())
    }
}

struct Offline {
    data: PathBuf,
    host: Arc<SkillHost>,
    binding: Binding,
    digest: String,
    resolve: ResolveCli,
}
impl Author for Offline {
    fn name(&self) -> &str {
        &self.binding.adapter
    }
    fn propose(
        &self,
        prompt: &str,
        cancel: &AtomicBool,
        budget: Duration,
    ) -> Result<String, String> {
        let id = &self.binding.adapter;
        let (spec, sha) = (self.resolve)(&self.data, id)?;
        if sha != self.digest || cli_process::binding(&self.data, id, &spec)? != self.binding {
            return Err("连接器或本机绑定已发生变化，授权失效".into());
        }
        cli_process::run(&self.host, &self.binding, &spec, prompt, cancel, budget)
    }
}
