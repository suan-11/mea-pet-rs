//! The installed-program checks are opt-in. The distinct handoff tests also
//! require an explicit local model and send only a synthetic recipe.
#![cfg(windows)]
use meapet_addons::{active_cli, Registry};
use meapet_agent::{cli::shipped_template, task_service::TaskService};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

struct Temp(PathBuf);
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn setup(id: &str, label: &str) -> (Temp, Registry, Arc<TaskService>, Value) {
    let temp =
        Temp(std::env::temp_dir().join(format!("mea-connect-{label}-{id}-{}", std::process::id())));
    fs::create_dir(&temp.0).unwrap();
    let mut registry = Registry::open(&temp.0).unwrap();
    let worker = if label == "handoff" {
        PathBuf::from(
            std::env::var_os("MEAPET_TEST_SKILL_WORKER").expect("build the skill worker first"),
        )
    } else {
        temp.0.join("unused")
    };
    let service = TaskService::start(&temp.0, &worker, active_cli).unwrap();
    let sha = format!("{:x}", Sha256::digest(shipped_template(id).unwrap()));
    let request = json!({"action":"preview_cli_connection","id":id,"sha256":sha});
    assert!(service.dispatch(request.clone()).is_err());
    registry.install_cli_template(id, &sha).unwrap();
    (temp, registry, service, request)
}

fn snapshot(service: &TaskService) -> Value {
    let mut state = service
        .dispatch(json!({"action":"chat_tool_state"}))
        .unwrap();
    assert_eq!(state["access"], json!({}));
    state["connection"].take()
}

fn poll(service: &TaskService, job: &Value) -> Value {
    let start = Instant::now();
    loop {
        let check = snapshot(service);
        assert_eq!(check["job_id"], job["job_id"]);
        for field in [
            "can_execute",
            "automatic",
            "verified_reply",
            "external_submitted",
            "sandboxed",
        ] {
            assert_eq!(check[field], false);
        }
        assert_eq!(check["max_calls"], 0);
        assert_eq!(check["billing"], "unknown");
        assert_eq!(check["cost"], Value::Null);
        assert!(check.get("sessionId").is_none());
        if !matches!(check["state"].as_str(), Some("checking" | "running")) {
            return check;
        }
        assert!(check["seal"].is_null());
        assert!(start.elapsed() < Duration::from_secs(125));
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn connection_checks_are_a_separate_closed_action() {
    let (_temp, _registry, svc, request) = setup("codex", "closed");
    assert!(svc.dispatch(request).is_err());
    for id in ["dsh", "not-a-cli", "hermes", "..", "deepseek"] {
        assert!(svc
            .dispatch(json!({"action":"preview_cli_connection","id":id,"sha256":"0".repeat(64)}))
            .is_err());
    }
    assert!(svc
        .dispatch(
            json!({"action":"confirm_cli_connection","job_id":"unknown","approved":true,"seal":"x"})
        )
        .is_err());
    assert!(svc
        .dispatch(json!({"action":"cancel_cli_connection","job_id":"unknown"}))
        .is_err());
    assert!(snapshot(&svc).is_null());
    svc.shutdown();
}

fn check_installed(id: &str) {
    let (_temp, mut registry, svc, request) = setup(id, "live");
    assert_eq!(
        svc.dispatch(json!({"action":"describe_chat_tool","id":id}))
            .unwrap()["supports_connection_check"],
        true
    );
    let mut attack = request.clone();
    attack["prompt"] = json!("PRIVATE");
    assert!(svc.dispatch(attack).is_err());
    let intent = svc
        .panel_intent(&format!("连接 {id} CLI"))
        .unwrap()
        .for_turn("connect")
        .with_handoff_rules(false, "");
    let meapet_agent::chat_tools::Step::Review(reply) = svc.begin_chat_tool(intent).unwrap() else {
        panic!("expected a request to verify an installed connector")
    };
    assert!(!reply.schedules_work());
    reply.delivered();
    let p = svc.dispatch(json!({"action":"chat_tool_state"})).unwrap()["proposal"].take();
    assert_eq!(p["step"], "connect");
    assert_eq!(p["request_kind"], "connection");
    assert_eq!(p["sha256"], request["sha256"]);
    assert!(snapshot(&svc).is_null());
    let allow = json!({"action":"allow_chat_request","id":id,"sha256":p["sha256"],"token":p["token"],"approved":true});
    let job = svc.dispatch(allow.clone()).unwrap();
    assert_eq!(job["turn_id"], "connect");
    assert!(svc.dispatch(allow).is_err());
    let review = poll(&svc, &job);
    assert_eq!(
        review["state"], "confirm_cli_connection",
        "{id} {:?}",
        review["state"]
    );
    if id == "claude-code" {
        assert_eq!(review["methods"], json!(["--version"]));
        assert_eq!(review["protocol"], "claude_print");
    } else {
        assert_eq!(review["methods"], json!(["initialize", "session/new"]));
    }
    assert_eq!(
        review["installation"]["program"]["sha256"]
            .as_str()
            .unwrap()
            .len(),
        64
    );
    assert!(svc.dispatch(request.clone()).is_err());
    let accept = |v: &Value| json!({"action":"confirm_cli_connection","job_id":v["job_id"],"seal":v["seal"],"approved":true});
    let mut wrong = accept(&review);
    wrong["seal"] = json!("wrong");
    assert!(svc.dispatch(wrong).is_err());
    for field in [
        "prompt",
        "args",
        "program",
        "cwd",
        "url",
        "user",
        "env",
        "session",
        "model",
        "allow_paid",
    ] {
        let mut extra = accept(&review);
        extra[field] = json!("PRIVATE");
        assert!(svc.dispatch(extra).is_err());
    }
    registry.set_enabled(id, false).unwrap();
    assert!(svc.dispatch(accept(&review)).is_err());
    assert!(snapshot(&svc).is_null());
    registry
        .approve_cli(id, request["sha256"].as_str().unwrap())
        .unwrap();
    let preview = poll(&svc, &svc.dispatch(request.clone()).unwrap());
    let mut denied = accept(&preview);
    denied["approved"] = json!(false);
    assert_eq!(svc.dispatch(denied).unwrap()["state"], "cancelled");
    assert!(svc.dispatch(accept(&preview)).is_err());
    let final_preview = poll(&svc, &svc.dispatch(request.clone()).unwrap());
    assert!(svc.dispatch(accept(&preview)).is_err());
    let running = svc.dispatch(accept(&final_preview)).unwrap();
    assert!(svc.dispatch(accept(&final_preview)).is_err());
    assert!(running["seal"].is_null());
    assert!(running["installation"].is_null());
    let result = poll(&svc, &running);
    println!(
        "{} {} {} initialized={} session={} rpc={}",
        id,
        result["stage"],
        result["state"],
        result["initialized"],
        result["session"],
        result["rpc_code"]
    );
    assert_eq!(result["initialized"], id != "claude-code");
    match id {
        "claude-code" => {
            assert_eq!(result["state"], "cli_ready");
            assert_eq!(result["session"], false);
            assert_eq!(result["supports_local_handoff"], true);
            assert!(result["program_version"].is_string());
            println!("native Claude Code version {}", result["program_version"]);
        }
        "antigravity" | "workbuddy" => {
            assert_eq!(result["state"], "authentication_required");
            assert_eq!(result["rpc_code"], -32000);
            assert_eq!(result["session"], false);
        }
        _ => {
            assert_eq!(result["state"], "session_ready");
            assert_eq!(result["session"], true);
        }
    }
    assert!(svc.dispatch(json!({"action":"preview_cli_automation","id":id,"sha256":request["sha256"],"purpose":"review","max_calls":1,"minutes":1,"max_bytes":128})).is_err());
    let audit = svc
        .dispatch(json!({"action":"chat_tool_audit"}))
        .unwrap()
        .to_string();
    for forbidden in ["PRIVATE", "sessionId", "seal", "installation", "Users"] {
        assert!(!audit.contains(forbidden))
    }
    svc.revoke_adapter(id);
    assert!(snapshot(&svc).is_null());
    svc.shutdown();
}

#[test]
#[ignore = "requires locally installed native Claude Code"]
fn installed_claude_code() {
    check_installed("claude-code")
}

#[test]
#[ignore = "requires locally installed DeepSeek Harness"]
fn installed_deepseek() {
    check_installed("deepseek")
}

#[test]
#[ignore = "requires locally installed Hermes Bundled"]
fn installed_hermes() {
    check_installed("hermes")
}

#[test]
#[ignore = "requires locally installed WorkBuddy and its Node runtime"]
fn installed_workbuddy() {
    check_installed("workbuddy")
}

#[test]
#[ignore = "requires locally installed Antigravity CLI"]
fn installed_antigravity() {
    check_installed("antigravity")
}

fn wait_result(service: &TaskService, job: &Value) -> Value {
    let start = Instant::now();
    loop {
        let value = service
            .dispatch(json!({"action":"status","job_id":job["job_id"]}))
            .unwrap();
        if value["state"] != "running" {
            return value;
        }
        assert!(start.elapsed() < Duration::from_secs(310));
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn handoff(id: &str) {
    use meapet_agent::task_service::LocalWorkflowServer;
    let model =
        std::env::var("MEAPET_TEST_LOCAL_MODEL").expect("specify an installed Ollama model");
    let (temp, _registry, svc, request) = setup(id, "handoff");
    let check = poll(&svc, &svc.dispatch(request).unwrap());
    let checked=poll(&svc,&svc.dispatch(json!({"action":"confirm_cli_connection","job_id":check["job_id"],"seal":check["seal"],"approved":true})).unwrap());
    assert_eq!(
        checked["state"],
        if id == "claude-code" {
            "cli_ready"
        } else {
            "session_ready"
        }
    );
    let (contract, input, expected, fresh, next) = if id == "deepseek" {
        (
            "sorted_unique",
            json!("z\nbeta\nz\na"),
            json!("a\nbeta\nz"),
            json!("梨\n杏\n杏\nA"),
            json!("A\n杏\n梨"),
        )
    } else {
        (
            "double",
            json!(170041),
            json!(340082),
            json!(-901),
            json!(-1802),
        )
    };
    let req = json!({"action":"preview_author","route":{"kind":"adapter","id":id},"contract":contract,
        "input":input,"allow_rhai":false});
    let submit = |req| {
        svc.dispatch_cli_handoff(
            req,
            "test",
            LocalWorkflowServer::Ollama,
            model.clone(),
            true,
        )
    };
    let draft = svc.dispatch(req.clone()).unwrap();
    assert_eq!(draft["route"]["mode"], "manual");
    let convert = json!({"action":"preview_cli_handoff","model_id":"test","seal":draft["seal"],"connection_job_id":checked["job_id"]});
    let mut stale = convert.clone();
    stale["connection_job_id"] = json!("older");
    assert!(submit(stale).is_err());
    for field in [
        "allow_paid",
        "input",
        "url",
        "program",
        "allow_rhai",
        "model",
    ] {
        let mut bad = convert.clone();
        bad[field] = json!(true);
        assert!(submit(bad).is_err());
    }
    assert!(svc.dispatch(convert.clone()).is_err());
    let hand = submit(convert.clone()).unwrap();
    assert!(submit(convert).is_err());
    assert_eq!(hand["state"], "confirm_cli_handoff");
    assert_eq!(draft["prompt"], hand["prompt"]);
    assert_eq!(hand["route"]["max_calls"], 1);
    assert_eq!(hand["route"]["input_sent"], false);
    assert_eq!(hand["route"]["vendor_billing"], "unknown");
    assert_eq!(hand["route"]["connection_job_id"], checked["job_id"]);
    assert_eq!(hand["route"]["repair"], false);
    let review =
        svc.dispatch(json!({"action":"chat_tool_state"})).unwrap()["pending_review"].take();
    assert_eq!(review["kind"], "cli_handoff");
    assert_eq!(review["review_id"], hand["review_id"]);
    assert_ne!(review["review_id"], draft["review_id"]);
    assert_ne!(hand["seal"], draft["seal"]);
    assert!(!hand
        .to_string()
        .contains(if id == "deepseek" { "beta" } else { "170041" }));
    let confirm = json!({"action":"confirm_cli_handoff","model_id":"test","seal":hand["seal"],"input":input,"approved":true});
    for (key, val) in [
        ("model_id", json!("other")),
        ("seal", hand["review_id"].clone()),
        ("reply", json!("fake")),
        ("allow_paid", json!(true)),
        ("handoff", json!(true)),
    ] {
        let mut bad = confirm.clone();
        bad[key] = val;
        assert!(submit(bad).is_err());
    }
    assert!(svc.dispatch(confirm.clone()).is_err());
    assert!(svc
        .dispatch(
            json!({"action":"confirm_author","seal":draft["seal"],"input":input,"approved":true})
        )
        .is_err());
    let task = submit(confirm.clone()).unwrap();
    assert!(submit(confirm).is_err());
    let result = wait_result(&svc, &task);
    assert_eq!(
        result["verified"], true,
        "{} {}",
        result["state"], result["message"]
    );
    assert_eq!(result["output"], expected);
    assert_eq!(result["generator"], id);
    assert_eq!(result["generation_calls"], 1);
    assert_eq!(result["report"]["skipped"], 0);
    let status = svc.dispatch(json!({"action":"chat_tool_state"})).unwrap();
    let job = &status["skill_job"];
    assert_eq!(job["external_submitted"], true);
    assert_eq!(job["input_sent"], false);
    assert_eq!(
        job["transport"],
        if id == "claude-code" {
            "claude_print"
        } else {
            "acp"
        }
    );
    assert_eq!(job["local_requests"], 1);
    assert_eq!(job["vendor_billing"], "unknown");
    assert_eq!(job["billing"], "local");
    assert_eq!(job["max_calls"], 1);
    assert_eq!(job["sandboxed"], false);
    assert_eq!(job.get("network"), Some(&Value::Null));
    for field in [
        "external_submitted",
        "input_sent",
        "transport",
        "local_requests",
        "max_calls",
        "billing",
        "vendor_billing",
        "network",
        "sandboxed",
    ] {
        assert_eq!(result.get(field), job.get(field), "{field}");
    }
    assert!(status["pending_review"].is_null());
    svc.dispatch(json!({"action":"decide","decision":"install","job_id":result["job_id"],"seal":result["seal"],"accepted":true})).unwrap();
    svc.shutdown();
    drop(svc);
    // No active adapter, prior engine, access grant or live CLI session.
    _registry.set_enabled(id, false).unwrap();
    let worker = PathBuf::from(std::env::var_os("MEAPET_TEST_SKILL_WORKER").unwrap());
    let next_service = TaskService::start(&temp.0, &worker, active_cli).unwrap();
    let reused = next_service.dispatch(req).unwrap();
    assert_eq!(reused["state"], "reuse");
    let next_job = next_service
        .dispatch(
            json!({"action":"start","source":{"kind":"installed","id":reused["id"]},
        "input":fresh,"read_once":true,"preview_once":true}),
        )
        .unwrap();
    let applied = wait_result(&next_service, &next_job);
    assert!(applied["generator"].is_null());
    assert_eq!(applied["output"], next);
    println!(
        "{id} {model} {contract} calls={} checks={} initial={} after_restart={} generator=null",
        result["generation_calls"], result["report"]["passed"], result["output"], applied["output"]
    );
    next_service.shutdown();
}

#[test]
#[ignore = "real Claude Code + opt-in local Ollama and worker"]
fn handoff_claude_code() {
    handoff("claude-code")
}

#[test]
#[ignore = "real DeepSeek Harness + opt-in local Ollama and worker"]
fn handoff_deepseek() {
    handoff("deepseek")
}

#[test]
#[ignore = "real Hermes + opt-in local Ollama and worker"]
fn handoff_hermes() {
    handoff("hermes")
}
