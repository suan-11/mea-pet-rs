//! Loopback-only synthetic OneBot transport shared by the test suite and QA CLI.
use super::AppRuntime;
use futures_util::{SinkExt, StreamExt};
use meapet_protocol::{PanelCommand, PanelToPet, PetSnapshot, PetToPanel};
use serde_json::Value;
use std::sync::Arc;
use tokio_tungstenite::{
    connect_async,
    tungstenite::{client::IntoClientRequest, Message},
};

pub(super) async fn invoke(
    rt: &Arc<AppRuntime>,
    verified: bool,
    command: PanelCommand,
) -> (bool, String, Value) {
    let mut envelope = PanelToPet::new(1, command);
    envelope.verified_panel = verified;
    let worker = Arc::clone(rt);
    let handle = tokio::runtime::Handle::current();
    let response = tokio::task::spawn_blocking(move || {
        worker.handle_ipc_request(envelope, &handle, PetSnapshot::default)
    })
    .await
    .unwrap();
    let PetToPanel::JsonResponse {
        ok,
        detail,
        payload,
        ..
    } = response
    else {
        panic!("expected a result");
    };
    (ok, detail, payload)
}

pub(super) type Peer =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

pub(super) async fn synthetic(rt: &Arc<AppRuntime>) -> Peer {
    let mut cfg = rt.config_snapshot();
    synthetic_model(&mut cfg).await;
    synthetic_with(rt, cfg).await
}
#[path = "fixture_llm.rs"]
pub(super) mod llm;
pub(super) async fn synthetic_model(cfg: &mut meapet_config::ConfigV2) {
    llm::install(cfg).await;
}
pub(super) async fn synthetic_with(rt: &Arc<AppRuntime>, mut cfg: meapet_config::ConfigV2) -> Peer {
    cfg.tts.enabled = false;
    cfg.onebot.enabled = true;
    cfg.onebot.reverse_ws.enabled = true;
    cfg.onebot.reverse_ws.port = 0;
    cfg.onebot.reverse_ws.path = "/ws".into();
    cfg.onebot.reverse_ws.access_token = meapet_config::generate_hex_id(24);
    cfg.onebot.allow.private = true;
    cfg.onebot.allow.groups = true;
    cfg.onebot.allow.users = vec![12345678, 23456789, 34567890];
    cfg.onebot.allow.group_ids = vec![23456789];
    cfg.onebot.reply_mode = "hub".into();
    assert!(!cfg.onebot.hub.enabled);
    rt.reload_config(cfg).await.unwrap();
    attach(rt).await
}
pub(super) async fn attach(rt: &Arc<AppRuntime>) -> Peer {
    let service = rt.onebot_service().unwrap();
    let addr = &service.listening_addrs()[0];
    assert!(addr.starts_with("127.0.0.1:"));
    let mut req = format!("ws://{addr}/ws").into_client_request().unwrap();
    req.headers_mut().insert(
        "authorization",
        format!(
            "Bearer {}",
            rt.config_snapshot().onebot.reverse_ws.access_token
        )
        .parse()
        .unwrap(),
    );
    req.headers_mut()
        .insert("x-self-id", "34567890".parse().unwrap());
    let (mut socket, _) = connect_async(req).await.unwrap();
    socket.send(Message::Ping(vec![1])).await.unwrap();
    assert!(matches!(socket.next().await, Some(Ok(Message::Pong(_)))));
    socket
}
pub(super) fn cmd(request: Value) -> PanelCommand {
    PanelCommand::SkillTask { request }
}
pub(super) async fn call(rt: &Arc<AppRuntime>, request: Value) -> Value {
    let (ok, detail, v) = invoke(rt, true, cmd(request)).await;
    assert!(ok, "{detail}");
    v
}

pub(super) async fn ack(socket: &mut Peer, req: &Value, mut payload: Value) {
    payload["echo"] = req["echo"].clone();
    socket
        .send(Message::Text(payload.to_string()))
        .await
        .unwrap();
}
