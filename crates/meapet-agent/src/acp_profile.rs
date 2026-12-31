//! Fixed commands for user-initiated, disposable connection checks. Never
//! accept flags, inherited credentials, RPC methods, or a workspace from a plugin.
//! This process supervisor is distinct from the AppContainer execution policy.
use std::{
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

type Check<T> = Result<T, &'static str>;

pub(crate) struct Profile {
    root: PathBuf,
    pub(crate) dir: PathBuf,
}

impl Profile {
    pub(crate) fn new() -> Check<Self> {
        let root = std::env::temp_dir();
        if !root.is_absolute() {
            return Err("invalid temp directory");
        }
        #[cfg(windows)]
        if !matches!(root.components().next(),Some(std::path::Component::Prefix(p)) if matches!(p.kind(),std::path::Prefix::Disk(_)))
        {
            return Err("expected local temp directory");
        }
        let mut random = [0u8; 16];
        getrandom::fill(&mut random).map_err(|_| "random")?;
        let dir = root.join(format!("mea-acp-{:032x}", u128::from_ne_bytes(random)));
        std::fs::create_dir(&dir).map_err(|_| "temporary profile")?;
        Ok(Self { root, dir })
    }
}

impl Drop for Profile {
    fn drop(&mut self) {
        // Only remove our random, new directory, never a replacement link.
        if let (Ok(base), Ok(path)) = (self.root.canonicalize(), self.dir.canonicalize()) {
            if path.parent() == Some(&base) && path.file_name() == self.dir.file_name() {
                let _ = std::fs::remove_dir_all(path);
            }
        }
    }
}

#[cfg(windows)]
mod job {
    use windows_sys::Win32::{
        Foundation::{CloseHandle, HANDLE},
        System::JobObjects::*,
    };
    pub struct Tree(HANDLE);
    // Rust 1.85's std::process::Child does not expose the primary thread.
    // Only resume the unique thread of our freshly created suspended child,
    // after checking ownership again against the live handle.
    fn resume_child(pid: u32) -> bool {
        use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
        use windows_sys::Win32::{
            Foundation::INVALID_HANDLE_VALUE,
            System::{Diagnostics::ToolHelp::*, Threading::*},
        };
        // SAFETY: the caller owns the child handle throughout. Each successful
        // snapshot or thread handle is converted to OwnedHandle exactly once.
        unsafe {
            let raw = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
            if raw == INVALID_HANDLE_VALUE {
                return false;
            }
            let snapshot = OwnedHandle::from_raw_handle(raw);
            let mut row: THREADENTRY32 = std::mem::zeroed();
            row.dwSize = std::mem::size_of_val(&row) as u32;
            let mut more = Thread32First(snapshot.as_raw_handle(), &mut row);
            let mut tid = None;
            while more != 0 {
                if row.th32OwnerProcessID == pid && tid.replace(row.th32ThreadID).is_some() {
                    return false;
                }
                more = Thread32Next(snapshot.as_raw_handle(), &mut row);
            }
            let Some(tid) = tid else { return false };
            let thread = OpenThread(
                THREAD_SUSPEND_RESUME | THREAD_QUERY_LIMITED_INFORMATION,
                0,
                tid,
            );
            if thread.is_null() {
                return false;
            }
            let thread = OwnedHandle::from_raw_handle(thread);
            GetProcessIdOfThread(thread.as_raw_handle()) == pid
                && ResumeThread(thread.as_raw_handle()) == 1
        }
    }

    impl Tree {
        pub fn attach(child: &std::process::Child) -> super::Check<Self> {
            use std::os::windows::io::AsRawHandle;
            // SAFETY: the child keeps its process handle alive during assignment.
            // Closing our sole job handle also stops detached gateway processes.
            unsafe {
                let job = Self(CreateJobObjectW(std::ptr::null(), std::ptr::null()));
                let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
                info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
                    | JOB_OBJECT_LIMIT_ACTIVE_PROCESS
                    | JOB_OBJECT_LIMIT_JOB_MEMORY;
                info.BasicLimitInformation.ActiveProcessLimit = 16;
                info.JobMemoryLimit = 1536 * 1024 * 1024;
                if job.0.is_null()
                    || SetInformationJobObject(
                        job.0,
                        JobObjectExtendedLimitInformation,
                        (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                        std::mem::size_of_val(&info) as u32,
                    ) == 0
                    || AssignProcessToJobObject(job.0, child.as_raw_handle()) == 0
                {
                    return Err("cannot supervise CLI process tree");
                }
                // No CLI code runs before assignment, so startup cannot race
                // process-tree supervision. This is not a filesystem sandbox.
                if !resume_child(child.id()) {
                    return Err("cannot start CLI process tree");
                }
                Ok(job)
            }
        }
    }
    impl Drop for Tree {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: owned handle returned by CreateJobObjectW, closed once.
                unsafe {
                    CloseHandle(self.0);
                }
            }
        }
    }
}

pub(crate) fn launch(
    program: &Path,
    entry: Option<&Path>,
    name: &str,
    dir: &Path,
) -> Check<Command> {
    if !program.is_absolute() || !program.is_file() {
        return Err("expected installed CLI");
    }
    let mut cmd = Command::new(program);
    cmd.env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use windows_sys::Win32::System::Threading::{CREATE_NO_WINDOW, CREATE_SUSPENDED};
        cmd.creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED);
    }
    for key in [
        "SystemRoot",
        "windir",
        "COMSPEC",
        "SystemDrive",
        "ProgramFiles",
        "ProgramFiles(x86)",
        "ProgramData",
        "PROCESSOR_ARCHITECTURE",
        "NUMBER_OF_PROCESSORS",
        "PATHEXT",
    ] {
        if let Some(val) = std::env::var_os(key) {
            cmd.env(key, val);
        }
    }
    let root = PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_default());
    cmd.env(
        "PATH",
        std::env::join_paths([
            root.join("System32"),
            root,
            program.parent().unwrap().into(),
        ])
        .map_err(|_| "path")?,
    );
    for key in [
        "TEMP",
        "TMP",
        "HOME",
        "USERPROFILE",
        "APPDATA",
        "LOCALAPPDATA",
        "HERMES_HOME",
        "DSH_HOME",
        "DSH_CONFIG_HOME",
        "XDG_STATE_HOME",
        "XDG_RUNTIME_DIR",
        "XDG_DATA_HOME",
        "XDG_CACHE_HOME",
        "XDG_CONFIG_HOME",
        "workspace",
    ] {
        let target = dir.join(key);
        std::fs::create_dir(&target).map_err(|_| "test profile")?;
        if key == "workspace" {
            cmd.current_dir(target);
        } else {
            cmd.env(key, target);
        }
    }
    for key in ["ALL_PROXY", "HTTP_PROXY", "HTTPS_PROXY"] {
        cmd.env(key, "http://127.0.0.1:1");
    }
    for key in [
        "NO_COLOR",
        "PYTHONUTF8",
        "DO_NOT_TRACK",
        "DISABLE_TELEMETRY",
    ] {
        cmd.env(key, "1");
    }
    cmd.env("NO_PROXY", "127.0.0.1,localhost")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", dir.join("no-git-config"))
        .env("PYTHONNOUSERSITE", "1");
    if let Some(path) = entry {
        if !path.is_absolute() || !path.is_file() {
            return Err("missing bundled entry");
        }
        cmd.arg(path);
    }
    match (name, entry.is_some()) {
        ("claude-code", false) => cmd
            .args(["--bare", "--safe-mode"])
            .env("CLAUDE_CONFIG_DIR", dir.join("claude"))
            .env("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1")
            .env("DISABLE_AUTOUPDATER", "1")
            .env("DISABLE_ERROR_REPORTING", "1")
            .env("DISABLE_TELEMETRY", "1")
            .env("ANTHROPIC_BASE_URL", "http://127.0.0.1:1"),
        ("workbuddy", true) => cmd.args([
            "--serve",
            "--host",
            "127.0.0.1",
            "--auth",
            "password",
            "--acp",
            "--acp-transport",
            "stdio",
            "--tools",
            "",
            "--strict-mcp-config",
            "--permission-mode",
            "dontAsk",
            "--no-session-persistence",
        ]),
        ("antigravity", false) => cmd.args([
            "acp",
            "--stdio",
            "--sandbox",
            "--disable-telemetry",
            "--include-default-customizations=false",
            "--app-data-dir",
            "meapet-test",
            "--gemini-dir",
            ".meapet-test",
            "--cloud_code_endpoint",
            "http://127.0.0.1:1",
        ]),
        ("hermes", false) => cmd
            .arg("acp")
            .env("HERMES_SAFE_MODE", "1")
            .env("HERMES_IGNORE_RULES", "1")
            .env("HERMES_IGNORE_USER_CONFIG", "1")
            // Safe mode does not read a default model/provider from the user.
            .env("HERMES_MODEL", "mea-connection-check")
            .env("HERMES_INFERENCE_PROVIDER", "custom")
            .env("CUSTOM_BASE_URL", "http://127.0.0.1:1/v1")
            .env("OPENAI_BASE_URL", "http://127.0.0.1:1/v1"),
        ("deepseek", true) => cmd
            .args(["--profile", "acp"])
            .env("DSH_PERMISSION_MODE", "read-only"),
        _ => return Err("unexpected adapter or entry"),
    };
    Ok(cmd)
}

/// Keep the supervisor responsive even when the protocol thread blocks in
/// either pipe. Terminate the job before joining that thread on every exit.
pub(crate) fn supervise<T: Send>(
    mut command: Command,
    cancel: &AtomicBool,
    deadline: Instant,
    require_clean_exit: bool,
    exchange: impl FnOnce(&mut dyn std::io::Read, std::process::ChildStdin) -> Check<T> + Send,
) -> Check<T> {
    let check = || {
        if cancel.load(Ordering::Acquire) {
            Err("cancelled")
        } else if Instant::now() >= deadline {
            Err("timeout")
        } else {
            Ok(())
        }
    };
    check()?;
    let mut child = command.spawn().map_err(|_| "launch failed")?;
    #[cfg(windows)]
    let job = match job::Tree::attach(&child) {
        Ok(job) => job,
        Err(reason) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(reason);
        }
    };
    let input = child.stdin.take().expect("piped stdin");
    let mut output = child.stdout.take().expect("piped stdout");
    let exchanged = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let finished = &exchanged;
        let io = std::thread::Builder::new()
            .name("meapet-acp-io".into())
            .spawn_scoped(scope, move || {
                use std::io::Read;
                // The protocol driver owns stdin. Print-mode tools need EOF
                // before they produce a reply. ACP keeps it open for the turn.
                let reply = exchange(&mut output, input);
                finished.store(true, Ordering::Release);
                // A valid terminal frame followed by extra stdout, even when
                // it arrives in another pipe read, cannot authorize a result.
                if require_clean_exit && reply.is_ok() && !matches!(output.read(&mut [0]), Ok(0)) {
                    return Err("extra CLI output");
                }
                reply
            });
        let mut status = Ok(());
        if let Ok(handle) = &io {
            let mut completed = None;
            loop {
                if let Err(reason) = check() {
                    status = Err(reason);
                    break;
                }
                if exchanged.load(Ordering::Acquire) || handle.is_finished() {
                    // The CLI has received EOF. A gateway may keep a pipe open.
                    let end =
                        completed.get_or_insert_with(|| Instant::now() + Duration::from_secs(2));
                    match child.try_wait() {
                        Ok(Some(exit)) if handle.is_finished() => {
                            if require_clean_exit && !exit.success() {
                                status = Err("CLI exited unsuccessfully");
                            }
                            break;
                        }
                        Err(_) => {
                            status = Err("process unavailable");
                            break;
                        }
                        _ if Instant::now() >= *end => {
                            if require_clean_exit {
                                status = Err("CLI did not close");
                            }
                            break;
                        }
                        _ => {}
                    }
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        #[cfg(windows)]
        drop(job);
        let _ = child.kill();
        let _ = child.wait();
        let reply = io.map_err(|_| "thread")?.join().map_err(|_| "read")?;
        status?;
        reply
    })
}

/// Only a process-local marker and a fixed model alias cross this boundary.
/// The actual local model and all selection policy stay in Rust.
pub(crate) const ALIAS: &str = "mea-local-skill";

pub(crate) fn local_endpoint(
    cmd: &mut Command,
    kind: &str,
    dir: &Path,
    addr: std::net::SocketAddr,
    marker: &str,
) -> Check<()> {
    if addr.ip() != std::net::Ipv4Addr::LOCALHOST || addr.port() == 0 || marker.is_empty() {
        return Err("invalid local endpoint");
    }
    if kind == "hermes" {
        cmd.env("HERMES_MODEL", "mea-local-skill")
            .env("CUSTOM_BASE_URL", format!("http://{addr}/v1"))
            .env("CUSTOM_API_KEY", marker)
            .env("OPENAI_BASE_URL", format!("http://{addr}/v1"))
            .env("OPENAI_API_KEY", marker);
    } else if kind == "deepseek" {
        let path = dir.join("local.yml");
        let patch = format!(
            r#"- id: llm-deepseek
  disabled: true
- id: llm-deepseek-account
  disabled: true
- id: agent-default-model
  config:
    provider: meapet
    model: mea-local-skill
- id: acp
  config:
    provider: meapet
    model: mea-local-skill
- id: llm-pi-ai
  config:
    providers:
      meapet:
        api: openai-completions
        apiKeyEnv: MEAPET_LOCAL_BEARER
        baseURL: http://{addr}/v1
        retryPolicy:
          mode: normal
          maxRetries: 0
        models:
          - id: mea-local-skill
            name: mea-local-skill
            contextWindow: 65536
            maxTokens: 1024
"#
        );
        std::fs::write(&path, patch).map_err(|_| "local profile")?;
        cmd.arg("--patch")
            .arg(path)
            .env("MEAPET_LOCAL_BEARER", marker);
    } else {
        return Err("unsupported provider");
    }
    Ok(())
}

pub(crate) fn model_matches(kind: &str, reply: &serde_json::Value) -> bool {
    use serde_json::json;
    let expected = match kind {
        "deepseek" => json!(["meapet", ALIAS]).to_string(),
        "hermes" => format!("custom:{ALIAS}"),
        _ => return false,
    };
    let mut seen = false;
    if let Some(id) = reply.pointer("/models/currentModelId") {
        if id != &expected {
            return false;
        }
        seen = true;
    }
    if let Some(options) = reply["configOptions"].as_array() {
        for row in options
            .iter()
            .filter(|o| o["category"] == "model" || o["id"] == "model")
        {
            if row["currentValue"].as_str() != Some(expected.as_str()) {
                return false;
            }
            seen = true;
        }
    }
    seen
}

/// Only the reviewed synthetic recipe is eligible for a local completion.
/// Vendor instructions, tool schemas, context, and model options never pass on.
pub(crate) fn matches_request(body: &serde_json::Value, prompt: &str) -> bool {
    let matches = |text: &str| text.contains(prompt);
    !prompt.is_empty()
        && body["model"] == ALIAS
        && body["stream"] == true
        && body["messages"].as_array().is_some_and(|rows| {
            rows.len() <= 32
                && rows.iter().any(|v| {
                    v["role"] == "user"
                        && (v["content"].as_str().is_some_and(matches)
                            || v["content"].as_array().is_some_and(|a| {
                                a.iter().any(|item| {
                                    item["type"] == "text"
                                        && item["text"].as_str().is_some_and(matches)
                                })
                            }))
                })
        })
}

pub(crate) fn sse(reply: &str) -> String {
    use serde_json::{json, Value};
    let part = |delta: Value, reason: Value| {
        json!({"id":"local","object":"chat.completion.chunk","model":ALIAS,
            "created":1,"choices":[{"index":0,"delta":delta,"finish_reason":reason}]})
    };
    let first = part(json!({"role":"assistant","content":reply}), Value::Null);
    let last = part(json!({}), json!("stop"));
    format!("data: {first}\n\ndata: {last}\n\ndata: [DONE]\n\n")
}
