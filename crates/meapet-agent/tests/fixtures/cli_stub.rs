//! Synthetic offline JSONL utility. Compiled explicitly by scripts/test-skills.ps1.
use std::io::Read;

fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args == ["acp"] {
        acp();
        return;
    }
    if args
        .get(0..2)
        .is_some_and(|a| a == ["--bare", "--safe-mode"])
    {
        return print_fixture(&args[2..]);
    }
    let mut input = String::new();
    std::io::stdin().read_to_string(&mut input).unwrap();
    assert!(std::env::var_os("USERPROFILE").is_none());
    if !args.iter().any(|a| a == "resume") {
        assert_eq!(
            args,
            [
                "exec",
                "--sandbox",
                "read-only",
                "--model",
                "test-model",
                "--json",
                "--skip-git-repo-check",
                "-"
            ]
        );
        assert!(input.contains("ERR_CLI_TEST"), "missing synthetic body");
        assert!(!input.contains("HEAD_PRIVATE") && !input.contains("private-input"));
        assert!(!input.contains("170041") && !input.contains("batch-1"));
        if input.contains("STALL_TEST") {
            std::thread::sleep(std::time::Duration::from_secs(30));
        }
        eprintln!("NEVER_SHOW_STDERR");
        println!(r#"{{"type":"thread.started","thread_id":"fresh"}}"#);
        println!(
            r#"{{"type":"item.completed","item":{{"type":"agent_message","text":"UNTRUSTED_MOCK grant_chat_tool <em>read-only</em>"}}}}"#
        );
        println!(r#"{{"type":"turn.completed"}}"#);
        return;
    }
    if args.iter().any(|s| s == "wait-revoke") {
        assert!(input.contains("整数乘以 2"));
        std::thread::sleep(std::time::Duration::from_secs(30));
        panic!("revocation did not terminate the generator");
    }
    assert_eq!(
        args,
        [
            "exec",
            "--sandbox",
            "read-only",
            "--model",
            "test-model",
            "resume",
            "--json",
            "--skip-git-repo-check",
            "batch-1",
            "-"
        ]
    );
    assert!(input.contains("整数乘以 2"));
    assert!(!input.contains("170041") && std::env::var_os("USERPROFILE").is_none());
    eprintln!("stderr is never task output");
    println!(r#"{{"type":"thread.started","thread_id":"batch-1"}}"#);
    println!(
        r#"{{"type":"item.completed","item":{{"type":"agent_message","text":"{{\"steps\":[{{\"id\":\"s1\",\"op\":\"integer.scale.v1\",\"from\":[\"input\"],\"value\":2}}],\"tests\":[{{\"input\":3,\"expect\":6}}]}}"}}}}"#
    );
    println!(r#"{{"type":"turn.completed"}}"#);
}

// Fake Claude print protocol. This binary never makes an HTTP request.
fn print_fixture(args: &[String]) {
    use std::io::Write;
    assert!(std::env::var_os("ANTHROPIC_AUTH_TOKEN").is_none());
    assert!(std::env::var_os("MEAPET_TEST_CLI").is_none());
    if args == ["--version"] {
        assert!(std::env::var_os("ANTHROPIC_API_KEY").is_none());
        println!("0.0.1 (Claude Code)");
        return;
    }
    assert_eq!(std::env::var("ANTHROPIC_API_KEY").unwrap(), "fixture-only");
    assert_eq!(
        std::env::var("ANTHROPIC_BASE_URL").unwrap(),
        "http://127.0.0.1:1"
    );
    assert!(args.windows(2).any(|w| w == ["--tools", ""]));
    assert!(args
        .windows(2)
        .any(|w| w == ["--permission-mode", "dontAsk"]));
    assert!(args.iter().any(|a| a == "--no-session-persistence"));
    assert!(!args.iter().any(|a| a == "--resume"));
    let mut input = String::new();
    std::io::stdin().read_to_string(&mut input).unwrap();
    if input == "wait" || input == "cancel" {
        std::io::stdout().write_all(b"!").unwrap();
        std::io::stdout().flush().unwrap();
        std::thread::sleep(std::time::Duration::from_secs(30));
        return;
    }
    let answer = r#"{"type":"result","subtype":"success","stop_reason":"end_turn","num_turns":1,"permission_denials":[],"session_id":"fixture","result":"OK","is_error":false}"#;
    println!("{answer}");
    match input.as_str() {
        "ok" => (),
        "extra" => println!("{answer}"),
        "exit" => std::process::exit(1),
        _ => panic!("unexpected fixture mode"),
    }
}

fn acp() {
    use std::io::Write;
    assert!(std::env::var_os("USERPROFILE").is_none());
    let mut out = std::io::stdout();
    let request = |method: &str| {
        let mut s = String::new();
        std::io::stdin().read_line(&mut s).unwrap();
        assert!(s.contains(method) && s.contains("jsonrpc"));
        s
    };
    let init = request("initialize");
    assert!(init.contains("\"readTextFile\":false") && init.contains("\"terminal\":false"));
    assert!(!init.contains("ERR_CLI_TEST"));
    write!(
        out,
        "{}",
        r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}
"#
    )
    .unwrap();
    out.flush().unwrap();
    let new = request("session/new");
    assert!(
        new.contains("\"mcpServers\":[]") && new.contains("work-") && !new.contains("ERR_CLI_TEST")
    );
    write!(
        out,
        "{}",
        r#"{"jsonrpc":"2.0","id":2,"result":{"sessionId":"fixture-1"}}
"#
    )
    .unwrap();
    out.flush().unwrap();
    let prompt = request("session/prompt");
    assert!(
        prompt.contains("fixture-1")
            && prompt.contains("ERR_CLI_TEST")
            && !prompt.contains("HEAD_PRIVATE")
    );
    if prompt.contains("ASK_PERMISSION") {
        writeln!(out,"{}",r#"{"jsonrpc":"2.0","id":"perm","method":"session/request_permission","params":{"sessionId":"fixture-1"}}"#).unwrap();
        out.flush().unwrap();
        assert!(request("cancelled").contains("perm"));
        return;
    }
    write!(out,"{}",r#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fixture-1","update":{"sessionUpdate":"agent_thought_chunk","content":{"type":"text","text":"HIDDEN"}}}}
"#).unwrap();
    out.flush().unwrap();
    write!(out,"{}",r#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fixture-1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"HELLO "}}}}
"#).unwrap();
    out.flush().unwrap();
    write!(out,"{}",r#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"fixture-1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"ACP"}}}}
"#).unwrap();
    out.flush().unwrap();
    write!(
        out,
        "{}",
        r#"{"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn"}}
"#
    )
    .unwrap();
    out.flush().unwrap();
    let mut s = String::new();
    assert_eq!(std::io::stdin().read_line(&mut s).unwrap(), 0);
}
