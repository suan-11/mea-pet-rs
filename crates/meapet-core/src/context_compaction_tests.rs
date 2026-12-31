//! No installed servers, provider credentials, real history or visible windows.
use super::*;
use crate::{RuntimeEvent, RuntimeOptions};
use axum::{
    http::StatusCode,
    response::IntoResponse,
    routing::{get, post},
    Json, Router,
};
use meapet_config::router::Billing;
use std::sync::Mutex;
use std::time::Duration;
use tokio::{
    net::TcpListener,
    time::{sleep, timeout},
};
const NOTE: &str = "用户已改为灰色。禁止联网。待确认工具，材料引用 DOC-37。";
const WINDOW: usize = 2048;
const SSE:&str=concat!(
    "data: {\"choices\":[{\"delta\":{\"content\":\"<MEAPET_SEGMENT><DISPLAY>已续接</DISPLAY>\"}}]}\n\n",
    "data: {\"choices\":[{\"delta\":{\"content\":\"<META>{\\\"voice_text\\\":\\\"已续接\\\",\\\"voice_language\\\":\\\"zh-CN\\\",\\\"mood\\\":\\\"happy\\\",\\\"tts_style\\\":\\\"\\\"}</META></MEAPET_SEGMENT><MEAPET_DONE />\"}}]}\n\n",
    "data: [DONE]\n\n"
);

struct Harness {
    rt: Arc<AppRuntime>,
    calls: Arc<Mutex<Vec<Value>>>,
}

impl Harness {
    async fn new(mode: &'static str) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let model = format!("fixture-{}", listener.local_addr().unwrap().port());
        let calls = Arc::new(Mutex::new(vec![]));
        let log = Arc::clone(&calls);
        let id = model.clone();
        let window = if mode == "visual" { 8192 } else { WINDOW };
        let app=Router::new()
            .route("/v1/models",get(move ||async move{
                Json(json!({"data":[{"id":id,"owned_by":"strata","status":{"value":"loaded"},"context_length":window}]}))
            }))
            .route("/v1/chat/completions",post(move|Json(req):Json<Value>|{
                let log=log.clone();
                async move {
                    let count={let mut all=log.lock().unwrap();all.push(req.clone());all.len()};
                    if req["stream"]==true {
                        return (StatusCode::OK,[("content-type","text/event-stream")],SSE).into_response()
                    }
                    if mode=="wait" { sleep(Duration::from_secs(20)).await; }
                    if mode=="fail" && count==2 {return (StatusCode::SERVICE_UNAVAILABLE,"TEST_SECRET").into_response();}
                    let note=match mode{"empty"=>"","thinking"=>"<think>secret</think>",_=>NOTE};
                    Json(json!({"choices":[{"message":{"content":note}}]})).into_response()
                }
            }));
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let rt = AppRuntime::start(RuntimeOptions::headless_in_memory())
            .await
            .unwrap();
        let mut cfg = rt.config_snapshot();
        cfg.tts.enabled = false;
        cfg.memory.enabled = true;
        cfg.memory.embedding.enabled = false;
        cfg.memory.sleep_consolidation.enabled = false;
        cfg.llm.mode = "direct".into();
        cfg.llm.direct.max_tokens = 256;
        let mut m = cfg.model_router.models.remove(1);
        m.id = "compact-loopback-fixture".into();
        m.model = model;
        // The live limit, not the larger configured value, must control all calls.
        m.context_window = 32768;
        m.uses = vec![ModelUse::Chat];
        if mode == "visual" {
            m.uses.push(ModelUse::Vision);
        }
        cfg.model_router.models = vec![m];
        rt.reload_config(cfg).await.unwrap();
        Self { rt, calls }
    }

    fn pair(&self, q: &str, a: &str) {
        self.rt.memory.add_chat("user", q, "neutral").unwrap();
        self.rt.memory.add_chat("mea", a, "neutral").unwrap();
    }

    fn long(&self) {
        self.pair(
            &format!("先前约束：禁止联网。{}", "原始资料🐾".repeat(240)),
            "先用红色？",
        );
        self.pair("更正，使用灰色。工具待审核，材料引用 DOC-37。", "不执行。");
        self.pair("latest-user", "latest-assistant");
    }

    fn calls(&self) -> Vec<Value> {
        self.calls.lock().unwrap().clone()
    }

    async fn wait_for_call(&self) {
        timeout(Duration::from_secs(5), async {
            while self.calls.lock().unwrap().is_empty() {
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
    }

    async fn chat(&self, q: &str) -> Result<(), String> {
        self.scoped_chat(q, MemoryScope::Owner, vec![]).await
    }

    async fn scoped_chat(
        &self,
        q: &str,
        scope: MemoryScope,
        files: Vec<crate::ChatAttachment>,
    ) -> Result<(), String> {
        let mut rx = self.rt.subscribe();
        let id = self
            .rt
            .submit_chat_scoped(q, "test", files, None, scope)
            .unwrap();
        timeout(Duration::from_secs(5), async {
            loop {
                let e = rx.recv().await.unwrap();
                assert!(!serde_json::to_string(&e).unwrap().contains("DOC-37"));
                match e {
                    RuntimeEvent::TurnFinished { turn_id, .. } if turn_id == id => return Ok(()),
                    RuntimeEvent::TurnFailed {
                        turn_id,
                        safe_message,
                        ..
                    } if turn_id == id => return Err(safe_message),
                    RuntimeEvent::TurnCancelled { turn_id } if turn_id == id => {
                        return Err("cancelled".into())
                    }
                    _ => {}
                }
            }
        })
        .await
        .unwrap()
    }

    async fn start(&self) -> Value {
        self.rt
            .route_control(json!({"action":"compact"}))
            .await
            .unwrap()
    }
    async fn done(&self, id: &Value) -> Value {
        timeout(Duration::from_secs(5), async {
            loop {
                let status = self
                    .rt
                    .route_control(json!({"action":"compact_status","job_id":id}))
                    .await
                    .unwrap();
                assert!(!status.to_string().contains(NOTE));
                if status["state"] != "running" {
                    return status;
                }
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap()
    }
}

#[tokio::test]
async fn visual_followup_uses_only_adjacent_owner_text_and_never_resends_pixels() {
    let h = Harness::new("visual").await;
    let photo = || {
        vec![crate::attachments::encode_chat_image(
            "private-label.png".into(),
            "image/png".into(),
            b"test-pixels-only",
        )]
    };
    let note = "上一轮请求确实附有图片";
    h.scoped_chat("", MemoryScope::Owner, photo())
        .await
        .unwrap();
    h.scoped_chat("另一个范围", MemoryScope::OneBotUser("7".into()), vec![])
        .await
        .unwrap();
    h.chat("刚才你怎么描述的？").await.unwrap();
    h.chat("再继续").await.unwrap();
    let calls = h.calls();
    assert_eq!(calls.len(), 4);
    let caption = "请查看我附带的文件或图片。";
    assert!(calls[0].to_string().contains("data:image/png;base64,"));
    assert!(calls[0].to_string().contains("本轮附有图片"));
    assert!(!calls[1].to_string().contains(caption));
    assert!(calls[2].to_string().contains(caption));
    for (i, call) in calls.iter().enumerate().skip(1) {
        let raw = call.to_string();
        assert_eq!(raw.contains(note), i == 2);
        assert!(!raw.contains("image_url") && !raw.contains("private-label.png"));
    }
    // Even an identical pair of strings in two different rows is not proof
    // those rows refer to media. Reusing a text fingerprint would be unsafe.
    h.scoped_chat("再看一张", MemoryScope::Owner, photo())
        .await
        .unwrap();
    h.pair("再看一张", "已续接");
    h.chat("下一句").await.unwrap();
    assert!(!h.calls().last().unwrap().to_string().contains(note));
    h.rt.shutdown().await;
}

#[tokio::test]
async fn visual_followup_never_marks_text_only_history_or_disabled_memory() {
    let h = Harness::new("visual").await;
    h.chat("这里有一张图片").await.unwrap();
    h.chat("刚才那张呢？").await.unwrap();
    let mut cfg = h.rt.config_snapshot();
    cfg.memory.enabled = false;
    h.rt.reload_config(cfg).await.unwrap();
    let image = crate::attachments::encode_chat_image(
        "fixture.png".into(),
        "image/png".into(),
        b"test-pixels",
    );
    h.scoped_chat("无记忆附件", MemoryScope::Owner, vec![image])
        .await
        .unwrap();
    h.chat("能描述一下吗？").await.unwrap();
    let calls = h.calls();
    assert_eq!(calls.len(), 4);
    assert!(calls
        .iter()
        .all(|r| !r.to_string().contains("上一轮请求确实附有图片")));
    assert!(!calls[3].to_string().contains("无记忆附件"));
    assert!(!calls[3].to_string().contains("image_url"));
    h.rt.shutdown().await;
}

#[tokio::test]
async fn ordinary_turns_no_helper_manual_once_and_followup_reuses_it() {
    let f = Harness::new("ok").await;
    f.pair("one", "two");
    let small = f.start().await;
    assert_eq!(f.done(&small["job_id"]).await["state"], "too_short");
    f.pair("three", "four");
    f.chat("plain turn").await.unwrap();
    assert_eq!(f.calls().len(), 1);
    assert_eq!(f.calls()[0]["stream"], true);
    let before = f.rt.memory.get_recent_chats(50, false).unwrap();
    let job = f.start().await;
    assert_eq!(job["state"], "running");
    assert_eq!(f.done(&job["job_id"]).await["state"], "compacted");
    let again = f.start().await;
    assert_eq!(f.done(&again["job_id"]).await["state"], "too_short");
    assert_eq!(f.rt.memory.get_recent_chats(50, false).unwrap(), before);
    f.chat("after manual").await.unwrap();
    let calls = f.calls();
    assert_eq!(calls.len(), 3);
    assert_eq!(calls[1]["stream"], false);
    assert!(!calls[1].to_string().contains("plain turn"));
    assert_eq!(calls[2]["stream"], true);
    assert_eq!(calls[2]["messages"][2]["role"], "assistant");
    assert_eq!(calls[2]["messages"][2]["content"], NOTE);
    assert!(calls[2].to_string().contains("plain turn"));
    assert!(!calls[2].to_string().contains("\"one\""));
    assert!(f.rt.tasks.get().is_none());
    f.rt.shutdown().await;
}

#[tokio::test]
async fn overflow_rolls_fragments_over_local_http_and_resumes_only_once() {
    let f = Harness::new("ok").await;
    f.long();
    let old = f.rt.memory.get_recent_chats(50, false).unwrap();
    f.chat("current owner question").await.unwrap();
    let calls = f.calls();
    assert!(calls.len() >= 3);
    let (last, helpers) = calls.split_last().unwrap();
    let mut observed = String::new();
    for (i, req) in helpers.iter().enumerate() {
        assert_eq!(req["stream"], false);
        assert!(req.get("tools").is_none());
        assert_eq!(req["messages"].as_array().unwrap().len(), 2);
        assert_eq!(req["messages"][0]["content"], PROMPT);
        let data = req["messages"][1]["content"].as_str().unwrap();
        assert!(!data.contains("latest-") && !data.contains("current owner question"));
        if i > 0 {
            assert!(data.contains(NOTE));
        }
        observed.push_str(data.split_once("接续资料：").unwrap().1);
        let msgs: Vec<CanonicalMessage> = serde_json::from_value(req["messages"].clone()).unwrap();
        assert!(budget(&msgs) + req["max_tokens"].as_u64().unwrap() as usize <= usage(WINDOW));
        assert_eq!(req["model"], last["model"]);
    }
    assert!(observed.contains(&old[0].content) && observed.contains(&old[2].content));
    assert_eq!(last["stream"], true);
    let remaining: Vec<CanonicalMessage> =
        serde_json::from_value(last["messages"].clone()).unwrap();
    assert!(budget(&remaining) + 256 <= WINDOW);
    assert_eq!(remaining.len(), 6);
    assert_eq!(remaining[2], CanonicalMessage::text("assistant", NOTE));
    assert_eq!(remaining[3], CanonicalMessage::text("user", "latest-user"));
    assert_eq!(
        remaining[4],
        CanonicalMessage::text("assistant", "latest-assistant")
    );
    assert!(last["messages"][5]["content"]
        .as_str()
        .unwrap()
        .ends_with("current owner question"));
    assert!(!last["messages"][0].to_string().contains(NOTE));
    assert!(!last.to_string().contains("原始资料"));
    let persisted = f.rt.memory.get_recent_chats(50, false).unwrap();
    assert_eq!(persisted[..old.len()], old);
    assert_eq!(persisted.len(), old.len() + 2);
    assert_eq!(persisted.last().unwrap().content, "已续接");
    assert!(f.rt.tasks.get().is_none());
    println!("PASS {} local non-streaming chunks, 1 final reply, all calls within {WINDOW}, {} original records intact", helpers.len(),old.len());
    f.chat("follow-up").await.unwrap();
    assert_eq!(f.calls().len(), calls.len() + 1);
    f.rt.shutdown().await;
}

#[tokio::test]
async fn failures_keep_original_records_do_not_fall_back_or_forward_the_summary() {
    for (mode, total) in [("fail", 2), ("empty", 1), ("thinking", 1)] {
        let f = Harness::new(mode).await;
        f.long();
        let before = f.rt.memory.get_recent_chats(50, false).unwrap();
        let err = f.chat("do not forward").await.unwrap_err();
        assert!(
            err.contains("原记录已保留") && !err.contains("TEST_SECRET"),
            "{err}"
        );
        assert_eq!(f.calls().len(), total);
        assert!(f.calls().iter().all(|r| r["stream"] == false));
        assert_eq!(f.rt.memory.get_recent_chats(50, false).unwrap(), before);
        assert!(f.rt.routes.lock().unwrap().compaction.memo.is_none());
        f.rt.shutdown().await;
    }
}

#[tokio::test]
async fn cancellation_and_duplicate_manual_jobs_never_commit_partial_notes() {
    let f = Harness::new("wait").await;
    f.long();
    let before = f.rt.memory.get_recent_chats(50, false).unwrap();
    let first = f.start().await;
    f.wait_for_call().await;
    assert!(f
        .rt
        .route_control(json!({"action":"compact"}))
        .await
        .is_err());
    assert!(f
        .rt
        .route_control(json!({"action":"cancel_compact","job_id":"not-this-job"}))
        .await
        .is_err());
    let state =
        f.rt.route_control(json!({"action":"cancel_compact","job_id":first["job_id"]}))
            .await
            .unwrap();
    assert_eq!(state["state"], "cancelled");
    assert_eq!(f.done(&first["job_id"]).await["state"], "cancelled");
    assert_eq!(f.calls().len(), 1);
    assert!(f.rt.routes.lock().unwrap().compaction.memo.is_none());
    assert_eq!(f.rt.memory.get_recent_chats(50, false).unwrap(), before);
    f.rt.shutdown().await;
}

#[test]
fn preferences_compaction_restricts_only_its_own_ordered_model_pool() {
    use meapet_config::router::Capability;
    let mut profile = ConfigV2::default();
    profile.model_router.models[0]
        .disabled_capabilities
        .push(Capability::Chat);
    for group in [Capability::Chat, Capability::Vision, Capability::Tools] {
        profile
            .model_router
            .capability_order
            .insert(group, vec!["qwen35".into(), "qwen4".into()]);
    }
    let mut local = profile.clone();
    restrict_pool(&mut local);
    local.model_router.validate().unwrap();
    assert_eq!(local.model_router.models.len(), 1);
    assert_eq!(local.model_router.models[0].id, "qwen4");
    assert!(local
        .model_router
        .capability_order
        .values()
        .all(|ids| ids == &["qwen4"]));
    assert_eq!(profile.model_router.models.len(), 2);
    assert!(profile
        .model_router
        .capability_order
        .values()
        .all(|ids| ids.len() == 2));
}

#[tokio::test]
async fn cancelled_owner_turn_interrupts_the_automatic_helper() {
    let f = Harness::new("wait").await;
    f.long();
    let before = f.rt.memory.get_recent_chats(50, false).unwrap();
    let user = f.chat("cancel now");
    let stop = async {
        f.wait_for_call().await;
        assert!(f
            .rt
            .route_control(json!({"action":"compact"}))
            .await
            .is_err());
        f.rt.cancel_current_turn().await;
    };
    let (result, ()) = tokio::join!(user, stop);
    assert_eq!(result.unwrap_err(), "cancelled");
    assert_eq!(f.calls().len(), 1);
    assert_eq!(f.rt.memory.get_recent_chats(50, false).unwrap(), before);
    assert!(f.rt.routes.lock().unwrap().compaction.memo.is_none());
    f.rt.shutdown().await;
}

#[tokio::test]
async fn untrusted_models_never_receive_history_for_compaction() {
    let f = Harness::new("ok").await;
    f.long();
    let model = f.rt.config_snapshot().model_router.models.remove(0);
    assert!(eligible(&model));
    for kind in ["disabled", "no-chat", "local-only-cloud", "free-mode-paid"] {
        let mut cfg = f.rt.config_snapshot();
        let mut m = model.clone();
        match kind {
            "disabled" => {
                m.authorized = false;
                assert!(!eligible(&m));
            }
            "no-chat" => {
                m.uses = vec![ModelUse::Vision];
                assert!(!eligible(&m));
            }
            "local-only-cloud" => {
                m.api_base = "https://example.invalid/v1".into();
                m.billing = Billing::Free;
                cfg.model_router.local_only = true;
            }
            _ => {
                m.api_base = "https://example.invalid/v1".into();
                m.billing = Billing::PayAsYouGo;
                cfg.model_router.free_mode = true;
            }
        }
        cfg.model_router.models = vec![m];
        f.rt.reload_config(cfg).await.unwrap();
        let job = f.start().await;
        let state = f.done(&job["job_id"]).await;
        assert_eq!(state["state"], "failed");
        assert!(state["message"].as_str().unwrap().contains("原记录已保留"));
        assert!(f.calls().is_empty());
    }
    f.rt.shutdown().await;
}

#[test]
fn fingerprints_reuse_only_history_in_the_correct_scope_and_model() {
    let m = ConfigV2::default().model_router.models.remove(1);
    let rows = fingerprints(&history(vec![
        ("user".into(), "q".into()),
        ("assistant".into(), "a".into()),
        ("user".into(), "next".into()),
        ("assistant".into(), "ack".into()),
        ("user".into(), "last".into()),
        ("assistant".into(), "ok".into()),
    ]));
    let memo = Memo {
        scope: MemoryScope::Owner,
        model: m.id.clone(),
        rows: rows.clone(),
        cut: 4,
        note: "remember".into(),
    };
    assert_eq!(
        memo.matching(&MemoryScope::Owner, &m, &rows[2..])
            .unwrap()
            .0,
        2
    );
    assert!(memo
        .matching(&MemoryScope::OneBotGroup("private".into()), &m, &rows)
        .is_none());
    assert!(memo.matching(&MemoryScope::Owner, &m, &rows[..2]).is_none());
    let mut other = m.clone();
    other.id = "other".into();
    assert!(memo.matching(&MemoryScope::Owner, &other, &rows).is_none());
}

#[tokio::test]
async fn reserve_reply_at_ninety_percent_runs_one_job_then_uses_the_note() {
    let f = Harness::new("ok").await;
    let cfg = f.rt.config_snapshot();
    let selected = model_router::select(
        &cfg,
        model_router::Need {
            usage: ModelUse::Chat,
            text: "still here",
            tokens: 100,
            choice: &Choice::default(),
            previous: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(selected.entry.context_window, WINDOW as u32);
    let frames = vec![
        CanonicalMessage::text("system", "unchanged-system"),
        CanonicalMessage::text("user", "约束".repeat(155)),
        CanonicalMessage::text("assistant", "ok"),
        CanonicalMessage::text("user", "recent"),
        CanonicalMessage::text("assistant", "recent reply"),
        CanonicalMessage::text("user", "new input"),
    ];
    let reply = (usage(WINDOW) - budget(&frames)) as u32;
    let cancel = CancellationToken::new();
    let run = |n| {
        f.rt.prepare_context(&selected, frames.clone(), &MemoryScope::Owner, n, &cancel)
    };
    assert_eq!(run(reply - 1).await.unwrap(), frames);
    assert!(f.calls().is_empty());
    let compacted = run(reply).await.unwrap();
    assert_eq!(f.calls().len(), 1);
    assert_eq!(compacted[0], frames[0]);
    assert_eq!(&compacted[3..], &frames[3..]);
    assert!(budget(&compacted) < budget(&frames));
    assert_eq!(run(reply).await.unwrap(), compacted);
    assert_eq!(f.calls().len(), 1);
    println!("PASS below threshold 0 calls, at 90% including reply reserve 1 helper, same history 0 extra calls");
    f.rt.shutdown().await;
}

#[tokio::test]
async fn existing_tool_proposal_stays_bound_and_unsubmitted_across_compaction() {
    use meapet_agent::{chat_tools::Step, task_service::TaskService};
    let f = Harness::new("ok").await;
    f.long();
    let path = std::env::temp_dir().join(format!(
        "mea-compact-{}",
        meapet_config::generate_hex_id(10)
    ));
    std::fs::create_dir(&path).unwrap();
    let svc =
        TaskService::start(&path, &path.join("never-run"), meapet_addons::active_cli).unwrap();
    assert!(f.rt.tasks.set(Ok(svc.clone())).is_ok());
    let material = "LOCAL-ONLY-MATERIAL\nLOCAL-ONLY-MATERIAL";
    let intent = svc
        .panel_intent(&format!("帮我逐行去重\n{material}"))
        .unwrap()
        .for_turn("before-compact");
    let Step::Review(proposal) = svc.begin_chat_tool(intent).unwrap() else {
        panic!("expected a pending local proposal")
    };
    proposal.delivered();
    let state = || svc.dispatch(json!({"action":"chat_tool_state"})).unwrap();
    let token = state()["proposal"]["token"].clone();
    assert!(token.is_string());
    f.chat("current owner question").await.unwrap();
    assert!(f
        .calls()
        .iter()
        .all(|v| !v.to_string().contains("LOCAL-ONLY-MATERIAL")
            && !v.to_string().contains(token.as_str().unwrap())));
    let st = state();
    assert_eq!(st["proposal"]["token"], token);
    assert_eq!(st["proposal"]["turn_id"], "before-compact");
    assert!(
        st["connection"].is_null() && st["skill_job"].is_null() && st["consultation"].is_null()
    );
    let review = svc
        .dispatch(json!({"action":"preview_chat_proposal","token":token,"input":material}))
        .unwrap();
    assert_eq!(review["state"], "confirm_reuse");
    assert_eq!(review["route"]["external_submitted"], false);
    f.rt.shutdown().await;
    drop(svc);
    drop(f);
    std::fs::remove_dir_all(path).unwrap();
}
