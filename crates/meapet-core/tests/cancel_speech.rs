//! Exercise the real stream parser, async TTS and turn lifecycle. Neither
//! fixture has access to a microphone, account or external network service.
use axum::{routing::post, Router};
use meapet_core::{AppRuntime, RuntimeEvent, RuntimeOptions};
use meapet_protocol::TurnStatus;
use std::{sync::Arc, time::Duration};
use tokio::{net::TcpListener, sync::Notify, time::timeout};

const MOCK_REPLY: &str = concat!(
    "data: {\"choices\":[{\"delta\":{\"content\":\"<MEAPET_SEGMENT><DISPLAY>先喝口水。</DISPLAY>\"}}]}\n\n",
    "data: {\"choices\":[{\"delta\":{\"content\":\"<META>{\\\"voice_text\\\":\\\"先喝口水。\\\",\\\"voice_language\\\":\\\"zh-CN\\\",\\\"mood\\\":\\\"happy\\\",\\\"tts_style\\\":\\\"\\\"}</META></MEAPET_SEGMENT><MEAPET_DONE />\"}}]}\n\n",
    "data: [DONE]\n\n"
);

#[tokio::test]
async fn cancelling_during_synthesis_records_one_cancelled_turn_and_unblocks_the_next() {
    let started = Arc::new(Notify::new());
    let notify = Arc::clone(&started);
    let server = Router::new()
        .route(
            "/llm/v1/models",
            axum::routing::get(|| async {
                axum::Json(serde_json::json!({"data":[{"id":"gpt-4o-mini"}]}))
            }),
        )
        .route(
            "/llm/v1/chat/completions",
            post(|| async { ([("content-type", "text/event-stream")], MOCK_REPLY) }),
        )
        .route(
            "/voice/chat/completions",
            post(move || async move {
                notify.notify_one();
                std::future::pending::<&'static str>().await
            }),
        );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move { axum::serve(listener, server).await.unwrap() });
    let rt = AppRuntime::start(RuntimeOptions::headless_in_memory())
        .await
        .unwrap();
    let mut config = rt.config_snapshot();
    config.llm.mode = "direct".into();
    config.llm.direct.protocol = "openai_chat".into();
    config.llm.direct.api_base = format!("http://{addr}/llm");
    config.llm.direct.api_key = "local-fixture".into();
    config.tts.enabled = true;
    config.tts.engine = "mimo".into();
    config.tts.api_base = format!("http://{addr}/voice");
    config.tts.api_key = "local-fixture".into();
    config.model_router.models = serde_json::from_value(serde_json::json!([
        {"id":"text","api_base":config.llm.direct.api_base,"model":config.llm.direct.model,
         "protocol":"openai_chat","billing":"local","authorized":true,"uses":["chat"]},
        {"id":"speech","api_base":config.tts.api_base,"model":config.tts.model,
         "protocol":"mimo_tts","billing":"local","authorized":true,"uses":["tts"]}
    ]))
    .unwrap();
    config.tts.voice_clone = false;
    config.tts.translation.prefer_model_target_lang = false;
    config.tts.translation.translate_when_unsupported = false;
    rt.reload_config(config.clone()).await.unwrap();
    let mut rx = rt.subscribe();

    let first = rt.submit_chat("等合成开始就取消", "test").unwrap();
    timeout(Duration::from_secs(8), started.notified())
        .await
        .expect("the stream must submit a voice request");
    rt.cancel_current_turn().await;
    let mut cancellations = 0;
    let mut replies = Vec::new();
    timeout(Duration::from_secs(8), async {
        let mut second = None;
        loop {
            match rx.recv().await.unwrap() {
                RuntimeEvent::TurnCancelled { turn_id } => {
                    assert_eq!(turn_id, first);
                    cancellations += 1;
                    let turns = rt
                        .memory()
                        .load_conversation_turns(Some(&rt.current_conversation_key()), 10)
                        .unwrap();
                    assert_eq!(turns.len(), 1);
                    assert_eq!(turns[0].status, TurnStatus::Cancelled);
                    assert!(turns[0].segments.is_empty());
                    assert!(second.is_none(), "duplicate cancellation");
                    config.tts.enabled = false;
                    rt.reload_config(config.clone()).await.unwrap();
                    second = Some(rt.submit_chat("下一轮", "test").unwrap());
                }
                RuntimeEvent::BubbleFinalize {
                    turn_id,
                    segment,
                    has_audio,
                    ..
                } => {
                    assert_eq!(Some(&turn_id), second.as_ref());
                    assert!(!has_audio);
                    replies.push(segment.display_text);
                }
                RuntimeEvent::TurnFinished { turn_id, .. } => {
                    assert_eq!(Some(turn_id), second);
                    break;
                }
                RuntimeEvent::TurnFailed { .. } => panic!("a cancellation is not a failure"),
                _ => {}
            }
        }
    })
    .await
    .expect("cancellation must not wait for the speech service");
    assert_eq!(cancellations, 1);
    assert_eq!(replies, ["先喝口水。"]);
    rt.shutdown().await;
    handle.abort();
}

#[tokio::test]
async fn cancelling_agent_turn_sends_one_cancel_before_next_submit() {
    use futures_util::{SinkExt, StreamExt};
    use meapet_agent::AgentEnvelope;
    use serde_json::json;
    use tokio_tungstenite::{accept_async, tungstenite::Message};

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let submitted = Arc::new(Notify::new());
    let notify = Arc::clone(&submitted);
    let gateway = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut ws = accept_async(stream).await.unwrap();
        let decode =
            |msg: Message| serde_json::from_str::<AgentEnvelope>(msg.to_text().unwrap()).unwrap();
        let hello = decode(ws.next().await.unwrap().unwrap());
        assert_eq!(hello.msg_type, "control.hello");
        let ready = AgentEnvelope::new(
            "control.ready",
            "ready",
            &hello.session_id,
            &hello.id,
            json!({
                "version":"1.0","authenticated":true,"agent_name":"Test","server_version":"1",
                "capabilities":{"chat":{"submit":true,"streaming":true,"cancel":true},
                                "tools":{"dynamic":true,"call":true,"cancel":true}},
                "required_extensions":[]
            })
            .as_object()
            .unwrap()
            .clone(),
            Default::default(),
        );
        ws.send(Message::Text(serde_json::to_string(&ready).unwrap()))
            .await
            .unwrap();
        let mut first = None;
        let mut cancelled = Vec::new();
        while let Some(msg) = ws.next().await {
            let msg = msg.unwrap();
            if !msg.is_text() {
                continue;
            }
            let frame = decode(msg);
            match frame.msg_type.as_str() {
                "chat.submit" if first.is_none() => {
                    first = Some(frame.id);
                    notify.notify_one();
                }
                "chat.cancel" => cancelled.push(frame.reply_to),
                "chat.submit" => {
                    assert_ne!(first.as_ref(), Some(&frame.id));
                    return (first.unwrap(), cancelled);
                }
                _ => {}
            }
        }
        panic!("gateway closed before second request");
    });
    let rt = AppRuntime::start(RuntimeOptions::headless_in_memory())
        .await
        .unwrap();
    let mut cfg = rt.config_snapshot();
    cfg.llm.mode = "agent".into();
    cfg.llm.agent.kind = "agent_link".into();
    cfg.llm.agent.base_url = format!("ws://{addr}/agent-link");
    cfg.llm.agent.auth_token = "local-test-agent-token".into();
    cfg.model_router.models = serde_json::from_value(serde_json::json!([
        {"id":"local-agent","api_base":cfg.llm.agent.base_url,
         "model":if cfg.llm.agent.model.is_empty(){"default"}else{&cfg.llm.agent.model},
         "protocol":"agent_link","billing":"local","authorized":true,"uses":["agent"]}
    ]))
    .unwrap();
    rt.reload_config(cfg).await.unwrap();
    let mut events = rt.subscribe();
    let tid = rt.submit_chat("第一轮", "test").unwrap();
    timeout(Duration::from_secs(8), submitted.notified())
        .await
        .expect("no first request");
    rt.cancel_current_turn().await;
    timeout(Duration::from_secs(8), async {
        loop {
            match events.recv().await.unwrap() {
                RuntimeEvent::TurnCancelled { turn_id } => {
                    assert_eq!(turn_id, tid);
                    break;
                }
                RuntimeEvent::TurnFailed { .. } | RuntimeEvent::TurnFinished { .. } => {
                    panic!("wrong terminal event")
                }
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    rt.submit_chat("第二轮", "test").unwrap();
    let (request, cancelled) = timeout(Duration::from_secs(8), gateway)
        .await
        .unwrap()
        .unwrap();
    rt.shutdown().await;
    assert_eq!(request, tid);
    assert_eq!(cancelled, [tid]);
}
