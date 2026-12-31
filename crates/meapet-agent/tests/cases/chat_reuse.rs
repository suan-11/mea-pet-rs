use super::*;
use meapet_agent::chat_tools::{Step, ToolReply};

fn offer(svc: &TaskService, line: &str, body: &str) -> ToolReply {
    let raw = format!("{line}\n{body}");
    let intent = svc.panel_intent(&raw).unwrap().for_turn("owner-1");
    assert!(!intent.timeline_text(raw).contains(body));
    let Step::Review(reply) = svc.begin_chat_tool(intent).unwrap() else {
        panic!("local skill must not enter the adapter selector");
    };
    assert!(!reply.schedules_work());
    assert!(reply.text.contains("本地能力"));
    assert!(chat_state(svc)["proposal"].is_null());
    reply
}

fn card(svc: &TaskService, line: &str, body: &str) -> Value {
    offer(svc, line, body).delivered();
    let p = chat_state(svc)["proposal"].take();
    assert_eq!(p["kind"], "reuse");
    assert_eq!(p["turn_id"], "owner-1");
    assert_eq!(p["mode"], "local");
    assert_eq!(p["input_format"], "body_text");
    assert_eq!(p["input_bound"], true);
    assert_eq!(p["skill"]["model_calls"], 0);
    assert_eq!(p["external_submitted"], false);
    assert_eq!(p["skill"]["network"], false);
    assert_eq!(p["skill"]["installable"], false);
    assert!(p["skill"]["sha256"].is_string());
    assert!(p["adapter"].is_null());
    assert!(p["input"].is_null());
    assert!(p["seal"].is_null());
    p
}

fn preview(p: &Value, body: &str) -> Value {
    json!({"action":"preview_chat_proposal","token":p["token"],"input":body})
}
fn confirm(r: &Value, body: &str) -> Value {
    json!({"action":"confirm_chat_reuse","seal":r["seal"],"approved":true,"input":body})
}
fn idle(svc: &TaskService) {
    assert!(svc.dispatch(json!({"action":"list"})).unwrap()["current"].is_null());
}

#[test]
fn cancelled_replayed_and_mismatched_input_cannot_start_or_spend_cli_grants() {
    let tmp = Temp::new("reuse-guard");
    let svc = tmp.service(Path::new("never-run"));
    allow_chat(&tmp, &svc, "codex", "once", true);
    let body = "  only-local-material-1739\n  only-local-material-1739";
    drop(offer(&svc, "帮我逐行去重", body));
    assert!(chat_state(&svc)["proposal"].is_null());
    let p = card(&svc, "帮我逐行去重", body);
    assert!(!chat_state(&svc).to_string().contains("only-local-material"));
    assert!(svc
        .dispatch(confirm(&json!({"seal":p["token"]}), body))
        .is_err());
    assert!(svc.dispatch(preview(&p, body.trim())).is_err());
    assert!(chat_state(&svc)["proposal"].is_null());
    let p = card(&svc, "逐行去重", body);
    let r = svc.dispatch(preview(&p, body)).unwrap();
    assert_eq!(r["state"], "confirm_reuse");
    assert_eq!(r["input_format"], p["input_format"]);
    assert_eq!(r["input_bound"], p["input_bound"]);
    assert_eq!(r["route"], p["route"]);
    assert_eq!(p["route"]["billing"], "isolated");
    assert_eq!(p["route"]["cost"], 0);
    assert_eq!(p["route"]["max_calls"], 0);
    assert_eq!(p["route"]["network"], false);
    assert_eq!(p["route"]["requires_reply"], false);
    assert_ne!(r["seal"], p["token"]);
    assert_eq!(r["skill"], p["skill"]);
    assert!(!r.to_string().contains("only-local-material"));
    assert!(!chat_state(&svc)
        .to_string()
        .contains(r["seal"].as_str().unwrap()));
    assert!(svc.dispatch(confirm(&r, "other")).is_err());
    assert!(svc.dispatch(confirm(&r, body)).is_err());
    let p = card(&svc, "帮我逐行去重", body);
    let r = svc.dispatch(preview(&p, body)).unwrap();
    let newer = svc.dispatch(preview(&p, body)).unwrap();
    assert!(svc.dispatch(confirm(&r, body)).is_err());
    assert_eq!(chat_state(&svc)["proposal"]["token"], p["token"]);
    let mut injected = confirm(&newer, body);
    injected["source"] = json!({"kind":"package"});
    assert!(svc.dispatch(injected).is_err());
    assert!(matches!(chat_step(&svc,"帮我求和\n1,2,3"),Step::Reply(t) if t.contains("待审核")));
    svc.dispatch(json!({"action":"discard_chat_proposal","token":p["token"]}))
        .unwrap();
    assert!(svc.dispatch(confirm(&newer, body)).is_err());
    for s in ["帮我求和\n1,2,foo", "把这些整数求和\n1,2,3,"] {
        assert!(matches!(chat_step(&svc, s), Step::Reply(t) if t.contains("没有调用")));
    }
    assert_eq!(chat_state(&svc)["access"]["codex"]["scope"], "once");
    assert!(!svc
        .dispatch(json!({"action":"chat_tool_audit"}))
        .unwrap()
        .to_string()
        .contains("only-local-material"));
    let p = card(&svc, "逐行去重", body);
    let r = svc.dispatch(preview(&p, body)).unwrap();
    svc.clear_chat_access();
    assert!(svc.dispatch(confirm(&r, body)).is_err());
    idle(&svc);
}

#[test]
#[ignore = "requires separately built skill worker"]
fn run_builtin_and_parameterized_installed_skill_then_block_archived_version() {
    let tmp = Temp::new("reuse-local");
    let svc = tmp.service(&harness());
    let run = |line: &str, body: &str, want: Value| {
        let p = card(&svc, line, body);
        let r = svc.dispatch(preview(&p, body)).unwrap();
        idle(&svc);
        let start = svc.dispatch(confirm(&r, body)).unwrap();
        assert_eq!(start["mode"], "local");
        assert_eq!(start["turn_id"], "owner-1");
        assert!(svc.dispatch(confirm(&r, body)).is_err());
        let verdict = wait(&svc, start);
        assert_eq!(verdict["verified"], true, "{verdict}");
        assert_eq!(verdict["output"], want);
        assert_eq!(verdict["installable"], false);
        assert_eq!(verdict["skill"]["sha256"], p["skill"]["effective_sha256"]);
        assert!(verdict["generator"].is_null());
        svc.dispatch(json!({"action":"decide","job_id":verdict["job_id"],"seal":verdict["seal"],"decision":"once","accepted":true})).unwrap();
        p
    };
    let item = run("求和", "203，-9\n6", json!(200));
    assert_eq!(item["skill"]["builtin"], true);
    complete(&svc, json!({"kind":"adapter","id":"codex"}), true);
    allow_chat(&tmp, &svc, "codex", "once", true);
    let item = run("帮我把整数乘以 -3", "179", json!(-537));
    assert_eq!(item["skill"]["factor"], -3);
    assert_ne!(item["skill"]["sha256"], item["skill"]["effective_sha256"]);
    let p = card(&svc, "帮我翻倍", "237");
    assert_eq!(p["skill"]["sha256"], item["skill"]["sha256"]);
    let review = svc.dispatch(preview(&p, "237")).unwrap();
    svc.dispatch(json!({"action":"archive","id":p["skill"]["id"]}))
        .unwrap();
    assert!(svc.dispatch(confirm(&review, "237")).is_err());
    assert!(matches!(chat_step(&svc,"帮我翻倍\n237"), Step::Reply(t) if t.contains("归档")));
    assert_eq!(chat_state(&svc)["access"]["codex"]["scope"], "once");
    assert!(chat_state(&svc)["proposal"].is_null());
    idle(&svc);
}
