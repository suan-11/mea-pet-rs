//! Privacy-first per-shot screenshot consent broker (`docs/backend-and-control.md` §7.2 & §8.3).
//!
//! Hard privacy guarantees:
//! - Every single screenshot request requires fresh local consent (NO "allow for whole session").
//! - Timeout ALWAYS resolves to [`ConsentOutcome::TimedOut`] (treated as denial).
//! - Concurrent duplicate `request_id` calls coalesce onto the single pending consent prompt
//!   instead of spamming multiple dialogs.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaptureRegion {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "scope", rename_all = "snake_case")]
pub enum CaptureScope {
    FullScreen,
    Region { region: CaptureRegion },
    Application { application: String },
}

impl CaptureScope {
    /// Parses & validates a requested capture scope (`full_screen`, `region`, `application`).
    pub fn from_args(
        scope_str: &str,
        region: Option<CaptureRegion>,
        application: &str,
    ) -> Result<Self, String> {
        match scope_str.trim().to_ascii_lowercase().as_str() {
            "" | "full_screen" => Ok(CaptureScope::FullScreen),
            "region" => {
                let r = region.ok_or_else(|| "region 模式必须提供有效区域坐标。".to_string())?;
                if r.width == 0 || r.height == 0 {
                    return Err("截图区域宽高必须大于 0。".to_string());
                }
                Ok(CaptureScope::Region { region: r })
            }
            "application" => {
                let app = application.trim();
                if app.is_empty() {
                    return Err("application 模式必须明确指定应用名称。".to_string());
                }
                Ok(CaptureScope::Application {
                    application: app.to_string(),
                })
            }
            other => Err(format!("不支持的截图范围 '{other}'。")),
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        match self {
            CaptureScope::FullScreen => Ok(()),
            CaptureScope::Region { region } => {
                if region.width == 0 || region.height == 0 {
                    Err("截图区域宽高必须大于 0。".to_string())
                } else {
                    Ok(())
                }
            }
            CaptureScope::Application { application } => {
                if application.trim().is_empty() {
                    Err("application 模式必须明确指定应用名称。".to_string())
                } else {
                    Ok(())
                }
            }
        }
    }

    pub fn describe_for_user(&self) -> String {
        match self {
            CaptureScope::FullScreen => "全屏截图（仅内存传递，不写入磁盘）".to_string(),
            CaptureScope::Region { region } => format!(
                "区域截图 ({}, {} · {}×{}，仅内存传递，不写入磁盘)",
                region.x, region.y, region.width, region.height
            ),
            CaptureScope::Application { application } => {
                format!("应用窗口「{application}」（仅内存传递，不写入磁盘）")
            }
        }
    }
}

#[derive(Clone, Debug)]
pub struct ConsentRequest {
    pub request_id: String,
    pub requested_scope: CaptureScope,
    pub reason: String,
    pub cloud_target: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConsentOutcome {
    Approved(CaptureScope),
    Denied,
    TimedOut,
}

/// Pluggable local confirmation handler (e.g. Win32 `MessageBoxW`, panel modal, or test mock).
///
/// Implementations MUST block/wait for a fresh explicit user decision for every single call.
pub trait ConsentPrompter: Send + Sync {
    fn prompt(&self, request: &ConsentRequest) -> ConsentOutcome;
}

/// Safe headless default: always denies screen capture unless an interactive prompter is installed.
pub struct AlwaysDenyPrompter;

impl ConsentPrompter for AlwaysDenyPrompter {
    fn prompt(&self, _request: &ConsentRequest) -> ConsentOutcome {
        ConsentOutcome::Denied
    }
}

type BlockingWaitCell = Arc<(Mutex<Option<ConsentOutcome>>, std::sync::Condvar)>;

/// Coalescing per-shot consent broker with hard timeout -> denial invariant.
/// Also holds an optional session approval scoped strictly to the user-enabled Watcher.
pub struct ConsentBroker {
    prompter: Arc<dyn ConsentPrompter>,
    timeout: Duration,
    in_flight: Mutex<HashMap<String, broadcast::Sender<ConsentOutcome>>>,
    in_flight_blocking: Mutex<HashMap<String, BlockingWaitCell>>,
    /// `(cloud_target, approved_scope)` cached ONLY for explicit user-enabled Watcher ticks.
    /// External agent/MCP `request_consent` calls NEVER read or populate this slot.
    watcher_session: Mutex<Option<(bool, CaptureScope)>>,
}

impl ConsentBroker {
    pub fn new(prompter: Arc<dyn ConsentPrompter>, timeout: Duration) -> Self {
        Self {
            prompter,
            timeout: timeout.max(Duration::from_millis(50)),
            in_flight: Mutex::new(HashMap::new()),
            in_flight_blocking: Mutex::new(HashMap::new()),
            watcher_session: Mutex::new(None),
        }
    }

    pub fn headless_deny() -> Self {
        Self::new(Arc::new(AlwaysDenyPrompter), Duration::from_secs(30))
    }

    /// Requests session-level consent for the user-enabled Watcher.
    /// Prompts once per session for a given `(scope, cloud_target)` level, re-prompts if
    /// scope changes or target escalates from local to cloud, and is cleared when Watcher
    /// or Vision is disabled. Never shared with external agent/MCP `request_consent`.
    pub async fn request_watcher_consent(self: &Arc<Self>, req: ConsentRequest) -> ConsentOutcome {
        if req.requested_scope.validate().is_err() {
            return ConsentOutcome::Denied;
        }
        {
            let guard = self
                .watcher_session
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some((cached_cloud, cached_scope)) = guard.as_ref() {
                if *cached_scope == req.requested_scope && (!req.cloud_target || *cached_cloud) {
                    return ConsentOutcome::Approved(cached_scope.clone());
                }
            }
        }
        let cloud_target = req.cloud_target;
        let outcome = self.request_consent(req).await;
        if let ConsentOutcome::Approved(ref approved_scope) = outcome {
            *self
                .watcher_session
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = Some((cloud_target, approved_scope.clone()));
        }
        outcome
    }

    /// Revokes any cached Watcher session approval (called when Watcher or Vision is turned off).
    pub fn clear_watcher_session(&self) {
        *self
            .watcher_session
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// Requests one-shot user consent.
    ///
    /// - Identical concurrent `request_id` calls share the same pending prompt.
    /// - Consent is NEVER cached after the request finishes (next call always prompts again).
    /// - Exceeding `self.timeout` resolves to [`ConsentOutcome::TimedOut`].
    pub async fn request_consent(self: &Arc<Self>, req: ConsentRequest) -> ConsentOutcome {
        if req.requested_scope.validate().is_err() {
            return ConsentOutcome::Denied;
        }

        let key = req.request_id.trim().to_string();
        enum Slot {
            WaitExisting(broadcast::Receiver<ConsentOutcome>),
            Owner(Option<broadcast::Sender<ConsentOutcome>>),
        }
        let slot = if !key.is_empty() {
            let mut guard = self.in_flight.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(existing) = guard.get(&key) {
                Slot::WaitExisting(existing.subscribe())
            } else {
                let (tx, _) = broadcast::channel(4);
                guard.insert(key.clone(), tx.clone());
                Slot::Owner(Some(tx))
            }
        } else {
            Slot::Owner(None)
        };

        let tx_opt = match slot {
            Slot::WaitExisting(mut rx) => {
                return match tokio::time::timeout(self.timeout, rx.recv()).await {
                    Ok(Ok(outcome)) => outcome,
                    _ => ConsentOutcome::TimedOut,
                };
            }
            Slot::Owner(tx_opt) => tx_opt,
        };

        let prompter = Arc::clone(&self.prompter);
        let req_clone = req.clone();
        let prompt_task = tokio::task::spawn_blocking(move || prompter.prompt(&req_clone));

        let outcome = match tokio::time::timeout(self.timeout, prompt_task).await {
            Ok(Ok(ConsentOutcome::Approved(scope))) => {
                if scope.validate().is_ok() {
                    ConsentOutcome::Approved(scope)
                } else {
                    ConsentOutcome::Denied
                }
            }
            Ok(Ok(other)) => other,
            Ok(Err(_)) => ConsentOutcome::Denied,
            Err(_) => ConsentOutcome::TimedOut,
        };

        if !key.is_empty() {
            self.in_flight
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&key);
        }
        if let Some(tx) = tx_opt {
            let _ = tx.send(outcome.clone());
        }
        outcome
    }

    /// Blocking one-shot consent request safe to invoke from any OS thread or `spawn_blocking`
    /// (coalesces duplicate `request_id`s, zero Tokio executor dependency, never deadlocks).
    pub fn request_consent_blocking(self: &Arc<Self>, req: ConsentRequest) -> ConsentOutcome {
        if req.requested_scope.validate().is_err() {
            return ConsentOutcome::Denied;
        }
        let key = req.request_id.trim().to_string();
        if !key.is_empty() {
            let (cell, is_owner) = {
                let mut map = self
                    .in_flight_blocking
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                if let Some(existing) = map.get(&key) {
                    (Arc::clone(existing), false)
                } else {
                    let fresh = Arc::new((Mutex::new(None), std::sync::Condvar::new()));
                    map.insert(key.clone(), Arc::clone(&fresh));
                    (fresh, true)
                }
            };
            if !is_owner {
                let (lock, cvar) = &*cell;
                let guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                let (guard, _) = cvar
                    .wait_timeout_while(guard, self.timeout, |o| o.is_none())
                    .unwrap_or_else(|e| e.into_inner());
                return guard.clone().unwrap_or(ConsentOutcome::TimedOut);
            }

            let outcome = self.run_prompt_with_timeout(req);
            self.in_flight_blocking
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&key);
            let (lock, cvar) = &*cell;
            *lock.lock().unwrap_or_else(|e| e.into_inner()) = Some(outcome.clone());
            cvar.notify_all();
            return outcome;
        }
        self.run_prompt_with_timeout(req)
    }

    fn run_prompt_with_timeout(&self, req: ConsentRequest) -> ConsentOutcome {
        let prompter = Arc::clone(&self.prompter);
        let timeout = self.timeout;
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let res = prompter.prompt(&req);
            let _ = tx.send(res);
        });
        match rx.recv_timeout(timeout) {
            Ok(ConsentOutcome::Approved(scope)) if scope.validate().is_ok() => {
                ConsentOutcome::Approved(scope)
            }
            Ok(ConsentOutcome::Approved(_)) | Ok(ConsentOutcome::Denied) => ConsentOutcome::Denied,
            Ok(ConsentOutcome::TimedOut) | Err(_) => ConsentOutcome::TimedOut,
        }
    }
}
