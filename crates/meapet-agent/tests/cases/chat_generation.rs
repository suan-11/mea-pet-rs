use super::*;
use meapet_agent::chat_tools::{GenerationOffer, Step, ToolReply};
use meapet_direct::LocalWorkflowServer;

const REQUEST: &str = "帮我用本机模型生成整数翻倍技能\n170041";

fn next(svc: &TaskService, text: &str) -> Step {
    let intent = svc.panel_intent(text).unwrap().for_turn("owner-turn");
    svc.begin_chat_tool(intent).unwrap()
}

fn offer(svc: &TaskService, text: &str) -> GenerationOffer {
    let Step::Generate(g) = next(svc, text) else {
        panic!("expected local generation")
    };
    g
}

fn finish(svc: &TaskService, g: GenerationOffer) -> Result<ToolReply, String> {
    svc.finish_generation(g, LocalWorkflowServer::Ollama, "qwen3.5:4b".into(), false)
}

fn card(svc: &TaskService, text: &str) -> Value {
    let reply = finish(svc, offer(svc, text)).unwrap();
    assert!(!reply.schedules_work());
    assert!(chat_state(svc)["proposal"].is_null());
    reply.delivered();
    let p = chat_state(svc)["proposal"].take();
    assert_eq!(p["turn_id"], "owner-turn");
    assert_eq!(p["kind"], "generate");
    assert_eq!(p["contract"], "double");
    assert_eq!(p["route"]["mode"], "ollama");
    assert_eq!(p["route"]["allow_load"], false);
    assert_eq!(p["route"]["input_sent"], false);
    assert_eq!(p["route"]["max_calls"], 2);
    assert_eq!(p["external_submitted"], false);
    assert_eq!(p["allow_rhai"], false);
    assert!(!p.to_string().contains("170041"));
    p
}

fn preview(p: &Value, body: &str) -> Value {
    json!({"action":"preview_chat_proposal","token":p["token"],"input":body})
}

#[test]
fn adapter_chat_input_uses_the_same_number_parser_as_local_generation() {
    let tmp = Temp::new("text-adapter");
    let svc = tmp.service(Path::new("never-run"));
    allow_chat(&tmp, &svc, "codex", "session", true);
    let offer = || {
        let Step::Choose(o) = next(&svc, "用 Codex CLI 帮我生成整数翻倍技能") else {
            panic!("expected adapter")
        };
        svc.finish_chat_tool(o, "codex").unwrap().delivered();
        chat_state(&svc)["proposal"].take()
    };
    assert!(svc.dispatch(preview(&offer(), "3.14")).is_err());
    let p = offer();
    let r = svc.dispatch(preview(&p, " 170041")).unwrap();
    assert_eq!(r["input_format"], "body_text");
    assert!(!r.to_string().contains("170041"));
    assert!(svc
        .dispatch(json!({"action":"confirm_author","seal":r["seal"],
        "input":"170041","approved":true,"reply":"{}"}))
        .is_err());
    assert!(svc.dispatch(json!({"action":"list"})).unwrap()["current"].is_null());
}

#[test]
fn lost_author_preview_does_not_leak_seal_or_block_future_work() {
    let tmp = Temp::new("lost-author");
    let svc = tmp.service(Path::new("never-run"));
    let p = card(&svc, REQUEST);
    let a = svc.dispatch(preview(&p, "170041")).unwrap();
    let state = chat_state(&svc);
    assert_eq!(state["pending_review"]["kind"], "author");
    assert_eq!(state["pending_review"]["review_id"], a["review_id"]);
    assert!(!state.to_string().contains("170041"));
    assert!(!state.to_string().contains(a["seal"].as_str().unwrap()));
    assert!(svc
        .dispatch(json!({"action":"discard_chat_review","review_id":"stale"}))
        .is_err());
    let clear = json!({"action":"discard_chat_review","review_id":a["review_id"]});
    svc.dispatch(clear.clone()).unwrap();
    assert!(svc.dispatch(clear).is_err());
    assert!(chat_state(&svc)["pending_review"].is_null());
    assert!(svc
        .dispatch(
            json!({"action":"confirm_author","approved":true,"input":"170041","seal":a["seal"]})
        )
        .is_err());
    assert_ne!(p["token"], card(&svc, REQUEST)["token"]);
}

#[test]
fn no_material_to_planner_or_prompt_and_no_auto_execution() {
    let tmp = Temp::new("local-author");
    let svc = tmp.service(Path::new("never-run"));
    allow_chat(&tmp, &svc, "codex", "once", true);
    let access = chat_state(&svc)["access"].take();
    assert!(matches!(
        next(&svc, "帮我用本机生成整数翻倍\nnot a number"),
        Step::Reply(_)
    ));
    drop(finish(&svc, offer(&svc, REQUEST)).unwrap());
    assert!(chat_state(&svc)["proposal"].is_null());
    let p = card(&svc, REQUEST);
    assert_eq!(p["input_bound"], true);
    assert!(svc.dispatch(preview(&p, "170042")).is_err());
    assert!(svc.dispatch(preview(&p, "170041")).is_err());
    let p = card(&svc, REQUEST);
    let r = svc.dispatch(preview(&p, "170041")).unwrap();
    assert_eq!(r["state"], "confirm_author");
    assert_eq!(r["turn_id"], p["turn_id"]);
    assert!(r["expires_in_ms"].as_u64().unwrap() <= p["expires_in_ms"].as_u64().unwrap());
    assert!(svc.dispatch(json!({"action":"drop_author"})).is_err());
    assert!(svc
        .dispatch(request(json!({"kind":"adapter","id":"codex"})))
        .is_err());
    assert_eq!(r["route"], p["route"]);
    assert_eq!(r["input_format"], "body_text");
    assert!(!r.to_string().contains("170041"));
    assert!(svc.dispatch(preview(&p, "170041")).is_err());
    let confirm =
        |input| json!({"action":"confirm_author","approved":true,"input":input,"seal":r["seal"]});
    assert!(svc.dispatch(confirm("170042")).is_err());
    assert!(svc.dispatch(confirm("170041")).is_err());
    assert_eq!(chat_state(&svc)["access"], access);
    assert!(svc.dispatch(json!({"action":"list"})).unwrap()["current"].is_null());
    assert!(!svc
        .dispatch(json!({"action":"chat_tool_audit"}))
        .unwrap()
        .to_string()
        .contains("170041"));
}

#[test]
fn generation_cannot_be_injected_or_survive_access_reset() {
    let tmp = Temp::new("author-reset");
    let svc = tmp.service(Path::new("never-run"));
    let text = "帮我生成整数翻倍技能";
    assert!(svc
        .dispatch(request(json!({"kind":"chat_model","model":"qwen3.5:4b"})))
        .is_err());
    let g = offer(&svc, text);
    svc.clear_chat_access();
    assert!(finish(&svc, g).is_err());
    let p = card(&svc, text);
    assert_eq!(p["input_bound"], false);
    let r = svc.dispatch(preview(&p, "170041")).unwrap();
    assert!(matches!(next(&svc, text), Step::Reply(_)));
    svc.clear_chat_access();
    assert!(svc
        .dispatch(
            json!({"action":"confirm_author","approved":true,"input":"170041","seal":r["seal"]})
        )
        .is_err());
    let g = offer(&svc, text);
    assert!(svc
        .finish_generation(g, LocalWorkflowServer::Strata, "cloud-model".into(), true)
        .is_err());
    assert!(!matches!(
        next(&svc, "请用 Claude CLI 帮我生成整数翻倍技能"),
        Step::Generate(_)
    ));
    assert!(svc.dispatch(json!({"action":"list"})).unwrap()["current"].is_null());
}

#[test]
#[ignore = "requires the separately built isolated worker"]
fn revoking_the_author_discards_an_uninstalled_chat_result_only() {
    revoke_result(false);
    revoke_result(true);
}

fn revoke_result(replaced: bool) {
    let tmp = Temp::new(if replaced {
        "swap-author"
    } else {
        "revoke-author"
    });
    let svc = tmp.service(&harness());
    allow_chat(&tmp, &svc, "codex", "session", true);
    let Step::Choose(o) = next(&svc, "用 Codex CLI 帮我生成整数翻倍技能") else {
        panic!("expected the named adapter")
    };
    svc.finish_chat_tool(o, "codex").unwrap().delivered();
    let p = chat_state(&svc)["proposal"].take();
    let preview = svc
        .dispatch(json!({"action":"preview_chat_proposal","input":170041,"token":p["token"]}))
        .unwrap();
    for card in [&p, &preview["route"]] {
        assert_eq!(card["mode"], "manual");
        assert_eq!(card["billing"], "unknown");
        assert_eq!(card["can_execute"], false);
        assert_eq!(card["max_calls"], 0);
        assert!(card["cost"].is_null());
        assert_eq!(card["requires_reply"], true);
    }
    let mut req = approval(&preview);
    req["reply"] = json!(
        r#"{"steps":[{"id":"s1","op":"integer.scale.v1","from":["input"],"value":2}],"tests":[{"input":2,"expect":4}]}"#
    );
    let job = svc.dispatch(req).unwrap();
    let card = wait(&svc, job.clone());
    assert_eq!(card["verified"], true);
    assert_eq!(card["installable"], true);
    svc.revoke_adapter("other");
    let view = chat_state(&svc)["skill_job"].take();
    assert_eq!(view["job_id"], job["job_id"]);
    assert_eq!(view["turn_id"], "owner-turn");
    assert_eq!(view["adapter"], "codex");
    assert_eq!(view["state"], "review");
    for key in ["source", "output", "seal", "input", "prompt"] {
        assert!(view.get(key).is_none());
    }
    if replaced {
        // No state poll between an independent file update and installation.
        fs::write(tmp.0.join("changed"), []).unwrap();
    } else {
        svc.revoke_adapter("codex");
    }
    assert!(svc
        .dispatch(json!({"action":"decide","decision":"install",
        "job_id":job["job_id"],"seal":card["seal"],"accepted":true}))
        .is_err());
    assert!(chat_state(&svc)["skill_job"].is_null());
    assert_eq!(wait(&svc, job)["state"], "cancelled");
    assert!(svc.dispatch(json!({"action":"list"})).unwrap()["current"].is_null());
}
