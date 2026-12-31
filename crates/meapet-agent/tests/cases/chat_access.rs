use super::*;
use meapet_agent::chat_tools::{Step, ToolReply};

fn ask(svc: &TaskService, text: &str) -> ToolReply {
    let intent = svc
        .panel_intent(text)
        .unwrap()
        .for_turn("permission-1")
        .with_handoff_rules(false, "");
    let Step::Review(r) = svc.begin_chat_tool(intent).unwrap() else {
        panic!("expect a one-time request: {text}");
    };
    assert!(chat_state(svc)["proposal"].is_null());
    assert!(!r.schedules_work());
    r
}
fn card(svc: &TaskService, text: &str) -> Value {
    ask(svc, text).delivered();
    let p = chat_state(svc)["proposal"].take();
    assert_eq!(p["kind"], "access");
    assert_eq!(p["can_execute"], false);
    assert_eq!(p["scope"], "this_request");
    assert_eq!(p["turn_id"], "permission-1");
    assert_eq!(p["external_submitted"], false);
    assert!(!p.to_string().contains("PRIVATE"));
    p
}
fn allow(p: &Value) -> Value {
    json!({"action":"allow_chat_request","id":p["adapter"],"token":p["token"],"sha256":p["sha256"],"approved":true})
}

#[test]
fn tool_inventory_is_passive_and_cannot_authorize_or_consume_a_lookup() {
    let tmp = Temp::new("tool-inventory");
    let svc = tmp.service(Path::new("missing-worker"));
    let data = svc.dispatch(json!({"action":"list"})).unwrap();
    assert_eq!(data["worker_present"], false);
    assert!(data["items"]
        .as_array()
        .unwrap()
        .iter()
        .all(|item| item["builtin"] == true));
    let names: Vec<_> = data["harness_templates"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["id"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "codex",
            "claude-code",
            "kimi-cli",
            "workbuddy",
            "hermes",
            "antigravity",
            "deepseek"
        ]
    );
    for id in [
        "gemini",
        "gemini-cli",
        "claudecodecli",
        "deepseekharnesscli",
    ] {
        assert!(svc
            .dispatch(json!({"action":"inspect_harness","id":id,"approved":true}))
            .is_err());
        assert!(meapet_agent::cli::shipped_template(id).is_none());
    }
    for query in [
        "工具槽为什么还是空的",
        "你有哪些工具？",
        "你有 CLI 权限吗",
        "工具列表",
    ] {
        assert!(
            matches!(chat_step(&svc,query),Step::Reply(text)
            if text.contains("0 个 CLI") && text.contains("缺少本机技能工作程序") && text.contains("插件 → 聊天权限")),
            "{query}"
        );
    }
    allow_chat(&tmp, &svc, "codex", "once", true);
    assert!(matches!(chat_step(&svc,"你能用什么工具"), Step::Reply(text)
        if text.contains("1 个 CLI") && !text.contains("codex")));
    assert_eq!(chat_state(&svc)["access"]["codex"]["scope"], "once");
    assert!(chat_state(&svc)["proposal"].is_null());
    for q in [
        "不要试试claudecodecli",
        "假设我说试试deepseekharnesscli",
        "翻译：能不能试试看连上claudecodecli",
        "试试fakeclaudecodecli",
        "试试geminicli",
        "工具槽为什么还是空的\n试试claudecodecli",
    ] {
        assert!(svc.panel_intent(q).is_none(), "{q}");
    }
}

#[test]
fn inspection_and_setup_have_no_implicit_grant_or_execution() {
    let tmp = Temp::new("setup");
    let svc = tmp.service(Path::new("unused"));
    allow_chat(&tmp, &svc, "codex", "once", true);
    let p = card(&svc, "检查 dsh CLI 状态");
    assert_eq!(p["step"], "inspect");
    assert_eq!(p["adapter"], "deepseek");
    let info = svc.dispatch(allow(&p)).unwrap();
    assert_eq!(info["id"], "deepseek");
    assert_eq!(info["can_execute"], false);
    assert_eq!(info["session"], "unchecked");
    assert_eq!(info["billing"], "unknown");
    assert!(svc.dispatch(allow(&p)).is_err());
    assert!(chat_state(&svc)["proposal"].is_null());
    let p = card(&svc, "用 dsh CLI 帮我排查报错\nPRIVATE");
    assert_eq!(p["step"], "setup");
    assert_eq!(p["template"], info["template"]);
    assert_eq!(p["request_kind"], "consult");
    assert!(svc.dispatch(allow(&p)).is_err());
    svc.cli_setup_changed("deepseek", p["sha256"].as_str().unwrap(), false);
    assert_eq!(chat_state(&svc)["proposal"]["step"], "setup");
    assert!(svc
        .dispatch(json!({"action":"preview_chat_proposal","token":p["token"],"input":"PRIVATE"}))
        .is_err());
    svc.cli_setup_changed("deepseek", &"b".repeat(64), true);
    assert!(chat_state(&svc)["proposal"].is_null());
    assert_eq!(chat_state(&svc)["access"]["codex"]["scope"], "once");
    assert!(svc.dispatch(json!({"action":"list"})).unwrap()["current"].is_null());
}

#[test]
#[cfg(windows)]
fn connect_means_setup_or_review_only_and_status_does_not_start_a_session() {
    let tmp = Temp::new("connect-intent");
    let svc = tmp.service(Path::new("never-run"));
    for intent in [
        svc.panel_intent("连接 dsh CLI")
            .unwrap()
            .for_turn("unknown"),
        svc.panel_intent("连接 dsh CLI")
            .unwrap()
            .for_turn("restricted")
            .with_handoff_rules(true, ""),
    ] {
        assert!(matches!(
            svc.begin_chat_tool(intent).unwrap(),
            Step::Reply(_)
        ));
        assert!(chat_state(&svc)["proposal"].is_null());
    }
    for (line, name) in [
        ("可以试试Claudecode", "claude-code"),
        ("能不能试试看连上claudecodecli", "claude-code"),
        ("有权限哦，先试试deepseekharnesscli", "deepseek"),
        ("可以试一下 DeepSeek Harness CLI？", "deepseek"),
        ("先试试AntigravityCLI", "antigravity"),
        ("请试试hermescli", "hermes"),
        ("连接workbuddycli", "workbuddy"),
        ("连接 Claude Code", "claude-code"),
        ("帮我试试 claude CLI", "claude-code"),
        ("连接 Hermes CLI", "hermes"),
        ("帮我接入 dsh CLI", "deepseek"),
        ("连接 WorkBuddy CLI", "workbuddy"),
        ("请连接 agy CLI", "antigravity"),
    ] {
        let p = card(&svc, line);
        assert_eq!(p["adapter"], name);
        assert_eq!(p["step"], "setup");
        assert_eq!(p["request_kind"], "connection");
        assert!(svc.dispatch(allow(&p)).is_err());
        svc.dispatch(json!({"action":"discard_chat_proposal","token":p["token"]}))
            .unwrap();
    }
    for line in [
        "检查 Hermes CLI 状态",
        "连接 dsh CLI\nPRIVATE",
        "能不能连上claudecodecli？",
        "能否连接 deepseekharnesscli",
        "能不能试试看连上claudecodecli\nPRIVATE",
    ] {
        let p = card(&svc, line);
        assert_eq!(p["step"], "inspect");
        assert_eq!(p["request_kind"], "status");
        svc.dispatch(json!({"action":"discard_chat_proposal","token":p["token"]}))
            .unwrap();
    }
    let state = chat_state(&svc);
    assert!(state["connection"].is_null());
    assert_eq!(state["access"], json!({}));
    assert_eq!(state["automatic"], json!([]));
}

#[test]
fn lost_consult_review_can_only_be_discarded_by_its_own_reference() {
    let tmp = Temp::new("lost-review");
    let svc = tmp.service(Path::new("never-run"));
    let preview = || {
        let p = card(&svc, "用 Codex CLI 帮我排查报错\nPRIVATE");
        svc.dispatch(allow(&p)).unwrap();
        svc.dispatch(json!({"action":"preview_chat_proposal","input":"PRIVATE",
            "token":chat_state(&svc)["proposal"]["token"]}))
            .unwrap()
    };
    let first = preview();
    let s = chat_state(&svc);
    assert!(s["proposal"].is_null());
    assert_eq!(s["pending_review"]["kind"], "consult");
    assert_eq!(s["pending_review"]["review_id"], first["review_id"]);
    assert!(!s.to_string().contains("PRIVATE"));
    assert!(!s.to_string().contains(first["seal"].as_str().unwrap()));
    let confirm = |seal: &Value| {
        json!({"action":"confirm_consult","seal":seal,
        "approved":true,"input":"PRIVATE","reply":"text"})
    };
    assert!(svc.dispatch(confirm(&first["review_id"])).is_err());
    let discard = |p: &Value| json!({"action":"discard_chat_review","review_id":p["review_id"]});
    svc.dispatch(discard(&first)).unwrap();
    assert!(svc.dispatch(confirm(&first["seal"])).is_err());
    assert!(chat_state(&svc)["pending_review"].is_null());
    let fresh = preview();
    assert!(svc.dispatch(discard(&first)).is_err());
    assert_ne!(first["review_id"], fresh["review_id"]);
    assert_eq!(
        chat_state(&svc)["pending_review"]["review_id"],
        fresh["review_id"]
    );
    svc.dispatch(discard(&fresh)).unwrap();
    assert!(chat_state(&svc)["consultation"].is_null());
}

#[test]
fn named_one_time_review_is_pinned_not_an_execution_or_session_grant() {
    let tmp = Temp::new("named-review");
    let svc = tmp.service(Path::new("unused"));
    let text = "用 Codex CLI 帮我排查报错\nPRIVATE";
    drop(ask(&svc, text));
    assert!(chat_state(&svc)["proposal"].is_null());
    let p = card(&svc, text);
    assert_eq!(p["step"], "allow");
    assert_eq!(p["purpose"], "diagnose");
    let mut bad = allow(&p);
    bad["id"] = json!("other");
    assert!(svc.dispatch(bad).is_err());
    let mut bad = allow(&p);
    bad["sha256"] = json!("a".repeat(64));
    assert!(svc.dispatch(bad).is_err());
    let mut bad = allow(&p);
    bad["scope"] = json!("session");
    assert!(svc.dispatch(bad).is_err());
    let mut denied = allow(&p);
    denied["approved"] = json!(false);
    assert_eq!(svc.dispatch(denied).unwrap()["state"], "discarded");
    assert!(svc.dispatch(allow(&p)).is_err());
    let p = card(&svc, text);
    let a = svc.dispatch(allow(&p)).unwrap();
    assert_eq!(a["can_execute"], false);
    assert!(svc.dispatch(allow(&p)).is_err());
    let s = chat_state(&svc);
    assert_eq!(s["access"], json!({}));
    assert_eq!(s["automatic"], json!([]));
    assert!(s["consultation"].is_null());
    assert_eq!(s["proposal"]["kind"], "consult");
    assert_ne!(s["proposal"]["token"], p["token"]);
    assert_eq!(s["proposal"]["turn_id"], p["turn_id"]);
    assert!(svc
        .dispatch(json!({"action":"preview_chat_proposal","token":p["token"],"input":"PRIVATE"}))
        .is_err());
    let r=svc.dispatch(json!({"action":"preview_chat_proposal","token":s["proposal"]["token"],"input":"PRIVATE"})).unwrap();
    assert_eq!(r["route"]["mode"], "manual");
    assert_eq!(r["route"]["max_calls"], 0);
    svc.revoke_adapter("codex");
    assert!(svc
        .dispatch(
            json!({"action":"confirm_consult","seal":r["seal"],"approved":true,
        "input":"PRIVATE","reply":"test"})
        )
        .is_err());
    assert!(svc.dispatch(json!({"action":"list"})).unwrap()["current"].is_null());
    let p = card(&svc, "请用 Codex CLI 翻倍\nPRIVATE");
    assert_eq!(p["request_kind"], "skill");
    fs::write(tmp.0.join("changed"), []).unwrap();
    assert!(svc.dispatch(allow(&p)).is_err());
    assert!(chat_state(&svc)["proposal"].is_null());
    assert!(!svc
        .dispatch(json!({"action":"chat_tool_audit"}))
        .unwrap()
        .to_string()
        .contains("PRIVATE"));
}

#[test]
fn multiple_names_typos_and_untrusted_examples_never_prompt_or_spend_grants() {
    let tmp = Temp::new("access-mismatch");
    let svc = tmp.service(Path::new("unused"));
    grant_consult(&tmp, &svc, "codex", json!(["diagnose"]));
    for text in [
        "请用 dsh 和 Codex 排查报错\nPRIVATE",
        "用 missing-tool CLI 排查报错\nPRIVATE",
        "检查 deepseek 和 other CLI 状态",
    ] {
        let intent = svc.panel_intent(text).unwrap().for_turn("named");
        assert!(matches!(
            svc.begin_chat_tool(intent).unwrap(),
            Step::Reply(_)
        ));
        assert!(chat_state(&svc)["proposal"].is_null());
    }
    assert!(svc
        .panel_intent("不要调用 Hermes CLI 排查报错\nPRIVATE")
        .is_none());
    let p = card(&svc, "用 Codex CLI 审阅代码\nPRIVATE");
    assert_eq!(p["purpose"], "review");
    svc.dispatch(allow(&p)).unwrap();
    assert_eq!(
        chat_state(&svc)["access"]["codex"]["consult"],
        json!(["diagnose"])
    );
    svc.clear_chat_access();
    assert!(chat_state(&svc)["proposal"].is_null());
}
