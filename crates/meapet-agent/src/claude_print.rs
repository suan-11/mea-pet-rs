//! Claude Code's native print mode is a single JSON result on stdout, not ACP.
//! This path never opens the user's login, restores a session or invokes a shell.
use super::profile;
use crate::cli::CliSpec;
use serde_json::{json, Value};
use std::{io::Read, net::SocketAddr, process::Command, sync::atomic::AtomicBool, time::Instant};

fn bounded(read: &mut dyn Read, limit: u64) -> Result<String, &'static str> {
    let mut text = String::new();
    read.take(limit + 1)
        .read_to_string(&mut text)
        .map_err(|_| "unreadable CLI response")?;
    if text.len() as u64 > limit {
        return Err("oversized CLI response");
    }
    Ok(text)
}

pub(super) fn check(
    mut command: Command,
    cancel: &AtomicBool,
    until: Instant,
) -> Result<String, &'static str> {
    command.arg("--version");
    let text = profile::supervise(command, cancel, until, true, |reader, stdin| {
        drop(stdin);
        bounded(reader, 128)
    })?;
    version(&text)
        .map(str::to_owned)
        .ok_or("unexpected_version")
}

fn version(text: &str) -> Option<&str> {
    let v = text.trim().strip_suffix(" (Claude Code)")?;
    (v.split('.').count() == 3
        && v.split('.')
            .all(|s| !s.is_empty() && s.len() <= 6 && s.bytes().all(|b| b.is_ascii_digit())))
    .then_some(v)
}

pub(super) fn configure(
    cmd: &mut Command,
    spec: &CliSpec,
    addr: SocketAddr,
    marker: &str,
) -> Result<(), &'static str> {
    // Preserve the API 3 manual template and existing approvals. Only the
    // embedded, digest-matched rule is eligible. Tighten its default permission
    // mode here and never take a session ID, tool list or flags from the panel.
    let mut args = spec.arguments("", profile::ALIAS, None)?;
    if !spec.use_stdin()
        || args
            != [
                "-p",
                "--output-format",
                "json",
                "--permission-mode",
                "default",
                "--model",
                profile::ALIAS,
            ]
    {
        return Err("unexpected Claude Code arguments");
    }
    args[4] = "dontAsk".into();
    cmd.args(args)
        .args([
            "--disable-slash-commands",
            "--strict-mcp-config",
            "--no-chrome",
            "--no-session-persistence",
            "--setting-sources",
            "",
            "--tools",
            "",
            "--system-prompt",
            "Return the requested text only. No tools.",
        ])
        .env("ANTHROPIC_BASE_URL", format!("http://{addr}"))
        .env("ANTHROPIC_API_KEY", marker);
    Ok(())
}

pub(super) fn result(spec: &CliSpec, reader: &mut dyn Read) -> Result<String, &'static str> {
    let stdout = bounded(reader, 256 * 1024)?;
    let record: Value = serde_json::from_str(&stdout).map_err(|_| "invalid CLI JSON")?;
    if record["subtype"] != "success"
        || record["stop_reason"] != "end_turn"
        || record["num_turns"] != 1
        || !record["permission_denials"]
            .as_array()
            .is_some_and(Vec::is_empty)
    {
        return Err("unexpected CLI result");
    }
    // supervise() also requires an actual successful process exit and EOF
    // before returning the text to the independent workflow verifier.
    let reply = spec.decode(&stdout, 0)?;
    if reply.session.is_none() {
        return Err("missing session marker");
    }
    Ok(reply.text)
}

/// The native client consumes Messages SSE. No tool blocks, account data,
/// session tokens or provider-specific model names cross this endpoint.
pub(super) fn sse(text: &str) -> String {
    use std::fmt::Write;
    let mut out = String::new();
    let events = [
        (
            "message_start",
            json!({"message":{"type":"message","role":"assistant","id":"msg_local","model":profile::ALIAS,
            "content":[],"stop_reason":null,"stop_sequence":null,"usage":{"input_tokens":0,"output_tokens":0}}}),
        ),
        (
            "content_block_start",
            json!({"index":0,"content_block":{"type":"text","text":""}}),
        ),
        (
            "content_block_delta",
            json!({"index":0,"delta":{"type":"text_delta","text":text}}),
        ),
        ("content_block_stop", json!({"index":0})),
        (
            "message_delta",
            json!({"delta":{"stop_reason":"end_turn","stop_sequence":null},"usage":{"output_tokens":0}}),
        ),
        ("message_stop", json!({})),
    ];
    for (name, mut event) in events {
        event["type"] = json!(name);
        let _ = write!(out, "event: {name}\ndata: {event}\n\n");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires the synthetic CLI built by scripts/test-skills.ps1"]
    fn native_print_fixture_checks_eof_exit_timeout_and_cancellation() {
        use std::{io::Write, path::PathBuf, sync::atomic::Ordering, time::Duration};
        let binary = PathBuf::from(std::env::var_os("MEAPET_TEST_CLI").unwrap());
        let manifest: Value =
            serde_json::from_str(include_str!("../../../cli-adapters/claude.json")).unwrap();
        let spec: CliSpec = serde_json::from_value(manifest["cli"].clone()).unwrap();
        let run = |mode: &str| {
            let home = profile::Profile::new().unwrap();
            let mut cmd = profile::launch(&binary, None, "claude-code", &home.dir).unwrap();
            let stop = AtomicBool::new(false);
            let until = Instant::now() + Duration::from_secs(if mode == "wait" { 1 } else { 8 });
            if mode == "version" {
                return check(cmd, &stop, until);
            }
            configure(
                &mut cmd,
                &spec,
                "127.0.0.1:1".parse().unwrap(),
                "fixture-only",
            )
            .unwrap();
            profile::supervise(cmd, &stop, until, true, |reader, mut input| {
                input.write_all(mode.as_bytes()).unwrap();
                drop(input);
                if mode == "cancel" {
                    let mut signal = [0];
                    reader.read_exact(&mut signal).unwrap();
                    assert_eq!(signal, [b'!']);
                    stop.store(true, Ordering::Release);
                }
                result(&spec, reader)
            })
        };
        assert_eq!(run("version").unwrap(), "0.0.1");
        assert_eq!(run("ok").unwrap(), "OK");
        assert_eq!(run("extra").unwrap_err(), "invalid CLI JSON");
        assert_eq!(run("exit").unwrap_err(), "CLI exited unsuccessfully");
        assert_eq!(run("cancel").unwrap_err(), "cancelled");
        assert_eq!(run("wait").unwrap_err(), "timeout");
    }

    #[test]
    fn version_does_not_accept_banners_or_echo_untrusted_content() {
        assert_eq!(version("2.1.358 (Claude Code)\r\n"), Some("2.1.358"));
        for wrong in [
            "2.1.1 (other)",
            "x.y.z (Claude Code)",
            "2.1.1 (Claude Code)\nsecret",
            "1. (Claude Code)",
        ] {
            assert_eq!(version(wrong), None);
        }
    }

    #[test]
    fn one_text_result_only_no_errors_or_tool_attempts() {
        let manifest: Value =
            serde_json::from_str(include_str!("../../../cli-adapters/claude.json")).unwrap();
        let spec: CliSpec = serde_json::from_value(manifest["cli"].clone()).unwrap();
        let obj = json!({"type":"result","subtype":"success","stop_reason":"end_turn","is_error":false,
            "num_turns":1,"permission_denials":[],"session_id":"one-use","result":"OK"});
        let decode = |v: &Value| result(&spec, &mut v.to_string().as_bytes());
        assert_eq!(decode(&obj).unwrap(), "OK");
        for (key, value) in [
            ("num_turns", json!(2)),
            ("permission_denials", json!([{}])),
            ("stop_reason", json!("tool_use")),
            ("subtype", json!("error_max_turns")),
            ("is_error", json!(true)),
            ("session_id", Value::Null),
        ] {
            let mut bad = obj.clone();
            bad[key] = value;
            assert!(decode(&bad).is_err());
        }
        assert!(result(&spec, &mut format!("{obj}\n{obj}").as_bytes()).is_err());
        let events = sse("a\n\nevent: injected");
        assert_eq!(
            events.lines().filter(|l| l.starts_with("event: ")).count(),
            6
        );
    }
}
