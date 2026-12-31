//! The parent sends one typed batch to a new, fixed Rust worker over private pipes.
//! No task data, code, prompts or grants are written into the disposable directory.
use crate::{
    digest, nonce,
    workflow::{Plan, Request, Response, WorkerError},
    Result, MAX_WIRE,
};
use serde_json::Value;
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

#[cfg(windows)]
#[path = "win_worker.rs"]
mod windows;
#[cfg(windows)]
pub(crate) use windows::worker_is_restricted;
#[cfg(not(windows))]
pub(crate) fn worker_is_restricted() -> bool {
    false
}

pub(crate) fn ordinary(path: &Path, directory: bool) -> bool {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return false;
        }
    }
    if directory {
        meta.is_dir()
    } else {
        meta.is_file()
    }
}

pub(crate) fn checked_root(path: &Path) -> Result<PathBuf> {
    let path = std::path::absolute(path).map_err(|_| "任务路径无效")?;
    #[cfg(windows)]
    if !matches!(path.components().next(), Some(std::path::Component::Prefix(p)) if matches!(p.kind(),std::path::Prefix::Disk(_)))
    {
        return Err("任务目录必须在本机普通磁盘".into());
    }
    if path
        .components()
        .any(|c| matches!(c, std::path::Component::ParentDir))
        || path.ancestors().any(|p| !ordinary(p, true))
    {
        return Err("任务目录不接受链接或重解析点".into());
    }
    Ok(path)
}

pub(crate) fn clean_one(dir: &Path) -> std::io::Result<()> {
    // Only known artifacts in our own random, non-link directory. Never recurse.
    if !ordinary(dir, true) {
        return Err(std::io::Error::other("unsafe directory"));
    }
    for child in fs::read_dir(dir)? {
        let item = child?;
        if item.file_name() != "worker.exe" || !ordinary(&item.path(), false) {
            return Err(std::io::Error::other("unexpected scratch file"));
        }
        fs::remove_file(item.path())?;
    }
    fs::remove_dir(dir)
}

pub(crate) fn sweep(root: &Path) -> Result<()> {
    for item in fs::read_dir(root).map_err(|_| "无法检查任务目录")? {
        let path = item.map_err(|_| "任务目录读取失败")?.path();
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or_default();
        if name
            .strip_prefix("work-")
            .is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            clean_one(&path).map_err(|_| "上次任务有未清理的文件，请检查技能工作目录")?;
            #[cfg(windows)]
            windows::Profile::recover(&name[5..]);
        }
    }
    Ok(())
}

pub(crate) struct Batch<'a> {
    root: PathBuf,
    exe: PathBuf,
    pub(crate) identity: String,
    cancel: &'a AtomicBool,
    deadline: Instant,
    #[cfg(windows)]
    profile: windows::Profile,
    cleaned: bool,
}

pub(crate) fn worker_present(exe: &Path) -> bool {
    exe.is_absolute() && ordinary(exe, false)
}

impl<'a> Batch<'a> {
    pub(crate) fn new(
        root: &Path,
        exe: &Path,
        cancel: &'a AtomicBool,
        deadline: Instant,
    ) -> Result<Self> {
        if !worker_present(exe) {
            return Err("找不到可信的 Rust 技能工作程序".into());
        }
        let dir = checked_root(root)?.join(format!("work-{}", nonce()?));
        let identity = digest(fs::read(exe).map_err(|_| "工作程序读取失败")?);
        #[cfg(windows)]
        let (profile, program) = {
            let profile = windows::Profile::create(&dir)
                .map_err(|e| format!("无法创建 AppContainer 工作区 ({e})"))?;
            let program = dir.join("worker.exe");
            if fs::copy(exe, &program).is_err()
                || !fs::read(&program).is_ok_and(|b| digest(b) == identity)
            {
                let _ = clean_one(&dir);
                return Err("工作程序复制或摘要检查失败".into());
            }
            (profile, program)
        };
        #[cfg(not(windows))]
        let program = {
            fs::create_dir(&dir).map_err(|_| "无法创建临时工作区")?;
            exe.to_owned()
        };
        Ok(Self {
            root: dir,
            exe: program,
            identity,
            cancel,
            deadline,
            cleaned: false,
            #[cfg(windows)]
            profile,
        })
    }

    #[cfg(windows)]
    pub(crate) fn workspace(&self) -> &Path {
        &self.root
    }

    // The first image load can include OS policy and antivirus initialization.
    // Warm up with no task input, still inside the batch deadline. Each later case
    // runs in a separate process and retains its independent two-second timer.
    pub(crate) fn preflight(&self) -> Result<()> {
        let ping = format!("MEAPET_SKILL_V1 {}", nonce()?);
        let bytes = self.invoke(
            ping.as_bytes(),
            self.deadline.min(Instant::now() + Duration::from_secs(10)),
        )?;
        if bytes != ping.as_bytes() {
            return Err("工作进程版本预检失败".into());
        }
        Ok(())
    }

    pub(crate) fn finish(mut self) -> Result<()> {
        clean_one(&self.root).map_err(|_| "任务工作区清理未完成")?;
        self.cleaned = true;
        Ok(())
    }

    pub(crate) fn run(&self, plan: &Plan, input: &Value) -> Result<Value> {
        if self.cancel.load(Ordering::Acquire) {
            return Err("任务已取消".into());
        }
        if Instant::now() >= self.deadline {
            return Err("任务已超过总时限".into());
        }
        plan.validate()?;
        if !plan.input.accepts(input) {
            return Err("输入不符合类型或大小约束".into());
        }
        let req = Request {
            protocol: 1,
            job_id: nonce()?,
            plan: plan.clone(),
            input: input.clone(),
        };
        let data = serde_json::to_vec(&req).map_err(|_| "请求编码失败")?;
        if data.len() > MAX_WIRE {
            return Err("请求过大".into());
        }
        let deadline = self.deadline.min(Instant::now() + Duration::from_secs(2));
        let bytes = self.invoke(&data, deadline)?;
        if self.cancel.load(Ordering::Acquire) {
            return Err("任务已取消".into());
        }
        if Instant::now() > deadline {
            return Err("技能用例超过 2 秒".into());
        }
        let response: Response =
            serde_json::from_slice(&bytes).map_err(|_| "工作程序响应格式错误")?;
        if response.job_id != req.job_id || response.protocol != 1 {
            return Err("工作程序回执不匹配，停止处理".into());
        }
        if let Some(error) = response.error {
            return Err(match error {
                WorkerError::Ambiguous => "同一退款号对应不同金额，需要人工确认",
                WorkerError::Limit => "运算或输出超过限制",
                WorkerError::Invalid => "计算或输入有误",
                WorkerError::Isolation => "工作进程隔离检查失败",
            }
            .into());
        }
        response
            .output
            .filter(|o| response.progress == plan.steps.len() && plan.output.accepts(o))
            .ok_or_else(|| "工作程序输出未通过约束检查".into())
    }

    #[cfg(not(windows))]
    fn invoke(&self, data: &[u8], deadline: Instant) -> Result<Vec<u8>> {
        use std::process::{Command, Stdio};
        // Only compiled, audited operations are enabled on unverified platforms.
        let mut child = Command::new(&self.exe)
            .arg("--stdio-v1")
            .current_dir(&self.root)
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| "无法启动工作程序")?;
        let write = child.stdin.take().ok_or("stdin")?;
        let read = child.stdout.take().ok_or("stdout")?;
        exchange(data, write, read, || loop {
            match child.try_wait() {
                Ok(Some(s)) if s.success() => return Ok(()),
                Ok(Some(_)) => return Err("工作程序退出异常".into()),
                Ok(None) if Instant::now() < deadline && !self.cancel.load(Ordering::Acquire) => {
                    std::thread::sleep(Duration::from_millis(8))
                }
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err("任务已取消或超时".into());
                }
            }
        })
    }
}

impl Drop for Batch<'_> {
    fn drop(&mut self) {
        if !self.cleaned {
            let _ = clean_one(&self.root);
        }
    }
}

#[cfg(not(windows))]
fn exchange(
    data: &[u8],
    mut write: impl Write + Send,
    read: impl Read + Send,
    wait: impl FnOnce() -> Result<()>,
) -> Result<Vec<u8>> {
    std::thread::scope(|scope| {
        let writer = scope.spawn(move || write.write_all(data));
        let reader = scope.spawn(move || {
            let mut out = Vec::new();
            read.take(MAX_WIRE as u64 + 1)
                .read_to_end(&mut out)
                .map_err(|_| "工作程序读取失败")?;
            if out.len() > MAX_WIRE {
                return Err("工作程序输出超过上限");
            }
            Ok(out)
        });
        wait()?;
        writer
            .join()
            .map_err(|_| "工作程序写入失败")?
            .map_err(|_| "工作程序拒绝输入")?;
        Ok(reader.join().map_err(|_| "读取线程异常")??)
    })
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    #[test]
    fn appcontainer_closes_host_files_loopback_writes_child_processes_and_deadline() {
        let base = std::env::temp_dir().join(format!("skill-probe-{}", nonce().unwrap()));
        fs::create_dir(&base).unwrap();
        let private = base.join("unshared.txt");
        fs::write(&private, "synthetic").unwrap();
        let exe = base.join("probe.exe");
        let input = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/sandbox_probe.txt");
        assert!(std::process::Command::new("rustc")
            .args(["--edition", "2021", "--crate-name", "probe"])
            .arg(input)
            .arg("-o")
            .arg(&exe)
            .status()
            .unwrap()
            .success());
        // MSVC emits a sibling PDB next to the compiled probe binary.
        let _ = fs::remove_file(base.join("probe.pdb"));
        let cancel = AtomicBool::new(false);
        let probe = Batch::new(
            &base,
            &exe,
            &cancel,
            Instant::now() + Duration::from_secs(20),
        )
        .unwrap();
        // As in the real worker path, separate a cold image load from the
        // per-request checks. Keep both the isolation and timeout bounds.
        probe.preflight().unwrap();
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let request = format!("{}\n{}", server.local_addr().unwrap(), private.display());
        let output = probe
            .invoke(request.as_bytes(), Instant::now() + Duration::from_secs(3))
            .unwrap();
        let timeout = probe.invoke(b"wait", Instant::now() + Duration::from_millis(300));
        probe.finish().unwrap();
        fs::remove_file(exe).unwrap();
        fs::remove_file(private).unwrap();
        fs::remove_dir(&base).unwrap();
        assert!(timeout.unwrap_err().contains("超过"));
        assert_eq!(String::from_utf8_lossy(&output), "");
    }
}

/// A zero-egress CLI gets the same process/job restrictions as a skill.
/// It receives no credentials and cannot choose the executable or temporary parent.
#[cfg(windows)]
pub(crate) fn with_offline<T>(
    root: &Path,
    cmd: crate::OfflineCommand<'_>,
    run: impl FnOnce(&Batch<'_>) -> Result<T>,
) -> Result<T> {
    if cmd.cancel.load(Ordering::Acquire) {
        return Err("任务已取消".into());
    }
    let parent = cmd.program.parent().ok_or("程序路径无效")?;
    checked_root(parent)?;
    if !ordinary(cmd.program, false)
        || !cmd
            .program
            .metadata()
            .is_ok_and(|m| m.len() <= 256 * 1024 * 1024)
    {
        return Err("程序文件无效或超过 256 MiB".into());
    }
    let batch = Batch::new(root, cmd.program, cmd.cancel, cmd.deadline)?;
    if !batch.identity.eq_ignore_ascii_case(cmd.sha256) {
        return Err("程序摘要已变化，请重新批准".into());
    }
    let result = run(&batch);
    batch.finish()?;
    result
}
