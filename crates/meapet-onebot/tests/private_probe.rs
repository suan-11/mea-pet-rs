//! Loopback-only simulated upstream. No real bot, user data or network relay.
use futures_util::{SinkExt, StreamExt};
use meapet_config::OneBotConfig;
use meapet_onebot::{OneBotDoctorStatus, OneBotService};
use serde_json::{json, Value};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::time::{sleep, timeout};
use tokio_tungstenite::{
    connect_async,
    tungstenite::{client::IntoClientRequest, Message},
};

async fn fixture(token: bool) -> Arc<OneBotService> {
    let mut cfg = OneBotConfig {
        enabled: true,
        reply_mode: "hub".into(),
        ..Default::default()
    };
    cfg.allow.groups = false;
    cfg.allow.private = true;
    cfg.reverse_ws.enabled = true;
    cfg.reverse_ws.port = 0;
    cfg.reverse_ws.path = "/ws".into();
    if token {
        cfg.reverse_ws.access_token = "synthetic-test".into();
    }
    assert!(!cfg.hub.enabled);
    OneBotService::start(cfg).await.unwrap()
}

async fn connect(
    service: &OneBotService,
    n: usize,
) -> tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>> {
    let mut request = format!("ws://{}/ws", service.listening_addrs()[0])
        .into_client_request()
        .unwrap();
    request
        .headers_mut()
        .insert("Authorization", "Bearer synthetic-test".parse().unwrap());
    let (socket, _) = connect_async(request).await.unwrap();
    timeout(Duration::from_secs(2), async {
        while !matches!(service.doctor_status(), OneBotDoctorStatus::Running { upstream_senders, .. } if upstream_senders == n) {
            sleep(Duration::from_millis(5)).await;
        }
    }).await.unwrap();
    socket
}

#[tokio::test]
async fn private_probe_one_composed_action_and_no_repeat_even_when_receipt_is_uncertain() {
    for (reply, expected) in [
        (
            json!({"status":"ok","retcode":0,"data":{"message_id":71}}),
            "accepted",
        ),
        (
            json!({"status":"failed","retcode":100,"message":"untrusted"}),
            "rejected",
        ),
        (json!({"status":"ok","data":{"message_id":71}}), "unknown"),
        (json!({"status":"ok","retcode":0,"data":{}}), "unknown"),
        (Value::Null, "unknown"),
    ] {
        let service = fixture(true).await;
        let used = AtomicBool::new(false);
        assert_eq!(
            service
                .private_test(10001, &used, async {
                    Ok("模拟模型写出的测试文字".to_owned())
                })
                .await,
            "disconnected"
        );
        let mut socket = connect(&service, 1).await;
        assert_eq!(
            service
                .private_test(-1, &used, async {
                    Ok("模拟模型写出的测试文字".to_owned())
                })
                .await,
            "invalid"
        );
        assert!(!used.load(Ordering::Acquire));
        let peer = async {
            let frame = socket.next().await.unwrap().unwrap();
            let body: Value = serde_json::from_str(frame.to_text().unwrap()).unwrap();
            assert_eq!(body["action"], "send_private_msg");
            assert_eq!(
                body["params"],
                json!({"user_id":10001,"message":[
                    {"type":"text","data":{"text":"模拟模型写出的测试文字"}}
                ]})
            );
            assert_eq!(
                service
                    .private_test(10002, &used, async {
                        Ok("模拟模型写出的测试文字".to_owned())
                    })
                    .await,
                "already"
            );
            if reply.is_null() {
                socket.close(None).await.unwrap();
            } else {
                let mut receipt = reply;
                if expected != "accepted" {
                    receipt["echo"] = body["echo"].clone();
                }
                socket
                    .send(Message::Text(receipt.to_string()))
                    .await
                    .unwrap();
                assert!(timeout(Duration::from_millis(70), socket.next())
                    .await
                    .is_err());
            }
        };
        let (result, _) = timeout(Duration::from_secs(3), async {
            tokio::join!(
                service.private_test(10001, &used, async {
                    Ok("模拟模型写出的测试文字".to_owned())
                }),
                peer
            )
        })
        .await
        .unwrap();
        assert_eq!(result, expected);
        assert_eq!(
            service
                .private_test(10001, &used, async {
                    Ok("模拟模型写出的测试文字".to_owned())
                })
                .await,
            "already"
        );
        assert!(service.take_ready_turn().is_none());
        service.shutdown();
    }
}

#[tokio::test]
async fn private_probe_blocks_unauthenticated_and_ambiguous_without_sending() {
    for (token, expected) in [(false, "unauthenticated"), (true, "ambiguous")] {
        let service = fixture(token).await;
        let mut a = connect(&service, 1).await;
        let mut b = connect(&service, 2).await;
        let used = AtomicBool::new(false);
        assert_eq!(
            service
                .private_test(10001, &used, async {
                    Ok("模拟模型写出的测试文字".to_owned())
                })
                .await,
            expected
        );
        assert!(!used.load(Ordering::Acquire));
        assert!(timeout(Duration::from_millis(70), a.next()).await.is_err());
        assert!(timeout(Duration::from_millis(70), b.next()).await.is_err());
        service.shutdown();
    }
}

async fn send_and_ack(
    sock: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
) {
    let frame = sock.next().await.unwrap().unwrap();
    let body: Value = serde_json::from_str(frame.to_text().unwrap()).unwrap();
    let receipt = json!({"status":"ok","retcode":0,"data":{"message_id":77},"echo":body["echo"]});
    sock.send(Message::Text(receipt.to_string())).await.unwrap();
}

#[tokio::test]
async fn private_probe_allows_retry_after_cooldown_or_reconnect() {
    let service = fixture(true).await;
    let in_flight = AtomicBool::new(false);
    let mut socket = connect(&service, 1).await;
    let (res, _) = timeout(Duration::from_secs(3), async {
        tokio::join!(
            service.private_test_with_cooldown(
                10001,
                &in_flight,
                Duration::from_millis(60),
                async { Ok("第一条测试".to_owned()) }
            ),
            send_and_ack(&mut socket)
        )
    })
    .await
    .unwrap();
    assert_eq!(res, "accepted");
    assert!(!in_flight.load(Ordering::Acquire));
    assert_eq!(
        service
            .private_test_with_cooldown(10001, &in_flight, Duration::from_millis(60), async {
                Ok("冷却中".to_owned())
            })
            .await,
        "already"
    );
    sleep(Duration::from_millis(80)).await;
    let (res2, _) = timeout(Duration::from_secs(3), async {
        tokio::join!(
            service.private_test_with_cooldown(
                10001,
                &in_flight,
                Duration::from_millis(60),
                async { Ok("冷却后重试".to_owned()) }
            ),
            send_and_ack(&mut socket)
        )
    })
    .await
    .unwrap();
    assert_eq!(res2, "accepted");
    // Reconnect immediately resets cooldown even with a long cooldown window.
    socket.close(None).await.unwrap();
    drop(socket);
    timeout(Duration::from_secs(2), async {
        while !matches!(
            service.doctor_status(),
            OneBotDoctorStatus::Running {
                upstream_senders: 0,
                ..
            }
        ) {
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    let mut socket2 = connect(&service, 1).await;
    let (res3, _) = timeout(Duration::from_secs(3), async {
        tokio::join!(
            service.private_test_with_cooldown(10001, &in_flight, Duration::from_secs(60), async {
                Ok("重连后重试".to_owned())
            }),
            send_and_ack(&mut socket2)
        )
    })
    .await
    .unwrap();
    assert_eq!(res3, "accepted");
    service.shutdown();
}
