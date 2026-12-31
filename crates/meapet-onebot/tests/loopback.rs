//! Local, disposable OneBot peers. No account, real bot or external messages.
use axum::{
    extract::OriginalUri,
    http::{HeaderMap, StatusCode},
    routing::post,
    Json, Router,
};
use futures_util::{SinkExt, StreamExt};
use meapet_config::OneBotConfig;
use meapet_onebot::{OneBotService, PendingTurn};
use serde_json::{json, Value};
use std::{sync::Arc, time::Duration};
use tokio::{
    net::TcpListener,
    sync::mpsc,
    time::{sleep, timeout},
};
use tokio_tungstenite::{
    accept_hdr_async,
    tungstenite::{handshake::server::Request, Message},
};

const MAX_WAIT: Duration = Duration::from_secs(6);

fn event(id: i64) -> Value {
    json!({
        "post_type":"message", "message_type":"private", "self_id":1221, "user_id":321,
        "message_id":id, "sender":{"nickname":"测试同学"}, "message":format!("测试消息{id}")
    })
}

async fn next_turn(service: &OneBotService) -> PendingTurn {
    timeout(MAX_WAIT, async {
        loop {
            if let Some(turn) = service.take_ready_turn() {
                return turn;
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("queued OneBot message")
}

#[tokio::test]
async fn forward_ws_reconnects_and_routes_the_second_reply_to_the_new_session() {
    let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut cfg = OneBotConfig {
        enabled: true,
        reply_mode: "pet".into(),
        ..Default::default()
    };
    cfg.forward_ws.enabled = true;
    cfg.forward_ws.url = format!("ws://{}/v11", upstream.local_addr().unwrap());
    cfg.forward_ws.access_token = "local-forward".into();
    cfg.forward_ws.reconnect = true;
    cfg.forward_ws.reconnect_initial_ms = 200;
    let service = OneBotService::start(cfg).await.unwrap();

    for round in 1..=2 {
        let (tcp, addr) = timeout(MAX_WAIT, upstream.accept()).await.unwrap().unwrap();
        assert!(addr.ip().is_loopback());
        let mut ws = accept_hdr_async(tcp, |req: &Request, resp| {
            assert_eq!(req.uri().path(), "/v11");
            assert_eq!(req.headers()["authorization"], "Bearer local-forward");
            Ok(resp)
        })
        .await
        .unwrap();
        ws.send(Message::Text(event(round).to_string()))
            .await
            .unwrap();
        let turn = next_turn(&service).await;
        assert_eq!(turn.source, "forward_ws");
        assert!(turn.prompt.contains(&format!("测试消息{round}")));
        let copy = Arc::clone(&service);
        let send =
            tokio::spawn(async move { copy.complete_turn(&turn.turn_id, "收到测试消息").await });
        let msg = timeout(MAX_WAIT, ws.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let request: Value = serde_json::from_str(msg.to_text().unwrap()).unwrap();
        assert_eq!(request["action"], "send_private_msg");
        assert_eq!(request["params"]["user_id"], 321);
        assert_eq!(
            request["params"]["message"][0]["data"]["text"],
            "收到测试消息"
        );
        let ack =
            json!({"status":"ok","retcode":0,"data":{"message_id":round},"echo":request["echo"]});
        ws.send(Message::Text(ack.to_string())).await.unwrap();
        assert!(timeout(MAX_WAIT, send).await.unwrap().unwrap());
        ws.close(None).await.unwrap();
    }
    let stats = service.stats();
    assert_eq!(
        (stats.events_in, stats.replies_sent, stats.replies_failed),
        (2, 2, 0)
    );
    service.shutdown();
}

async fn submit_http(service: &OneBotService, id: i64) {
    let address = &service.listening_addrs()[0];
    let response = reqwest::Client::new()
        .post(format!("http://{address}/onebot/v11/http"))
        .timeout(MAX_WAIT)
        .bearer_auth("local-events")
        .json(&event(id))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
async fn http_post_and_actions_preserve_queue_order_and_hub_quick_replies() {
    let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = upstream.local_addr().unwrap();
    let (events, mut received) = mpsc::channel::<(String, Value)>(16);
    let handler =
        move |OriginalUri(uri): OriginalUri, headers: HeaderMap, Json(body): Json<Value>| {
            let events = events.clone();
            async move {
                let key = if uri.path() == "/subscriber" {
                    "local-push"
                } else {
                    "local-api"
                };
                assert_eq!(
                    headers["authorization"].to_str().unwrap(),
                    format!("Bearer {key}")
                );
                events.send((uri.path().to_owned(), body)).await.unwrap();
                match uri.path() {
                    "/subscriber" => (StatusCode::OK, Json(json!({"reply":"收到推送"}))),
                    "/api/send_private_msg" => (StatusCode::NOT_FOUND, Json(json!({}))),
                    "/api/" => (
                        StatusCode::OK,
                        Json(json!({"status":"ok","retcode":0,"data":{"message_id":4}})),
                    ),
                    _ => panic!("unexpected OneBot route"),
                }
            }
        };
    let app = Router::new().fallback(post(handler));
    let server = tokio::spawn(async move { axum::serve(upstream, app).await.unwrap() });
    let mut cfg = OneBotConfig {
        enabled: true,
        reply_mode: "pet".into(),
        ..Default::default()
    };
    cfg.http_post.enabled = true;
    cfg.http_post.access_token = "local-events".into();
    cfg.http_post.port = 0;
    cfg.http_api.enabled = true;
    cfg.http_api.api_base = format!("http://{address}/api");
    cfg.http_api.access_token = "local-api".into();
    cfg.queue.max_pending = 1;
    let service = OneBotService::start(cfg.clone()).await.unwrap();

    submit_http(&service, 1).await;
    let turn = next_turn(&service).await;
    assert!(turn.prompt.contains("测试消息1"));
    assert_eq!(turn.source, "http_post");
    submit_http(&service, 2).await;
    submit_http(&service, 3).await;
    assert_eq!(service.stats().turns_dropped, 1);
    assert!(service.take_ready_turn().is_none());
    assert!(!service.complete_turn("stale", "过期").await);
    assert!(service.complete_turn(&turn.turn_id, "本地回信").await);
    let (route, body) = timeout(MAX_WAIT, received.recv()).await.unwrap().unwrap();
    assert_eq!(route, "/api/send_private_msg");
    assert_eq!(body["user_id"], 321);
    assert_eq!(body["message"][0]["data"]["text"], "本地回信");
    let (route, fallback) = timeout(MAX_WAIT, received.recv()).await.unwrap().unwrap();
    assert_eq!(route, "/api/");
    assert_eq!(fallback, json!({"action":"send_private_msg","params":body}));
    let pending = next_turn(&service).await;
    assert!(pending.prompt.contains("测试消息2"));
    service.fail_turn(&pending.turn_id, None).await;
    assert!(service.take_ready_turn().is_none());
    assert_eq!(service.stats().replies_sent, 1);
    service.shutdown();

    cfg.reply_mode = "hub".into();
    cfg.hub.enabled = true;
    cfg.hub.port = 0;
    cfg.hub.access_token = "local-hub".into();
    cfg.hub.push_token = "local-push".into();
    cfg.hub.push_urls = vec![format!("http://{address}/subscriber")];
    let hub = OneBotService::start(cfg).await.unwrap();
    submit_http(&hub, 4).await;
    assert_eq!(
        timeout(MAX_WAIT, received.recv()).await.unwrap().unwrap(),
        ("/subscriber".into(), event(4))
    );
    let (route, action) = timeout(MAX_WAIT, received.recv()).await.unwrap().unwrap();
    assert_eq!(route, "/api/send_private_msg");
    assert_eq!(action["message"][0]["data"]["text"], "收到推送");
    let (route, fallback) = timeout(MAX_WAIT, received.recv()).await.unwrap().unwrap();
    assert_eq!(route, "/api/");
    assert_eq!(fallback["params"], action);
    assert!(hub.take_ready_turn().is_none());
    assert_eq!(hub.stats().hub_broadcasts, 1);
    hub.shutdown();
    server.abort();
}
