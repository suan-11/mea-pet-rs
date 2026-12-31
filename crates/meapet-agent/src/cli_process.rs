//! Generic, one-shot CLI execution. No shell, terminal automation, credential
//! inheritance, arbitrary environment or background child. The process primitives
//! are shared with the AppContainer skill worker.
use super::{
    cli::{valid_session, CliSpec},
    harness::{HarnessFrame, HarnessTurn},
    AgentTurnEvent,
};
use meapet_skills::{OfflineCommand, SkillHost};
use serde::{Deserialize, Serialize};
use std::{
    io::Read,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

#[derive(Deserialize, Serialize, PartialEq, Clone)]
#[serde(deny_unknown_fields)]
pub(crate) struct Binding {
    pub adapter: String,
    pub executable: PathBuf,
    pub sha256: String,
    #[serde(default)]
    pub model: String,
    pub session_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Local {
    bindings: Vec<Binding>,
}

pub(crate) fn binding(data: &Path, id: &str, spec: &CliSpec) -> Result<Binding, String> {
    if !spec.is_offline() || !cfg!(windows) {
        return Err("此通道只能手动交接".into());
    }
    let mut raw = Vec::new();
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_FLAG_OPEN_REPARSE_POINT. Never follow a replacement link to read
        // a binding from a file outside the approved local configuration root.
        options.custom_flags(0x0020_0000);
    }
    let file = options
        .open(data.join("harness.local.json"))
        .map_err(|_| "请先设置本机离线执行器绑定")?;
    let meta = file.metadata().map_err(|_| "无法确认本机绑定文件")?;
    if !meta.is_file() || meta.len() > 32768 {
        return Err("本机绑定须为普通文件且不超过 32 KiB".into());
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return Err("本机绑定不得使用重解析点".into());
        }
    }
    file.take(32769)
        .read_to_end(&mut raw)
        .map_err(|_| "无法读取本机绑定")?;
    if raw.len() > 32768 {
        return Err("本机绑定文件过大".into());
    }
    let cfg: Local = serde_json::from_slice(&raw).map_err(|_| "本机绑定格式错误")?;
    let mut matches = cfg.bindings.into_iter().filter(|c| c.adapter == id);
    let b = matches.next().ok_or("该执行器没有本机绑定")?;
    if matches.next().is_some()
        || !spec.matches_executable(&b.executable)
        || b.sha256.len() != 64
        || !b.sha256.bytes().all(|c| c.is_ascii_hexdigit())
        || b.session_id.as_deref().is_some_and(|s| {
            !valid_session(s) || !spec.can_resume() || s.eq_ignore_ascii_case("latest")
        })
        || !b.model.is_empty()
            && (!spec.accepts_model()
                || b.model.len() > 128
                || !b.model.starts_with(|c: char| c.is_ascii_alphanumeric())
                || !b
                    .model
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"_./:-".contains(&c)))
    {
        return Err("请核对执行器的绝对路径、程序摘要、模型和会话编号".into());
    }
    Ok(b)
}

pub(crate) fn run(
    host: &SkillHost,
    b: &Binding,
    spec: &CliSpec,
    prompt: &str,
    cancel: &AtomicBool,
    budget: Duration,
) -> Result<String, String> {
    if !spec.is_offline()
        || prompt.trim().is_empty()
        || prompt.contains('\0')
        || prompt.encode_utf16().count() > 12000
    {
        return Err("通道或输入超出授权范围".into());
    }
    let args = spec.arguments(prompt, &b.model, b.session_id.as_deref())?;
    let deadline = Instant::now() + budget.min(Duration::from_millis(spec.timeout_ms()));
    let command = OfflineCommand {
        program: &b.executable,
        sha256: &b.sha256,
        args: &args,
        input: &[],
        deadline,
        cancel,
    };
    if spec.uses_acp() {
        let (status, text) = host.run_offline_session(command, |read, write, cwd| {
            crate::acp::exchange(read, write, cwd, prompt).map_err(str::to_owned)
        })?;
        if cancel.load(Ordering::Acquire) || Instant::now() >= deadline || status != 0 {
            return Err("ACP 程序已终止、超时或取消，未重试".into());
        }
        return Ok(text);
    }
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| "无法生成请求编号")?;
    let id = bytes.iter().map(|n| format!("{n:02x}")).collect::<String>();
    let mut turn = HarnessTurn::new(&id, 400_000)?;
    let mut decoder = spec.decoder();
    let result = host.run_offline(
        OfflineCommand {
            input: if spec.use_stdin() {
                prompt.as_bytes()
            } else {
                &[]
            },
            ..command
        },
        |bytes| {
            decoder
                .push(bytes)
                .map_err(|_| "外部输出不符合审核过的协议".into())
        },
    );
    let event = if cancel.load(Ordering::Acquire) {
        turn.accept(&id, HarnessFrame::Cancel)
    } else if Instant::now() >= deadline {
        turn.accept(&id, HarnessFrame::Timeout)
    } else {
        let status = result?;
        let reply = decoder.finish(status)?;
        if b.session_id.is_some() && b.session_id != reply.session {
            return Err("会话回执不匹配，未重试".into());
        }
        turn.accept(&id, HarnessFrame::Complete(Some(&reply.text)))
    };
    match event {
        Some(AgentTurnEvent::Final { text: Some(text) }) => Ok(text),
        Some(AgentTurnEvent::Cancelled) => Err("任务已取消".into()),
        Some(AgentTurnEvent::Error { safe_message, .. }) => Err(safe_message),
        _ => Err("外部请求结果未知，禁止重试".into()),
    }
}
