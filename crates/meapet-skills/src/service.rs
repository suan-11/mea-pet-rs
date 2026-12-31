//! Only the authenticated local panel may call this state machine. No command
//! from a workflow, returned text, tool invocation or chat event enters it.
use super::{
    catalog::{Catalog, Package},
    digest,
    isolate::{self, Batch},
    nonce,
    validation::{self, Contract, Report},
    Kind, Result, VERSION,
};
use serde::Deserialize;
#[path = "consult.rs"]
mod consult;
#[path = "reuse.rs"]
mod reuse;
pub use reuse::ReusePlan;
use serde_json::{json, Value};
#[cfg(windows)]
use std::io::Write;
use std::{
    fs::{self, File, OpenOptions},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Command {
    List,
    Search {
        query: String,
        input: Option<Kind>,
        output: Option<Kind>,
    },
    Start {
        source: Source,
        input: Value,
        read_once: bool,
        preview_once: bool,
    },
    Status {
        job_id: String,
    },
    Cancel {
        job_id: String,
    },
    Decide {
        job_id: String,
        seal: String,
        decision: String,
        accepted: bool,
        preset: Option<String>,
    },
    Archive {
        id: String,
    },
    Export {
        job_id: String,
        directory: PathBuf,
        create_once: bool,
    },
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Source {
    Installed {
        id: String,
        preset: Option<String>,
        factor: Option<i64>,
    },
    Package {
        package: String,
        contract: Contract,
    },
    Draft {
        sig: String,
    },
    Restore {
        id: String,
    },
    Rollback {
        id: String,
    },
}

struct Running {
    id: String,
    stop: Arc<AtomicBool>,
    stage: &'static str,
}
struct Review {
    id: String,
    seal: String,
    p: Package,
    prior: Option<String>,
    card: Value,
    report: Report,
    runtime: String,
    verified: bool,
    output: Option<Value>,
}
#[derive(Default)]
struct State {
    running: Option<Running>,
    // One subscriber for the single worker slot. Nothing goes into the catalog.
    completion: Option<Box<dyn FnOnce(&'static str) + Send>>,
    review: Option<Review>,
    last: Option<Value>,
    consult: Option<consult::TextResult>,
}

pub struct SkillHost {
    db: Mutex<Catalog>,
    state: Mutex<State>,
    scratch: PathBuf,
    worker: PathBuf,
    _lock: File,
}

fn folder(base: &Path, name: &str) -> Result<PathBuf> {
    let dir = base.join(name);
    if !dir.exists() {
        fs::create_dir(&dir).map_err(|_| "无法创建本地技能目录")?;
    }
    isolate::checked_root(&dir)
}

impl SkillHost {
    pub fn open(data: &Path, worker: &Path) -> Result<Arc<Self>> {
        let dir = folder(&isolate::checked_root(data)?, "skills")?;
        let mut lock = OpenOptions::new();
        lock.create(true).truncate(false).read(true).write(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            lock.share_mode(0);
        }
        for name in [
            "host.lock",
            "catalog.db",
            "catalog.db-wal",
            "catalog.db-shm",
            "catalog.db-journal",
        ] {
            let item = dir.join(name);
            if fs::symlink_metadata(&item).is_ok() && !isolate::ordinary(&item, false) {
                return Err("技能数据文件不允许是链接".into());
            }
        }
        let lock = lock
            .open(dir.join("host.lock"))
            .map_err(|_| "技能库已被占用或无法打开")?;
        let scratch = folder(&dir, "work")?;
        isolate::sweep(&scratch)?;
        let db = Catalog::open(&dir.join("catalog.db"))?;
        Ok(Arc::new(Self {
            db: Mutex::new(db),
            state: Mutex::new(State::default()),
            scratch,
            worker: worker.to_owned(),
            _lock: lock,
        }))
    }

    pub fn run_offline(
        &self,
        command: crate::OfflineCommand<'_>,
        receive: impl FnMut(&[u8]) -> Result<()> + Send,
    ) -> Result<i32> {
        #[cfg(windows)]
        {
            isolate::with_offline(&self.scratch, command, |batch| {
                batch.run_process(command.args, command.input, command.deadline, receive)
            })
        }
        #[cfg(not(windows))]
        {
            let _ = (command, receive);
            Err("当前平台仅支持手动交接".into())
        }
    }

    /// A single sandboxed exchange with a native transport. The plugin never
    /// sees a pipe handle, a host directory or any file / terminal callbacks.
    pub fn run_offline_session<T: Send>(
        &self,
        command: crate::OfflineCommand<'_>,
        exchange: impl FnOnce(&mut dyn std::io::Read, &mut dyn std::io::Write, &Path) -> Result<T>
            + Send,
    ) -> Result<(i32, T)> {
        #[cfg(windows)]
        {
            if !command.input.is_empty() {
                return Err("双向协议不接受初始原始输入".into());
            }
            isolate::with_offline(&self.scratch, command, |batch| {
                let cwd = batch.workspace();
                batch.run_piped(command.args, None, command.deadline, |read, write| {
                    exchange(read, write.ok_or("缺少程序输入管道")?, cwd)
                })
            })
        }
        #[cfg(not(windows))]
        {
            let _ = (command, exchange);
            Err("当前平台仅支持手动交接".into())
        }
    }

    pub fn shutdown(&self) {
        let mut s = self.state.lock().unwrap();
        s.completion = None;
        if let Some(r) = s.running.as_ref() {
            r.stop.store(true, Ordering::Release);
        }
        s.review = None;
        s.last = None;
        s.consult = None;
    }

    pub fn dispatch(self: &Arc<Self>, request: Value) -> Result<Value> {
        let command: Command =
            serde_json::from_value(request).map_err(|_| "无效的任务命令或字段")?;
        match command {
            Command::List => {
                let state = self.state.lock().unwrap();
                let current = state
                    .running
                    .as_ref()
                    .map(|r| &r.id)
                    .or_else(|| state.review.as_ref().map(|r| &r.id));
                let db = self.db.lock().unwrap();
                Ok(
                    json!({"items":db.list()?,"drafts":db.drafts()?,"current":current,
                    "worker_present":isolate::worker_present(&self.worker)}),
                )
            }
            Command::Search {
                query,
                input,
                output,
            } => {
                let db = self.db.lock().unwrap();
                let mut matches = db.search(&query, input, output)?;
                let intent = Contract::recognize(&query).filter(|c| {
                    c.types().is_some_and(|(i, o)| {
                        input.is_none_or(|kind| kind == i) && output.is_none_or(|kind| kind == o)
                    })
                });
                let known = intent.map(|c| db.reuse(c)).transpose()?.flatten();
                if let Some(contract) = intent {
                    matches.retain(|p| p["contract"] == json!(contract));
                    if let Some(id) = known.as_ref().and_then(|p| p["id"].as_str()) {
                        matches.retain(|p| p["id"] != id);
                        if let Some(item) = db.list()?.into_iter().find(|p| p["id"] == id) {
                            matches.insert(0, item);
                            matches.truncate(3);
                        }
                    }
                }
                Ok(
                    json!({"candidates":matches,"goal":intent,"reuse":known,"model_tokens":0,"external_submitted":false}),
                )
            }
            Command::Archive { id } => {
                let s = self.state.lock().unwrap();
                if s.running.is_some() || s.review.is_some() {
                    return Err("请先结束当前任务".into());
                }
                self.db.lock().unwrap().archive(&id)?;
                Ok(json!({"archived":id}))
            }
            Command::Start {
                source,
                input,
                read_once,
                preview_once,
            } => {
                if !read_once || !preview_once {
                    return Err("本次读取和结果预览均需授权".into());
                }
                self.start(source, input, None)
            }
            Command::Status { job_id } => self.with_status(&job_id, Value::clone),
            Command::Cancel { job_id } => self.cancel(&job_id),
            Command::Decide {
                job_id,
                seal,
                decision,
                accepted,
                preset,
            } => self.decide(&job_id, &seal, &decision, accepted, preset.as_deref()),
            Command::Export {
                job_id,
                directory,
                create_once,
            } => {
                if !create_once {
                    return Err("创建新文件需要另行确认".into());
                }
                let mut s = self.state.lock().unwrap();
                let delivered = s
                    .last
                    .as_mut()
                    .filter(|r| {
                        r["job_id"] == job_id && r["state"] == "delivered" && r["exported"] != true
                    })
                    .ok_or("没有可交付的结果，或本次导出已完成")?;
                let receipt = export(&directory, &delivered["output"])?;
                delivered["exported"] = json!(true);
                Ok(receipt)
            }
        }
    }

    pub fn reusable(&self, contract: Contract) -> Result<Option<Value>> {
        self.db.lock().unwrap().reuse(contract)
    }

    /// Dispatch only after the caller has confirmed the exact local model / isolated
    /// executable, synthetic prompt, script policy and per-use data grant.
    pub fn generate(
        self: &Arc<Self>,
        contract: Contract,
        input: Value,
        allow_rhai: bool,
        author: Box<dyn crate::Author>,
    ) -> Result<Value> {
        self.generate_with_budget(
            contract,
            input,
            allow_rhai,
            author,
            Duration::from_secs(120),
        )
    }

    pub fn generate_with_budget(
        self: &Arc<Self>,
        contract: Contract,
        input: Value,
        allow_rhai: bool,
        author: Box<dyn crate::Author>,
        wait: Duration,
    ) -> Result<Value> {
        let wait = wait.clamp(Duration::from_secs(1), Duration::from_secs(86400));
        let prompt = crate::recipe(contract, allow_rhai)?;
        let (name, _) = contract.target()?;
        if !contract.types().is_some_and(|(k, _)| k.accepts(&input)) {
            return Err("任务数据类型不符合目标".into());
        }
        let mut state = self.state.lock().unwrap();
        if state.running.is_some() || state.review.is_some() {
            return Err("请先结束当前任务".into());
        }
        let db = self.db.lock().unwrap();
        if let Some(reuse) = db.reuse(contract)? {
            return Ok(reuse);
        }
        if db.stored(name, false)?.is_some() {
            return Err("已有同名能力，请核对后原位升级".into());
        }
        let id = nonce()?;
        let stop = Arc::new(AtomicBool::new(false));
        db.reserve_generation(&id, contract, &input)?;
        state.last = None;
        state.running = Some(Running {
            id: id.clone(),
            stop: stop.clone(),
            stage: "准备生成",
        });
        let host = self.clone();
        let job = id.clone();
        // Per-model wait plus at most one repair. Worker execution retains
        // its independent CPU and elapsed-time budgets.
        let total = (wait * 2 + Duration::from_secs(60)).max(Duration::from_secs(300));
        let deadline = Instant::now() + total;
        let handle = std::thread::Builder::new()
            .name("meapet-author".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let mut feedback = String::new();
                    for attempt in 1..=2 {
                        if stop.load(Ordering::Acquire) {
                            return Err("任务已取消".into());
                        }
                        let budget = deadline.saturating_duration_since(Instant::now()).min(wait);
                        if budget.is_zero() {
                            return Err("总预算已用尽".into());
                        }
                        host.stage(if attempt == 1 {
                            "生成声明式工作流"
                        } else {
                            "仅修复一次"
                        });
                        host.db.lock().unwrap().claim(&job)?;
                        let start = Instant::now();
                        let raw = author.propose(&format!("{prompt}{feedback}"), &stop, budget)?;
                        if stop.load(Ordering::Acquire) || start.elapsed() > budget {
                            return Err("生成已取消或超时，未重发".into());
                        }
                        let pkg = match crate::generation::assemble(&raw, contract, allow_rhai) {
                            Ok(p) => p,
                            Err(e)
                                if author.can_repair()
                                    && attempt == 1
                                    && crate::generation::can_repair(&e) =>
                            {
                                feedback =
                                    format!("\n上次结果格式或类型错误。请重新生成。原因为 {e}。");
                                continue;
                            }
                            Err(e) => return Err(e),
                        };
                        let duplicate = {
                            let db = host.db.lock().unwrap();
                            db.bind_candidate(&job, &pkg)?;
                            db.duplicate(&pkg)?
                        };
                        let mut review = host.evaluate(
                            &job,
                            &stop,
                            deadline,
                            pkg,
                            input.clone(),
                            None,
                            duplicate.clone(),
                            duplicate.is_none(),
                        )?;
                        if let Some(e) = &review.report.error {
                            if author.can_repair()
                                && attempt == 1
                                && crate::generation::can_repair(e)
                            {
                                feedback = crate::generation::repair_feedback(
                                    contract,
                                    e,
                                    &review.p.skill.workflow,
                                );
                                continue;
                            }
                        }
                        review.card["generator"] = json!(author.name());
                        review.card["generation_calls"] =
                            json!(if author.pasted_reply() { 0 } else { attempt });
                        review.card["external"] = json!("仅任务规则与合成样例，未发送真实输入");
                        return Ok(review);
                    }
                    Err("已达到修复次数上限".into())
                }))
                .unwrap_or_else(|_| Err("生成意外停止，不重试未知请求".into()));
                host.complete(&job, &stop, result);
            });
        if handle.is_err() {
            state.running = None;
            db.phase(&id, "failed")?;
            return Err("任务线程不可用".into());
        }
        Ok(json!({"state":"running","job_id":id}))
    }

    /// Chat notifications never copy task data, even temporarily. Only an
    /// explicit status request can read the result or its acceptance seal.
    pub fn progress(&self, id: &str) -> Option<Value> {
        self.with_status(id, |v| json!({"state":v["state"], "stage":v["stage"]}))
            .ok()
    }

    pub fn running_job(&self) -> Option<String> {
        self.state
            .lock()
            .unwrap()
            .running
            .as_ref()
            .filter(|job| !job.stop.load(Ordering::Acquire))
            .map(|job| job.id.clone())
    }

    /// Registration and completion share the worker lock. Only the caller
    /// starting a new job may close the race with an already finished worker.
    pub fn on_finish(
        &self,
        id: &str,
        just_started: bool,
        done: impl FnOnce(&'static str) + Send + 'static,
    ) -> Result<()> {
        let mut s = self.state.lock().unwrap();
        if s.running
            .as_ref()
            .is_some_and(|r| r.id == id && !r.stop.load(Ordering::Acquire))
        {
            if s.completion.is_some() {
                return Err("这项任务已经登记过通知。".into());
            }
            s.completion = Some(Box::new(done));
            return Ok(());
        }
        if just_started {
            if let Some(review) = s.review.as_ref().filter(|r| r.id == id) {
                done(if review.output.is_some() {
                    "review"
                } else {
                    "failed"
                });
                return Ok(());
            }
            if let Some(last) = s.last.as_ref().filter(|v| v["job_id"] == id) {
                done(match last["state"].as_str() {
                    Some("delivered") => "completed",
                    Some("error" | "failed") => "failed",
                    _ => "cancelled",
                });
                return Ok(());
            }
        }
        Err("这项任务已结束或更换，未登记通知。".into())
    }

    fn with_status<T>(&self, id: &str, project: impl FnOnce(&Value) -> T) -> Result<T> {
        let mut s = self.state.lock().unwrap();
        if let Some(result) = s.consult_result(id) {
            return Ok(project(result));
        }
        if let Some(r) = s.running.as_ref().filter(|r| r.id == id) {
            let stage = if r.stop.load(Ordering::Acquire) {
                "正在取消"
            } else {
                r.stage
            };
            return Ok(project(
                &json!({"state":"running","job_id":id,"stage":stage}),
            ));
        }
        if let Some(r) = s.review.as_ref().filter(|r| r.id == id) {
            return Ok(project(&r.card));
        }
        s.last
            .as_ref()
            .filter(|r| r["job_id"] == id)
            .map(project)
            .ok_or_else(|| "任务不存在或已清理".into())
    }

    fn cancel(&self, id: &str) -> Result<Value> {
        let mut s = self.state.lock().unwrap();
        if let Some(r) = s.running.as_ref().filter(|r| r.id == id) {
            r.stop.store(true, Ordering::Release);
            return Ok(json!({"state":"cancelling","job_id":id}));
        }
        if s.review.as_ref().is_some_and(|r| r.id == id) {
            self.db.lock().unwrap().phase(id, "cancelled")?;
            s.review = None;
            let result = json!({"state":"cancelled","job_id":id});
            s.last = Some(result.clone());
            return Ok(result);
        }
        if s.forget_consult(id) {
            return Ok(json!({"state":"discarded","job_id":id}));
        }
        Err("任务已终止或编号不匹配".into())
    }

    fn stage(&self, stage: &'static str) {
        if let Some(r) = self.state.lock().unwrap().running.as_mut() {
            r.stage = stage;
        }
    }

    fn start(
        self: &Arc<Self>,
        source: Source,
        input: Value,
        reviewed: Option<&ReusePlan>,
    ) -> Result<Value> {
        let mut state = self.state.lock().unwrap();
        if state.running.is_some() || state.review.is_some() {
            return Err("一次只运行一项任务，请先处理当前任务".into());
        }
        let db = self.db.lock().unwrap();
        let restore = matches!(source, Source::Restore { .. });
        let rollback = matches!(source, Source::Rollback { .. });
        let installed_run = matches!(source, Source::Installed { .. });
        let parameter = matches!(
            &source,
            Source::Installed {
                preset: Some(_),
                ..
            } | Source::Installed {
                factor: Some(_),
                ..
            }
        );
        let package = match source {
            Source::Installed { id, preset, factor } => {
                let p = db.resolve(&id)?;
                // Hold the same catalog and job locks across approval and reservation.
                // Check the installed revision *before* deriving a temporary preset.
                if let Some(plan) = reviewed {
                    plan.check_revision(&p)?;
                }
                match (preset, factor) {
                    (Some(_), Some(_)) => return Err("请选择一个预设或手动设置倍率".into()),
                    (Some(label), None) => db.preset(&p, &label)?,
                    (None, Some(value)) => p.with_param(value)?,
                    _ => p,
                }
            }
            Source::Package { package, contract } => Package::new(package, contract)?,
            Source::Draft { sig } => db.draft(&sig)?,
            Source::Restore { id } => {
                db.stored(&id, false)?
                    .filter(|(_, active)| !*active)
                    .ok_or("没有可恢复的归档")?
                    .0
            }
            Source::Rollback { id } => db.stored(&id, true)?.ok_or("没有已验证的稳定版")?.0,
        };
        let p = &package;
        if !p.skill.workflow.input.accepts(&input) {
            return Err("请检查输入类型、大小及必需字段".into());
        }
        let old = db.stored(p.id(), false)?.map(|(p, _)| p);
        if let Some(prev) = &old {
            if !parameter && p.contract != prev.contract {
                return Err("升级不能改变已确认的验收标准".into());
            }
            if !parameter && !rollback && prev.sha != p.sha {
                let version = |v: &str| semver::Version::parse(v).map_err(|_| "版本号错误");
                if version(&p.skill.version)? <= version(&prev.skill.version)? && p.sig != prev.sig
                {
                    return Err("升级需要更高版本".into());
                }
                if p.sig != prev.sig
                    && !p
                        .skill
                        .tests
                        .iter()
                        .any(|t| !prev.skill.tests.iter().any(|x| x.input == t.input))
                {
                    return Err("升级需要增加覆盖已有缺口的新样例".into());
                }
            }
        }
        let duplicate = db.duplicate(p)?;
        let installable = !parameter
            && !p.builtin()
            && duplicate.is_none()
            && p.contract != Contract::Preview
            && (restore
                || rollback
                || old.as_ref().is_none_or(|prev| {
                    p.sha != prev.sha
                        && semver::Version::parse(&p.skill.version).ok()
                            > semver::Version::parse(&prev.skill.version).ok()
                }));
        let id = nonce()?;
        let stop = Arc::new(AtomicBool::new(false));
        db.begin(&id, p, &input)?;
        state.last = None;
        state.running = Some(Running {
            id: id.clone(),
            stop: stop.clone(),
            stage: "准备隔离环境",
        });
        let host = self.clone();
        let job = id.clone();
        let deadline = Instant::now() + Duration::from_secs(300);
        let handle = std::thread::Builder::new()
            .name("meapet-skill".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let mut result = host.evaluate(
                        &job,
                        &stop,
                        deadline,
                        package,
                        input,
                        old,
                        duplicate,
                        installable,
                    )?;
                    // Derive this from the host's resolved source, never from
                    // the skill, its generated output or a connector.
                    if installed_run
                        && result.verified
                        && !installable
                        && result.card["can_preset"] == false
                    {
                        result.card["local_reuse"] = json!(true);
                    }
                    Ok(result)
                }))
                .unwrap_or_else(|_| Err("工作进程异常，已中止本次任务".into()));
                host.complete(&job, &stop, result);
            });
        if handle.is_err() {
            state.running = None;
            db.phase(&id, "failed")?;
            return Err("任务线程不可用".into());
        }
        Ok(json!({"state":"running","job_id":id}))
    }

    #[allow(clippy::too_many_arguments)]
    fn evaluate(
        &self,
        id: &str,
        stop: &AtomicBool,
        deadline: Instant,
        p: Package,
        input: Value,
        old: Option<Package>,
        duplicate: Option<String>,
        installable: bool,
    ) -> Result<Review> {
        let batch = Batch::new(&self.scratch, &self.worker, stop, deadline)?;
        batch.preflight()?;
        let runtime = batch.identity.clone();
        let mut report = Report::default();
        self.stage("运行作者样例和宿主保留测试");
        let previous = old.as_ref().filter(|prev| prev.sha != p.sha);
        let checks = (|| {
            if let Some(prev) = previous {
                self.stage("对照已安装版本");
                validation::inspect(&batch, &prev.skill, prev.contract, &[], &mut report)?;
            }
            let regressions = previous
                .filter(|prev| prev.contract == p.contract)
                .map_or(&[][..], |prev| prev.skill.tests.as_slice());
            validation::inspect(&batch, &p.skill, p.contract, regressions, &mut report)?;
            self.stage("校验本次输入和两次运算结果");
            validation::preview(&batch, &p.skill, p.contract, &input, &mut report)
        })();
        batch.finish()?;
        if let Err(ref e) = checks {
            report.error = Some(e.clone());
            report.failed = report.failed.max(1);
        }
        let output = checks.ok();
        let verified = output.is_some() && report.failed == 0 && report.skipped == 0;
        let prior = old.as_ref().map(|prev| prev.sha.clone());
        let seal = digest(
            json!([
                nonce()?,
                id,
                p.sha,
                prior,
                runtime,
                VERSION,
                p.contract,
                p.skill.permissions,
                report,
                digest(input.to_string())
            ])
            .to_string(),
        );
        let card = json!({
            "state":if output.is_none(){"failed"}else{"review"},"job_id":id,"seal":seal,
            "skill":p.public(),"source":p.raw,"previous":previous.map(|prev|&prev.raw),
            "new_permissions":if old.is_none(){p.skill.permissions.clone()}else{vec![]},
            "input":input,"output":output,"report":report,"verified":verified,
            "installable":installable && verified,"duplicate":duplicate,
            "runtime":VERSION,"worker_sha256":runtime,"external":"无","cost":0,
            "can_preset":p.param().is_some() && (old.is_some() || duplicate.is_some()) && verified,
        });
        Ok(Review {
            id: id.into(),
            seal,
            p,
            prior,
            card,
            report,
            runtime,
            verified,
            output,
        })
    }

    fn complete(&self, id: &str, stop: &AtomicBool, result: Result<Review>) {
        let mut state = self.state.lock().unwrap();
        if !state.running.as_ref().is_some_and(|r| r.id == id) {
            return;
        }
        state.running = None;
        let db = self.db.lock().unwrap();
        if stop.load(Ordering::Acquire) {
            let _ = db.phase(id, "cancelled");
            state.last = Some(json!({"job_id":id,"state":"cancelled"}));
            if let Some(done) = state.completion.take() {
                done("cancelled");
            }
            return;
        }
        match result {
            Ok(r)
                if db
                    .phase(
                        id,
                        if r.output.is_some() {
                            "pending"
                        } else {
                            "failed"
                        },
                    )
                    .is_ok() =>
            {
                state.review = Some(r)
            }
            other => {
                let _ = db.phase(id, "failed");
                state.last = Some(
                    json!({"job_id":id,"state":"error","message":other.err().unwrap_or("任务状态写入失败".into())}),
                );
            }
        }
        if let Some(done) = state.completion.take() {
            done(
                if state.review.as_ref().is_some_and(|r| r.output.is_some()) {
                    "review"
                } else {
                    "failed"
                },
            );
        }
    }

    fn decide(
        &self,
        id: &str,
        seal: &str,
        decision: &str,
        accepted: bool,
        preset: Option<&str>,
    ) -> Result<Value> {
        let mut state = self.state.lock().unwrap();
        let r = state
            .review
            .as_ref()
            .filter(|r| r.id == id && r.seal == seal)
            .ok_or("确认已失效或版本不符")?;
        if decision != "discard" {
            if r.output.is_none()
                || (decision == "install" && (!r.verified || r.card["installable"] != true))
                || (decision == "preset" && r.card["can_preset"] != true)
                || (decision == "later" && r.card["installable"] != true)
            {
                return Err("未通过独立验收或已存在相同能力".into());
            }
            if digest(&r.p.raw) != r.p.sha
                || !isolate::ordinary(&self.worker, false)
                || digest(fs::read(&self.worker).map_err(|_| "工作程序不可用")?) != r.runtime
            {
                return Err("运行版本发生变化，请重新测试".into());
            }
        }
        let recommend = self.db.lock().unwrap().decide(
            id,
            &r.p,
            r.prior.as_deref(),
            decision,
            accepted,
            &r.report,
            seal,
            preset,
        )?;
        let result = if decision == "discard" {
            json!({"state":"discarded","job_id":id})
        } else {
            json!({"state":"delivered","job_id":id,"output":r.output,"verified":r.verified,
                "accepted":accepted,"installed":decision=="install","recommend":recommend})
        };
        state.review = None;
        state.last = Some(result.clone());
        Ok(result)
    }
}

// Explicit one-time destination. Pin all directory components before exclusive
// creation on Windows. No filename, traversal, overwrite or delete in the manifest.
fn export(directory: &Path, value: &Value) -> Result<Value> {
    if !directory.is_absolute() {
        return Err("请选择本机绝对目录".into());
    }
    let dir = isolate::checked_root(directory)?;
    #[cfg(windows)]
    let _pins = {
        use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
            FILE_SHARE_WRITE,
        };
        let mut pins = Vec::new();
        for path in dir.ancestors().collect::<Vec<_>>().into_iter().rev() {
            let f = OpenOptions::new()
                .read(true)
                .access_mode(0x80)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
                .open(path)
                .map_err(|_| "目录不可用或已更改")?;
            let meta = f.metadata().map_err(|_| "目录不可用")?;
            if !meta.is_dir() || meta.file_attributes() & 0x400 != 0 {
                return Err("拒绝目录链接".into());
            }
            pins.push(f);
        }
        pins
    };
    #[cfg(not(windows))]
    {
        let _ = (&dir, value);
        Err("此平台尚未通过目录隔离验收".into())
    }
    #[cfg(windows)]
    {
        let path = dir.join(format!("MeaPet-{}.json", &nonce()?[..16]));
        let mut f = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&path)
            .map_err(|_| "无法独占新建结果文件")?;
        f.write_all(value.to_string().as_bytes())
            .and_then(|_| f.sync_all())
            .map_err(|_| "写入未完成，请核对目标目录")?;
        Ok(json!({"created":path}))
    }
}
