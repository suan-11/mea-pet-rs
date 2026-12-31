//! Execute one model-selected connector request using the installed client.
//! Unlike the offline handshake test, the client uses its own signed-in profile.
//! A task's text is stdin/ACP data, never a command, path or CLI argument.
use super::{install, profile, Client, Fault, Harness};
use std::{
    io::{Read, Write},
    os::windows::process::CommandExt,
    path::Path,
    process::{Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    time::Instant,
};
use windows_sys::Win32::System::Threading::{CREATE_NO_WINDOW, CREATE_SUSPENDED};

fn adapter_args(id: &str) -> Result<&'static [&'static str], &'static str> {
    match id {
        "deepseek" => Ok(&[
            "--profile",
            "headless",
            "--permission-mode",
            "read-only",
            "--approval-policy",
            "never",
            "-",
        ]),
        "claude-code" => Ok(&[
            "--print",
            "--output-format",
            "text",
            "--tools",
            "",
            "--permission-mode",
            "dontAsk",
            "--strict-mcp-config",
            "--disable-slash-commands",
            "--no-chrome",
            "--no-session-persistence",
        ]),
        "hermes" => Ok(&["acp"]),
        "workbuddy" => Ok(&[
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
        "antigravity" => Ok(&[
            "acp",
            "--stdio",
            "--sandbox",
            "--disable-telemetry",
            "--include-default-customizations=false",
        ]),
        _ => Err("unsupported_adapter"),
    }
}

fn is_plain_stdio(id: &str) -> bool {
    matches!(id, "deepseek" | "claude-code")
}

fn acp_error(fault: Fault, fallback: &'static str) -> &'static str {
    match fault {
        Fault::Rpc(-32000) => "authentication_required",
        Fault::Denied => "permission_denied",
        _ => fallback,
    }
}

fn exchange_acp(
    id: &str,
    out: &mut dyn Read,
    input: &mut dyn Write,
    cwd: &Path,
    prompt: &str,
    check: impl Fn() -> Result<(), &'static str>,
    sent: impl FnOnce(),
) -> Result<String, &'static str> {
    let mut client = Client::for_adapter(out, input, id);
    client
        .initialize()
        .map_err(|e| acp_error(e, "handshake_failed"))?;
    client
        .open(cwd)
        .map_err(|e| acp_error(e, "session_failed"))?;
    check()?;
    client
        .prompt_tracked(prompt, sent)
        .map_err(|e| acp_error(e, "reply_failed"))
}

pub(in crate::chat_tools) fn exchange_message(
    adapter: Harness,
    prompt: &str,
    cancel: &AtomicBool,
    submitted: &AtomicBool,
    until: Instant,
    still_enabled: impl Fn() -> bool + Sync,
) -> Result<String, &'static str> {
    let id = adapter.id;
    let args = adapter_args(id)?;
    let (images, _pinned) = install::resolve(id, cancel, until)?;
    let temp = profile::Profile::new()?;
    let mut cmd = Command::new(&images.program.path);
    cmd.creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED)
        .current_dir(&temp.dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .env("GIT_TERMINAL_PROMPT", "0");
    if let Some(url) = meapet_direct::refreshed_proxy_url() {
        cmd.env("HTTPS_PROXY", &url).env("HTTP_PROXY", &url);
    }
    if let Some(entry) = &images.entry {
        cmd.arg(&entry.path).env("NODE_USE_ENV_PROXY", "1");
    }
    cmd.args(args);
    if id == "hermes" {
        cmd.env("HERMES_IGNORE_RULES", "1");
    }
    let plain = is_plain_stdio(id);
    let check = || {
        if cancel.load(Ordering::Acquire) || !still_enabled() {
            return Err("cancelled");
        }
        if Instant::now() >= until {
            return Err("timeout");
        }
        Ok(())
    };
    check()?;
    let sent = || submitted.store(true, Ordering::Release);
    let cwd = &temp.dir;
    let answer = profile::supervise(cmd, cancel, until, plain, move |out, mut input| {
        if !plain {
            return exchange_acp(id, out, &mut input, cwd, prompt, check, sent);
        }
        check()?;
        input
            .write_all(prompt.as_bytes())
            .and_then(|_| input.flush())
            .map_err(|_| "stdin_failed")?;
        sent();
        drop(input);
        let mut bytes = Vec::new();
        const LIMIT: u64 = 1024 * 1024;
        out.take(LIMIT + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| "read_failed")?;
        if bytes.len() as u64 > LIMIT {
            return Err("reply_too_large");
        }
        String::from_utf8(bytes).map_err(|_| "invalid_reply")
    })?;
    let answer = answer.trim_end_matches(['\r', '\n']);
    if answer.trim().is_empty() {
        return Err("empty_reply");
    }
    Ok(answer.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn acp_transcript() -> String {
        let fixture: Value =
            serde_json::from_str(include_str!("../tests/fixtures/acp.json")).unwrap();
        fixture["cli"]["tests"][0]["stdout"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    #[test]
    fn adapter_args_enforce_headless_read_only_and_reject_manual_only_adapters() {
        assert_eq!(
            adapter_args("deepseek").unwrap(),
            &[
                "--profile",
                "headless",
                "--permission-mode",
                "read-only",
                "--approval-policy",
                "never",
                "-"
            ]
        );
        let claude = adapter_args("claude-code").unwrap();
        for flag in [
            "--print",
            "--output-format",
            "text",
            "--tools",
            "--permission-mode",
            "dontAsk",
            "--strict-mcp-config",
            "--disable-slash-commands",
            "--no-chrome",
            "--no-session-persistence",
        ] {
            assert!(claude.contains(&flag), "missing claude flag {flag}");
        }
        assert!(!claude.contains(&"--bare"));
        assert_eq!(adapter_args("hermes").unwrap(), &["acp"]);
        let wb = adapter_args("workbuddy").unwrap();
        assert!(wb.contains(&"--serve") && wb.contains(&"--acp") && wb.contains(&"dontAsk"));
        let agy = adapter_args("antigravity").unwrap();
        assert!(agy.contains(&"acp") && agy.contains(&"--stdio") && agy.contains(&"--sandbox"));
        assert!(is_plain_stdio("deepseek") && is_plain_stdio("claude-code"));
        assert!(
            !is_plain_stdio("hermes")
                && !is_plain_stdio("workbuddy")
                && !is_plain_stdio("antigravity")
        );
        for unsupported in ["codex", "kimi-cli", "unknown"] {
            assert_eq!(adapter_args(unsupported), Err("unsupported_adapter"));
        }
    }

    #[test]
    fn acp_exchange_maps_auth_and_denial_and_tracks_submission_precisely() {
        let banner = "\n  CodeBuddy Code HTTP Server\n\n  Endpoint    http://127.0.0.1:51932\n  Web UI      http://127.0.0.1:51932/?password=secret\n\n  Password    secret\n  Config      C:\\temp\\config.json\n\n  Permission  dontAsk\n\n  Press Ctrl+C to stop the server\n\n";
        let transcript = acp_transcript();
        let wire = format!("{banner}{transcript}");
        let submitted = AtomicBool::new(false);
        let mut out = Vec::new();
        let reply = exchange_acp(
            "workbuddy",
            &mut wire.as_bytes(),
            &mut out,
            Path::new("workspace"),
            "hello",
            || Ok(()),
            || submitted.store(true, Ordering::Release),
        )
        .unwrap();
        assert_eq!(reply, "HELLO ACP");
        assert!(submitted.load(Ordering::Acquire));

        let init = transcript.lines().next().unwrap();
        let auth_wire = format!(
            "{banner}{init}\n{{\"jsonrpc\":\"2.0\",\"id\":2,\"error\":{{\"code\":-32000,\"message\":\"Authentication required\"}}}}\n"
        );
        let submitted = AtomicBool::new(false);
        let mut out = Vec::new();
        let err = exchange_acp(
            "workbuddy",
            &mut auth_wire.as_bytes(),
            &mut out,
            Path::new("workspace"),
            "PRIVATE",
            || Ok(()),
            || submitted.store(true, Ordering::Release),
        )
        .unwrap_err();
        assert_eq!(err, "authentication_required");
        assert!(!submitted.load(Ordering::Acquire));
        assert!(!String::from_utf8(out).unwrap().contains("PRIVATE"));

        let open = transcript.lines().nth(1).unwrap();
        let deny_wire = format!(
            "{init}\n{open}\n{{\"jsonrpc\":\"2.0\",\"id\":\"perm-1\",\"method\":\"session/request_permission\",\"params\":{{}}}}\n"
        );
        let submitted = AtomicBool::new(false);
        let mut out = Vec::new();
        let err = exchange_acp(
            "hermes",
            &mut deny_wire.as_bytes(),
            &mut out,
            Path::new("workspace"),
            "check",
            || Ok(()),
            || submitted.store(true, Ordering::Release),
        )
        .unwrap_err();
        assert_eq!(err, "permission_denied");
        assert!(submitted.load(Ordering::Acquire));

        let cancel_wire = format!("{init}\n{open}\n");
        let submitted = AtomicBool::new(false);
        let mut out = Vec::new();
        let err = exchange_acp(
            "antigravity",
            &mut cancel_wire.as_bytes(),
            &mut out,
            Path::new("workspace"),
            "PRIVATE",
            || Err("cancelled"),
            || submitted.store(true, Ordering::Release),
        )
        .unwrap_err();
        assert_eq!(err, "cancelled");
        assert!(!submitted.load(Ordering::Acquire));
        assert!(!String::from_utf8(out).unwrap().contains("PRIVATE"));
    }
}
