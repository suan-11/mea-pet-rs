//! One-shot connector check. Separate from passive inventory, queries,
//! consultation and execution grants. No prompt, login, user file or session
//! reuse is possible here, even if the adapter already has chat permissions.
use super::{nonce, State, TaskService, TTL};
use crate::{
    acp::{Client, Fault},
    discovery::Harness,
    task_service::ResolveCli,
};
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

#[path = "direct_connector.rs"]
mod direct;
#[path = "acp_install.rs"]
mod install;
#[path = "claude_print.rs"]
mod print;
#[path = "acp_profile.rs"]
mod profile;
pub(super) use direct::exchange_message;
#[path = "cli_workflow.rs"]
mod workflow;
pub(crate) use workflow::{Gate as HandoffProgress, Workflow};

const BUDGET: Duration = Duration::from_secs(110);

#[derive(Default, Clone, Copy, PartialEq)]
enum Protocol {
    #[default]
    Acp,
    ClaudePrint,
}
impl Protocol {
    fn label(self) -> &'static str {
        match self {
            Self::Acp => "acp",
            Self::ClaudePrint => "claude_print",
        }
    }
}

impl Harness {
    fn protocol(self) -> Protocol {
        if self.id == "claude-code" {
            Protocol::ClaudePrint
        } else {
            Protocol::Acp
        }
    }
    fn handoff_ready(self, phase: &Phase) -> bool {
        matches!(
            (self.id, phase),
            ("claude-code", Phase::Done("cli_ready"))
                | ("deepseek" | "hermes", Phase::Done("session_ready"))
        )
    }
}

enum Phase {
    Checking,
    Review {
        seal: String,
        images: Box<install::Installation>,
    },
    Running,
    Done(&'static str),
}

struct Progress {
    phase: Phase,
    verified: Option<install::Installation>,
    stage: &'static str,
    until: Instant,
    auth_methods: Option<usize>,
    version: Option<String>,
    rpc: Option<i32>,
}

impl Progress {
    fn finish(&mut self, code: &'static str) {
        self.phase = Phase::Done(code);
        self.until = Instant::now() + TTL;
    }

    fn failure(&mut self, fault: Fault) -> &'static str {
        match fault {
            Fault::Denied => "permission_denied",
            Fault::Invalid => "invalid_protocol",
            Fault::Closed => "closed",
            Fault::Rpc(code) => {
                self.rpc = Some(code);
                match code {
                    -32000 => "authentication_required",
                    -32601 => "unsupported_method",
                    -32603 => "provider_error",
                    _ => "rpc_error",
                }
            }
        }
    }

    fn session(&mut self, outcome: Result<(), Fault>) {
        match outcome {
            Ok(()) => self.finish("session_ready"),
            Err(fault) => {
                let code = self.failure(fault);
                self.finish(code);
            }
        }
    }
}

pub(super) struct Connection {
    id: String,
    adapter: Harness,
    progress: Arc<Mutex<Progress>>,
    cancel: Arc<AtomicBool>,
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}

fn current(resolve: ResolveCli, data: &Path, adapter: Harness) -> bool {
    resolve(data, adapter.id).is_ok_and(|(spec, sha)| !spec.is_offline() && sha == adapter.digest())
}

fn run_probe(
    adapter: Harness,
    expected: Option<install::Installation>,
    progress: Arc<Mutex<Progress>>,
    cancel: Arc<AtomicBool>,
    until: Instant,
    resolve: ResolveCli,
    data: PathBuf,
) {
    let launch = || {
        let (actual, _locked) = install::resolve(adapter.id, &cancel, until)?;
        if expected.as_ref().is_some_and(|images| actual != *images)
            || !current(resolve, &data, adapter)
        {
            return Err("installation_changed");
        }
        let profile = profile::Profile::new()?;
        let cmd = profile::launch(
            &actual.program.path,
            actual.entry.as_ref().map(|i| i.path.as_path()),
            adapter.id,
            &profile.dir,
        )
        .map_err(|_| "launch_failed")?;
        if adapter.protocol() == Protocol::ClaudePrint {
            progress.lock().unwrap().stage = "version";
            let version = print::check(cmd, &cancel, until)?;
            progress.lock().unwrap().version = Some(version);
            return Ok((actual, Ok(())));
        }
        progress.lock().unwrap().stage = "initialize";
        let outcome = profile::supervise(cmd, &cancel, until, false, |read, mut write| {
            let mut client = Client::for_adapter(read, &mut write, adapter.id);
            let methods = match client.initialize() {
                Ok(n) => n,
                Err(e) => return Ok(Err(e)),
            };
            {
                let mut p = progress.lock().unwrap();
                p.auth_methods = Some(methods);
                p.stage = "session/new";
            }
            if cancel.load(Ordering::Acquire) {
                return Err("cancelled");
            }
            Ok(client.open(&profile.dir.join("workspace")).map(|_| ()))
        })?;
        Ok((actual, outcome))
    };
    let result = std::panic::catch_unwind(launch).unwrap_or(Err("launch_failed"));
    let mut p = progress.lock().unwrap();
    if cancel.load(Ordering::Acquire) || !matches!(p.phase, Phase::Running) {
        return;
    }
    match result {
        Ok((actual, result)) => {
            if result.is_ok() {
                p.verified = Some(actual);
            }
            if p.version.is_some() && result.is_ok() {
                p.finish("cli_ready");
            } else {
                p.session(result)
            }
        }
        Err("cancelled") => p.finish("cancelled"),
        Err("timeout") => p.finish("timeout"),
        Err("installation_changed") => p.finish("installation_changed"),
        Err("unexpected_version") => p.finish("invalid_protocol"),
        Err("not_found") => p.finish("not_found"),
        Err("invalid_installation") => p.finish("invalid_installation"),
        Err("unreadable_installation") => p.finish("unreadable_installation"),
        Err(_) => p.finish("launch_failed"),
    }
}

impl Connection {
    fn start_direct(adapter: Harness, resolve: ResolveCli, data: PathBuf) -> Result<Self, String> {
        let until = Instant::now() + BUDGET;
        let progress = Arc::new(Mutex::new(Progress {
            phase: Phase::Running,
            verified: None,
            stage: "verify_files",
            until,
            auth_methods: None,
            version: None,
            rpc: None,
        }));
        let cancel = Arc::new(AtomicBool::new(false));
        let job = Self {
            id: nonce()?,
            adapter,
            progress: progress.clone(),
            cancel: cancel.clone(),
        };
        std::thread::Builder::new()
            .name("meapet-cli-connect".into())
            .spawn(move || run_probe(adapter, None, progress, cancel, until, resolve, data))
            .map_err(|_| "无法启动 CLI 连接检查")?;
        Ok(job)
    }

    fn new(adapter: Harness) -> Result<Self, String> {
        let until = Instant::now() + Duration::from_secs(30);
        let progress = Arc::new(Mutex::new(Progress {
            phase: Phase::Checking,
            verified: None,
            stage: "verify_files",
            until,
            auth_methods: None,
            version: None,
            rpc: None,
        }));
        let cancel = Arc::new(AtomicBool::new(false));
        let job = Self {
            id: nonce()?,
            adapter,
            progress: progress.clone(),
            cancel: cancel.clone(),
        };
        let seal = nonce()?;
        std::thread::Builder::new()
            .name("meapet-cli-verify".into())
            .spawn(move || {
                let result = install::resolve(adapter.id, &cancel, until);
                let mut p = progress.lock().unwrap();
                if cancel.load(Ordering::Acquire) || !matches!(p.phase, Phase::Checking) {
                    return;
                }
                match result {
                    Ok((images, _)) => {
                        p.until = Instant::now() + TTL;
                        p.stage = "review";
                        p.phase = Phase::Review {
                            seal,
                            images: Box::new(images),
                        };
                    }
                    Err(reason) => p.finish(reason),
                }
            })
            .map_err(|_| "无法核对 CLI 安装")?;
        Ok(job)
    }

    fn expire(&self) -> bool {
        let mut p = self.progress.lock().unwrap();
        if p.until > Instant::now() {
            return false;
        }
        match p.phase {
            Phase::Done(_) => return true,
            Phase::Review { .. } => p.finish("expired"),
            _ => {
                self.cancel.store(true, Ordering::Release);
                p.finish("timeout")
            }
        }
        false
    }

    fn done(&self) -> bool {
        matches!(self.progress.lock().unwrap().phase, Phase::Done(_))
    }

    fn confirm(
        &self,
        seal: &str,
        approved: bool,
        resolve: ResolveCli,
        data: PathBuf,
    ) -> Result<(), String> {
        let mut p = self.progress.lock().unwrap();
        if !matches!(&p.phase,Phase::Review{seal:valid,..} if valid==seal)
            || p.until <= Instant::now()
        {
            return Err("连接检查凭据已失效，请重新核对".into());
        }
        if !approved {
            p.finish("cancelled");
            return Ok(());
        }
        let Phase::Review { images, .. } = std::mem::replace(&mut p.phase, Phase::Running) else {
            unreachable!()
        };
        let until = Instant::now() + BUDGET;
        p.until = until;
        p.stage = "recheck";
        let adapter = self.adapter;
        let progress = self.progress.clone();
        let cancel = self.cancel.clone();
        let spawned = std::thread::Builder::new()
            .name("meapet-cli-connect".into())
            .spawn(move || {
                run_probe(
                    adapter,
                    Some(*images),
                    progress,
                    cancel,
                    until,
                    resolve,
                    data,
                )
            });
        if spawned.is_err() {
            p.finish("launch_failed");
            return Err("无法启动 CLI 连接检查".into());
        }
        Ok(())
    }

    fn snapshot(&self) -> Value {
        let p = self.progress.lock().unwrap();
        let state = match p.phase {
            Phase::Checking => "checking",
            Phase::Review { .. } => "confirm_cli_connection",
            Phase::Running => "running",
            Phase::Done(outcome) => outcome,
        };
        let mut value = json!({
            "kind":"connection","state":state,"stage":p.stage,"job_id":self.id,
            "adapter":self.adapter.id,"sha256":self.adapter.digest(),"protocol":self.adapter.protocol().label(),
            "program_version":p.version,
            "expires_in_ms":p.until.saturating_duration_since(Instant::now()).as_millis(),
            "initialized":p.auth_methods.is_some(),"auth_methods":p.auth_methods,
            "session":state=="session_ready","rpc_code":p.rpc,
            "verified_reply":false,"login":"unchecked","billing":"unknown","cost":null,
            "can_execute":false,"automatic":false,"max_calls":0,"external_submitted":false,
            "profile":"temporary","sandboxed":false,"network":null
        });
        if let Phase::Review { seal, images } = &p.phase {
            value["seal"] = json!(seal);
            value["installation"] = json!(images);
            value["methods"] = json!(["initialize", "session/new"]);
            value["warning"]=json!("仅启动一次，使用临时配置检查握手与新会话。不会提交任务、传递聊天或登录。第三方程序以当前用户权限启动，可能联网，无法保证文件和网络隔离。");
        }
        value["supports_local_handoff"] = json!(self.adapter.handoff_ready(&p.phase));
        if self.adapter.protocol() == Protocol::ClaudePrint
            && matches!(p.phase, Phase::Review { .. })
        {
            value["methods"] = json!(["--version"]);
            value["warning"]=json!("仅启动一次 Claude Code 原生程序读取版本。临时配置，不传任务、不使用日常登录。第三方程序以当前用户权限运行，可能联网，费用未知。");
        }
        if self.adapter.id == "workbuddy" && matches!(p.phase, Phase::Review { .. }) {
            value["loopback_listener"] = json!(true);
            value["warning"]=json!("只在本次检查中启动 WorkBuddy 的临时本机服务，使用随机口令。不会提交任务、聊天或登录。第三方程序以当前用户权限启动，可能联网，无法保证文件和网络隔离。");
        }
        value
    }

    pub(super) fn summary(&self, id: &str, sha: &str) -> Option<&'static str> {
        if self.adapter.id != id || self.adapter.digest() != sha || self.expire() {
            return None;
        }
        let p = self.progress.lock().unwrap();
        Some(match p.phase {
            Phase::Done("cli_ready") => "已核对 Claude Code 本机程序版本，未验证账号或模型回复",
            Phase::Done("session_ready") => {
                "最近一次临时连接握手和建会话成功。已断开，未验证登录、计费和任务回复"
            }
            Phase::Done("authentication_required") => "临时连接需要认证，未使用日常登录或发送任务",
            Phase::Done("cancelled") => "上次连接检查已取消",
            Phase::Done("expired") => "上次连接确认已过期",
            Phase::Done(_) if p.auth_methods.is_some() => {
                "最近一次握手成功，建会话未通过，未发送任务"
            }
            Phase::Done(_) => "最近一次连接检查未通过，未发送任务",
            Phase::Review { .. } => "本机入口已核对，等待单独确认连接检查",
            Phase::Checking => "正在核对本机入口",
            Phase::Running => "临时连接检查进行中，未发送任务",
        })
    }
}

impl State {
    pub(super) fn cancel_connection_for(&mut self, id: &str) {
        if self.connection.as_ref().is_some_and(|c| c.adapter.id == id) {
            self.connection = None;
            self.permissions.note(id, "connection_revoked");
        }
    }
}

impl TaskService {
    pub(super) fn connection_snapshot(&self, state: &mut State) -> Value {
        let Some(job) = &state.connection else {
            return Value::Null;
        };
        if job.expire() || !current(self.resolve, &self.data, job.adapter) {
            state.connection = None;
            return Value::Null;
        }
        job.snapshot()
    }

    pub(super) fn check_connection(
        &self,
        state: &mut State,
        id: &str,
        sha: &str,
    ) -> Result<Value, String> {
        let h = Harness::named(id)
            .filter(|h| h.id == id && h.supports_connection() && h.digest() == sha)
            .ok_or("只支持已审核的内置连接器")?;
        if !current(self.resolve, &self.data, h) {
            return Err("请先核对并启用对应版本的连接器".into());
        }
        if state
            .connection
            .as_ref()
            .is_some_and(|c| !c.expire() && !c.done())
        {
            return Err("请先完成或取消上次连接检查".into());
        }
        let job = Connection::start_direct(h, self.resolve, self.data.clone())?;
        let value = job.snapshot();
        state.connection = Some(job);
        state.permissions.note(id, "connection_checked");
        Ok(value)
    }

    pub(super) fn preview_connection(
        &self,
        state: &mut State,
        id: &str,
        sha: &str,
    ) -> Result<Value, String> {
        let h = Harness::named(id)
            .filter(|h| h.id == id && h.supports_connection() && h.digest() == sha)
            .ok_or("只支持已审核的内置连接器")?;
        if !current(self.resolve, &self.data, h) {
            return Err("请先核对并启用对应版本的连接器".into());
        }
        if state
            .connection
            .as_ref()
            .is_some_and(|c| !c.expire() && !c.done())
        {
            return Err("请先完成或取消上次连接检查".into());
        }
        let job = Connection::new(h)?;
        let value = job.snapshot();
        state.connection = Some(job);
        state.permissions.note(id, "connection_preview");
        Ok(value)
    }

    pub(super) fn confirm_connection(
        &self,
        state: &mut State,
        job_id: &str,
        seal: &str,
        approved: bool,
    ) -> Result<Value, String> {
        let job = state
            .connection
            .as_ref()
            .filter(|c| c.id == job_id)
            .ok_or("连接检查已失效")?;
        let id = job.adapter.id;
        if !current(self.resolve, &self.data, job.adapter) {
            state.cancel_connection_for(id);
            return Err("适配器已变化，请重新审核".into());
        }
        job.confirm(seal, approved, self.resolve, self.data.clone())?;
        state.permissions.note(
            id,
            if approved {
                "connection_approved"
            } else {
                "connection_cancelled"
            },
        );
        Ok(job.snapshot())
    }

    pub(super) fn cancel_connection(
        &self,
        state: &mut State,
        job_id: &str,
    ) -> Result<Value, String> {
        let job = state
            .connection
            .as_ref()
            .filter(|c| c.id == job_id)
            .ok_or("连接检查已失效")?;
        if !job.done() {
            job.cancel.store(true, Ordering::Release);
            job.progress.lock().unwrap().finish("cancelled");
            state
                .permissions
                .note(job.adapter.id, "connection_cancelled");
        }
        Ok(job.snapshot())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::shipped_template;
    use sha2::{Digest, Sha256};

    #[test]
    fn direct_check_connection_validates_closed_adapters_and_active_state() {
        let dir = std::env::temp_dir().join(format!("mea-direct-check-{}", std::process::id()));
        let _ = std::fs::create_dir(&dir);
        let svc = TaskService::start(
            &dir,
            &dir.join("unused"),
            |_, _| Err("not installed".into()),
        )
        .unwrap();
        for (id, sha) in [
            (
                "codex",
                format!("{:x}", Sha256::digest(shipped_template("codex").unwrap())),
            ),
            ("unknown", "0".repeat(64)),
            ("deepseek", "0".repeat(64)),
            (
                "deepseek",
                format!(
                    "{:x}",
                    Sha256::digest(shipped_template("deepseek").unwrap())
                ),
            ),
        ] {
            assert!(svc
                .dispatch(json!({"action":"check_cli_connection","id":id,"sha256":sha}))
                .is_err());
        }
        svc.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
