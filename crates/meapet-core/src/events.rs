//! Broadcast runtime events emitted by [`crate::AppRuntime`] for desktop bubbles,
//! pet window expressions/motions, and Tauri panel timelines.

use meapet_protocol::{ErrorCategory, ReplySegment};
use serde::{Deserialize, Serialize};

/// Headless runtime event broadcast to all attached shells (pet window, bubble, panel).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RuntimeEvent {
    TurnStarted {
        turn_id: String,
        user_text: String,
        mode: String,
        /// Indices into the submitting panel's own draft. Never broadcast the material.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tool_material: Option<[usize; 2]>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        workspace_request: bool,
    },
    BubbleBegin {
        turn_id: String,
        index: usize,
    },
    BubbleUpdate {
        turn_id: String,
        index: usize,
        text: String,
    },
    BubbleFinalize {
        turn_id: String,
        segment: ReplySegment,
        duration_ms: u64,
        has_audio: bool,
    },
    MoodChanged {
        mood: String,
    },
    MotionRequested {
        group: String,
        index: i32,
    },
    StatusUpdate {
        state: String,
        safe_text: String,
    },
    /// Absolute score only. A change in the internal persona tier is not a UI event.
    AffectionChanged {
        affection: i64,
    },
    TurnFinished {
        turn_id: String,
        mode: String,
    },
    TurnFailed {
        turn_id: String,
        category: ErrorCategory,
        safe_message: String,
    },
    TurnCancelled {
        turn_id: String,
    },
    ConfigReloaded {
        mode: String,
        backend_label: String,
    },
    VoiceStateChanged {
        state: String,
        detail: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        transcript: Option<String>,
    },
    PetInteraction {
        zone: String,
        display_text: String,
        mood: String,
    },
    DisplayUpdated {
        size_factor: f32,
        live2d_scale: f32,
        live2d_offset: [f32; 2],
        fps: u32,
    },
    MemoryConsolidated {
        scope: String,
        memories_added: usize,
        memories_superseded: usize,
        profile_updated: usize,
        diary_updated: bool,
        foresights_changed: usize,
    },
}

impl RuntimeEvent {
    pub const fn event_kind(&self) -> &'static str {
        match self {
            RuntimeEvent::TurnStarted { .. } => "turn_started",
            RuntimeEvent::BubbleBegin { .. } => "bubble_begin",
            RuntimeEvent::BubbleUpdate { .. } => "bubble_update",
            RuntimeEvent::BubbleFinalize { .. } => "bubble_finalize",
            RuntimeEvent::MoodChanged { .. } => "mood_changed",
            RuntimeEvent::MotionRequested { .. } => "motion_requested",
            RuntimeEvent::StatusUpdate { .. } => "status_update",
            RuntimeEvent::AffectionChanged { .. } => "affection_changed",
            RuntimeEvent::TurnFinished { .. } => "turn_finished",
            RuntimeEvent::TurnFailed { .. } => "turn_failed",
            RuntimeEvent::TurnCancelled { .. } => "turn_cancelled",
            RuntimeEvent::ConfigReloaded { .. } => "config_reloaded",
            RuntimeEvent::VoiceStateChanged { .. } => "voice_state_changed",
            RuntimeEvent::PetInteraction { .. } => "pet_interaction",
            RuntimeEvent::DisplayUpdated { .. } => "display_updated",
            RuntimeEvent::MemoryConsolidated { .. } => "memory_consolidated",
        }
    }
}
