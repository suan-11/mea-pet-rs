//! Headless privacy-first in-memory screen capture, per-shot consent lock,
//! and `inherit`/`relay` vision routing for MeaPet (`docs/backend-and-control.md` §7).
//!
//! Strictly UI-free: zero `winit`, `tauri`, OpenGL, or WebView dependencies.

pub mod capture;
pub mod consent;
pub mod observation;
pub mod policy;
pub mod relay;
pub mod watcher;

use std::sync::Arc;
use std::time::Duration;

use meapet_config::{LlmConfig, VisionConfig};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub use capture::{
    enumerate_visible_windows, CaptureError, CapturedImage, NativeScreenCapturer, ScreenCapturer,
    VisibleWindowInfo,
};
pub use consent::{
    AlwaysDenyPrompter, CaptureRegion, CaptureScope, ConsentBroker, ConsentOutcome,
    ConsentPrompter, ConsentRequest,
};
pub use observation::{parse_vision_observation, VisionObservation};
pub use policy::{
    effective_relay_endpoint, is_local_endpoint, main_model_supports_vision, resolve_vision_route,
    VisionMode, VisionRoute,
};
pub use relay::relay_observe_image;
pub use watcher::{build_watch_prompt, compute_next_watch_delay_ms, WatcherStatus};

/// Honest diagnostics snapshot for `--doctor --doctor-format json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum VisionDoctorStatus {
    Disabled,
    Ready {
        mode: String,
        allow_cloud: bool,
        has_interactive_prompter: bool,
    },
    Blocked {
        mode: String,
        reason: String,
    },
}

/// Result of a privacy-checked screen capture attempt.
#[derive(Clone, Debug)]
pub enum VisionCaptureResult {
    Captured {
        scope: CaptureScope,
        image: CapturedImage,
    },
    Denied {
        status: &'static str,
        safe_message: String,
    },
}

/// Orchestrates policy checks, per-shot consent locking, and zero-disk in-memory capture.
pub struct VisionService {
    consent: Arc<ConsentBroker>,
    capturer: Arc<dyn ScreenCapturer>,
    has_interactive_prompter: bool,
}

impl VisionService {
    pub fn new(
        prompter: Arc<dyn ConsentPrompter>,
        capturer: Arc<dyn ScreenCapturer>,
        consent_timeout: Duration,
        has_interactive_prompter: bool,
    ) -> Self {
        Self {
            consent: Arc::new(ConsentBroker::new(prompter, consent_timeout)),
            capturer,
            has_interactive_prompter,
        }
    }

    pub fn headless_default() -> Self {
        Self::new(
            Arc::new(AlwaysDenyPrompter),
            Arc::new(NativeScreenCapturer),
            Duration::from_secs(30),
            false,
        )
    }

    pub fn diagnostics(&self, vision: &VisionConfig, llm: &LlmConfig) -> VisionDoctorStatus {
        let route = resolve_vision_route(vision, llm);
        if route.mode == VisionMode::Disabled {
            return VisionDoctorStatus::Disabled;
        }
        if route.available {
            VisionDoctorStatus::Ready {
                mode: route.mode.as_str().to_string(),
                allow_cloud: vision.allow_cloud,
                has_interactive_prompter: self.has_interactive_prompter,
            }
        } else {
            VisionDoctorStatus::Blocked {
                mode: route.mode.as_str().to_string(),
                reason: route.reason,
            }
        }
    }

    /// Executes a policy-checked, per-shot consented, strictly in-memory screenshot capture.
    pub async fn request_capture(
        &self,
        vision: &VisionConfig,
        llm: &LlmConfig,
        request_id: String,
        requested_scope: CaptureScope,
        reason: String,
    ) -> Result<VisionCaptureResult, String> {
        self.request_capture_inner(vision, llm, request_id, requested_scope, reason, false)
            .await
    }

    /// Executes a policy-checked capture for the user-enabled Watcher, reusing session-level
    /// approval once granted so Watcher does not spam OS dialogs every few minutes.
    /// Still enforces `resolve_vision_route` and `vision.allow_cloud`, and never relaxes
    /// per-shot consent on external agent/MCP `request_capture` / `request_capture_blocking`.
    pub async fn request_watcher_capture(
        &self,
        vision: &VisionConfig,
        llm: &LlmConfig,
        request_id: String,
        requested_scope: CaptureScope,
        reason: String,
    ) -> Result<VisionCaptureResult, String> {
        self.request_capture_inner(vision, llm, request_id, requested_scope, reason, true)
            .await
    }

    /// Revokes cached Watcher session approval.
    pub fn clear_watcher_consent(&self) {
        self.consent.clear_watcher_session();
    }

    async fn request_capture_inner(
        &self,
        vision: &VisionConfig,
        llm: &LlmConfig,
        request_id: String,
        requested_scope: CaptureScope,
        reason: String,
        watcher_session: bool,
    ) -> Result<VisionCaptureResult, String> {
        let route = resolve_vision_route(vision, llm);
        if route.mode == VisionMode::Disabled {
            return Ok(VisionCaptureResult::Denied {
                status: "disabled",
                safe_message: "屏幕识图功能当前已关闭（默认隐私保护）。".to_string(),
            });
        }
        if !route.available {
            return Ok(VisionCaptureResult::Denied {
                status: "blocked",
                safe_message: format!("屏幕截图当前不可用：{}。", route.reason),
            });
        }

        let cloud_target = match route.mode {
            VisionMode::Relay => !is_local_endpoint(&effective_relay_endpoint(vision)),
            VisionMode::Inherit => {
                let target = if llm.mode.eq_ignore_ascii_case("agent") {
                    &llm.agent.base_url
                } else {
                    &llm.direct.api_base
                };
                !is_local_endpoint(target)
            }
            VisionMode::Disabled => false,
        };
        if cloud_target && !vision.allow_cloud {
            return Ok(VisionCaptureResult::Denied {
                status: "cloud_disallowed",
                safe_message: "未开启允许云端识图（allow_cloud=false），已拒绝外发截图。"
                    .to_string(),
            });
        }

        let req = ConsentRequest {
            request_id,
            requested_scope,
            reason,
            cloud_target,
        };
        let outcome = if watcher_session {
            self.consent.request_watcher_consent(req).await
        } else {
            self.consent.request_consent(req).await
        };

        let approved_scope = match outcome {
            ConsentOutcome::Approved(scope) => scope,
            ConsentOutcome::Denied => {
                return Ok(VisionCaptureResult::Denied {
                    status: "denied",
                    safe_message: "用户拒绝了本次屏幕截图请求。".to_string(),
                });
            }
            ConsentOutcome::TimedOut => {
                return Ok(VisionCaptureResult::Denied {
                    status: "timeout",
                    safe_message: "等待本机屏幕截图确认超时，已自动拒绝。".to_string(),
                });
            }
        };

        let capturer = Arc::clone(&self.capturer);
        let scope_for_cap = approved_scope.clone();
        let img = tokio::task::spawn_blocking(move || capturer.capture(&scope_for_cap))
            .await
            .map_err(|_| "内存截屏任务异常中止。".to_string())?
            .map_err(|e| e.to_string())?;

        Ok(VisionCaptureResult::Captured {
            scope: approved_scope,
            image: img,
        })
    }

    /// Blocking version of [`Self::request_capture`] safe for synchronous capability handlers.
    pub fn request_capture_blocking(
        &self,
        vision: &VisionConfig,
        llm: &LlmConfig,
        request_id: String,
        requested_scope: CaptureScope,
        reason: String,
    ) -> Result<VisionCaptureResult, String> {
        let route = resolve_vision_route(vision, llm);
        if route.mode == VisionMode::Disabled {
            return Ok(VisionCaptureResult::Denied {
                status: "disabled",
                safe_message: "屏幕识图功能当前已关闭（默认隐私保护）。".to_string(),
            });
        }
        if !route.available {
            return Ok(VisionCaptureResult::Denied {
                status: "blocked",
                safe_message: format!("屏幕截图当前不可用：{}。", route.reason),
            });
        }

        let cloud_target = match route.mode {
            VisionMode::Relay => !is_local_endpoint(&effective_relay_endpoint(vision)),
            VisionMode::Inherit => {
                let target = if llm.mode.eq_ignore_ascii_case("agent") {
                    &llm.agent.base_url
                } else {
                    &llm.direct.api_base
                };
                !is_local_endpoint(target)
            }
            VisionMode::Disabled => false,
        };
        if cloud_target && !vision.allow_cloud {
            return Ok(VisionCaptureResult::Denied {
                status: "cloud_disallowed",
                safe_message: "未开启允许云端识图（allow_cloud=false），已拒绝外发截图。"
                    .to_string(),
            });
        }

        let outcome = self.consent.request_consent_blocking(ConsentRequest {
            request_id,
            requested_scope,
            reason,
            cloud_target,
        });

        let approved_scope = match outcome {
            ConsentOutcome::Approved(scope) => scope,
            ConsentOutcome::Denied => {
                return Ok(VisionCaptureResult::Denied {
                    status: "denied",
                    safe_message: "用户拒绝了本次屏幕截图请求。".to_string(),
                });
            }
            ConsentOutcome::TimedOut => {
                return Ok(VisionCaptureResult::Denied {
                    status: "timeout",
                    safe_message: "等待本机屏幕截图确认超时，已自动拒绝。".to_string(),
                });
            }
        };

        let img = self
            .capturer
            .capture(&approved_scope)
            .map_err(|e| e.to_string())?;
        Ok(VisionCaptureResult::Captured {
            scope: approved_scope,
            image: img,
        })
    }

    /// Formats a [`VisionCaptureResult`] into the safe MCP / Agent Link tool result JSON.
    pub fn to_tool_result_json(result: VisionCaptureResult) -> Value {
        match result {
            VisionCaptureResult::Captured { scope, image } => json!({
                "status": "captured",
                "scope": scope,
                "width": image.width,
                "height": image.height,
                "media_type": image.media_type,
                "image_base64": image.to_base64(),
                "persisted_to_disk": false,
            }),
            VisionCaptureResult::Denied {
                status,
                safe_message,
            } => json!({
                "status": status,
                "available": false,
                "safe_message": safe_message,
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use axum::http::StatusCode;
    use axum::routing::post;
    use axum::Router;
    use tokio::net::TcpListener;
    use tokio_util::sync::CancellationToken;

    use super::*;

    struct CountingPrompter {
        calls: AtomicUsize,
        delay: Duration,
        approve: bool,
    }

    impl ConsentPrompter for CountingPrompter {
        fn prompt(&self, request: &ConsentRequest) -> ConsentOutcome {
            self.calls.fetch_add(1, Ordering::SeqCst);
            if !self.delay.is_zero() {
                std::thread::sleep(self.delay);
            }
            if self.approve {
                ConsentOutcome::Approved(request.requested_scope.clone())
            } else {
                ConsentOutcome::Denied
            }
        }
    }

    struct FakeCapturer;
    impl ScreenCapturer for FakeCapturer {
        fn capture(&self, _scope: &CaptureScope) -> Result<CapturedImage, CaptureError> {
            // 2x2 opaque sakura pixel block encoded strictly in memory
            let rgba = vec![
                0xFF, 0x9D, 0xBE, 0xFF, 0xFF, 0x9D, 0xBE, 0xFF, 0x2E, 0x24, 0x40, 0xFF, 0x2E, 0x24,
                0x40, 0xFF,
            ];
            CapturedImage::from_rgba8(2, 2, &rgba)
        }
    }

    #[test]
    fn vision_policy_enforces_agent_no_relay_and_cloud_consent() {
        let mut llm = LlmConfig {
            mode: "agent".to_string(),
            ..LlmConfig::default()
        };
        let mut vis = VisionConfig {
            enabled: true,
            mode: "relay".to_string(),
            backend: "ollama".to_string(),
            ..VisionConfig::default()
        };
        let r = resolve_vision_route(&vis, &llm);
        assert!(!r.available);
        assert_eq!(r.reason, "agent_relay_forbidden");

        llm.mode = "direct".to_string();
        llm.direct.api_base = "https://api.openai.com/v1".to_string();
        vis.mode = "inherit".to_string();
        vis.main_model_supports_images = true;
        vis.allow_cloud = false;
        assert_eq!(
            resolve_vision_route(&vis, &llm).reason,
            "cloud_vision_disallowed"
        );
        vis.allow_cloud = true;
        assert!(resolve_vision_route(&vis, &llm).available);
    }

    #[test]
    fn vision_observation_parser_bounds_fields_and_strips_fences() {
        let raw = format!(
            "```json\n{{\"summary\":\"{}\",\"application\":\"VSCode\",\"activity\":\"coding\",\"notable_text\":[\"line1\",\"line1\",\"line2\"],\"sensitive\":true}}\n```",
            "x".repeat(1200)
        );
        let obs = parse_vision_observation(&raw).unwrap();
        assert_eq!(obs.summary.chars().count(), 800);
        assert_eq!(obs.application, "VSCode");
        assert_eq!(obs.activity, "coding");
        assert_eq!(obs.notable_text, vec!["line1", "line2"]);
        assert!(obs.sensitive);
    }

    #[tokio::test]
    async fn consent_broker_coalesces_duplicate_request_id_and_never_caches_session_approval() {
        let prompter = Arc::new(CountingPrompter {
            calls: AtomicUsize::new(0),
            delay: Duration::from_millis(80),
            approve: true,
        });
        let broker = Arc::new(ConsentBroker::new(
            Arc::clone(&prompter) as Arc<dyn ConsentPrompter>,
            Duration::from_secs(2),
        ));

        let req = ConsentRequest {
            request_id: "dup-req-1".to_string(),
            requested_scope: CaptureScope::FullScreen,
            reason: "test".to_string(),
            cloud_target: false,
        };
        let b1 = Arc::clone(&broker);
        let b2 = Arc::clone(&broker);
        let r1 = req.clone();
        let r2 = req.clone();
        let (o1, o2) = tokio::join!(b1.request_consent(r1), b2.request_consent(r2));
        assert_eq!(o1, ConsentOutcome::Approved(CaptureScope::FullScreen));
        assert_eq!(o2, ConsentOutcome::Approved(CaptureScope::FullScreen));
        assert_eq!(prompter.calls.load(Ordering::SeqCst), 1);

        // Next shot MUST ask again (never reused across shots!)
        let o3 = broker.request_consent(req).await;
        assert_eq!(o3, ConsentOutcome::Approved(CaptureScope::FullScreen));
        assert_eq!(prompter.calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn consent_timeout_resolves_to_denied_and_debug_redacts_pixels() {
        let slow = Arc::new(CountingPrompter {
            calls: AtomicUsize::new(0),
            delay: Duration::from_millis(400),
            approve: true,
        });
        let service = VisionService::new(
            slow,
            Arc::new(FakeCapturer),
            Duration::from_millis(80),
            true,
        );
        let mut llm = LlmConfig::default();
        llm.direct.api_base = "http://127.0.0.1:11434".to_string();
        llm.direct.protocol = "ollama_chat".to_string();
        llm.direct.model = "qwen2.5-vl:7b".to_string();
        let vis = VisionConfig {
            enabled: true,
            mode: "inherit".to_string(),
            ..VisionConfig::default()
        };

        let res = service
            .request_capture(
                &vis,
                &llm,
                "slow-1".to_string(),
                CaptureScope::FullScreen,
                "test".to_string(),
            )
            .await
            .unwrap();
        assert!(matches!(
            res,
            VisionCaptureResult::Denied {
                status: "timeout",
                ..
            }
        ));

        let img = FakeCapturer.capture(&CaptureScope::FullScreen).unwrap();
        let dbg = format!("{img:?}");
        assert!(dbg.contains("byte_len"));
        assert!(!dbg.contains(&img.to_base64()));
    }

    #[tokio::test]
    async fn relay_vision_client_parses_bounded_observation_over_http() {
        let app = Router::new().route(
            "/api/chat",
            post(|| async {
                (
                    StatusCode::OK,
                    "{\"message\":{\"content\":\"{\\\"summary\\\":\\\"正在编辑 Rust 代码\\\",\\\"application\\\":\\\"VSCode\\\",\\\"activity\\\":\\\"coding\\\",\\\"notable_text\\\":[\\\"meapet-vision\\\"],\\\"sensitive\\\":false}\"},\"done\":true}\n",
                )
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let vis = VisionConfig {
            enabled: true,
            mode: "relay".to_string(),
            backend: "ollama".to_string(),
            model: "qwen2.5-vl:7b".to_string(),
            api_base: format!("http://{addr}"),
            ..VisionConfig::default()
        };
        let img = FakeCapturer.capture(&CaptureScope::FullScreen).unwrap();
        let obs = relay_observe_image(&vis, &img, "看看我在写什么", CancellationToken::new())
            .await
            .expect("relay observation");
        assert_eq!(obs.summary, "正在编辑 Rust 代码");
        assert_eq!(obs.application, "VSCode");
        assert!(!obs.sensitive);
    }

    #[tokio::test]
    async fn watcher_session_consent_reuses_within_session_without_weakening_per_shot_mcp_capture()
    {
        let prompter = Arc::new(CountingPrompter {
            calls: AtomicUsize::new(0),
            delay: Duration::ZERO,
            approve: true,
        });
        let service = VisionService::new(
            Arc::clone(&prompter) as Arc<dyn ConsentPrompter>,
            Arc::new(FakeCapturer),
            Duration::from_secs(2),
            true,
        );
        let mut llm = LlmConfig::default();
        llm.direct.api_base = "http://127.0.0.1:11434".to_string();
        llm.direct.protocol = "ollama_chat".to_string();
        llm.direct.model = "qwen2.5-vl:7b".to_string();
        let mut vis = VisionConfig {
            enabled: true,
            mode: "inherit".to_string(),
            main_model_supports_images: true,
            ..VisionConfig::default()
        };

        // First watcher tick prompts once; second watcher tick reuses session approval.
        assert!(matches!(
            service
                .request_watcher_capture(
                    &vis,
                    &llm,
                    "w-1".into(),
                    CaptureScope::FullScreen,
                    "watch".into()
                )
                .await
                .unwrap(),
            VisionCaptureResult::Captured { .. }
        ));
        assert!(matches!(
            service
                .request_watcher_capture(
                    &vis,
                    &llm,
                    "w-2".into(),
                    CaptureScope::FullScreen,
                    "watch".into()
                )
                .await
                .unwrap(),
            VisionCaptureResult::Captured { .. }
        ));
        assert_eq!(prompter.calls.load(Ordering::SeqCst), 1);

        // External/MCP per-shot capture NEVER reuses watcher session approval.
        assert!(matches!(
            service
                .request_capture(
                    &vis,
                    &llm,
                    "mcp-1".into(),
                    CaptureScope::FullScreen,
                    "mcp".into()
                )
                .await
                .unwrap(),
            VisionCaptureResult::Captured { .. }
        ));
        assert_eq!(prompter.calls.load(Ordering::SeqCst), 2);

        // Escalating watcher to cloud target requires fresh consent (and still enforces allow_cloud).
        llm.direct.api_base = "https://api.openai.com/v1".to_string();
        assert!(matches!(
            service
                .request_watcher_capture(
                    &vis,
                    &llm,
                    "w-3".into(),
                    CaptureScope::FullScreen,
                    "watch".into()
                )
                .await
                .unwrap(),
            VisionCaptureResult::Denied {
                status: "blocked",
                ..
            }
        ));
        vis.allow_cloud = true;
        assert!(matches!(
            service
                .request_watcher_capture(
                    &vis,
                    &llm,
                    "w-4".into(),
                    CaptureScope::FullScreen,
                    "watch".into()
                )
                .await
                .unwrap(),
            VisionCaptureResult::Captured { .. }
        ));
        assert_eq!(prompter.calls.load(Ordering::SeqCst), 3);

        // Revoking session approval forces re-prompt on next watcher tick.
        service.clear_watcher_consent();
        assert!(matches!(
            service
                .request_watcher_capture(
                    &vis,
                    &llm,
                    "w-5".into(),
                    CaptureScope::FullScreen,
                    "watch".into()
                )
                .await
                .unwrap(),
            VisionCaptureResult::Captured { .. }
        ));
        assert_eq!(prompter.calls.load(Ordering::SeqCst), 4);
    }

    #[test]
    fn empty_application_scope_is_rejected_by_native_capturer() {
        let res = NativeScreenCapturer.capture(&CaptureScope::Application {
            application: "   ".to_string(),
        });
        assert!(res.is_err());
    }
}
