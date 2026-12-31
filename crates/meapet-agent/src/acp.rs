//! A single fresh ACP session, shared by the offline runner and connection checks.
//! Transport policy belongs to the host. This module knows no program paths,
//! credentials, routing settings, tools, or arbitrary RPC methods.
use crate::{
    cli::valid_session,
    harness::{HarnessFrame, HarnessTurn},
    AgentTurnEvent,
};
use serde_json::{json, Value};
use std::{
    io::{BufRead, BufReader, Read, Write},
    path::Path,
};

const FRAME: u64 = 256 * 1024;
const MAX_FRAMES: usize = 256;
const INVALID: &str = "ACP 会话回执无效或超出限制";

/// RPC messages and data from a provider are untrusted. Only return the numeric
/// reason to the host, never its raw message, stack, request parameters or URLs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Fault {
    Invalid,
    Closed,
    Denied,
    Rpc(i32),
}

impl Fault {
    fn safe(self) -> &'static str {
        match self {
            Self::Denied => "ACP 请求了未授权的宿主能力",
            Self::Closed => "ACP 连接已关闭，未重试",
            Self::Rpc(-32000) => "ACP 需要认证，未登录或重试",
            Self::Rpc(_) => "ACP 会话失败，未重试",
            Self::Invalid => INVALID,
        }
    }
}

type Check<T> = Result<T, Fault>;

pub struct Client<'a> {
    input: BufReader<std::io::Take<&'a mut dyn Read>>,
    output: &'a mut dyn Write,
    session: String,
    remaining: usize,
    next: u8,
    workbuddy_banner: bool,
}

impl<'a> Client<'a> {
    pub fn new(read: &'a mut dyn Read, write: &'a mut dyn Write) -> Self {
        Self {
            input: BufReader::new(read.take(2 * 1024 * 1024 + 1)),
            output: write,
            session: String::new(),
            remaining: MAX_FRAMES,
            next: 1,
            workbuddy_banner: false,
        }
    }

    /// WorkBuddy 5.13 prints a startup banner (including an
    /// ephemeral URL and secret) before its first ACP response. Only this
    /// vendor may use that framing. The banner never reaches the caller.
    pub fn for_adapter(read: &'a mut dyn Read, write: &'a mut dyn Write, id: &str) -> Self {
        let mut client = Self::new(read, write);
        client.workbuddy_banner = id == "workbuddy";
        client
    }

    fn send(&mut self, packet: Value) -> Check<()> {
        let mut line = serde_json::to_vec(&packet).map_err(|_| Fault::Invalid)?;
        line.push(b'\n');
        if line.len() as u64 > FRAME {
            return Err(Fault::Invalid);
        }
        self.output
            .write_all(&line)
            .and_then(|_| self.output.flush())
            .map_err(|_| Fault::Closed)
    }

    pub fn initialize(&mut self) -> Check<usize> {
        let reply = self.request(1, "initialize",
            json!({"protocolVersion":1,"clientInfo":{"name":"meapet","version":env!("CARGO_PKG_VERSION")},
                "clientCapabilities":{"fs":{"readTextFile":false,"writeTextFile":false},"terminal":false}}), None, || {})?;
        if reply["protocolVersion"] != 1 {
            return Err(Fault::Invalid);
        }
        self.next = 2;
        Ok(reply["authMethods"].as_array().map_or(0, Vec::len))
    }

    pub fn open(&mut self, cwd: &Path) -> Check<Value> {
        let result = self.request(
            2,
            "session/new",
            json!({"cwd":cwd.to_str().ok_or(Fault::Invalid)?,"mcpServers":[]}),
            None,
            || {},
        )?;
        self.session = result["sessionId"]
            .as_str()
            .filter(|s| valid_session(s))
            .ok_or(Fault::Invalid)?
            .to_owned();
        self.next = 3;
        Ok(result)
    }

    pub fn prompt(&mut self, text: &str) -> Check<String> {
        self.prompt_tracked(text, || {})
    }

    /// Record a submission only once the exact request has been flushed.
    pub(crate) fn prompt_tracked(&mut self, text: &str, sent: impl FnOnce()) -> Check<String> {
        let mut turn = HarnessTurn::new("acp", 400_000).map_err(|_| Fault::Invalid)?;
        let result = self.request(
            3,
            "session/prompt",
            json!({"sessionId":self.session,"prompt":[{"type":"text","text":text}]}),
            Some(&mut turn),
            sent,
        )?;
        if result["stopReason"] == "end_turn" && self.input.buffer().is_empty() {
            if let Some(AgentTurnEvent::Final { text: Some(s) }) =
                turn.accept("acp", HarnessFrame::Complete(None))
            {
                return Ok(s);
            }
        }
        Err(Fault::Invalid)
    }

    fn request(
        &mut self,
        id: u8,
        method: &str,
        params: Value,
        mut turn: Option<&mut HarnessTurn>,
        sent: impl FnOnce(),
    ) -> Check<Value> {
        if self.next != id {
            return Err(Fault::Invalid);
        }
        // Every operation is single use, including a failed or interrupted send.
        self.next = 0;
        self.send(json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}))?;
        sent();
        let mut line = Vec::new();
        let mut banner_index = 0;
        loop {
            self.remaining = self.remaining.checked_sub(1).ok_or(Fault::Invalid)?;
            line.clear();
            (&mut self.input)
                .take(FRAME)
                .read_until(b'\n', &mut line)
                .map_err(|_| Fault::Closed)?;
            if line.is_empty() {
                return Err(Fault::Closed);
            }
            if line.last() != Some(&b'\n') || self.input.get_ref().limit() == 0 {
                return Err(Fault::Invalid);
            }
            if self.workbuddy_banner && id == 1 {
                if banner_index == 0
                    && line.iter().find(|c| !c.is_ascii_whitespace()) == Some(&b'{')
                {
                    self.workbuddy_banner = false;
                } else {
                    workbuddy_line(banner_index, &line)?;
                    banner_index += 1;
                    self.workbuddy_banner = banner_index < 13;
                    continue;
                }
            }
            let mut v: Value = serde_json::from_slice(&line).map_err(|_| Fault::Invalid)?;
            if v["jsonrpc"] != "2.0" {
                return Err(Fault::Invalid);
            }
            if let Some(method) = v.get("method") {
                if !method.is_string() || v.get("result").is_some() || v.get("error").is_some() {
                    return Err(Fault::Invalid);
                }
                if let Some(rid) = v.get("id") {
                    if !(rid.is_u64() || rid.as_str().is_some_and(valid_session)) {
                        return Err(Fault::Invalid);
                    }
                    let deny = if method == "session/request_permission" {
                        json!({"jsonrpc":"2.0","id":rid,"result":{"outcome":{"outcome":"cancelled"}}})
                    } else {
                        json!({"jsonrpc":"2.0","id":rid,"error":{"code":-32601,"message":"Unsupported"}})
                    };
                    self.send(deny)?;
                    return Err(Fault::Denied);
                }
                if method != "session/update" || v["params"]["sessionId"] != self.session {
                    return Err(Fault::Invalid);
                }
                let turn = turn.as_deref_mut().ok_or(Fault::Invalid)?;
                update(turn, &v["params"]["update"])?;
                continue;
            }
            if v["id"] != id {
                return Err(Fault::Invalid);
            }
            if let Some(error) = v.get("error") {
                if v.get("result").is_some() {
                    return Err(Fault::Invalid);
                }
                let code = error["code"]
                    .as_i64()
                    .and_then(|n| i32::try_from(n).ok())
                    .ok_or(Fault::Invalid)?;
                return Err(Fault::Rpc(code));
            }
            if !v["result"].is_object() {
                return Err(Fault::Invalid);
            }
            return Ok(v["result"].take());
        }
    }
}

/// Match the complete startup banner in order. Never treat freeform output
/// as a log stream, skip JSON, or retain the password/configuration line.
fn workbuddy_line(index: usize, line: &[u8]) -> Check<()> {
    if line.len() > 2048 {
        return Err(Fault::Invalid);
    }
    let row = std::str::from_utf8(line)
        .map_err(|_| Fault::Invalid)?
        .trim();
    if row.chars().any(char::is_control) || row.contains(['{', '}']) {
        return Err(Fault::Invalid);
    }
    let matches = match index {
        0 | 2 | 5 | 8 | 10 | 12 => row.is_empty(),
        1 => row.contains("Server"),
        3 => row.contains("http://127.0.0.1:"),
        4 => row.starts_with("Web UI") && row.contains("http://127.0.0.1:"),
        6 => row.starts_with("Password"),
        7 => row.starts_with("Config"),
        9 => row.starts_with("Permission") && row.ends_with("dontAsk"),
        11 => row.contains("Ctrl"),
        _ => false,
    };
    if matches {
        Ok(())
    } else {
        Err(Fault::Invalid)
    }
}

fn update(turn: &mut HarnessTurn, u: &Value) -> Check<()> {
    match u["sessionUpdate"].as_str() {
        Some("agent_message_chunk") if u["content"]["type"] == "text" => {
            let chunk = u["content"]["text"].as_str().ok_or(Fault::Invalid)?;
            if chunk.contains(['\0', '\u{1b}'])
                || matches!(
                    turn.accept("acp", HarnessFrame::Delta(chunk)),
                    Some(AgentTurnEvent::Error { .. })
                )
            {
                return Err(Fault::Invalid);
            }
        }
        // Never display reasoning or turn metadata as assistant messages.
        Some(
            "agent_thought_chunk"
            | "usage_update"
            | "session_info_update"
            | "available_commands_update",
        ) => {}
        _ => return Err(Fault::Invalid),
    }
    Ok(())
}

pub(crate) fn exchange(
    read: &mut dyn Read,
    write: &mut dyn Write,
    cwd: &Path,
    prompt: &str,
) -> Result<String, &'static str> {
    let mut client = Client::new(read, write);
    client.initialize().map_err(Fault::safe)?;
    client.open(cwd).map_err(Fault::safe)?;
    client.prompt(prompt).map_err(Fault::safe)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn transcript() -> String {
        let fixture: Value =
            serde_json::from_str(include_str!("../tests/fixtures/acp.json")).unwrap();
        fixture["cli"]["tests"][0]["stdout"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    #[test]
    fn reassembles_only_assistant_text_and_fails_closed_on_wrong_frames() {
        let valid = transcript();
        let run = |s: &str| {
            exchange(
                &mut s.as_bytes(),
                &mut std::io::sink(),
                Path::new("workspace"),
                "check",
            )
        };
        assert_eq!(run(&valid).unwrap(), "HELLO ACP");
        for bad in [
            valid.replace("end_turn", "cancelled"),
            valid.replace("agent_message_chunk", "tool_call"),
            valid.replace("agent_message_chunk", "agent_thought_chunk"),
            valid.replacen("fixture-1", "other", 1),
            valid.replace(r#""id":3"#, r#""id":5"#),
            valid.replacen(r#""protocolVersion":1"#, r#""protocolVersion":2"#, 1),
            valid.replace("HELLO ", &"a".repeat(256 * 1024)),
            valid.replace("HIDDEN", "unterminated\nline"),
            valid.clone() + "{}\n",
            valid.trim_end().to_string(),
        ] {
            assert!(run(&bad).is_err());
        }
    }

    #[test]
    fn callback_denials_are_explicit_and_prevent_the_prompt() {
        for method in [
            "session/request_permission",
            "terminal/create",
            "fs/read_text_file",
            "fs/write_text_file",
            "unknown",
        ] {
            let frame=json!({"jsonrpc":"2.0","id":"request","method":method,"params":{"path":"never_open"}}).to_string()+"\n";
            let mut output = Vec::new();
            assert!(exchange(
                &mut frame.as_bytes(),
                &mut output,
                Path::new("workspace"),
                "PRIVATE"
            )
            .is_err());
            let data = String::from_utf8(output).unwrap();
            assert!(!data.contains("PRIVATE") && !data.contains("never_open"));
            let denial: Value = serde_json::from_str(data.lines().nth(1).unwrap()).unwrap();
            assert_eq!(denial["id"], "request");
            if method == "session/request_permission" {
                assert_eq!(denial["result"]["outcome"]["outcome"], "cancelled");
            } else {
                assert_eq!(denial["error"]["code"], -32601);
            }
        }
    }

    #[test]
    fn opening_a_connection_never_prompts_or_replays_a_failed_rpc() {
        let error = r#"{"jsonrpc":"2.0","id":2,"error":{"code":-32000,"message":"PRIVATE","data":{"secret":"PRIVATE"}}}"#;
        let init = transcript().lines().next().unwrap().to_owned();
        let wire = format!("{init}\n{error}\n");
        let mut output = Vec::new();
        let mut input = wire.as_bytes();
        {
            let mut client = Client::new(&mut input, &mut output);
            assert_eq!(client.open(Path::new("sandbox")), Err(Fault::Invalid));
            assert_eq!(client.initialize(), Ok(0));
            assert_eq!(client.prompt("PRIVATE"), Err(Fault::Invalid));
            assert_eq!(client.open(Path::new("sandbox")), Err(Fault::Rpc(-32000)));
            assert_eq!(client.open(Path::new("sandbox")), Err(Fault::Invalid));
            assert_eq!(client.prompt("PRIVATE"), Err(Fault::Invalid));
        }
        let sent = String::from_utf8(output).unwrap();
        assert_eq!(sent.lines().count(), 2);
        assert!(!sent.contains("PRIVATE"));
        assert!(!sent.contains("session/prompt"));
        assert!(!sent.contains("authenticate"));
    }

    #[test]
    fn only_the_reviewed_workbuddy_header_is_consumed_before_initialize() {
        let banner="\n  Local Server\n\n  URL http://127.0.0.1:1234\n  Web UI http://127.0.0.1:1234\n\n  Password PRIVATE\n  Config PRIVATE\n\n  Permission dontAsk\n\n  Press Ctrl+C\n\n";
        let run = |name: &str, header: &str| {
            let wire = format!("{header}{}", transcript());
            let mut output = Vec::new();
            let result = Client::for_adapter(&mut wire.as_bytes(), &mut output, name).initialize();
            assert!(!String::from_utf8(output).unwrap().contains("PRIVATE"));
            result
        };
        assert_eq!(run("workbuddy", banner), Ok(0));
        assert_eq!(run("workbuddy", ""), Ok(0));
        assert!(run("hermes", banner).is_err());
        for bad in [
            banner.repeat(2),
            banner.replace("dontAsk", "bypassPermissions"),
            banner.replace("Password PRIVATE", r#"{"jsonrpc":"2.0","id":5}"#),
            banner.replace("PRIVATE", &"x".repeat(2049)),
            banner.replace("127.0.0.1", "example.org"),
            banner.replace("Ctrl+C", "instructions"),
            "noise\n".to_owned(),
        ] {
            assert!(run("workbuddy", &bad).is_err())
        }
    }

    #[test]
    fn only_a_single_prompt_can_follow_initialization() {
        let wire = transcript();
        let mut input = wire.as_bytes();
        let mut output = Vec::new();
        let mut client = Client::new(&mut input, &mut output);
        assert_eq!(client.initialize(), Ok(0));
        client.open(Path::new("workspace")).unwrap();
        assert_eq!(client.prompt("check").unwrap(), "HELLO ACP");
        assert_eq!(client.prompt("PRIVATE"), Err(Fault::Invalid));
        assert_eq!(client.initialize(), Err(Fault::Invalid));
        assert_eq!(String::from_utf8(output).unwrap().lines().count(), 3);
    }

    #[test]
    fn acp_cannot_override_transport_or_resume() {
        let v: Value = serde_json::from_str(include_str!("../tests/fixtures/acp.json")).unwrap();
        for (key, val) in [
            ("mode", json!("manual")),
            ("resume", json!(["{session}"])),
            ("exit_map", json!({"1":"timeout"})),
            ("input", json!("argument")),
        ] {
            let mut spec = v["cli"].clone();
            spec[key] = val;
            assert!(serde_json::from_value::<crate::cli::CliSpec>(spec)
                .map_or(true, |s| s.validate().is_err()));
        }
    }
}
