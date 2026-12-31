//! Each capability has its own ordered pool. Selection stops at the first
//! ready candidate; no prompt or image is sent by this ordering layer.
use super::{Need, Use};
use meapet_config::router::{capability_for, Capability, RouterConfig};

fn independent(usage: Use) -> bool {
    matches!(
        capability_for(usage),
        Some(Capability::Vision | Capability::Tools | Capability::Hearing | Capability::Video)
    )
}

/// A conversational model lock does not grant or remove other capabilities.
/// An explicit memory-model override remains binding for consolidation.
pub(super) fn locked(n: &Need<'_>) -> bool {
    !n.choice.model.is_empty() && !independent(n.usage)
}

/// Existing profiles without a text order keep scene/adaptive routing.
/// A dedicated queue cannot be reordered by the previous conversation.
pub(super) fn fixed_order(r: &RouterConfig, usage: Use) -> bool {
    independent(usage)
        || capability_for(usage)
            .and_then(|cap| r.capability_order.get(&cap))
            .is_some_and(|ids| !ids.is_empty())
}

fn queue(r: &RouterConfig, cap: Capability) -> Vec<usize> {
    let mut order = r.ordered_indices(cap);
    order.retain(|&i| r.models[i].capability_enabled(cap));
    order
}

pub(super) fn indices(r: &RouterConfig, usage: Use) -> Vec<usize> {
    match capability_for(usage) {
        Some(cap) => queue(r, cap),
        None => (0..r.models.len()).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::super::{preflight_chat, ranks, select};
    use super::*;
    use crate::{AppRuntime, ConfigV2, RuntimeEvent, RuntimeOptions};
    use axum::{
        http::StatusCode,
        response::IntoResponse,
        routing::{get, post},
        Json, Router,
    };
    use meapet_config::router::{Billing, Choice, Scene};
    use meapet_protocol::ChatAttachment;
    use serde_json::{json, Value};
    use std::{
        sync::{Arc, Mutex},
        time::Duration,
    };

    fn need(usage: Use, choice: &Choice) -> Need<'_> {
        Need {
            usage,
            choice,
            tokens: 128,
            text: "继续",
            previous: Some("qwen35".into()),
        }
    }

    #[test]
    fn independent_orders_override_sticky_and_never_bypass_a_disabled_capability() {
        use Capability::*;
        let mut cfg = ConfigV2::default();
        cfg.llm.mode = "direct".into();
        let r = &mut cfg.model_router;
        let mut third = r.models[0].clone();
        third.id = "third".into();
        third.model = "third".into();
        r.models.push(third);
        for m in &mut r.models {
            m.uses.push(Use::ToolRouting);
        }
        for (cap, order) in [
            (Chat, [1, 0, 2]),
            (Vision, [2, 0, 1]),
            (Hearing, [0, 2, 1]),
            (Tools, [2, 1, 0]),
            (Video, [1, 2, 0]),
        ] {
            r.capability_order.insert(
                cap,
                order[..2]
                    .iter()
                    .map(|&i: &usize| r.models[i].id.clone())
                    .collect(),
            );
            assert_eq!(queue(r, cap), order);
        }
        r.models[2].disabled_capabilities = vec![Vision, Video];
        r.models[0].disabled_capabilities = vec![Hearing, Tools];
        assert_eq!(queue(r, Hearing), [2, 1]);
        assert_eq!(queue(r, Video), [1, 0]);
        assert_eq!(capability_for(Use::Asr), None);
        let lock = Choice {
            model: "qwen35".into(),
            ..Default::default()
        };
        let rank = |u, c: &Choice| ranks(&cfg, &need(u, c), Scene::Quick);
        assert_eq!(rank(Use::Chat, &Choice::default()), [1, 0, 2]);
        assert_eq!(rank(Use::Chat, &lock), [0]);
        assert_eq!(rank(Use::Vision, &lock), [0, 1]);
        assert_eq!(rank(Use::ToolRouting, &lock), [2, 1]);
        assert_eq!(rank(Use::SkillGeneration, &lock), [2, 1]);
        cfg.model_router.models[0]
            .disabled_capabilities
            .push(Vision);
        cfg.model_router.models[1].uses = vec![Use::Vision];
        assert_eq!(ranks(&cfg, &need(Use::Vision, &lock), Scene::Vision), [1]);
        preflight_chat(&cfg, &lock, "图", true).unwrap();
        for i in [0, 2] {
            cfg.model_router.models[i].authorized = false;
        }
        assert!(preflight_chat(&cfg, &lock, "对话", false).is_err());
        preflight_chat(&cfg, &lock, "图", true).unwrap();
        cfg.model_router.models[1].authorized = false;
        assert!(preflight_chat(&cfg, &lock, "图", true).is_err());
    }

    #[test]
    fn prioritizing_a_remote_model_never_overrules_cost_or_image_privacy() {
        let mut cfg = ConfigV2::default();
        let m = &mut cfg.model_router.models[1];
        m.api_base = "https://example.invalid/v1".into();
        m.billing = Billing::Free;
        cfg.model_router
            .capability_order
            .insert(Capability::Vision, vec!["qwen4".into()]);
        let rank =
            |cfg: &ConfigV2, choice: &Choice| ranks(cfg, &need(Use::Vision, choice), Scene::Vision);
        let normal = Choice::default();
        // Manual chat images follow the model's Vision switch and local_only/free_mode,
        // NOT vision.allow_cloud (which is reserved for background screen capture / watcher).
        cfg.vision.allow_cloud = false;
        assert_eq!(rank(&cfg, &normal), [0, 1]);
        cfg.model_router.free_mode = false;
        assert_eq!(rank(&cfg, &normal), [1, 0]);
        assert_eq!(
            rank(
                &cfg,
                &Choice {
                    local_only: true,
                    ..normal.clone()
                }
            ),
            [0]
        );
        cfg.model_router.free_mode = true;
        for billing in [Billing::Unknown, Billing::PayAsYouGo] {
            cfg.model_router.models[1].billing = billing;
            assert_eq!(rank(&cfg, &normal), [0]);
        }
        // Subscription & FreeQuota work directly without extra global toggles.
        for billing in [Billing::FreeQuota, Billing::Subscription] {
            cfg.model_router.models[1].billing = billing;
            assert_eq!(rank(&cfg, &normal), [0, 1]);
        }
    }

    const PNG: &str =
        "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+/l3sAAAAASUVORK5CYII=";
    async fn send(rt: &Arc<AppRuntime>, text: &str, image: bool) -> Result<usize, String> {
        let attachments = if image {
            vec![ChatAttachment {
                file_name: "test.png".into(),
                media_type: "image/png".into(),
                base64_data: PNG.into(),
                sha256: None,
            }]
        } else {
            vec![]
        };
        let mut rx = rt.subscribe();
        let id = rt.submit_floating_chat(text.into(), attachments)?;
        tokio::time::timeout(Duration::from_secs(6), async {
            let mut count = 0;
            loop {
                match rx.recv().await.unwrap() {
                    RuntimeEvent::BubbleFinalize { turn_id, .. } if turn_id == id => count += 1,
                    RuntimeEvent::TurnFailed {
                        turn_id,
                        safe_message,
                        ..
                    } if turn_id == id => return Err(safe_message),
                    RuntimeEvent::TurnFinished { turn_id, .. } if turn_id == id => {
                        return Ok(count)
                    }
                    _ => {}
                }
            }
        })
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn loopback_falls_back_on_metadata_and_sends_each_turn_exactly_once() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
        let calls = Arc::new(Mutex::new(Vec::<Value>::new()));
        let log = calls.clone();
        let models = || async {
            Json(json!({"data":[
                {"id":"text","images":false},
                {"id":"cold","loaded":false},
                {"id":"unsupported","images":false},
                {"id":"tiny","images":true,"context_length":32},
                {"id":"visual","images":true,"context_length":16384},
                {"id":"tools","context_length":8192},
                {"id":"backup","images":true}
            ]}))
        };
        let reply = move |Json(req): Json<Value>| {
            let fail = req.to_string().contains("fixture-503");
            log.lock().unwrap().push(req);
            async move {
                if fail {
                    return StatusCode::SERVICE_UNAVAILABLE.into_response();
                }
                let segment = concat!(
                    "<MEAPET_SEGMENT><DISPLAY>收到</DISPLAY><META>",
                    r#"{"voice_text":"收到","voice_language":"zh-CN","mood":"happy","tts_style":""}"#,
                    "</META></MEAPET_SEGMENT><MEAPET_DONE />"
                );
                let chunk = json!({"choices":[{"delta":{"content":segment}}]});
                (
                    [("content-type", "text/event-stream")],
                    format!("data: {chunk}\n\ndata: [DONE]\n\n"),
                )
                    .into_response()
            }
        };
        let app = Router::new()
            .route("/v1/models", get(models))
            .route("/v1/chat/completions", post(reply));
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let rt = AppRuntime::start(RuntimeOptions::headless_in_memory())
            .await
            .unwrap();
        let mut cfg = rt.config_snapshot();
        cfg.llm.mode = "direct".into();
        cfg.llm.direct.max_tokens = 256;
        cfg.tts.enabled = false;
        cfg.memory.enabled = false;
        let r = &mut cfg.model_router;
        let template = r.models[1].clone();
        r.models = [
            "backup",
            "text",
            "cold",
            "unsupported",
            "tiny",
            "visual",
            "tools",
        ]
        .map(|id| {
            let mut m = template.clone();
            m.api_base = endpoint.clone();
            m.id = id.into();
            m.model = id.into();
            m.uses = match id {
                "text" => vec![Use::Chat],
                "tools" => vec![Use::ToolRouting],
                "cold" => vec![Use::Vision, Use::ToolRouting],
                _ => vec![Use::Vision],
            };
            m
        })
        .to_vec();
        r.default_choice.model = "text".into();
        r.capability_order.insert(
            Capability::Vision,
            ["cold", "unsupported", "tiny", "visual"]
                .map(String::from)
                .to_vec(),
        );
        r.capability_order
            .insert(Capability::Tools, vec!["cold".into(), "tools".into()]);
        let selected = select(
            &cfg,
            need(Use::ToolRouting, &cfg.model_router.default_choice),
        )
        .await
        .unwrap();
        assert_eq!(selected.entry.id, "tools");
        assert_eq!(selected.entry.context_window, 8192);
        assert!(calls.lock().unwrap().is_empty());
        rt.reload_config(cfg).await.unwrap();
        for (text, image) in [
            ("你好", false),
            ("", true),
            ("图里有什么？", true),
            ("继续", false),
        ] {
            assert_eq!(send(&rt, text, image).await.unwrap(), 1);
        }
        // Once a prompt has left the host, a server error must never move it
        // to the remaining ready backup or retry the same request.
        assert!(send(&rt, "fixture-503", true).await.is_err());
        let mut cfg = rt.config_snapshot();
        for m in &mut cfg.model_router.models {
            m.disabled_capabilities.push(Capability::Vision);
        }
        rt.reload_config(cfg).await.unwrap();
        assert!(send(&rt, "", true)
            .await
            .unwrap_err()
            .contains("图片未发送"));
        rt.shutdown().await;
        server.abort();
        let requests = calls.lock().unwrap();
        assert_eq!(requests.len(), 5);
        for (req, expected) in requests
            .iter()
            .zip(["text", "visual", "visual", "text", "visual"])
        {
            assert_eq!(req["model"], expected);
            assert_eq!(
                req.to_string().matches(PNG).count(),
                usize::from(expected == "visual")
            );
        }
    }
}
