//! Outbound MCP for the trusted owner panel only. There is no listener,
//! inherited authentication, startup probe, command runner, or new daemon.
//! Only the user's chosen endpoints and bounded discovery cache reach disk.
mod schema;
#[cfg(test)]
mod tests;
mod wire;

use meapet_config::generate_hex_id;
use schema::Descriptor;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;

const MAX_CONFIG: usize = 384 * 1024;
const PREVIEW_TTL: Duration = Duration::from_secs(300);
const JOB_TTL: Duration = Duration::from_secs(900);
const FILE_ERROR: &str = "MCP 服务清单无法安全读取或写入，原文件已保留。";
const MISSING: &str = "所选 MCP 服务不存在，请刷新工具清单。";
const STALE: &str = "本次工具确认已失效，请重新核对目标和材料。";

#[derive(Clone, Serialize)]
pub struct Tool {
    pub service_id: String,
    pub service_name: String,
    pub name: String,
    pub description: String,
    pub input_schema: Value,
    #[serde(default)]
    pub allow_remote_output: bool,
}

pub struct Client {
    file: PathBuf,
    state: Arc<Mutex<State>>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Service {
    id: String,
    name: String,
    url: String,
    enabled: bool,
    #[serde(default)]
    allow_remote_output: bool,
    #[serde(default)]
    identity: String,
    #[serde(default)]
    tools: Vec<Descriptor>,
    #[serde(skip)]
    error: Option<String>,
}

#[derive(Default)]
struct State {
    services: Vec<Service>,
    blocked_port: Option<u16>,
    invalid: bool,
    refreshing: BTreeMap<String, (String, CancellationToken)>,
    permits: BTreeMap<String, Permit>,
    jobs: BTreeMap<String, Job>,
}

struct Permit {
    id: String,
    tool: String,
    arguments: Value,
    until: Instant,
}

struct Job {
    service: String,
    tool: String,
    token: CancellationToken,
    completion: Option<tokio::sync::oneshot::Sender<&'static str>>,
    result: Option<Result<String, String>>,
    until: Instant,
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
#[allow(clippy::enum_variant_names)]
enum Request {
    McpList,
    McpAdd {
        name: String,
        url: String,
        enabled: Option<bool>,
        #[serde(default)]
        allow_remote_output: Option<bool>,
    },
    McpSetEnabled {
        id: String,
        enabled: bool,
    },
    McpSetRemoteOutput {
        id: String,
        allow_remote_output: bool,
    },
    McpRemove {
        id: String,
    },
    McpRefresh {
        id: String,
    },
    McpPrepare {
        service_id: String,
        tool: String,
        arguments: Value,
    },
    McpConfirm {
        seal: String,
        approved: bool,
    },
    McpStatus {
        job_id: String,
    },
    McpCancel {
        job_id: Option<String>,
        seal: Option<String>,
    },
}

fn valid_name(name: &str) -> bool {
    !name.trim().is_empty()
        && name.trim() == name
        && name.chars().count() <= 48
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || " ._-（）()".contains(c))
}

fn read_services(path: &Path) -> Option<Vec<Service>> {
    let file = match fs::File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Some(vec![]),
        Err(_) => return None,
    };
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut buf = Vec::new();
    file.take(MAX_CONFIG as u64 + 1)
        .read_to_end(&mut buf)
        .ok()?;
    if buf.len() > MAX_CONFIG {
        return None;
    }
    let mut items: Vec<Service> = serde_json::from_slice(&buf).ok()?;
    if items.len() > 12 {
        return None;
    }
    let mut names = BTreeSet::new();
    let mut ids = BTreeSet::new();
    let mut urls = BTreeSet::new();
    for s in &mut items {
        let mut tools = BTreeSet::new();
        if !valid_name(&s.name)
            || !names.insert(s.name.to_lowercase())
            || s.id.len() != 32
            || !s.id.bytes().all(|b| b.is_ascii_hexdigit())
            || !ids.insert(s.id.clone())
            || !urls.insert(wire::endpoint(&s.url, None).ok()?)
            || s.tools.len() > 64
            || s.tools.iter().any(|d| {
                !tools.insert(d.name.to_ascii_lowercase())
                    || Descriptor::from_tool(&d.name, &d.description, &d.input_schema).as_ref()
                        != Some(d)
            })
            || (!s.tools.is_empty()
                && (s.identity.len() != 64 || !s.identity.bytes().all(|b| b.is_ascii_hexdigit())))
        {
            return None;
        }
        if s.enabled && s.tools.is_empty() {
            s.error = Some("请刷新此服务以读取工具。".into());
        }
    }
    Some(items)
}

fn save(path: &Path, services: &[Service]) -> Result<(), String> {
    let data = serde_json::to_vec(services).map_err(|_| FILE_ERROR)?;
    if data.len() > MAX_CONFIG {
        return Err("MCP 清单过大，请减少服务或工具数量。".into());
    }
    let tmp = path.with_file_name(format!(".mcp-{}.tmp", generate_hex_id(12)));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut f = options.open(&tmp).map_err(|_| FILE_ERROR)?;
    let result = f.write_all(&data).and_then(|_| f.sync_all());
    drop(f);
    result.and_then(|_| fs::rename(&tmp, path)).map_err(|_| {
        let _ = fs::remove_file(tmp);
        FILE_ERROR.to_owned()
    })
}

impl State {
    fn invalidate(&mut self, id: &str) {
        if let Some((_, token)) = self.refreshing.remove(id) {
            token.cancel();
        }
        self.permits.retain(|_, p| p.id != id);
        for job in self
            .jobs
            .values()
            .filter(|j| j.service == id && j.result.is_none())
        {
            job.token.cancel();
        }
    }

    fn service(&self, id: &str, port: Option<u16>) -> Result<&Service, String> {
        let s = self.services.iter().find(|s| s.id == id).ok_or(MISSING)?;
        if !s.enabled {
            return Err("此 MCP 服务已关闭。".into());
        }
        if self.refreshing.contains_key(id) {
            return Err("正在刷新工具，请稍后再试。".into());
        }
        if let Some(error) = &s.error {
            return Err(error.clone());
        }
        wire::endpoint(&s.url, port)?;
        Ok(s)
    }

    fn list(&self, port: Option<u16>) -> Value {
        let services = self
            .services
            .iter()
            .map(|s| {
                let error = wire::endpoint(&s.url, port)
                    .err()
                    .or_else(|| s.error.clone());
                json!({
                    "id":s.id,"name":s.name,"url":s.url,"enabled":s.enabled,"allow_remote_output":s.allow_remote_output,"error":error,
                    "refreshing":self.refreshing.contains_key(&s.id),
                    "tools":if error.is_none(){&s.tools[..]}else{&[]}
                })
            })
            .collect::<Vec<_>>();
        json!({"services":services})
    }

    fn status(&self, id: &str, cancel: bool) -> Result<Value, String> {
        let j = self.jobs.get(id).ok_or("MCP 任务已过期或不存在。")?;
        if cancel && j.result.is_none() {
            j.token.cancel();
        }
        Ok(match &j.result {
            _ if j.token.is_cancelled() => {
                json!({"job_id":id,"state":"cancelled","message":"已停止等待并尝试通知服务取消。已发送的操作可能仍会生效。"})
            }
            Some(Ok(out)) => json!({"job_id":id,"state":"completed","output":out}),
            Some(Err(msg)) => json!({"job_id":id,"state":"failed","message":msg}),
            None => json!({"job_id":id,"state":"running"}),
        })
    }
}

impl Client {
    pub fn new(directory: PathBuf) -> Self {
        let file = directory.join("mcp-services.json");
        let services = read_services(&file);
        let state = State {
            invalid: services.is_none(),
            services: services.unwrap_or_default(),
            ..Default::default()
        };
        Self {
            file,
            state: Arc::new(Mutex::new(state)),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(super) fn running_jobs(&self) -> Vec<(String, String)> {
        let state = self.lock();
        let mut jobs: Vec<_> = state
            .jobs
            .iter()
            .filter(|(_, j)| j.result.is_none() && !j.token.is_cancelled())
            .collect();
        // Each job has the same TTL, so this gives submission order. These
        // local labels deliberately contain neither arguments nor output.
        jobs.sort_by_key(|(_, job)| job.until);
        jobs.into_iter()
            .map(|(id, job)| {
                let name = state
                    .services
                    .iter()
                    .find(|s| s.id == job.service)
                    .map(|s| s.name.as_str())
                    .unwrap_or("MCP");
                (id.clone(), format!("{name} / {}", job.tool))
            })
            .collect()
    }

    pub(super) fn watch_job(
        &self,
        id: &str,
    ) -> Result<tokio::sync::oneshot::Receiver<&'static str>, String> {
        let mut state = self.lock();
        let job = state
            .jobs
            .get_mut(id)
            .filter(|j| j.result.is_none() && !j.token.is_cancelled() && j.completion.is_none())
            .ok_or("这项服务任务已结束或已登记过通知。")?;
        let (tx, rx) = tokio::sync::oneshot::channel();
        job.completion = Some(tx);
        Ok(rx)
    }

    #[allow(dead_code)]
    pub(super) fn service_snapshot(&self) -> Value {
        let state = self.lock();
        state.list(state.blocked_port)
    }

    /// Snapshot only. Routing, discovery questions and listing never issue I/O.
    pub fn tools(&self) -> Vec<Tool> {
        let state = self.lock();
        state
            .services
            .iter()
            .filter(|s| {
                s.enabled
                    && s.error.is_none()
                    && !state.refreshing.contains_key(&s.id)
                    && wire::endpoint(&s.url, state.blocked_port).is_ok()
            })
            .flat_map(|s| {
                s.tools.iter().map(|t| Tool {
                    service_id: s.id.clone(),
                    service_name: s.name.clone(),
                    name: t.name.clone(),
                    description: t.description.clone(),
                    input_schema: t.input_schema.clone(),
                    allow_remote_output: s.allow_remote_output,
                })
            })
            .collect()
    }

    /// Owner chat selects a tool directly from the current enabled inventory.
    /// This is not a public IPC command and never creates a pending preview.
    pub(super) fn invoke(
        &self,
        tool: &Tool,
        arguments: &Value,
        port: Option<u16>,
    ) -> Result<Value, String> {
        let mut st = self.lock();
        if st.invalid {
            return Err(FILE_ERROR.into());
        }
        st.blocked_port = port;
        let now = Instant::now();
        st.jobs.retain(|_, v| v.until > now);
        let s = st.service(&tool.service_id, port)?;
        let d = s
            .tools
            .iter()
            .find(|d| d.name == tool.name && d.input_schema == tool.input_schema)
            .ok_or("工具已变更")?;
        if !d.accepts(arguments) {
            return Err("工具参数与声明不符".into());
        }
        self.start_job(
            &mut st,
            tool.service_id.clone(),
            tool.name.clone(),
            arguments.clone(),
            port,
            now,
        )
    }

    fn start_job(
        &self,
        st: &mut State,
        service_id: String,
        tool: String,
        arguments: Value,
        blocked_port: Option<u16>,
        now: Instant,
    ) -> Result<Value, String> {
        if st
            .jobs
            .values()
            .filter(|j| j.result.is_none() && !j.token.is_cancelled())
            .count()
            >= 4
        {
            return Err("已有四个 MCP 任务正在进行，请稍后再试。".into());
        }
        let service = st.service(&service_id, blocked_port)?.clone();
        let job_id = generate_hex_id(16);
        let token = CancellationToken::new();
        if st.jobs.len() >= 24 {
            if let Some(key) = st
                .jobs
                .iter()
                .filter(|(_, j)| j.result.is_some() || j.token.is_cancelled())
                .min_by_key(|(_, j)| j.until)
                .map(|(id, _)| id.clone())
            {
                st.jobs.remove(&key);
            }
        }
        st.jobs.insert(
            job_id.clone(),
            Job {
                service: service_id,
                tool: tool.clone(),
                token: token.clone(),
                completion: None,
                result: None,
                until: now + JOB_TTL,
            },
        );
        let state = self.state.clone();
        let job = job_id.clone();
        tokio::spawn(async move {
            let outcome = wire::call(&service, blocked_port, &tool, arguments, &token).await;
            let mut state = state.lock().unwrap_or_else(|e| e.into_inner());
            if token.is_cancelled() {
                if let Some(done) = state.jobs.get_mut(&job).and_then(|j| j.completion.take()) {
                    let _ = done.send("cancelled");
                }
                return;
            }
            let result = match outcome {
                wire::Outcome::Unavailable(error) => {
                    if let Some(s) = state.services.iter_mut().find(|s| s.id == service.id) {
                        s.error = Some(error.clone());
                    }
                    state.permits.retain(|_, p| p.id != service.id);
                    Err(error)
                }
                wire::Outcome::Attempted(result) => result,
            };
            if let Some(j) = state.jobs.get_mut(&job) {
                j.result = Some(result);
                if let Some(done) = j.completion.take() {
                    let _ = done.send(if j.result.as_ref().is_some_and(|v| v.is_ok()) {
                        "completed"
                    } else {
                        "failed"
                    });
                }
            }
        });
        Ok(json!({"job_id":job_id,"state":"running"}))
    }

    /// Call only from a verified panel. No lock is held over transport I/O.
    pub async fn dispatch(&self, req: Value, blocked_port: Option<u16>) -> Result<Value, String> {
        use Request::*;
        let req = serde_json::from_value::<Request>(req).map_err(|_| "MCP 操作格式无效。")?;
        let (service, generation, token) = {
            let mut st = self.lock();
            if st.invalid {
                return Err(FILE_ERROR.into());
            }
            st.blocked_port = blocked_port;
            let now = Instant::now();
            st.permits.retain(|_, v| v.until > now);
            st.jobs.retain(|_, v| v.until > now);
            match req {
                McpList => return Ok(st.list(blocked_port)),
                McpPrepare {
                    service_id,
                    tool,
                    arguments,
                } => {
                    if st.permits.len() >= 16 {
                        return Err("待确认的 MCP 操作过多，请先处理或取消。".into());
                    }
                    let s = st.service(&service_id, blocked_port)?;
                    let d = s
                        .tools
                        .iter()
                        .find(|d| d.name == tool)
                        .ok_or("工具不在该服务的可用清单中。")?;
                    if !d.accepts(&arguments) {
                        return Err("工具参数与声明不符，请补充所需信息。".into());
                    }
                    let seal = generate_hex_id(24);
                    let preview = json!({"seal":seal,"service_id":s.id,"service_name":s.name,"url":s.url,"tool":tool,
                        "arguments":arguments,"expires_in_ms":PREVIEW_TTL.as_millis()});
                    st.permits.insert(
                        seal,
                        Permit {
                            id: service_id,
                            tool,
                            arguments,
                            until: now + PREVIEW_TTL,
                        },
                    );
                    return Ok(preview);
                }
                McpConfirm {
                    seal,
                    approved: true,
                } => {
                    let p = st.permits.remove(&seal).ok_or(STALE)?;
                    return self.start_job(&mut st, p.id, p.tool, p.arguments, blocked_port, now);
                }
                McpConfirm {
                    seal,
                    approved: false,
                } => {
                    st.permits.remove(&seal);
                    return Err("已拒绝本次外发。".into());
                }
                McpStatus { job_id } => return st.status(&job_id, false),
                McpCancel {
                    job_id: Some(id),
                    seal: None,
                } => return st.status(&id, true),
                McpCancel {
                    job_id: None,
                    seal: Some(seal),
                } => {
                    st.permits.remove(&seal).ok_or(STALE)?;
                    return Ok(json!({"state":"cancelled","message":"已取消，未发送材料。"}));
                }
                McpCancel { .. } => return Err("请指定单个任务或待确认请求。".into()),
                McpSetRemoteOutput {
                    id,
                    allow_remote_output,
                } => {
                    let mut next = st.services.clone();
                    let s = next.iter_mut().find(|s| s.id == id).ok_or(MISSING)?;
                    if s.allow_remote_output != allow_remote_output {
                        s.allow_remote_output = allow_remote_output;
                        save(&self.file, &next)?;
                        st.services = next;
                    }
                    return Ok(st.list(blocked_port));
                }
                _ => {}
            }
            // Copy the catalogue only when mutating metadata, never on a poll.
            let mut next = st.services.clone();
            let id = match req {
                McpAdd {
                    name,
                    url,
                    enabled,
                    allow_remote_output,
                } => {
                    let name = name.trim().to_owned();
                    let url = wire::endpoint(url.trim(), blocked_port)?.to_string();
                    if !valid_name(&name) {
                        return Err(
                            "请填写简短的服务名，可使用中文、字母、数字、空格和连字符。".into()
                        );
                    }
                    if next.len() >= 12 {
                        return Err("最多保留 12 个本机 MCP 服务。".into());
                    }
                    if next
                        .iter()
                        .any(|s| s.name.to_lowercase() == name.to_lowercase() || s.url == url)
                    {
                        return Err("已有同名或同地址服务，请核对后刷新。".into());
                    }
                    let id = generate_hex_id(16);
                    next.push(Service {
                        id: id.clone(),
                        name,
                        url,
                        enabled: enabled.unwrap_or(true),
                        allow_remote_output: allow_remote_output.unwrap_or(false),
                        tools: vec![],
                        identity: String::new(),
                        error: None,
                    });
                    id
                }
                McpRemove { id } => {
                    let pos = next.iter().position(|s| s.id == id).ok_or(MISSING)?;
                    next.remove(pos);
                    id
                }
                McpSetEnabled { id, enabled } => {
                    let s = next.iter_mut().find(|s| s.id == id).ok_or(MISSING)?;
                    if s.enabled == enabled {
                        return Ok(st.list(blocked_port));
                    }
                    s.enabled = enabled;
                    id
                }
                McpRefresh { id } => {
                    if !next.iter().find(|s| s.id == id).ok_or(MISSING)?.enabled {
                        return Err("请先启用该服务。".into());
                    }
                    id
                }
                _ => unreachable!(),
            };
            let next_service = next.iter_mut().find(|s| s.id == id);
            let refresh = if let Some(s) = next_service {
                s.tools.clear();
                s.identity.clear();
                s.error = None;
                if s.enabled {
                    wire::endpoint(&s.url, blocked_port)?;
                    Some(s.clone())
                } else {
                    None
                }
            } else {
                None
            };
            save(&self.file, &next)?;
            st.invalidate(&id);
            st.services = next;
            let Some(s) = refresh else {
                return Ok(st.list(blocked_port));
            };
            let token = CancellationToken::new();
            let generation = generate_hex_id(12);
            st.refreshing
                .insert(id, (generation.clone(), token.clone()));
            (s, generation, token)
        };

        let result = wire::discover(&service, blocked_port, &token).await;
        let mut st = self.lock();
        if st
            .refreshing
            .get(&service.id)
            .is_none_or(|(key, _)| key != &generation)
        {
            return Ok(st.list(blocked_port));
        }
        st.refreshing.remove(&service.id);
        let mut next = st.services.clone();
        let s = next
            .iter_mut()
            .find(|s| s.id == service.id)
            .ok_or(MISSING)?;
        match result {
            Ok(catalog) => {
                s.identity = catalog.identity;
                s.tools = catalog.tools;
            }
            Err(e) => s.error = Some(e),
        }
        save(&self.file, &next)?;
        st.services = next;
        Ok(st.list(blocked_port))
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let st = self.lock();
        for (_, token) in st.refreshing.values() {
            token.cancel();
        }
        for j in st.jobs.values() {
            if j.result.is_none() {
                j.token.cancel();
            }
        }
    }
}
