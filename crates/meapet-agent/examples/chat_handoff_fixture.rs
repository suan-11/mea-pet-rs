//! Integration-test peer, never included in a desktop package. Speaks only to
//! the temporary IPv4 loopback server started by the isolated test process.
use serde_json::{json, Value};
use std::{
    env, fs,
    io::{self, Read, Write},
    net::{SocketAddr, TcpStream},
    time::Duration,
};

fn send(prompt: &str, print: bool, args: &[String]) -> String {
    assert!(!prompt.contains("meapet-regression-fixture"));
    assert!(!prompt.contains("TEST_PRIVATE"));
    let (url, auth, route) = if print {
        assert!(args.iter().any(|arg| arg == "--no-session-persistence"));
        (
            env::var("ANTHROPIC_BASE_URL").unwrap(),
            format!(
                "x-api-key: {}\r\nanthropic-version: 2023-06-01",
                env::var("ANTHROPIC_API_KEY").unwrap()
            ),
            "/v1/messages",
        )
    } else {
        let patch =
            fs::read_to_string(&args[args.iter().position(|arg| arg == "--patch").unwrap() + 1])
                .unwrap();
        let base = patch
            .lines()
            .find_map(|s| s.trim().strip_prefix("baseURL: "))
            .unwrap();
        (
            base.strip_suffix("/v1").unwrap().into(),
            format!(
                "Authorization: Bearer {}",
                env::var("MEAPET_LOCAL_BEARER").unwrap()
            ),
            "/v1/chat/completions",
        )
    };
    let addr: SocketAddr = url.strip_prefix("http://").unwrap().parse().unwrap();
    assert!(addr.is_ipv4() && addr.ip().is_loopback());
    let data=json!({"model":"mea-local-skill","stream":true,"messages":[{"role":"user","content":prompt}]}).to_string();
    let mut stream = TcpStream::connect(addr).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(115)))
        .unwrap();
    write!(stream,"POST {route} HTTP/1.1\r\nHost: {addr}\r\n{auth}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{data}",data.len()).unwrap();
    let mut reply = String::new();
    stream.read_to_string(&mut reply).unwrap();
    assert!(reply.starts_with("HTTP/1.1 200"));
    reply
        .lines()
        .filter_map(|line| line.strip_prefix("data: "))
        .filter_map(|chunk| serde_json::from_str::<Value>(chunk).ok())
        .find_map(|chunk| {
            chunk
                .pointer(if print {
                    "/delta/text"
                } else {
                    "/choices/0/delta/content"
                })?
                .as_str()
                .map(str::to_owned)
        })
        .expect("local response content")
}

fn emit(frame: Value) {
    println!("{frame}");
    io::stdout().flush().unwrap();
}

fn main() {
    let args: Vec<_> = env::args().skip(1).collect();
    if args.iter().any(|a| a == "--version") {
        println!("0.0.42 (Claude Code)");
        return;
    }
    if args.iter().any(|a| a == "-p") {
        let mut prompt = String::new();
        io::stdin().read_to_string(&mut prompt).unwrap();
        let result = send(&prompt, true, &args);
        emit(
            json!({"type":"result","subtype":"success","stop_reason":"end_turn","num_turns":1,
            "permission_denials":[],"session_id":"test-session","result":result,"is_error":false}),
        );
        return;
    }
    for line in io::stdin().lines() {
        let frame: Value = serde_json::from_str(&line.unwrap()).unwrap();
        let result = match frame["method"].as_str().unwrap() {
            "initialize" => json!({"protocolVersion":1}),
            "session/new" => {
                json!({"sessionId":"fixture","models":{"currentModelId":json!(["meapet","mea-local-skill"]).to_string()}})
            }
            "session/prompt" => {
                let prompt = frame
                    .pointer("/params/prompt/0/text")
                    .unwrap()
                    .as_str()
                    .unwrap();
                let reply = send(prompt, false, &args);
                emit(
                    json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fixture",
                    "update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":reply}}}}),
                );
                json!({"stopReason":"end_turn"})
            }
            _ => panic!("unexpected fixture request"),
        };
        emit(json!({"jsonrpc":"2.0","id":frame["id"],"result":result}));
        if frame["method"] == "session/prompt" {
            break;
        }
    }
}
