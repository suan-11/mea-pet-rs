//! On-demand Windows composer for the desktop pet. The desktop itself owns the
//! draft and submits through AppRuntime, never via an unverified IPC request.
mod image;
mod window;

use crate::bubble::{PetAnchor, SpeechBubbleHost};
use meapet_core::{AppRuntime, RuntimeEvent};
use meapet_pet_window::{ChatRequestedHook, PetControlHandle};
use meapet_protocol::{ChatAttachment, PetSnapshot};
use std::sync::{Arc, Mutex, OnceLock};
use tokio::runtime::Handle;

struct Host {
    runtime: Arc<AppRuntime>,
    handle: Handle,
    control: Arc<Mutex<Option<PetControlHandle>>>,
    geometry: Arc<Mutex<PetSnapshot>>,
}

pub(super) fn open_handler(
    runtime: Arc<AppRuntime>,
    handle: Handle,
    control: Arc<Mutex<Option<PetControlHandle>>>,
    geometry: Arc<Mutex<PetSnapshot>>,
    bubble: Arc<SpeechBubbleHost>,
) -> ChatRequestedHook {
    let host = Arc::new(Host {
        runtime,
        handle,
        control,
        geometry,
    });
    let popup = OnceLock::new();
    Arc::new(move || {
        let Some(client) = popup.get_or_init(|| window::Client::start(host.clone())) else {
            return false;
        };
        if client.show() {
            bubble.hide();
            true
        } else {
            false
        }
    })
}

impl Host {
    fn anchor(&self) -> PetAnchor {
        let snap = self.geometry.lock().unwrap_or_else(|e| e.into_inner());
        PetAnchor {
            x: snap.window_pos[0],
            y: snap.window_pos[1],
            width: snap.window_size[0],
            height: snap.window_size[1],
        }
    }

    fn open_panel(&self, draft: Option<String>) -> bool {
        let slot = self.control.lock().unwrap_or_else(|e| e.into_inner());
        let Some(control) = slot.as_ref() else {
            return false;
        };
        if let Some(text) = draft {
            if !self.runtime.queue_panel_draft(text) {
                return false;
            }
        }
        control.summon_panel("open_timeline");
        true
    }

    fn submit(&self, text: String, image: Option<ChatAttachment>, ui: window::Notifier) {
        let rt = self.runtime.clone();
        let control = self.control.clone();
        // Subscribe *before* submitting. A local tool can complete before the
        // submitter gets its turn ID. Never clear a draft on some other turn.
        let mut events = rt.subscribe();
        self.handle.spawn(async move {
            let submit = tokio::task::spawn_blocking(move || {
                // Route the owner's Submit once. A normal "open in panel"
                // action stays a draft. No clipboard, retyping or second Send.
                let plain = image.is_none();
                let routed = rt.submit_floating_chat(text.clone(), image.into_iter().collect());
                if plain && routed.as_ref().is_err_and(|e| e.starts_with("panel:")) {
                    let slot = control.lock().unwrap_or_else(|e| e.into_inner());
                    let panel = slot
                        .as_ref()
                        .ok_or_else(|| "面板尚未就绪，草稿已保留。".to_owned())?;
                    if !rt.queue_floating_submission(text) {
                        return Err("上一次输入仍在处理中，草稿已保留。".into());
                    }
                    panel.summon_panel("open_owner_submit");
                    return Ok(None);
                }
                routed.map(Some)
            })
            .await;
            let id = match submit {
                Ok(Ok(Some(id))) => id,
                Ok(Ok(None)) => {
                    ui.accepted();
                    return ui.finish(Ok(()));
                }
                Ok(Err(reason)) => return ui.finish(Err(reason)),
                Err(_) => return ui.finish(Err("无法提交消息，已保留草稿。".into())),
            };
            ui.accepted();
            loop {
                let Ok(event) = events.recv().await else {
                    // A dropped broadcast may include the terminal event. Do
                    // not silently mark it delivered or retry a real request.
                    return ui.finish(Err("未收到完整回复状态，请先在面板查看记录。".into()));
                };
                if let Some(result) = turn_result(event, &id) {
                    return ui.finish(result);
                }
            }
        });
    }
}

fn turn_result(event: RuntimeEvent, id: &str) -> Option<Result<(), String>> {
    match event {
        RuntimeEvent::TurnFinished { turn_id, .. } if turn_id == id => Some(Ok(())),
        RuntimeEvent::TurnCancelled { turn_id } if turn_id == id => {
            Some(Err("本次对话已取消，已保留草稿。".into()))
        }
        RuntimeEvent::TurnFailed {
            turn_id,
            safe_message,
            ..
        } if turn_id == id => Some(Err(safe_message)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_submitted_turn_can_clear_the_draft() {
        let finish = |id: &str| RuntimeEvent::TurnFinished {
            turn_id: id.into(),
            mode: "direct".into(),
        };
        assert_eq!(turn_result(finish("panel"), "popup"), None);
        assert!(turn_result(
            RuntimeEvent::TurnCancelled {
                turn_id: "panel".into()
            },
            "popup"
        )
        .is_none());
        assert!(turn_result(
            RuntimeEvent::TurnCancelled {
                turn_id: "popup".into()
            },
            "popup"
        )
        .unwrap()
        .is_err());
        assert_eq!(turn_result(finish("popup"), "popup"), Some(Ok(())));
    }
}
