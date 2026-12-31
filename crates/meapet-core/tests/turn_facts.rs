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
#[ignore = "superseded by Direct native tool calling (see crates/meapet-core/src/conversation_tools.rs)"]
async fn no_bridge_action_cannot_become_a_receipt_but_writing_is_unchanged() {
    let f = Fixture::new(
        &["已经发出去了。", "本次没有发送。", "已经发出去了。"],
        None, false,
    ).await;
    let got = f.submit("给 QQ 12345678 发消息说晚安", false, false).await;
    assert_eq!(got.answer, "本次没有发送。", "{got:?}");
    assert!(!got.stream.contains("已经发出"));
    let quote = f.say("帮我写一句台词，角色刚发了一条 QQ 消息。", true).await;
    assert_eq!(quote.answer, "已经发出去了。");
    assert_eq!(f.calls.lock().unwrap().len(), 3);
    f.rt.shutdown().await;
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
    ].into_iter().enumerate() {
        let got = f.say(text, float).await;
        assert_eq!(got.answer, replies[i], "{got:?}");
        assert!(got.failure.is_empty() && !got.stream.is_empty(), "{got:?}");
        let calls = f.calls.lock().unwrap();
        assert_eq!(calls.len(), i + 1);
        let system = calls[i]["messages"][0]["content"].as_str().unwrap();
        let raw = system.split_once("本轮通信状态 ").unwrap().1.lines().next().unwrap();
        let facts: Value = serde_json::from_str(raw).unwrap();
        assert_eq!(facts["state"], "disabled");
        assert_eq!(facts["entry"], "插件 → 平台桥接器 → OneBot");
        assert!(["enabled", "sent", "queued", "connected"].iter().all(|k| facts[*k] == false));
        assert_eq!(calls[i]["stream"], true);
    }
    assert!(f.rt.onebot_service().is_none());
    f.rt.shutdown().await;
}

#[tokio::test]
#[ignore = "superseded by Direct native tool calling (see crates/meapet-core/src/conversation_tools.rs)"]
async fn reminder_not_scheduled_cannot_be_reported_as_done() {
    let f = Fixture::new(
        &[
            "已经帮你设好了提醒，明天八点我会准时提醒你。",
            "明早八点我没法主动叫你，别忘了设个闹钟。",
        ],
        None,
        true,
    )
    .await;
    let got = f.say("明天早上八点提醒我拿书。", false).await;
    assert!(f
        .rt
        .memory()
        .list_foresights(&MemoryScope::Owner, true)
        .unwrap()
        .is_empty());
    assert!(
        !got.stream.contains("设好了") && !got.answer.contains("设好了"),
        "{got:?}"
    );
    assert_eq!(
        got.answer, "明早八点我没法主动叫你，别忘了设个闹钟。",
        "{got:?}"
    );
    assert_eq!(f.calls.lock().unwrap().len(), 2);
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
#[ignore = "superseded by Direct native tool calling (see crates/meapet-core/src/conversation_tools.rs)"]
async fn list_edit_is_persisted_once_and_can_be_archived_without_a_timer() {
    let tmp = std::env::temp_dir().join(format!("mea-note-{}", meapet_config::generate_hex_id(12)));
    let path = tmp.join("test.db");
    let f = Fixture::new(
        &["把取书加到待办里了。", "这条已经在清单里了。"],
        Some(path.clone()),
        true,
    )
    .await;
    let x = f.say("帮我添加一条待办：取书", false).await;
    assert!(x.answer.contains("取书"), "{x:?}");
    let y = f.say("把取书加入待办清单", true).await;
    assert!(y.answer.contains("清单里"), "{y:?}");
    let db = f.rt.memory();
    let notes = db.list_foresights(&MemoryScope::Owner, false).unwrap();
    assert_eq!(notes.len(), 1);
    assert!(notes[0].due_at.is_none());
    assert_eq!(notes[0].content, "取书");
    assert_eq!(f.calls.lock().unwrap().len(), 2);
    assert!(db
        .load_pending_consolidation_batch(&MemoryScope::Owner, 100)
        .unwrap()
        .is_none());
    f.rt.shutdown().await;
    drop(f);
    let g = Fixture::new(&["取书这条已归档。", "已经取消了。"], Some(path), true).await;
    let db = g.rt.memory();
    assert_eq!(
        db.list_foresights(&MemoryScope::Owner, false)
            .unwrap()
            .len(),
        1
    );
    let x = g.say("取消待办：取书", false).await;
    assert_eq!(x.answer, "取书这条已归档。", "{x:?}");
    assert!(db
        .list_foresights(&MemoryScope::Owner, false)
        .unwrap()
        .is_empty());
    let absent = g.say("取消待办：没有这条", false).await;
    assert!(
        absent.answer.is_empty() && absent.stream.is_empty() && absent.failure.contains("没有找到"),
        "{absent:?}"
    );
    assert_eq!(
        db.list_foresights(&MemoryScope::Owner, true).unwrap().len(),
        1
    );
    g.rt.shutdown().await;
    drop(g);
    std::fs::remove_dir_all(tmp).unwrap();
}

#[tokio::test]
#[ignore = "superseded by Direct native tool calling (see crates/meapet-core/src/conversation_tools.rs)"]
async fn disabled_memory_and_unverified_cli_only_receive_grounded_answers() {
    let f = Fixture::new(
        &[
            "写入长期记忆了，下次也会记住。",
            "这次聊天我就叫你青禾。",
            "已加入待办。",
            "我只能在这里把它列给你，没存进清单。",
        ],
        None,
        false,
    )
    .await;
    let v = f.say("请记住我的昵称是青禾", false).await;
    assert_eq!(v.answer, "这次聊天我就叫你青禾。", "{v:?}");
    let x = f.submit("添加待办：买牛奶", false, false).await;
    assert!(x.answer.contains("没存进"), "{x:?}");
    assert!(f
        .rt
        .memory()
        .list_foresights(&MemoryScope::Owner, false)
        .unwrap()
        .is_empty());
    assert!(f
        .rt
        .memory()
        .list_core_profile_slots(&MemoryScope::Owner)
        .unwrap()
        .is_empty());
    assert!(f.calls.lock().unwrap()[0]["messages"][0]["content"]
        .as_str()
        .unwrap()
        .contains("记忆功能已关闭"));
    f.rt.shutdown().await;
}

#[tokio::test]
#[ignore = "superseded by Direct native tool calling (see crates/meapet-core/src/conversation_tools.rs)"]
async fn quiet_ipc_is_not_an_editor_even_if_memory_is_enabled() {
    let f = Fixture::new(
        &[
            "已添加到待办了。",
            "这里还没存下待办。",
            "明天我会叫醒你。",
            "我不能到点叫醒你。",
        ],
        None,
        true,
    )
    .await;
    let x = f.submit("添加待办：买牛奶", false, false).await;
    assert!(x.answer.contains("还没"), "{x:?}");
    assert!(f
        .rt
        .memory()
        .list_foresights(&MemoryScope::Owner, false)
        .unwrap()
        .is_empty());
    let x = f.submit("明天八点叫醒我", false, false).await;
    assert_eq!(x.answer, "我不能到点叫醒你。");
    f.rt.shutdown().await;
}

#[tokio::test]
#[ignore = "superseded by Direct native tool calling (see crates/meapet-core/src/conversation_tools.rs)"]
async fn correction_and_forgetting_use_true_profile_state_with_one_history_entry() {
    let tmp =
        std::env::temp_dir().join(format!("mea-record-{}", meapet_config::generate_hex_id(12)));
    let path = tmp.join("test.db");
    let f = Fixture::new(
        &["我记下了，以后叫你小禾。", "那我以后就叫你小雨。"],
        Some(path.clone()),
        true,
    )
    .await;
    let got = f.say("请记住我的昵称是小禾。", true).await;
    assert!(got.answer.contains("小禾"), "{got:?}");
    let x = f.say("更正一下，我的昵称是小雨。", false).await;
    assert!(x.answer.contains("小雨"), "{x:?}");
    let db = f.rt.memory();
    assert_eq!(db.get_recent_chats(20, false).unwrap().len(), 4);
    assert_eq!(
        db.list_core_profile_slots(&MemoryScope::Owner).unwrap()[0].content,
        "小雨"
    );
    assert!(db
        .list_core_profile_slots(&MemoryScope::OneBotUser("demo".into()))
        .unwrap()
        .is_empty());
    f.rt.shutdown().await;
    drop(f);
    let g = Fixture::new(&["从档案里删掉了。"], Some(path), true).await;
    let db = g.rt.memory();
    assert_eq!(
        db.list_core_profile_slots(&MemoryScope::Owner).unwrap()[0].content,
        "小雨"
    );
    let y = g.say("请忘记我的昵称。", false).await;
    assert!(y.answer.contains("删掉"), "{y:?}");
    assert!(db
        .list_core_profile_slots(&MemoryScope::Owner)
        .unwrap()
        .is_empty());
    g.rt.shutdown().await;
    drop(g);
    std::fs::remove_dir_all(tmp).unwrap();
}

#[tokio::test]
#[ignore = "superseded by Direct native tool calling (see crates/meapet-core/src/conversation_tools.rs)"]
async fn locked_or_unverifiable_writes_never_get_a_positive_bubble() {
    let f = Fixture::new(
        &[
            "已经改好了。",
            "档案里的称呼锁住了，这里可以先叫你青溪。",
            "已经帮你设好了。",
            "我会准时通知你。",
        ],
        None,
        true,
    )
    .await;
    f.rt.memory()
        .upsert_core_profile_slot(&MemoryScope::Owner, "称呼", "旧称", true)
        .unwrap();
    let changed = f.say("以后叫我青溪", true).await;
    assert!(changed.answer.contains("锁住"), "{changed:?}");
    assert_eq!(
        f.rt.memory()
            .list_core_profile_slots(&MemoryScope::Owner)
            .unwrap()[0]
            .content,
        "旧称"
    );
    let impossible = f.say("九点提醒我喝水", true).await;
    assert!(
        impossible.failure.contains("定时提醒")
            && impossible.stream.is_empty()
            && impossible.speech.is_empty(),
        "{impossible:?}"
    );
    let history = f.rt.memory().get_recent_chats(10, false).unwrap();
    assert!(!history
        .iter()
        .any(|v| v.content.contains("设好了") || v.content.contains("改好了")));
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

#[tokio::test]
#[ignore = "superseded by Direct native tool calling (see crates/meapet-core/src/conversation_tools.rs)"]
async fn a_refused_note_is_not_silently_written_behind_the_reply() {
    let f = Fixture::new(
        &[
            "我无法添加待办。",
            "我没能把它加进待办。",
            "我无法添加闹钟，但取书这条待办记好了。",
        ],
        None,
        true,
    )
    .await;
    let got = f.say("帮我添加一条待办：取书", false).await;
    assert!(
        got.answer.is_empty() && got.failure.contains("待办"),
        "{got:?}"
    );
    assert!(f
        .rt
        .memory()
        .list_foresights(&MemoryScope::Owner, true)
        .unwrap()
        .is_empty());
    let retry = f.say("请把取书加到待办里", true).await;
    assert!(retry.answer.contains("记好了"), "{retry:?}");
    assert_eq!(
        f.rt.memory()
            .list_foresights(&MemoryScope::Owner, true)
            .unwrap()
            .len(),
        1
    );
    f.rt.shutdown().await;
}

#[tokio::test]
#[ignore = "superseded by Direct native tool calling (see crates/meapet-core/src/conversation_tools.rs)"]
async fn speech_cannot_invent_an_effect_and_a_refusal_stays_cancelled() {
    let f = Fixture::new(
        &[
            "我没法设闹钟。|明天我会准时提醒你。",
            "我不能设定时提醒。",
            "已经帮你安排好了。",
            "好，那就不继续了。",
        ],
        None,
        true,
    )
    .await;
    let got = f.say("你能设个闹钟吗", true).await;
    assert_eq!(got.answer, "我不能设定时提醒。", "{got:?}");
    assert!(!got.speech.contains("准时"));
    let next = f.say("算了，不用了。", false).await;
    assert_eq!(next.answer, "好，那就不继续了。", "{next:?}");
    assert!(f
        .rt
        .memory()
        .list_foresights(&MemoryScope::Owner, false)
        .unwrap()
        .is_empty());
    f.rt.shutdown().await;
}
