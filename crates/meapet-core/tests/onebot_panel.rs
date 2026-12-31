//! Local in-memory desktop + fake OneBot peer. This calls the host handler
//! directly. The separate transport test checks non-panel process rejection.
use futures_util::{SinkExt, StreamExt};
use meapet_core::{AppRuntime, RuntimeOptions};
use meapet_protocol::{messages::TestRecipient, PanelCommand};
use serde_json::{json, Value};
use std::{sync::Arc, time::Duration};
use tokio::time::timeout;
use tokio_tungstenite::{
    connect_async,
    tungstenite::{client::IntoClientRequest, Message},
};

#[path = "support/onebot.rs"]
mod mock;
use mock::*;

fn action() -> PanelCommand {
    PanelCommand::TestOnebotPrivate {
        recipient: TestRecipient::parse("1999900011").unwrap(),
    }
}

#[tokio::test]
async fn onebot_chat_test_button_uses_model_and_is_not_rearmed_by_reload() {
    let rt = AppRuntime::start(RuntimeOptions::headless_in_memory())
        .await
        .unwrap();
    let mut cfg = rt.config_snapshot();
    synthetic_model(&mut cfg).await;
    cfg.onebot.enabled = true;
    cfg.onebot.allow.private = true;
    cfg.onebot.allow.groups = false;
    cfg.onebot.reply_mode = "hub".into();
    cfg.onebot.reverse_ws.enabled = true;
    cfg.onebot.reverse_ws.port = 0;
    cfg.onebot.reverse_ws.path = "/ws".into();
    cfg.onebot.reverse_ws.access_token = "synthetic-only".into();
    assert!(!cfg.onebot.hub.enabled);
    let (ok, detail, saved) = invoke(
        &rt,
        true,
        PanelCommand::SaveConfig {
            config_json: serde_json::to_string(&cfg).unwrap(),
        },
    )
    .await;
    assert!(ok && detail == "onebot_listening");
    assert_eq!(saved["onebot"]["reverse_ws"]["access_token"], "***");
    assert!(!saved.to_string().contains("synthetic-only"));
    let service = rt.onebot_service().unwrap();
    let addr = &service.listening_addrs()[0];
    let mut request = format!("ws://{addr}/ws").into_client_request().unwrap();
    request
        .headers_mut()
        .insert("authorization", "Bearer synthetic-only".parse().unwrap());
    let (mut socket, _) = connect_async(request).await.unwrap();
    socket.send(Message::Ping(vec![1])).await.unwrap();
    assert!(matches!(socket.next().await, Some(Ok(Message::Pong(_)))));
    assert!(!invoke(&rt, false, action()).await.0);
    let fake = async {
        let received = socket.next().await.unwrap().unwrap();
        let message: Value = serde_json::from_str(received.to_text().unwrap()).unwrap();
        assert_eq!(message["action"], "send_private_msg");
        assert_eq!(message["params"]["user_id"], 1999900011);
        assert_eq!(
            message["params"]["message"],
            json!([{"type":"text","data":{"text":llm::TRIAL}}])
        );
        assert!(message["params"].get("group_id").is_none());
        let receipt = json!({"echo":message["echo"],"status":"ok","retcode":0,
            "data":{"message_id":42,"unexpected":"must-not-be-returned"}});
        socket
            .send(Message::Text(receipt.to_string()))
            .await
            .unwrap();
    };
    let ((ok, _, reply), _) = timeout(Duration::from_secs(4), async {
        tokio::join!(invoke(&rt, true, action()), fake)
    })
    .await
    .unwrap();
    assert!(ok);
    assert_eq!(reply, json!({"test_status":"accepted"}));
    assert_eq!(
        invoke(&rt, true, action()).await.2["test_status"],
        "already"
    );
    assert!(timeout(Duration::from_millis(100), socket.next())
        .await
        .is_err());
    assert!(!serde_json::to_string(&rt.config_snapshot())
        .unwrap()
        .contains("1999900011"));
    socket.close(None).await.unwrap();
    rt.reload_config(cfg).await.unwrap();
    assert_eq!(
        invoke(&rt, true, action()).await.2["test_status"],
        "already"
    );
    rt.shutdown().await;
}

async fn ask(rt: &Arc<AppRuntime>, text: &str) -> Value {
    call(rt, json!({"action":"match_chat","text":text})).await
}
async fn follow(rt: &Arc<AppRuntime>, q: &Value, text: &str) -> Value {
    assert!(q["qq_next"].is_string(), "{q}");
    call(
        rt,
        json!({"action":"match_chat","text":text,"qq_next":q["qq_next"]}),
    )
    .await
}
fn approve(preview: &Value) -> Value {
    assert_eq!(preview["kind"], "onebot_review", "{preview}");
    json!({"action":"onebot_confirm","seal":preview["seal"]})
}
async fn frame(socket: &mut Peer) -> Value {
    let msg = timeout(Duration::from_secs(30), socket.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    serde_json::from_str(msg.to_text().unwrap()).unwrap()
}
async fn accepted(socket: &mut Peer) -> Value {
    let req = frame(socket).await;
    ack(
        socket,
        &req,
        json!({"status":"ok","retcode":0,"data":{"message_id":19}}),
    )
    .await;
    req
}
async fn quiet(socket: &mut Peer) {
    assert!(timeout(Duration::from_millis(80), socket.next())
        .await
        .is_err());
}

const RAW: &str = include_str!("../../../examples/skills/git-module-checklist.json");
const CHANGE:&str="整理这批变更，做完用 QQ 告诉我\napps/meapet-qa/secret-material.rs\napps/meapet-qa/secret-material.rs\ncrates/meapet-core/file.rs";
async fn job_done(rt: &Arc<AppRuntime>, id: &Value) -> Value {
    timeout(Duration::from_secs(70), async {
        loop {
            let card = call(rt, json!({"action":"status","job_id":id})).await;
            if card["state"] != "running" {
                return card;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap()
}
async fn settle(rt: &Arc<AppRuntime>, job: &Value, decision: &str) -> Value {
    call(rt,json!({"action":"decide","job_id":job["job_id"],"seal":job["seal"],"decision":decision,"accepted":decision!="discard"})).await
}
async fn start_package(rt: &Arc<AppRuntime>, raw: &str) -> Value {
    call(rt,json!({"action":"start","source":{"kind":"package","contract":"module_checklist","package":raw},
        "read_once":true,"preview_once":true,"input":"apps/meapet-test/foo.rs\napps/meapet-test/other.rs"})).await
}
async fn notifications(rt: &Arc<AppRuntime>) -> Value {
    timeout(Duration::from_secs(36), async {
        loop {
            let news = call(rt, json!({"action":"onebot_news"})).await;
            if news["active"] == false {
                return news["events"].clone();
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .unwrap()
}
struct Fixture(std::path::PathBuf, Option<std::path::PathBuf>);
impl Drop for Fixture {
    fn drop(&mut self) {
        if let Some(worker) = self.1.as_ref() {
            let _ = std::fs::remove_file(worker);
        }
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!(
            "onebot-notify-{}",
            meapet_config::generate_hex_id(12)
        ));
        std::fs::create_dir(&root).unwrap();
        let mut fixture = Self(root, None);
        let main = std::env::current_exe().unwrap().with_file_name(format!(
            "meapet-skill-worker{}",
            std::env::consts::EXE_SUFFIX
        ));
        let source = std::env::var_os("MEAPET_TEST_WORKER")
            .expect("point at the compiled isolated skill worker");
        if main.exists() {
            assert_eq!(
                std::fs::read(source).unwrap(),
                std::fs::read(&main).unwrap(),
                "mismatched worker"
            );
        } else {
            std::fs::hard_link(source, &main).unwrap();
            fixture.1 = Some(main);
        }
        fixture
    }
    async fn open(&self) -> Arc<AppRuntime> {
        let mut options = RuntimeOptions::headless_in_memory();
        options.config_path = Some(self.0.join("config.json"));
        AppRuntime::start(options).await.unwrap()
    }
}
#[tokio::test]
async fn a_stale_optional_classifier_does_not_block_unrelated_settings() {
    let dir = std::env::temp_dir().join(format!(
        "mea-inactive-{}",
        meapet_config::generate_hex_id(12)
    ));
    std::fs::create_dir(&dir).unwrap();
    let f = Fixture(dir, None);
    let mut old = meapet_config::ConfigV2::default();
    old.tts.enabled = false;
    old.model_router.classifier = "removed-legacy-classifier".into();
    old.save(&f.0.join("config.json")).unwrap();
    let rt = f.open().await;
    let mut edit = rt.config_snapshot().redacted_for_panel();
    assert!(edit.model_router.validate().is_err());
    edit.llm.direct.timeout_seconds = 600;
    let (ok, _, _) = invoke(
        &rt,
        true,
        PanelCommand::SaveConfig {
            config_json: serde_json::to_string(&edit).unwrap(),
        },
    )
    .await;
    assert!(ok);
    assert_eq!(rt.config_snapshot().llm.direct.timeout_seconds, 600);
    let mut invalid = rt.config_snapshot();
    invalid.model_router.classifier = "different-bad-id".into();
    assert!(rt.reload_config(invalid).await.is_err());
    rt.shutdown().await;
}

#[tokio::test]
async fn stale_model_pool_with_sealed_key_and_virtual_provider_does_not_block_unrelated_save() {
    let dir = std::env::temp_dir().join(format!(
        "mea-stale-pool-{}",
        meapet_config::generate_hex_id(12)
    ));
    std::fs::create_dir(&dir).unwrap();
    let f = Fixture(dir, None);
    let mut old = meapet_config::ConfigV2::default();
    old.tts.enabled = false;
    old.model_router.providers.push(
        serde_json::from_value(json!({
            "id": "prov-cloud",
            "name": "Cloud",
            "protocol": "openai_chat",
            "api_base": "https://api.example.com/v1",
            "sealed_key": "sk-test-secret-value"
        }))
        .unwrap(),
    );
    // Legacy model with empty provider_id (panel expands virtual imported-1) + invalid URL
    old.model_router.models.push(
        serde_json::from_value(json!({
            "id": "legacy-broken",
            "model": "old-model",
            "api_base": "http://not-https.example.com/v1",
            "protocol": "openai_chat",
            "billing": "pay_as_you_go",
            "authorized": false,
            "uses": ["chat"]
        }))
        .unwrap(),
    );
    old.model_router.capability_order.insert(
        meapet_config::router::Capability::Chat,
        vec!["dangling-removed-model".into()],
    );
    old.save(&f.0.join("config.json")).unwrap();

    let rt = f.open().await;
    let mut edit = rt.config_snapshot().redacted_for_panel();
    assert!(edit.model_router.validate().is_err());
    edit.audio.tts_volume_percent = 55;
    let (ok, detail, _) = invoke(
        &rt,
        true,
        PanelCommand::SaveConfig {
            config_json: serde_json::to_string(&edit).unwrap(),
        },
    )
    .await;
    assert!(ok, "unrelated save should succeed: {detail}");
    assert_eq!(rt.config_snapshot().audio.tts_volume_percent, 55);
    assert_eq!(
        rt.config_snapshot().model_router.providers[0].sealed_key,
        "sk-test-secret-value"
    );

    // Actively editing model_router must still reject the invalid pool.
    let mut bad_edit = rt.config_snapshot().redacted_for_panel();
    bad_edit.model_router.free_mode = !bad_edit.model_router.free_mode;
    let (ok, _, _) = invoke(
        &rt,
        true,
        PanelCommand::SaveConfig {
            config_json: serde_json::to_string(&bad_edit).unwrap(),
        },
    )
    .await;
    assert!(!ok, "invalid model_router edit must still fail validation");
    rt.shutdown().await;
}

#[tokio::test]
async fn reload_preserves_active_turn_on_unrelated_or_failed_save_and_cancels_on_llm_change() {
    use axum::{
        body::Body,
        response::IntoResponse,
        routing::{get, post},
        Json, Router,
    };
    use meapet_core::RuntimeEvent;
    use tokio::sync::{mpsc, oneshot};

    let (tx, mut rx) = mpsc::unbounded_channel::<oneshot::Sender<String>>();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = Router::new()
        .route(
            "/v1/models",
            get(|| async { Json(json!({"data":[{"id":"slow-local","loaded":true}]})) }),
        )
        .route(
            "/v1/chat/completions",
            post(move |Json(_): Json<Value>| {
                let tx = tx.clone();
                async move {
                    let (done_tx, done_rx) = oneshot::channel::<String>();
                    tx.send(done_tx).unwrap();
                    let first = json!({"choices":[{"delta":{"role":"assistant","content":"前半句"},"finish_reason":null}]});
                    let head = futures_util::stream::once(async move {
                        Ok::<_, std::io::Error>(format!("data: {first}\n\n"))
                    });
                    let tail = futures_util::stream::once(async move {
                        let rest = done_rx.await.unwrap_or_default();
                        let second = json!({"choices":[{"delta":{"content":rest},"finish_reason":"stop"}]});
                        Ok::<_, std::io::Error>(format!("data: {second}\n\ndata: [DONE]\n\n"))
                    });
                    (
                        [("content-type", "text/event-stream")],
                        Body::from_stream(head.chain(tail)),
                    )
                        .into_response()
                }
            }),
        );
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let root = std::env::temp_dir().join(format!(
        "mea-reload-turn-{}",
        meapet_config::generate_hex_id(12)
    ));
    std::fs::create_dir(&root).unwrap();
    let cfg_path = root.join("config.json");
    let mut cfg = meapet_config::ConfigV2::default();
    cfg.tts.enabled = false;
    cfg.llm.mode = "direct".into();
    cfg.llm.direct.api_key.clear();
    cfg.model_router.models = vec![serde_json::from_value(json!({
        "id": "slow_local",
        "model": "slow-local",
        "api_base": format!("http://{addr}/v1"),
        "protocol": "openai_chat",
        "billing": "local",
        "authorized": true,
        "uses": ["chat"]
    }))
    .unwrap()];
    cfg.model_router.default_choice.model = "slow_local".into();
    cfg.save(&cfg_path).unwrap();

    let rt = AppRuntime::start(RuntimeOptions {
        config_path: Some(cfg_path.clone()),
        ..RuntimeOptions::headless_in_memory()
    })
    .await
    .unwrap();
    let mut bus = rt.subscribe();

    // 1) Unrelated hot-update (audio volume) must NOT cancel an in-flight turn.
    let turn1 = rt.submit_chat("你好呀", "panel").unwrap();
    let release1 = timeout(Duration::from_secs(4), rx.recv())
        .await
        .unwrap()
        .unwrap();
    let mut unrelated = rt.config_snapshot();
    unrelated.audio.tts_volume_percent = 42;
    rt.reload_config(unrelated).await.unwrap();
    assert_eq!(rt.config_snapshot().audio.tts_volume_percent, 42);
    release1.send("后半句。".into()).unwrap();
    let mut finished1 = String::new();
    timeout(Duration::from_secs(4), async {
        loop {
            match bus.recv().await.unwrap() {
                RuntimeEvent::BubbleFinalize {
                    turn_id, segment, ..
                } if turn_id == turn1 => {
                    finished1.push_str(&segment.display_text);
                }
                RuntimeEvent::TurnCancelled { turn_id } if turn_id == turn1 => {
                    panic!("unrelated reload cancelled active turn");
                }
                RuntimeEvent::TurnFinished { turn_id, .. } if turn_id == turn1 => break,
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(finished1, "前半句后半句。");

    // 2) Turn-affecting change (llm timeout) MUST cancel an in-flight turn after save succeeds.
    let turn2 = rt.submit_chat("再聊一句", "panel").unwrap();
    let _hold2 = timeout(Duration::from_secs(4), rx.recv())
        .await
        .unwrap()
        .unwrap();
    let mut affecting = rt.config_snapshot();
    affecting.llm.direct.timeout_seconds = 120;
    rt.reload_config(affecting).await.unwrap();
    timeout(Duration::from_secs(4), async {
        loop {
            if let RuntimeEvent::TurnCancelled { turn_id } = bus.recv().await.unwrap() {
                if turn_id == turn2 {
                    break;
                }
            }
        }
    })
    .await
    .unwrap();

    // 3) If disk save fails, active turn must NOT be cancelled and config stays intact.
    let turn3 = rt.submit_chat("写盘失败测试", "panel").unwrap();
    let release3 = timeout(Duration::from_secs(4), rx.recv())
        .await
        .unwrap()
        .unwrap();
    // Replace config.json with a directory so atomic save/rename onto it fails.
    std::fs::remove_file(&cfg_path).unwrap();
    std::fs::create_dir(&cfg_path).unwrap();
    let mut fail_cfg = rt.config_snapshot();
    fail_cfg.llm.direct.timeout_seconds = 240;
    assert!(rt.reload_config(fail_cfg).await.is_err());
    assert_eq!(rt.config_snapshot().llm.direct.timeout_seconds, 120);
    release3.send("完整结束。".into()).unwrap();
    let mut finished3 = String::new();
    timeout(Duration::from_secs(4), async {
        loop {
            match bus.recv().await.unwrap() {
                RuntimeEvent::BubbleFinalize {
                    turn_id, segment, ..
                } if turn_id == turn3 => {
                    finished3.push_str(&segment.display_text);
                }
                RuntimeEvent::TurnCancelled { turn_id } if turn_id == turn3 => {
                    panic!("failed save must not cancel active turn");
                }
                RuntimeEvent::TurnFinished { turn_id, .. } if turn_id == turn3 => break,
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(finished3, "前半句完整结束。");

    server.abort();
    rt.shutdown().await;
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn model_reply_wait_legacy_save_reload_and_restart() {
    let dir = std::env::temp_dir().join(format!("mea-wait-{}", meapet_config::generate_hex_id(12)));
    std::fs::create_dir(&dir).unwrap();
    let f = Fixture(dir, None);
    let mut saved = serde_json::to_value(meapet_config::ConfigV2::default()).unwrap();
    assert_eq!(saved["llm"]["direct"]["timeout_seconds"], 60);
    let agent = saved["llm"]["agent"]["timeout_seconds"].clone();
    saved["llm"]["direct"]
        .as_object_mut()
        .unwrap()
        .remove("timeout_seconds");
    saved["llm"]["direct"]["api_key"] = json!("");
    saved["tts"]["enabled"] = json!(false);
    std::fs::write(f.0.join("config.json"), serde_json::to_vec(&saved).unwrap()).unwrap();
    let rt = f.open().await;
    assert_eq!(rt.config_snapshot().llm.direct.timeout_seconds, 60);
    let old = rt.config_snapshot().onebot;
    for secs in [120, 180, 300, 600] {
        let mut body = rt.config_snapshot().redacted_for_panel();
        body.llm.direct.timeout_seconds = secs;
        let (ok, _, payload) = invoke(
            &rt,
            true,
            PanelCommand::SaveConfig {
                config_json: serde_json::to_string(&body).unwrap(),
            },
        )
        .await;
        assert!(ok);
        assert_eq!(payload["llm"]["direct"]["timeout_seconds"], secs);
        assert_eq!(rt.config_snapshot().llm.direct.timeout_seconds, secs);
        assert_eq!(rt.config_snapshot().onebot, old);
    }
    for secs in [0, 86401] {
        let mut body = rt.config_snapshot().redacted_for_panel();
        body.llm.direct.timeout_seconds = secs;
        assert!(
            !invoke(
                &rt,
                true,
                PanelCommand::SaveConfig {
                    config_json: serde_json::to_string(&body).unwrap()
                }
            )
            .await
            .0
        );
        assert_eq!(rt.config_snapshot().llm.direct.timeout_seconds, 600);
    }
    rt.shutdown().await;
    drop(rt);
    let again = f.open().await;
    assert_eq!(again.config_snapshot().llm.direct.timeout_seconds, 600);
    assert_eq!(
        again.config_snapshot().llm.agent.timeout_seconds,
        agent.as_u64().unwrap()
    );
    again.shutdown().await;
}

#[tokio::test]
#[ignore = "run with MEAPET_TEST_WORKER set to the local release worker"]
async fn onebot_chat_real_workflow_completion_cancel_revoke_failure_and_restart() {
    let fixture = Fixture::new();
    let rt = fixture.open().await;
    let mut peer = synthetic(&rt).await;
    assert!(call(&rt, json!({"action":"list"})).await["onebot_chat"]["ready"] == true);
    let setup = start_package(&rt, RAW).await;
    let card = job_done(&rt, &setup["job_id"]).await;
    assert_ne!(card["local_reuse"], true);
    assert_eq!(card["verified"], true, "{:?}", card["state"]);
    assert_eq!(settle(&rt, &card, "install").await["installed"], true);
    quiet(&mut peer).await;
    let q = ask(&rt, CHANGE).await;
    assert!(
        q["output"].as_str().is_some_and(|s| s.contains("个人 QQ")),
        "{q}"
    );
    let v = follow(&rt, &q, "我的 QQ 号是 12345678").await;
    assert_eq!(v["mode"], "notify", "{v}");
    assert!(!v.to_string().contains("secret-material"));
    assert!(call(&rt, json!({"action":"list"})).await["current"].is_null());
    quiet(&mut peer).await;
    let job = call(&rt, approve(&v)).await;
    assert!(job["job_id"].is_string(), "{job}");
    assert_eq!(call(&rt, approve(&v)).await["failed"], true);
    let card = job_done(&rt, &job["job_id"]).await;
    assert_eq!(
        card["output"],
        "- [ ] meapet-core · 1 个文件\n- [ ] meapet-qa · 1 个文件"
    );
    let req = accepted(&mut peer).await;
    assert_eq!(req["action"], "send_private_msg");
    assert_eq!(
        req["params"],
        json!({"user_id":12345678,"message":[{"type":"text","data":{"text":llm::TASK_OK}}]})
    );
    assert_eq!(notifications(&rt).await.as_array().unwrap().len(), 1);
    assert_eq!(card["local_reuse"], true);
    let shown = call(
        &rt,
        json!({"action":"decide","job_id":card["job_id"],"seal":card["seal"],
        "decision":"once","accepted":false}),
    )
    .await;
    assert_eq!(shown["state"], "delivered");
    assert_eq!(shown["accepted"], false);
    assert!(call(&rt, json!({"action":"list"})).await["current"].is_null());
    quiet(&mut peer).await;

    // The prior owner approval is a session-only destination, never a blanket grant.
    let v = ask(&rt, CHANGE).await;
    assert_eq!(v["mode"], "notify", "{v}");
    let job = call(&rt, approve(&v)).await;
    let revoked = ask(&rt, "撤销 QQ 通知").await;
    assert!(
        revoked["output"]
            .as_str()
            .is_some_and(|s| s.contains("已撤销")),
        "{revoked}"
    );
    let card = job_done(&rt, &job["job_id"]).await;
    assert_eq!(card["state"], "review");
    settle(&rt, &card, "once").await;
    quiet(&mut peer).await;

    let job = call(&rt, approve(&ask(&rt, CHANGE).await)).await;
    call(&rt, json!({"action":"cancel","job_id":job["job_id"]})).await;
    assert_eq!(job_done(&rt, &job["job_id"]).await["state"], "cancelled");
    assert!(notifications(&rt).await.to_string().contains("任务已取消"));
    quiet(&mut peer).await;

    // Subscribe to a real, independently started validation job whose regression fails.
    let mut bad: Value = serde_json::from_str(RAW).unwrap();
    bad["workflow"]["steps"][2]["op"] = json!("lines.sort.v1");
    bad["version"] = json!("1.1.0");
    bad["tests"] = json!([{"input":"apps/meapet-new/a","expect":"- [ ] meapet-new · 1 个文件"}]);
    let started = start_package(&rt, &bad.to_string()).await;
    let review = ask(&rt, "这个任务做完发 QQ 给我").await;
    let watched = call(&rt, approve(&review)).await;
    assert_eq!(watched["job_id"], started["job_id"]);
    let card = job_done(&rt, &started["job_id"]).await;
    assert_eq!(card["state"], "failed");
    let req = accepted(&mut peer).await;
    assert_eq!(
        req["params"]["message"],
        json!([{"type":"text","data":{"text":llm::TASK_ERROR}}])
    );
    assert!(notifications(&rt).await.to_string().contains("未成功"));
    settle(&rt, &card, "discard").await;
    quiet(&mut peer).await;

    let job = call(&rt, approve(&ask(&rt, CHANGE).await)).await;
    peer.close(None).await.unwrap();
    drop(peer);
    let card = job_done(&rt, &job["job_id"]).await;
    assert_eq!(card["state"], "review");
    assert!(notifications(&rt).await.to_string().contains("未发送"));
    settle(&rt, &card, "once").await;
    assert!(!serde_json::to_string(&rt.config_snapshot())
        .unwrap()
        .contains("secret-material"));
    rt.shutdown().await;
    drop(rt);
    let rt = fixture.open().await;
    let mut peer = synthetic(&rt).await;
    assert!(notifications(&rt).await.as_array().unwrap().is_empty());
    let fresh = ask(&rt, CHANGE).await;
    assert!(
        fresh["qq_next"].is_string(),
        "no personal target must survive restart"
    );
    quiet(&mut peer).await;
    rt.shutdown().await;
}
