//! On-demand, text-only client for a fresh, private instance of the real desktop host.
//! It never connects to a running user's panel or accepts an endpoint/config path.
mod mcp;
use meapet_protocol::{IpcClient, PanelCommand, PetToPanel};
use serde_json::{json, Value};
use std::{
    env, fs,
    hash::{BuildHasher, RandomState},
    io::{self, Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpStream},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::mpsc,
    time::{Duration, Instant},
};

const MAX_TEXT: usize = 32_768;
// Quiet sessions never open the desktop profile. One budget covers the
// selected local model, with separate margins for IPC and headless shutdown.
const WAIT_ENV: &str = "MEAPET_MODEL_REPLY_SECONDS";

fn model_wait(given: Option<&str>) -> Result<u64> {
    given.map_or(Ok(60), |s| {
        s.trim()
            .parse::<u64>()
            .ok()
            .filter(|n| (1..=86_400).contains(n))
            .ok_or("MEAPET_MODEL_REPLY_SECONDS 需要 1 到 86400 之间的整秒数")
    })
}

fn ipc_budget(seconds: u64) -> Duration {
    Duration::from_secs(seconds + 15)
}

fn host_lifetime_ms(seconds: u64) -> u64 {
    (ipc_budget(seconds).as_secs() + 30) * 1000
}
const OFFLINE: &str = "本机 Strata 未就绪。请先在 127.0.0.1:8085 加载本地模型。";
const HOST: &str = if cfg!(windows) {
    "meapet-desktop.exe"
} else {
    "meapet-desktop"
};
type Result<T> = std::result::Result<T, &'static str>;

fn host_path() -> Result<PathBuf> {
    let exe = env::current_exe().map_err(|_| "无法定位程序目录")?;
    let host = exe.with_file_name(HOST);
    if host.is_file() {
        Ok(host)
    } else {
        Err("缺少同目录的 MeaPet 宿主")
    }
}

// Direct, bounded loopback read. Never use a proxy, follow a redirect, echo
// service metadata/credentials, or start a cold model for a status check.
fn loaded_model() -> Result<String> {
    let timeout = Duration::from_secs(3);
    let mut stream =
        TcpStream::connect_timeout(&SocketAddr::from((Ipv4Addr::LOCALHOST, 8085)), timeout)
            .map_err(|_| OFFLINE)?;
    stream
        .set_read_timeout(Some(timeout))
        .map_err(|_| OFFLINE)?;
    stream
        .set_write_timeout(Some(timeout))
        .map_err(|_| OFFLINE)?;
    stream
        .write_all(b"GET /health HTTP/1.0\r\nHost: 127.0.0.1:8085\r\nConnection: close\r\n\r\n")
        .map_err(|_| OFFLINE)?;
    let mut buf = String::new();
    stream
        .take(32_768)
        .read_to_string(&mut buf)
        .map_err(|_| OFFLINE)?;
    let (header, body) = buf.split_once("\r\n\r\n").ok_or(OFFLINE)?;
    if header.split_whitespace().nth(1) != Some("200") {
        return Err(OFFLINE);
    }
    let h: Value = serde_json::from_str(body).map_err(|_| OFFLINE)?;
    let model = h["model"].as_str().unwrap_or("").trim();
    if h["loaded"] != true
        || model.is_empty()
        || model.len() > 180
        || model.chars().any(char::is_control)
        || model.to_ascii_lowercase().contains("cloud")
    {
        return Err(OFFLINE);
    }
    Ok(model.to_owned())
}

fn session_dir(session: &str) -> Result<PathBuf> {
    if session.is_empty()
        || session.len() > 64
        || !session
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
    {
        return Err("会话名请用 1 到 64 位英文字母、数字、下划线或短横线");
    }
    let base = env::var_os(if cfg!(windows) {
        "LOCALAPPDATA"
    } else {
        "HOME"
    })
    .map(PathBuf::from)
    .filter(|d| d.is_absolute())
    .ok_or("找不到本机测试数据目录")?;
    // Use the bytes rather than a caller-supplied path. This also makes case
    // significant on Windows and avoids reserved file names.
    let id = session
        .bytes()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    let root = base.join("MeaPet-QuietQA");
    let dir = root.join(format!("s-{id}"));
    for d in [&root, &dir] {
        if !d.exists() && fs::create_dir(d).is_err() && !d.exists() {
            return Err("无法创建测试会话目录");
        }
        if !d.is_dir() || linked(d) {
            return Err("测试目录不能是重定向目录");
        }
    }
    Ok(dir)
}

fn linked(p: &Path) -> bool {
    let Ok(meta) = p.symlink_metadata() else {
        return false;
    };
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return true;
        }
    }
    meta.is_symlink()
}

fn test_config(model: &str, wait: u64) -> Value {
    let mut local =
        json!({"protocol":"openai_chat","api_base":"http://127.0.0.1:8085/v1","model":model});
    let mut direct = local.clone();
    direct["api_key"] = json!("");
    direct["timeout_seconds"] = json!(wait);
    direct["max_tokens"] = json!(1_000_000);
    local["id"] = json!("quiet-local");
    local["billing"] = json!("local");
    local["authorized"] = json!(true);
    local["allow_load"] = json!(false);
    local["uses"] = json!(["chat"]);
    json!({
        "schema_version":2,"ui":{"first_run_hint_shown":true},
        "llm":{"mode":"direct","direct":direct},
        "model_router":{"free_mode":true,"local_only":true,"allow_subscription":false,"models":[local]},
        "agent_control":{"enabled":false},"watcher":{"enabled":false},"onebot":{"enabled":false},
        "voice_input":{"enabled":false},"tts":{"enabled":false},"vision":{"enabled":false,"mode":"disabled","allow_cloud":false},
        "memory":{"enabled":true,"embedding":{"enabled":false},"sleep_consolidation":{"enabled":false}}
    })
}

struct Host(Child);
impl Drop for Host {
    fn drop(&mut self) {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(2) {
            if matches!(self.0.try_wait(), Ok(Some(_))) {
                return;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        // Only this command's own private headless child, never another instance.
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn ask(session: &str, question: &str) -> Result<String> {
    let question = question.trim_start_matches('\u{feff}').trim();
    if question.is_empty() || question.len() > MAX_TEXT {
        return Err("请输入一句话，最多 32768 个 UTF-8 字节");
    }
    let wait = model_wait(env::var(WAIT_ENV).ok().as_deref())?;
    let host = host_path()?;
    let dir = session_dir(session)?;
    let model = loaded_model()?;
    if fs::read_dir(&dir)
        .map_err(|_| "无法读取测试目录")?
        .flatten()
        .any(|f| linked(&f.path()))
    {
        return Err("测试会话不能包含重定向文件");
    }
    let mut opts = fs::OpenOptions::new();
    opts.create(true).write(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        opts.share_mode(0);
    }
    let _guard = opts
        .open(dir.join("chat.lock"))
        .map_err(|_| "这个测试会话正在使用或不可写，请稍后再试")?;
    let endpoint = format!(
        "quiet-{}-{:016x}",
        std::process::id(),
        RandomState::new().hash_one(0u8)
    );
    let config = dir.join(format!("{endpoint}.json"));
    fs::File::create_new(&config)
        .and_then(|mut f| f.write_all(test_config(&model, wait).to_string().as_bytes()))
        .map_err(|_| "无法生成独立测试配置")?;
    let answer = (|| {
        let mut cmd = Command::new(host);
        cmd.current_dir(&dir)
            .env_clear()
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .arg("--config")
            .arg(&config)
            .arg("--db")
            .arg(dir.join("history.db"))
            .args([
                "--headless",
                "--no-audio",
                "--exit-after-ms",
                &host_lifetime_ms(wait).to_string(),
                "--ipc-endpoint",
                &endpoint,
            ]);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x08000000);
            for key in [
                "SystemRoot",
                "SystemDrive",
                "WINDIR",
                "NUMBER_OF_PROCESSORS",
                "PROCESSOR_ARCHITECTURE",
            ] {
                if let Some(v) = env::var_os(key) {
                    cmd.env(key, v);
                }
            }
        }
        for key in [
            "USERPROFILE",
            "HOME",
            "TEMP",
            "TMP",
            "LOCALAPPDATA",
            "APPDATA",
            "XDG_DATA_HOME",
            "XDG_CONFIG_HOME",
            "XDG_CACHE_HOME",
        ] {
            cmd.env(key, &dir);
        }
        let _host = Host(cmd.spawn().map_err(|_| "无法启动独立无窗口宿主")?);
        let ipc = IpcClient::connect_with_timeout(&endpoint, Duration::from_secs(12))
            .map_err(|_| "独立宿主未就绪，请检查本机程序和依赖")?;
        let answer = exchange(&ipc, question, ipc_budget(wait));
        if answer.is_err() {
            let _ =
                ipc.send_command_and_wait_reply(PanelCommand::CancelTurn, Duration::from_secs(1));
        }
        let _ = ipc.send_command_and_wait_reply(PanelCommand::Shutdown, Duration::from_secs(1));
        answer
    })();
    let _ = fs::remove_file(config);
    answer
}

fn exchange(ipc: &IpcClient, question: &str, budget: Duration) -> Result<String> {
    let (tx, rx) = mpsc::channel();
    ipc.set_runtime_event_handler(move |kind, data| {
        if matches!(
            kind.as_str(),
            "bubble_finalize" | "turn_finished" | "turn_failed" | "turn_cancelled"
        ) {
            let _ = tx.send((kind, data));
        }
    });
    let ack = ipc
        .send_command_and_wait_reply(
            PanelCommand::SubmitChat {
                text: question.into(),
                route: None,
                motion_group: None,
                motion_index: None,
                attachments: vec![],
            },
            Duration::from_secs(5),
        )
        .map_err(|_| "无法确认对话是否提交，请勿自动重发")?;
    let PetToPanel::CommandAck {
        ok: true, detail, ..
    } = ack
    else {
        return Err("Mea 未接收本轮请求");
    };
    let turn = detail
        .strip_prefix("turn_started:")
        .ok_or("未取得本轮编号")?;
    let start = Instant::now();
    let mut parts = Vec::new();
    loop {
        let (kind, data) = rx
            .recv_timeout(budget.saturating_sub(start.elapsed()))
            .map_err(|_| "等待 Mea 答复超时或连接中断")?;
        if data["turn_id"] != turn {
            continue;
        }
        match kind.as_str() {
            "bubble_finalize" => {
                if let Some(s) = data["segment"]["display_text"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    parts.push(s.to_owned());
                }
            }
            "turn_finished" => {
                return if parts.is_empty() {
                    Err("本轮没有可显示的回复")
                } else {
                    Ok(parts.join("\n"))
                }
            }
            "turn_failed" => {
                return Err("Mea 本轮回复失败，请检查本机 Strata 的可用状态和模型输出")
            }
            "turn_cancelled" => return Err("本轮已取消"),
            _ => {}
        }
    }
}

fn run() -> Result<()> {
    let mut args = env::args().skip(1);
    let mut first = args.next();
    if first.as_deref() == Some("--help") {
        println!("meapet-ask [--session NAME] <问题或 - 从标准输入读取>\nmeapet-ask --status\nmeapet-ask --mcp [--session NAME]\n静默问答最长等待默认 60 秒。可通过 MEAPET_MODEL_REPLY_SECONDS 设置 1 到 86400 秒。");
        return Ok(());
    }
    if first.as_deref() == Some("--status") {
        host_path()?;
        println!("Strata · {} · 本机已加载", loaded_model()?);
        return Ok(());
    }
    if first.as_deref() == Some("--mcp") {
        let session = match args.next().as_deref() {
            None => format!("mcp-{:016x}", RandomState::new().hash_one(0u8)),
            Some("--session") => format!("mcp-{}", args.next().ok_or("缺少测试会话名")?),
            _ => return Err("MCP 仅接受 --session NAME"),
        };
        if args.next().is_some() || session.len() == 4 {
            return Err("请检查 MCP 会话参数");
        }
        session_dir(&session)?;
        return mcp::serve(&session);
    }
    let session = if first.as_deref() == Some("--session") {
        let s = args.next().ok_or("缺少测试会话名")?;
        first = args.next();
        s
    } else {
        "default".into()
    };
    let mut text = first.ok_or("请提供问题或 - 从标准输入读取")?;
    if args.next().is_some() {
        return Err("请用引号括起整句问题");
    }
    if text == "-" {
        text.clear();
        io::stdin()
            .lock()
            .take(MAX_TEXT as u64 + 1)
            .read_to_string(&mut text)
            .map_err(|_| "请使用 UTF-8 文本输入")?;
        if text.len() > MAX_TEXT {
            return Err("标准输入过长");
        }
    } else if text.starts_with("--") {
        return Err("无法识别该选项，请查看 --help");
    }
    println!("{}", ask(&session, &text)?);
    Ok(())
}

fn main() {
    if let Err(message) = run() {
        eprintln!("{message}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn quiet_wait_covers_model_ipc_and_lifetime_without_opening_a_profile() {
        assert_eq!(model_wait(None).unwrap(), 60);
        for s in [1, 60, 180, 300, 600, 86400] {
            let wait = model_wait(Some(&s.to_string())).unwrap();
            let cfg = test_config("fixture", wait);
            assert_eq!(cfg["llm"]["direct"]["timeout_seconds"], s);
            assert!(ipc_budget(wait).as_secs() > s);
            assert!(host_lifetime_ms(wait) > ipc_budget(wait).as_secs() * 1000 + 12000);
            assert_eq!(cfg["onebot"]["enabled"], false);
        }
        for bad in ["", "0", "-1", "1.5", "86401", "abc"] {
            assert!(model_wait(Some(bad)).is_err());
        }
    }
}
