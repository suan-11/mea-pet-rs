//! Real submit paths, synthetic model on a random loopback port, no real profile.
use axum::{
    routing::{get, post},
    Json, Router,
};
use meapet_core::{AppRuntime, RuntimeEvent, RuntimeOptions};
use meapet_memory::MemoryScope;
use meapet_protocol::{PanelCommand, PanelToPet, PetSnapshot, PetToPanel};
use serde_json::{json, Value};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

struct Fixture {
    rt: Arc<AppRuntime>,
    calls: Arc<Mutex<Vec<Value>>>,
}

impl Fixture {
    async fn new(replies: &'static [&'static str], db: Option<PathBuf>, memory: bool) -> Self {
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/v1", socket.local_addr().unwrap());
        let calls = Arc::new(Mutex::new(Vec::new()));
        let log = calls.clone();
        let app = Router::new()
            .route("/v1/models", get(|| async {Json(json!({"data":[{"id":"fixture-text"}]}))}))
            .route("/v1/chat/completions", post(move |Json(req): Json<Value>| {
                let log = log.clone();
                async move {
                    let n = { let mut v = log.lock().unwrap(); v.push(req); v.len()-1 };
                    let text = replies.get(n).expect("unexpected model request");
                    if *text == "WAIT" {
                        tokio::time::sleep(Duration::from_secs(3)).await;
                    }
                    let (display,voice) = text.split_once('|').unwrap_or((text,text));
                    let meta = json!({"voice_text":voice,"voice_language":"zh-CN","mood":"curious","tts_style":""});
                    let wire = [format!("<MEAPET_SEGMENT><DISPLAY>{display}"),
                        format!("</DISPLAY><META>{meta}</META></MEAPET_SEGMENT><MEAPET_DONE />")];
                    let mut body = String::new();
                    for part in wire {
                        let chunk=json!({"choices":[{"delta":{"content":part}}]});
                        body.push_str(&format!("data: {chunk}\n\n"));
                    }
                    body.push_str("data: [DONE]\n\n");
                    ([("content-type","text/event-stream")],body)
                }
            }));
        tokio::spawn(async move {
            let _ = axum::serve(socket, app).await;
        });
        let rt = AppRuntime::start(RuntimeOptions {
            memory_db_path: db,
            ..RuntimeOptions::headless_in_memory()
        })
        .await
        .unwrap();
        let mut cfg = rt.config_snapshot();
        cfg.tts.enabled = false;
        cfg.memory.enabled = memory;
        cfg.memory.embedding.enabled = false;
        cfg.memory.sleep_consolidation.enabled = false;
        cfg.llm.mode = "direct".into();
        cfg.llm.direct.api_base = base.clone();
        cfg.llm.direct.model = "fixture-text".into();
        cfg.llm.direct.protocol = "openai_chat".into();
        cfg.model_router.models=serde_json::from_value(json!([{"id":"proof","protocol":"openai_chat","api_base":base,"model":"fixture-text","billing":"local","authorized":true,"uses":["chat"],"context_window":32768}])).unwrap();
        rt.reload_config(cfg).await.unwrap();
        Self { rt, calls }
    }
    async fn say(&self, text: &str, float: bool) -> Seen {
        self.submit(text, float, true).await
    }
    async fn submit(&self, text: &str, float: bool, trusted: bool) -> Seen {
        let mut bus = self.rt.subscribe();
        let id = if float {
            self.rt.submit_floating_chat(text.into(), vec![]).unwrap()
        } else {
            let rt = Arc::clone(&self.rt);
            let handle = tokio::runtime::Handle::current();
            let mut req = PanelToPet::new(
                1,
                PanelCommand::SubmitChat {
                    text: text.into(),
                    route: None,
                    motion_group: None,
                    motion_index: None,
                    attachments: vec![],
                },
            );
            req.verified_panel = trusted;
            match tokio::task::spawn_blocking(move || {
                rt.handle_ipc_request(req, &handle, PetSnapshot::default)
            })
            .await
            .unwrap()
            {
                PetToPanel::CommandAck {
                    ok: true, detail, ..
                } => detail.strip_prefix("turn_started:").unwrap().to_owned(),
                v => panic!("submit failed: {v:?}"),
            }
        };
        let mut seen = Seen::default();
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                match bus.recv().await.unwrap() {
                    RuntimeEvent::BubbleUpdate { turn_id, text, .. } if turn_id == id => {
                        seen.stream.push_str(&text)
                    }
                    RuntimeEvent::BubbleFinalize {
                        turn_id, segment, ..
                    } if turn_id == id => {
                        seen.answer.push_str(&segment.display_text);
                        seen.speech.push_str(&segment.voice_text);
                    }
                    RuntimeEvent::TurnFinished { turn_id, .. } if turn_id == id => break,
                    RuntimeEvent::TurnFailed {
                        turn_id,
                        safe_message,
                        ..
                    } if turn_id == id => {
                        seen.failure = safe_message;
                        break;
                    }
                    _ => {}
                }
            }
        })
        .await
        .unwrap();
        seen
    }
}

#[derive(Debug, Default)]
struct Seen {
    stream: String,
    answer: String,
    speech: String,
    failure: String,
}

#[tokio::test]
async fn disabled_bridge_uses_the_current_model_in_panel_and_floating_chat() {
    let replies = &[
        "还没发，去「插件 → 平台桥接器 → OneBot」开启就行。甲。",
        "乙，这次没发。OneBot 还关着，在插件里的平台桥接器能找到。",
        "丙，文字和图标都可以单独对比。",
    ];
    let f = Fixture::new(replies, None, false).await;
    for (i, (text, float)) in [
        ("帮我给 QQ 发一条消息", false),
        ("再试试发一下qq消息", true),
        ("QQ 的界面设计，图标和文字如何对比？", false),
    ]
    .into_iter()
    .enumerate()
    {
        let got = f.say(text, float).await;
        assert_eq!(got.answer, replies[i], "{got:?}");
        assert!(got.failure.is_empty() && !got.stream.is_empty(), "{got:?}");
        let calls = f.calls.lock().unwrap();
        assert_eq!(calls.len(), i + 1);
        let system = calls[i]["messages"][0]["content"].as_str().unwrap();
        let raw = system
            .split_once("本轮通信状态 ")
            .unwrap()
            .1
            .lines()
            .next()
            .unwrap();
        let facts: Value = serde_json::from_str(raw).unwrap();
        assert_eq!(facts["state"], "disabled");
        assert_eq!(facts["entry"], "插件 → 平台桥接器 → OneBot");
        assert!(["enabled", "sent", "queued", "connected"]
            .iter()
            .all(|k| facts[*k] == false));
        assert_eq!(calls[i]["stream"], true);
    }
    assert!(f.rt.onebot_service().is_none());
    f.rt.shutdown().await;
}

#[tokio::test]
async fn stopping_while_generating_never_commits_the_draft_or_a_retry() {
    let f = Fixture::new(&["WAIT"], None, true).await;
    let mut events = f.rt.subscribe();
    let id =
        f.rt.submit_floating_chat("添加待办：装订样书".into(), vec![])
            .unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        while f.calls.lock().unwrap().is_empty() {
            tokio::task::yield_now().await;
        }
        f.rt.cancel_current_turn().await;
        loop {
            match events.recv().await.unwrap() {
                RuntimeEvent::TurnCancelled { turn_id } if turn_id == id => break,
                RuntimeEvent::BubbleUpdate { .. } | RuntimeEvent::BubbleFinalize { .. } => {
                    panic!("published tentative response")
                }
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(f.calls.lock().unwrap().len(), 1);
    assert!(f
        .rt
        .memory()
        .list_foresights(&MemoryScope::Owner, true)
        .unwrap()
        .is_empty());
    f.rt.shutdown().await;
}

#[tokio::test]
async fn no_implicit_effect_from_retraction_consultation_or_a_quoted_command() {
    let f = Fixture::new(
        &[
            "好，先不加。",
            "你问的是怎么记待办吗？",
            "添加待办：借书",
            "你说的是书里的台词吧。",
            "我没有设定提醒。",
        ],
        None,
        true,
    )
    .await;
    for s in [
        "添加待办：借书，算了不要加。",
        "请问怎么添加待办？",
        "请复述“添加待办：借书”",
        "他写了「帮我添加待办：借书」",
        "帮我把借书加入待办并在明天通知我",
    ] {
        let v = f.say(s, false).await;
        assert!(!v.answer.is_empty(), "{s} {v:?}");
    }
    assert!(f
        .rt
        .memory()
        .list_foresights(&MemoryScope::Owner, true)
        .unwrap()
        .is_empty());
    assert!(f
        .rt
        .memory()
        .list_core_profile_slots(&MemoryScope::Owner)
        .unwrap()
        .is_empty());
    f.rt.shutdown().await;
}

#[tokio::test]
async fn scoped_name_is_not_a_durable_profile_fact() {
    let f = Fixture::new(&["这次聊天就叫你小铃。"], None, true).await;
    let got = f.say("我叫小铃，只在这次聊天里用。", true).await;
    assert_eq!(got.answer, "这次聊天就叫你小铃。", "{got:?}");
    assert!(
        f.rt.memory()
            .list_core_profile_slots(&MemoryScope::Owner)
            .unwrap()
            .is_empty(),
        "temporary preference unexpectedly persisted"
    );
    assert!(f
        .rt
        .memory()
        .load_pending_consolidation_batch(&MemoryScope::Owner, 50)
        .unwrap()
        .is_none());
    assert_eq!(f.rt.memory().get_recent_chats(10, false).unwrap().len(), 2);
    f.rt.shutdown().await;
}

#[tokio::test]
async fn discussion_quotes_and_ordinary_chat_do_not_require_a_second_inference() {
    let f = Fixture::new(
        &[
            "我不能定时提醒你。",
            "我会准时提醒你。",
            "他说：“任务已经完成了。”",
            "你喜欢哪种结局？",
            "不加，那件事留给你自己决定。",
        ],
        None,
        true,
    )
    .await;
    for (q, want) in [
        ("你能设定时提醒吗？", "我不能定时提醒你。"),
        ("帮我写一句闹钟的台词", "我会准时提醒你。"),
        (
            "请复述原文：他说：“任务已经完成了。”",
            "他说：“任务已经完成了。”",
        ),
        ("聊会儿电影吧", "你喜欢哪种结局？"),
        ("别添加待办：买花", "不加，那件事留给你自己决定。"),
    ] {
        let got = f.say(q, false).await;
        assert_eq!(got.answer, want, "{q} {got:?}");
    }
    assert_eq!(f.calls.lock().unwrap().len(), 5);
    assert!(f
        .rt
        .memory()
        .list_foresights(&MemoryScope::Owner, false)
        .unwrap()
        .is_empty());
    f.rt.shutdown().await;
}

#[tokio::test]
async fn a_user_set_alarm_and_a_conversation_recap_are_not_host_actions() {
    let f = Fixture::new(
        &[
            "你已经设好了闹钟，那就放心休息吧。",
            "我们刚刚完成了第一章的提纲。",
        ],
        None,
        true,
    )
    .await;
    for (q, answer) in [
        (
            "不用提醒我了，闹钟我自己设好了。",
            "你已经设好了闹钟，那就放心休息吧。",
        ),
        (
            "提醒我一下，我们刚才聊到哪儿了？",
            "我们刚刚完成了第一章的提纲。",
        ),
    ] {
        let got = f.say(q, true).await;
        assert_eq!(got.answer, answer, "{got:?}");
    }
    assert_eq!(f.calls.lock().unwrap().len(), 2);
    f.rt.shutdown().await;
}
