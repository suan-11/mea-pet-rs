//! Only loopback listeners. Wildcard socket tests bind an ephemeral address
//! without calling listen(), so the machine never accepts external traffic.
use futures_util::{SinkExt, StreamExt};
use meapet_config::{OneBotConfig, OneBotReverseWsConfig};
use meapet_onebot::{validate_onebot_config, OneBotService};
use tokio::net::TcpSocket;
use tokio_tungstenite::{
    connect_async,
    tungstenite::{client::IntoClientRequest, Error, Message},
};

fn reverse_config() -> OneBotConfig {
    let mut cfg = OneBotConfig {
        enabled: true,
        reply_mode: "hub".into(),
        ..Default::default()
    };
    cfg.reverse_ws.enabled = true;
    cfg.reverse_ws.port = 0;
    cfg.reverse_ws.path = "/ws".into();
    cfg
}

#[tokio::test]
async fn reverse_bind_remote_requires_explicit_address_and_a_nonempty_token() {
    let mut cfg = reverse_config();
    for host in ["0.0.0.0", "192.0.2.14", "::", "[2001:db8::23]"] {
        cfg.reverse_ws.host = host.into();
        cfg.reverse_ws.allow_insecure_remote = false;
        cfg.reverse_ws.access_token = "synthetic".into();
        assert!(validate_onebot_config(&cfg)
            .iter()
            .any(|m| m.contains("allow_insecure_remote")));
        cfg.reverse_ws.allow_insecure_remote = true;
        assert!(validate_onebot_config(&cfg).is_empty());
        cfg.reverse_ws.access_token = "  ".into();
        assert!(validate_onebot_config(&cfg)
            .iter()
            .any(|m| m.contains("access_token")));
    }
    let wildcard = TcpSocket::new_v4().unwrap();
    let ip = OneBotReverseWsConfig::bind_ip("0.0.0.0").unwrap();
    wildcard.bind(std::net::SocketAddr::new(ip, 0)).unwrap();
    assert!(wildcard.local_addr().unwrap().ip().is_unspecified());
    drop(wildcard);

    let mut cfg = reverse_config();
    for host in ["localhost", "127.0.0.1", "127.0.0.2", "::1", "[::1]"] {
        cfg.reverse_ws.host = host.into();
        assert!(validate_onebot_config(&cfg).is_empty());
    }
    for host in [
        "ws://127.0.0.1:6199/ws",
        "127.0.0.1:6199",
        "unknown.invalid",
        "",
        "255.255.255.255",
    ] {
        cfg.reverse_ws.host = host.into();
        assert!(validate_onebot_config(&cfg)
            .iter()
            .any(|m| m.starts_with("onebot.reverse_ws.host")));
    }
    cfg.reverse_ws.host = "127.0.0.1".into();
    for path in [
        "ws://bad/ws",
        "/:id",
        "/path/*all",
        "/ws?token=fake",
        "/../ws",
        "/x#test",
    ] {
        cfg.reverse_ws.path = path.into();
        assert!(validate_onebot_config(&cfg)
            .iter()
            .any(|m| m.starts_with("onebot.reverse_ws.path")));
    }
}

#[tokio::test]
async fn reverse_bind_reload_and_custom_path_accept_only_authenticated_clients() {
    let mut cfg = reverse_config();
    cfg.reverse_ws.access_token = "synthetic-only".into();
    for (path, expected) in [
        ("/ws", "/ws"),
        ("custom/v11", "/custom/v11"),
        ("/onebot/v11/ws", "/onebot/v11/ws"),
    ] {
        cfg.reverse_ws.path = path.into();
        let service = OneBotService::start(cfg.clone()).await.unwrap();
        let addr = &service.listening_addrs()[0];
        cfg.reverse_ws.port = addr.parse::<std::net::SocketAddr>().unwrap().port();
        let url = format!("ws://{addr}{expected}");
        let err = connect_async(&url).await.unwrap_err();
        assert!(matches!(err, Error::Http(r) if r.status().as_u16() == 401));
        let err = connect_async(format!("ws://{addr}/wrong"))
            .await
            .unwrap_err();
        assert!(matches!(err, Error::Http(r) if r.status().as_u16() == 404));
        let mut req = url.into_client_request().unwrap();
        req.headers_mut()
            .insert("authorization", "Bearer synthetic-only".parse().unwrap());
        let (mut stream, response) = connect_async(req).await.unwrap();
        assert_eq!(response.status().as_u16(), 101);
        stream.send(Message::Ping(vec![9])).await.unwrap();
        assert_eq!(
            stream.next().await.unwrap().unwrap(),
            Message::Pong(vec![9])
        );
        stream.close(None).await.unwrap();
        service.shutdown_for_reload().await;
    }
}
