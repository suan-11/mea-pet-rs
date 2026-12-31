//! Native transparent frameless desktop pet window with pixel-alpha click-through,
//! smooth drag vs pat/click disambiguation, reliable right-click handling, and optional
//! Live2D Cubism Native rendering (`feature = "live2d"`).
//!
//! Phase 0 Gate 1 & Gate 2 deliverable for MeaPet PC Rust rewrite.

mod expressions;
pub mod hit_mask;
pub mod image_surface;
pub mod interaction;
pub mod live2d_host;
pub mod metrics;
pub mod platform;
pub mod renderer;
#[cfg(any(feature = "live2d", test))]
mod viewport;

use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use meapet_protocol::{
    default_endpoint_for_pid, make_pong, IpcServer, PanelCommand, PanelToPet, PetSnapshot,
    PetToPanel,
};
use serde::Serialize;
use winit::application::ApplicationHandler;
use winit::dpi::{PhysicalPosition, PhysicalSize};
use winit::event::{ElementState, KeyEvent, MouseButton, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{Key, NamedKey};
use winit::window::{Window, WindowAttributes, WindowId, WindowLevel};

use crate::hit_mask::{AlphaHitMask, DEFAULT_ALPHA_THRESHOLD};
use crate::image_surface::{AlphaStats, PremultipliedFrame};
use crate::interaction::{
    ClientPoint, InteractionConfig, InteractionStateMachine, PetEvent, PointerButton, ScreenPoint,
};
use crate::live2d_host::Live2dMetricsReport;
#[cfg(feature = "live2d")]
use crate::live2d_host::{GazeTracker, Live2dSession};
use crate::metrics::{sample_memory, CpuSampler, MemoryMetrics};
use crate::platform::{
    attach_backend, global_cursor_position, set_pointer_capture, window_screen_origin,
    BackendAttachOptions,
};
#[cfg(not(target_os = "windows"))]
use crate::renderer::RenderBackendKind;
use crate::renderer::{HitTestProbeReport, NativeWindowInfo, PetRenderer, WindowError};

/// Runtime configuration for launching the native desktop pet window.
#[derive(Clone, Debug)]
pub struct PetWindowConfig {
    /// Path to an external alpha PNG or WebP sprite (standalone or fallback when `--live2d` fails).
    pub sprite_path: Option<PathBuf>,
    /// Optional in-memory PNG/WebP sprite bytes used when no external `sprite_path` is provided
    /// (also serves as a zero-disk fallback if Live2D initialization fails).
    pub sprite_bytes: Option<Vec<u8>>,
    /// Optional path to an external Live2D `.model3.json` (requires `--features live2d`).
    pub live2d_model_path: Option<PathBuf>,
    /// Target Live2D animation FPS (clamped to `1..=120`, default `60`).
    pub fps: u32,
    /// Optional initial Live2D motion (`Group` or `Group:Index`, e.g. `Idle:0`, `Angry:0`).
    pub motion: Option<String>,
    /// Optional initial Live2D expression ID.
    pub expression: Option<String>,
    /// Scale multiplier applied to sprite or default Live2D dimensions.
    pub scale: f32,
    /// Dynamic window size factor (`0.3..=3.0`, default `1.0`).
    pub size_factor: f32,
    /// Initial Live2D viewport zoom multiplier (`0.3..=3.0`, default `1.0`).
    pub live2d_viewport_scale: f32,
    /// Initial Live2D viewport offset `[x, y]` in normalized coordinates (`-1.0..=1.0`).
    pub live2d_offset: [f32; 2],
    pub viewport: meapet_config::Live2dViewport,
    /// Initial standby click-through state restored from `pet_window_state.json`.
    pub initial_standby_click_through: bool,
    /// Explicit width override in physical pixels (preserves aspect ratio when height is omitted).
    pub width: Option<u32>,
    /// Explicit height override in physical pixels (preserves aspect ratio when width is omitted).
    pub height: Option<u32>,
    /// Pixels with `alpha > alpha_threshold` capture input; `alpha <= alpha_threshold` click through.
    pub alpha_threshold: u8,
    /// Optional initial screen position `(x, y)`. Defaults to bottom-right of primary monitor.
    pub initial_position: Option<(i32, i32)>,
    /// Pointer travel threshold (px) before left-press transitions into window drag.
    pub drag_threshold_px: f32,
    /// Hide from taskbar/Alt-Tab (desktop pet default = true).
    pub skip_taskbar: bool,
    /// Zero visual alpha for pixels <= `alpha_threshold` in the Win32 layered DIB (default = false
    /// to preserve full anti-aliasing smoothness while `alpha == 0` clicks through cross-process).
    pub clip_visual_alpha: bool,
    /// Optional timer (ms) after startup to sample RSS, CPU %, native window styles, Live2D stats,
    /// and run a live `WM_NCHITTEST` probe, emitting a JSON report to stdout.
    pub metrics_after_ms: Option<u64>,
    /// Exit cleanly right after printing the `--metrics-after-ms` report.
    pub exit_after_metrics: bool,
    /// Optional hook: exit cleanly on right-click (useful for manual smoke tests).
    pub right_click_quits: bool,
    /// Enable the local dual-shell IPC server (default: true).
    pub ipc_enabled: bool,
    /// Optional explicit IPC endpoint name (defaults to `meapet-<pid>` when IPC is enabled).
    pub ipc_endpoint: Option<String>,
    /// Optional explicit path to the `meapet-panel` executable launched on double-click
    /// (defaults to sibling `meapet-panel(.exe)` next to the current executable).
    pub panel_bin: Option<PathBuf>,
}

impl PetWindowConfig {
    pub fn new(sprite_path: PathBuf) -> Self {
        Self {
            sprite_path: Some(sprite_path),
            sprite_bytes: None,
            live2d_model_path: None,
            fps: 60,
            motion: None,
            expression: None,
            scale: 1.0,
            size_factor: 1.0,
            live2d_viewport_scale: 1.0,
            live2d_offset: [0.0, 0.0],
            viewport: Default::default(),
            initial_standby_click_through: false,
            width: None,
            height: None,
            alpha_threshold: DEFAULT_ALPHA_THRESHOLD,
            initial_position: None,
            drag_threshold_px: 5.0,
            skip_taskbar: true,
            clip_visual_alpha: false,
            metrics_after_ms: None,
            exit_after_metrics: false,
            right_click_quits: false,
            ipc_enabled: true,
            ipc_endpoint: None,
            panel_bin: None,
        }
    }

    /// Neutral opaque square, generated entirely from a single gray pixel.
    pub fn placeholder() -> Self {
        use image::ImageEncoder;
        let mut bytes = Vec::new();
        image::codecs::png::PngEncoder::new(&mut bytes)
            .write_image(&[128, 128, 128, 255], 1, 1, image::ExtendedColorType::Rgba8)
            .expect("an in-memory pixel is valid");
        Self::new_embedded_sprite(bytes)
    }

    pub fn new_embedded_sprite(sprite_bytes: Vec<u8>) -> Self {
        Self {
            sprite_path: None,
            sprite_bytes: Some(sprite_bytes),
            live2d_model_path: None,
            fps: 60,
            motion: None,
            expression: None,
            scale: 1.0,
            size_factor: 1.0,
            live2d_viewport_scale: 1.0,
            live2d_offset: [0.0, 0.0],
            viewport: Default::default(),
            initial_standby_click_through: false,
            width: None,
            height: None,
            alpha_threshold: DEFAULT_ALPHA_THRESHOLD,
            initial_position: None,
            drag_threshold_px: 5.0,
            skip_taskbar: true,
            clip_visual_alpha: false,
            metrics_after_ms: None,
            exit_after_metrics: false,
            right_click_quits: false,
            ipc_enabled: true,
            ipc_endpoint: None,
            panel_bin: None,
        }
    }

    pub fn new_live2d(model_path: PathBuf, fallback_sprite: Option<PathBuf>) -> Self {
        Self {
            sprite_path: fallback_sprite,
            sprite_bytes: None,
            live2d_model_path: Some(model_path),
            fps: 60,
            motion: None,
            expression: None,
            scale: 1.0,
            size_factor: 1.0,
            live2d_viewport_scale: 1.0,
            live2d_offset: [0.0, 0.0],
            viewport: Default::default(),
            initial_standby_click_through: false,
            width: None,
            height: None,
            alpha_threshold: DEFAULT_ALPHA_THRESHOLD,
            initial_position: None,
            drag_threshold_px: 5.0,
            skip_taskbar: true,
            clip_visual_alpha: false,
            metrics_after_ms: None,
            exit_after_metrics: false,
            right_click_quits: false,
            ipc_enabled: true,
            ipc_endpoint: None,
            panel_bin: None,
        }
    }

    pub fn has_static_sprite(&self) -> bool {
        self.sprite_path.is_some() || self.sprite_bytes.is_some()
    }

    fn expression_image(&self, current: &Path, name: &str) -> Option<PathBuf> {
        // The desktop picker uses a single file with the gray pixel as a
        // fallback. It does not authorize discovery of a neighboring outfit.
        // Standalone sprite-set previews keep their legacy expression support.
        if self.sprite_bytes.is_some() {
            return None;
        }
        expressions::expression_path(current, name)
    }
}

/// Structured metrics and live self-check report emitted by `--metrics-after-ms` / `--smoke-test`.
#[derive(Clone, Debug, Serialize)]
pub struct Gate1MetricsReport {
    pub render_mode: String,
    pub sprite_path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub live2d_fallback_reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ipc_endpoint: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ipc_address: Option<String>,
    pub alpha_threshold: u8,
    pub alpha_stats: AlphaStats,
    pub hit_mask_rect_count: usize,
    pub startup_ms: u64,
    pub settle_ms: u64,
    pub cpu_sample_window_ms: u64,
    pub idle_cpu_percent: f64,
    pub memory: MemoryMetrics,
    pub native_window: NativeWindowInfo,
    pub live_hit_test: Option<HitTestProbeReport>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub live2d: Option<Live2dMetricsReport>,
    pub budget_rss_under_40mb: bool,
    pub budget_idle_cpu_under_2pct: bool,
}

enum StaticSpriteSource {
    Path(PathBuf),
    Embedded { label: String, bytes: Vec<u8> },
}

impl StaticSpriteSource {
    fn display_label(&self) -> String {
        match self {
            Self::Path(p) => p.display().to_string(),
            Self::Embedded { label, .. } => label.clone(),
        }
    }

    fn load_frame(
        &self,
        scale: f32,
        explicit_width: Option<u32>,
        explicit_height: Option<u32>,
    ) -> Result<PremultipliedFrame, WindowError> {
        let frame = match self {
            Self::Path(path) => PremultipliedFrame::load_from_path_with_dims(
                path,
                scale,
                explicit_width,
                explicit_height,
            )?,
            Self::Embedded { label, bytes } => PremultipliedFrame::load_from_bytes_with_dims(
                bytes,
                label,
                scale,
                explicit_width,
                explicit_height,
            )?,
        };
        Ok(frame)
    }
}

enum RenderSource {
    Static {
        frame: PremultipliedFrame,
        sprite_source: StaticSpriteSource,
        fallback_reason: Option<String>,
    },
    #[cfg(feature = "live2d")]
    Live2d {
        session: Box<Live2dSession>,
        frame_interval: Duration,
        next_frame_at: Instant,
        last_tick_at: Instant,
        hit_mask_counter: u32,
    },
}

enum PetControlAction {
    SummonPanel {
        reason: String,
    },
    ToggleVisibility,
    TriggerMotion {
        group: String,
        index: Option<i32>,
    },
    SetExpression {
        name: String,
    },
    ToggleStandbyClickThrough,
    SetStandbyClickThrough {
        enabled: bool,
    },
    SetAppearance {
        model: Option<PathBuf>,
        sprite: Option<PathBuf>,
        on_ready: Option<Box<dyn FnOnce(bool) + Send>>,
    },
    SwitchRenderer {
        model: Option<PathBuf>,
        on_ready: Option<Box<dyn FnOnce(bool) + Send>>,
    },
    ApplyDisplayTuning {
        viewport: Option<meapet_config::Live2dViewport>,
        size_factor: Option<f32>,
        live2d_scale: Option<f32>,
        live2d_offset_x: Option<f32>,
        live2d_offset_y: Option<f32>,
        fps: Option<u32>,
    },
    SetPosition {
        x: i32,
        y: i32,
    },
    RecordChat {
        text: String,
    },
    Shutdown,
}

/// Thread-safe handle allowing `meapet-desktop` (tray / `AppRuntime` events) to control the pet window.
#[derive(Clone)]
pub struct PetControlHandle {
    proxy: winit::event_loop::EventLoopProxy<PetUserEvent>,
}

impl PetControlHandle {
    pub fn toggle_visibility(&self) {
        let _ = self
            .proxy
            .send_event(PetUserEvent::Control(PetControlAction::ToggleVisibility));
    }

    pub fn summon_panel(&self, reason: impl Into<String>) {
        let _ = self
            .proxy
            .send_event(PetUserEvent::Control(PetControlAction::SummonPanel {
                reason: reason.into(),
            }));
    }

    pub fn trigger_motion(&self, group: impl Into<String>, index: Option<i32>) {
        let _ = self
            .proxy
            .send_event(PetUserEvent::Control(PetControlAction::TriggerMotion {
                group: group.into(),
                index,
            }));
    }

    pub fn set_expression(&self, name: impl Into<String>) {
        let _ = self
            .proxy
            .send_event(PetUserEvent::Control(PetControlAction::SetExpression {
                name: name.into(),
            }));
    }

    pub fn toggle_standby_click_through(&self) {
        let _ = self.proxy.send_event(PetUserEvent::Control(
            PetControlAction::ToggleStandbyClickThrough,
        ));
    }

    pub fn set_standby_click_through(&self, enabled: bool) {
        let _ = self.proxy.send_event(PetUserEvent::Control(
            PetControlAction::SetStandbyClickThrough { enabled },
        ));
    }

    pub fn set_appearance(&self, model: Option<PathBuf>, sprite: Option<PathBuf>) {
        let _ = self
            .proxy
            .send_event(PetUserEvent::Control(PetControlAction::SetAppearance {
                model,
                sprite,
                on_ready: None,
            }));
    }

    /// A picker change must present the requested source before the host
    /// remembers the selection. A fallback is never a successful selection.
    pub fn try_set_appearance(
        &self,
        model: Option<PathBuf>,
        sprite: Option<PathBuf>,
        on_ready: impl FnOnce(bool) + Send + 'static,
    ) -> bool {
        self.proxy
            .send_event(PetUserEvent::Control(PetControlAction::SetAppearance {
                model,
                sprite,
                on_ready: Some(Box::new(on_ready)),
            }))
            .is_ok()
    }

    pub fn switch_renderer(&self, model: Option<PathBuf>) {
        let _ = self
            .proxy
            .send_event(PetUserEvent::Control(PetControlAction::SwitchRenderer {
                model,
                on_ready: None,
            }));
    }

    /// The callback sees whether the requested source was actually loaded.
    pub fn switch_renderer_then(
        &self,
        model: Option<PathBuf>,
        on_ready: impl FnOnce(bool) + Send + 'static,
    ) {
        let _ = self
            .proxy
            .send_event(PetUserEvent::Control(PetControlAction::SwitchRenderer {
                model,
                on_ready: Some(Box::new(on_ready)),
            }));
    }

    pub fn apply_display_tuning(
        &self,
        size_factor: Option<f32>,
        live2d_scale: Option<f32>,
        live2d_offset_x: Option<f32>,
        live2d_offset_y: Option<f32>,
        fps: Option<u32>,
    ) {
        let _ = self.proxy.send_event(PetUserEvent::Control(
            PetControlAction::ApplyDisplayTuning {
                viewport: None,
                size_factor,
                live2d_scale,
                live2d_offset_x,
                live2d_offset_y,
                fps,
            },
        ));
    }

    pub fn apply_config_display(
        &self,
        display: &meapet_config::DisplayConfig,
        live: &meapet_config::Live2dConfig,
    ) {
        let _ = self.proxy.send_event(PetUserEvent::Control(
            PetControlAction::ApplyDisplayTuning {
                viewport: Some(live.viewport.clone()),
                size_factor: Some(display.size_factor),
                live2d_scale: Some(live.scale),
                live2d_offset_x: Some(live.offset_x),
                live2d_offset_y: Some(live.offset_y),
                fps: Some(display.fps),
            },
        ));
    }

    pub fn apply_framing(&self, live: &meapet_config::Live2dConfig, size_factor: Option<f32>) {
        let _ = self.proxy.send_event(PetUserEvent::Control(
            PetControlAction::ApplyDisplayTuning {
                viewport: Some(live.viewport.clone()),
                size_factor,
                live2d_scale: Some(live.scale),
                live2d_offset_x: Some(live.offset_x),
                live2d_offset_y: Some(live.offset_y),
                fps: None,
            },
        ));
    }

    pub fn set_position(&self, x: i32, y: i32) {
        let _ = self
            .proxy
            .send_event(PetUserEvent::Control(PetControlAction::SetPosition {
                x,
                y,
            }));
    }

    pub fn record_chat(&self, text: impl Into<String>) {
        let _ = self
            .proxy
            .send_event(PetUserEvent::Control(PetControlAction::RecordChat {
                text: text.into(),
            }));
    }

    pub fn shutdown(&self) {
        let _ = self
            .proxy
            .send_event(PetUserEvent::Control(PetControlAction::Shutdown));
    }
}

pub type IpcReadyHook = Arc<dyn Fn(Arc<IpcServer>) + Send + Sync>;
pub type ControlReadyHook = Arc<dyn Fn(PetControlHandle) + Send + Sync>;
pub type IpcCommandHook =
    Arc<dyn Fn(PanelToPet, &PetControlHandle) -> Option<PetToPanel> + Send + Sync>;
pub type GeometryChangedHook = Arc<dyn Fn(i32, i32, u32, u32) + Send + Sync>;
pub type PetEventHook = Arc<dyn Fn(PetEvent) + Send + Sync>;
pub type ChatRequestedHook = Arc<dyn Fn() -> bool + Send + Sync>;
pub type StandbyChangedHook = Arc<dyn Fn(bool) + Send + Sync>;
pub type VisibilityHook = Arc<dyn Fn(bool) + Send + Sync>;
/// Notified when the render source is loaded:
/// `(render_mode, used_embedded_fallback, live2d_fallback_reason)`.
pub type RenderSourceReadyHook = Arc<dyn Fn(&str, bool, Option<&str>) + Send + Sync>;

/// Optional host hooks enabling `meapet-desktop` to integrate `AppRuntime`, system tray, and floating bubbles
/// directly with `meapet-pet-window`.
#[derive(Default)]
pub struct PetWindowHooks {
    pub on_ipc_ready: Option<IpcReadyHook>,
    pub on_control_ready: Option<ControlReadyHook>,
    /// Handles business `PanelCommand`s on the IPC worker thread so SQLite/network calls never block rendering.
    /// Return `Some(reply)` if handled, or `None` to delegate to the pet window's built-in handler.
    pub on_ipc_command: Option<IpcCommandHook>,
    /// Notified whenever the pet window origin or size changes `(x, y, width, height)`.
    pub on_geometry_changed: Option<GeometryChangedHook>,
    /// Notified on semantic pet interactions (`Click`, `RightClick`, `DoubleClick`, `DragEnd`, etc.).
    pub on_pet_event: Option<PetEventHook>,
    /// Show the host's quick composer. Return false to use the panel as a fallback.
    pub on_chat_requested: Option<ChatRequestedHook>,
    /// Notified whenever standby click-through state toggles.
    pub on_standby_changed: Option<StandbyChangedHook>,
    /// Set only when the host has a working tray command to restore the pet.
    pub on_visibility_changed: Option<VisibilityHook>,
    /// Notified when the render source (Live2D, external sprite, or embedded fallback) is ready.
    pub on_render_source_ready: Option<RenderSourceReadyHook>,
}

enum PetUserEvent {
    BlinkReady(u64, Box<PremultipliedFrame>),
    #[cfg(target_os = "linux")]
    LayerPointer(meapet_layer_shell::PointerEvent),
    IpcCommand {
        request: PanelToPet,
        reply_tx: mpsc::SyncSender<PetToPanel>,
    },
    Control(PetControlAction),
}

#[cfg(feature = "live2d")]
fn canvas_scale(scale: f32, size_factor: f32, live2d_scale: f32) -> f32 {
    // Limit the automatically sized offscreen surface to a 2400 px long edge.
    (scale * size_factor * live2d_scale.clamp(0.05, 3.0)).clamp(0.10, 4.0)
}

fn load_render_source(
    config: &PetWindowConfig,
    initial_size_factor: f32,
) -> Result<LoadedRenderSource, WindowError> {
    let mut fallback_reason: Option<String> = None;

    #[cfg(feature = "live2d")]
    let live2d_attempt: Option<Live2dSession> = if let Some(ref model_path) =
        config.live2d_model_path
    {
        let need_straight_rgba = cfg!(target_os = "linux");
        let live2d_scale = canvas_scale(
            config.scale,
            initial_size_factor,
            config.live2d_viewport_scale,
        );
        match Live2dSession::new(
            model_path,
            live2d_scale,
            config.width,
            config.height,
            config.fps,
            config.motion.as_deref(),
            config.expression.as_deref(),
            need_straight_rgba,
            live_work_area(config.initial_position.unwrap_or((0, 0)), (1, 1)),
        ) {
            Ok(mut session) => {
                session.collect_animation_diff(config.metrics_after_ms.is_some());
                // Render initial frame synchronously so window dimensions, alpha stats, and
                // hit-test mask are populated before the window becomes visible.
                session.set_viewport_tuning(1.0, config.live2d_offset[0], config.live2d_offset[1]);
                if let Err(err) = session
                    .configure_surface(session.full_size(), &config.viewport)
                    .and_then(|_| {
                        for _ in 0..4 {
                            session.render_frame(1.0 / 60.0, None)?;
                            if session
                                .frame()
                                .premul_bgra
                                .chunks_exact(4)
                                .any(|p| p[3] > config.alpha_threshold)
                            {
                                return Ok(());
                            }
                        }
                        Err(WindowError::Platform(
                            "Live2D returned no visible pixels".into(),
                        ))
                    })
                {
                    let msg = format!("initial Live2D frame failed: {err}");
                    eprintln!("[pet-window] live2d_load_failed: {msg}");
                    if config.has_static_sprite() {
                        fallback_reason = Some(msg);
                        None
                    } else {
                        return Err(WindowError::Platform(msg));
                    }
                } else {
                    Some(session)
                }
            }
            Err(err) => {
                let msg = err.to_string();
                eprintln!("[pet-window] live2d_load_failed: {msg}");
                if config.has_static_sprite() {
                    fallback_reason = Some(msg);
                    None
                } else {
                    return Err(err);
                }
            }
        }
    } else {
        None
    };

    #[cfg(not(feature = "live2d"))]
    if config.live2d_model_path.is_some() {
        let msg =
            "Live2D support is disabled in this build (rebuild with --features live2d)".to_string();
        eprintln!("[pet-window] live2d_load_failed: {msg}");
        if config.has_static_sprite() {
            fallback_reason = Some(msg);
        } else {
            return Err(WindowError::Platform(msg));
        }
    }

    let loaded = {
        #[cfg(feature = "live2d")]
        if let Some(session) = live2d_attempt {
            let (w, h) = session.dimensions();
            let hit_mask =
                AlphaHitMask::from_rgba(&session.frame().premul_bgra, w, h, config.alpha_threshold);
            let alpha_stats =
                alpha_stats_from_4bpp(&session.frame().premul_bgra, w, h, config.alpha_threshold);
            let fps = config.fps.clamp(1, 120);
            let interval = Duration::from_secs_f64(1.0 / f64::from(fps));
            let now = Instant::now();
            let base_w = config
                .width
                .unwrap_or_else(|| ((w as f32) / initial_size_factor).round().max(16.0) as u32);
            LoadedRenderSource {
                source: RenderSource::Live2d {
                    session: Box::new(session),
                    frame_interval: interval,
                    next_frame_at: now + interval,
                    last_tick_at: now,
                    hit_mask_counter: 0,
                },
                initial_size: (w, h),
                unscaled_base_width: base_w,
                hit_mask,
                alpha_stats,
            }
        } else {
            load_static_source(config, fallback_reason, initial_size_factor)?
        }

        #[cfg(not(feature = "live2d"))]
        {
            load_static_source(config, fallback_reason, initial_size_factor)?
        }
    };
    Ok(loaded)
}

/// Runs the native transparent pet window event loop until closed (`Esc`, close request, or
/// `--exit-after-metrics`).
pub fn run_pet_window(config: PetWindowConfig) -> Result<(), WindowError> {
    run_pet_window_with_hooks(config, None)
}

/// Runs the native transparent pet window event loop with optional desktop host hooks.
pub fn run_pet_window_with_hooks(
    config: PetWindowConfig,
    hooks: Option<PetWindowHooks>,
) -> Result<(), WindowError> {
    let start_time = Instant::now();
    let initial_size_factor = config.size_factor.clamp(0.3, 3.0);
    meapet_config::boot::mark("pet.begin");
    let loaded = load_render_source(&config, initial_size_factor)?;
    meapet_config::boot::mark("pet.frame_and_mask");
    let LoadedRenderSource {
        source,
        initial_size,
        unscaled_base_width,
        hit_mask,
        alpha_stats,
    } = loaded;

    if let Some(cb) = hooks
        .as_ref()
        .and_then(|h| h.on_render_source_ready.as_ref())
    {
        match &source {
            #[cfg(feature = "live2d")]
            RenderSource::Live2d { .. } => cb("live2d", false, None),
            RenderSource::Static {
                sprite_source,
                fallback_reason,
                ..
            } => {
                let mode = if fallback_reason.is_some() {
                    "sprite_fallback"
                } else {
                    "sprite"
                };
                let used_embedded = matches!(sprite_source, StaticSpriteSource::Embedded { .. });
                cb(mode, used_embedded, fallback_reason.as_deref());
            }
        }
    }

    let hit_mask_rect_count = hit_mask.to_rects().len();

    let mut builder = EventLoop::<PetUserEvent>::with_user_event();
    #[cfg(target_os = "linux")]
    if platform::wayland::is_wayland_session() {
        // winit's display type is fixed for the lifetime of the event loop.
        // XShape cannot attach to an already-created Wayland window.
        if let Err(err) = meapet_layer_shell::LayerShell::init() {
            if !std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty()) {
                return Err(WindowError::Platform(format!(
                    "{err}; no X11 DISPLAY for fallback"
                )));
            }
            eprintln!("[pet-window] Wayland layer-shell unavailable ({err}); using X11 XShape");
            winit::platform::x11::EventLoopBuilderExtX11::with_x11(&mut builder);
        } else {
            winit::platform::wayland::EventLoopBuilderExtWayland::with_wayland(&mut builder);
        }
    }
    let event_loop = builder
        .build()
        .map_err(|e| WindowError::EventLoop(e.to_string()))?;
    event_loop.set_control_flow(ControlFlow::Wait);

    let control_handle = PetControlHandle {
        proxy: event_loop.create_proxy(),
    };
    if let Some(cb) = hooks.as_ref().and_then(|h| h.on_control_ready.as_ref()) {
        cb(control_handle.clone());
    }

    let ipc_server: Option<Arc<IpcServer>> = if config.ipc_enabled {
        let ep = config
            .ipc_endpoint
            .clone()
            .unwrap_or_else(|| default_endpoint_for_pid(std::process::id()));
        let proxy = event_loop.create_proxy();
        let hook_cmd = hooks.as_ref().and_then(|h| h.on_ipc_command.clone());
        let hook_ctrl = control_handle.clone();
        let server = Arc::new(
            IpcServer::bind(&ep, move |request| {
                // Answer Ping immediately on the IPC thread for sub-millisecond RTT even while
                // rendering Live2D frames.
                if matches!(request.command, PanelCommand::Ping) {
                    return make_pong(&request);
                }
                if let Some(ref handler) = hook_cmd {
                    if let Some(reply) = handler(request.clone(), &hook_ctrl) {
                        return reply;
                    }
                }
                let req_id = request.id;
                let (reply_tx, reply_rx) = mpsc::sync_channel(1);
                if proxy
                    .send_event(PetUserEvent::IpcCommand { request, reply_tx })
                    .is_err()
                {
                    return PetToPanel::CommandAck {
                        id: req_id,
                        ok: false,
                        detail: "pet window event loop is closed".to_string(),
                        state: PetSnapshot::default(),
                    };
                }
                match reply_rx.recv_timeout(Duration::from_secs(3)) {
                    Ok(reply) => reply,
                    Err(_) => PetToPanel::CommandAck {
                        id: req_id,
                        ok: false,
                        detail: "timed out waiting for pet window UI thread".to_string(),
                        state: PetSnapshot::default(),
                    },
                }
            })
            .map_err(|e| WindowError::Platform(format!("failed to bind IPC server '{ep}': {e}")))?,
        );
        eprintln!(
            "[pet-window] ipc_ready endpoint={} address={}",
            server.endpoint(),
            server.address()
        );
        if let Some(cb) = hooks.as_ref().and_then(|h| h.on_ipc_ready.as_ref()) {
            cb(Arc::clone(&server));
        }
        Some(server)
    } else {
        None
    };

    let interaction = InteractionStateMachine::new(InteractionConfig {
        drag_threshold_px: config.drag_threshold_px,
        ..InteractionConfig::default()
    });
    let on_geometry_changed = hooks.as_ref().and_then(|h| h.on_geometry_changed.clone());
    let on_pet_event = hooks.as_ref().and_then(|h| h.on_pet_event.clone());
    let on_standby_changed = hooks.as_ref().and_then(|h| h.on_standby_changed.clone());
    let initial_standby = config.initial_standby_click_through;
    let initial_l2d_scale = config.live2d_viewport_scale.clamp(0.05, 3.0);
    let initial_l2d_offset = [
        config.live2d_offset[0].clamp(-1.0, 1.0),
        config.live2d_offset[1].clamp(-1.0, 1.0),
    ];
    let initial_fps = config.fps.clamp(1, 120);

    let mut app = PetWindowApp {
        proxy: event_loop.create_proxy(),
        blink: None,
        sprite_generation: 0,
        config,
        source,
        unscaled_base_width,
        window_size: initial_size,
        size_factor: initial_size_factor,
        live2d_scale: initial_l2d_scale,
        live2d_offset: initial_l2d_offset,
        fps: initial_fps,
        hit_mask,
        alpha_stats,
        hit_mask_rect_count,
        interaction,
        window: None,
        backend: None,
        ipc_server,
        on_render_source_ready: hooks
            .as_ref()
            .and_then(|h| h.on_render_source_ready.clone()),
        on_geometry_changed,
        on_pet_event,
        on_chat_requested: hooks.as_ref().and_then(|h| h.on_chat_requested.clone()),
        on_standby_changed,
        on_visibility_changed: hooks.as_ref().and_then(|h| h.on_visibility_changed.clone()),
        hidden: false,
        panel: PanelProcess::default(),
        last_motion: None,
        last_expression: None,
        last_chat_text: None,
        chat_count: 0,
        window_origin: ScreenPoint { x: 100, y: 100 },
        last_client_cursor: ClientPoint { x: 0, y: 0 },
        has_cursor_moved: false,
        standby_click_through: initial_standby,
        process_start: start_time,
        window_ready_at: None,
        startup_ms: 0,
        settle_deadline: None,
        metrics_deadline: None,
        cpu_sampler: None,
        metrics_emitted: false,
        fatal_error: None,
    };

    event_loop
        .run_app(&mut app)
        .map_err(|e| WindowError::EventLoop(e.to_string()))?;

    // Keep the owner IPC endpoint alive until any outstanding CreateProcess
    // has returned. Never wait for the lifetime of the panel.
    app.panel.finish_start();
    if let Some(server) = app.ipc_server.take() {
        server.shutdown();
    }
    drop(app.backend.take());
    #[cfg(target_os = "linux")]
    meapet_layer_shell::LayerShell::cleanup();

    if let Some(err) = app.fatal_error {
        return Err(err);
    }
    Ok(())
}

const DEFAULT_EMBEDDED_FALLBACK_WIDTH_PX: u32 = 128;

fn pet_work_areas() -> Vec<meapet_config::ScreenRect> {
    platform::monitor_work_areas()
        .into_iter()
        .map(|(x, y, width, height)| meapet_config::ScreenRect {
            x,
            y,
            width,
            height,
        })
        .collect()
}

#[cfg(feature = "live2d")]
fn live_work_area((x, y): (i32, i32), (width, height): (u32, u32)) -> Option<(u32, u32)> {
    meapet_config::phase3::work_area_for_window(
        meapet_config::ScreenRect {
            x,
            y,
            width,
            height,
        },
        &pet_work_areas(),
    )
    .map(|area| (area.width, area.height))
}

fn fit_pet(x: i32, y: i32, width: u32, height: u32) -> (i32, i32) {
    use meapet_config::{fit_resized_window, ScreenRect};
    fit_resized_window(
        ScreenRect {
            x,
            y,
            width,
            height,
        },
        &pet_work_areas(),
    )
}

#[derive(PartialEq, Eq)]
enum SwitchKind {
    Plugin,
    Picked,
    #[cfg(feature = "live2d")]
    FrameFailure,
}

fn scaled_static_width(unscaled_base_width: u32, size_factor: f32) -> u32 {
    ((unscaled_base_width.max(16) as f32) * size_factor.clamp(0.3, 3.0))
        .round()
        .clamp(48.0, 2400.0) as u32
}

struct LoadedRenderSource {
    source: RenderSource,
    initial_size: (u32, u32),
    unscaled_base_width: u32,
    hit_mask: AlphaHitMask,
    alpha_stats: AlphaStats,
}

fn load_static_source(
    config: &PetWindowConfig,
    fallback_reason: Option<String>,
    initial_size_factor: f32,
) -> Result<LoadedRenderSource, WindowError> {
    if config.sprite_path.is_some() && config.sprite_bytes.is_some() {
        let mut external = config.clone();
        external.sprite_bytes = None;
        // Size new local illustrations by their aspect ratio, independent of
        // the placeholder. Use only a width so the decoder keeps the ratio.
        if config.width.is_none() && config.height.is_none() {
            if let Some((w, h)) = config
                .sprite_path
                .as_ref()
                .and_then(|p| image::image_dimensions(p).ok())
            {
                external.width =
                    Some(((400.0 * w as f64 / h.max(1) as f64).round() as u32).clamp(48, 280));
            }
        }
        if let Ok(source) =
            load_static_source(&external, fallback_reason.clone(), initial_size_factor)
        {
            return Ok(source);
        }
        let mut gray = config.clone();
        gray.sprite_path = None;
        return load_static_source(&gray, Some("形象资源不可用".into()), initial_size_factor);
    }
    let (sprite_source, is_embedded) = if let Some(path) = config.sprite_path.clone() {
        (StaticSpriteSource::Path(path), false)
    } else if let Some(bytes) = config.sprite_bytes.clone() {
        (
            StaticSpriteSource::Embedded {
                label: "<embedded-default-pet>".to_string(),
                bytes,
            },
            true,
        )
    } else {
        return Err(WindowError::Platform(
            "missing sprite path: pass --sprite <path> or --live2d <model3.json>".to_string(),
        ));
    };
    if fallback_reason.is_some() {
        eprintln!("[pet-window] falling back to static sprite");
    }

    let sf = initial_size_factor.clamp(0.3, 3.0);
    let (frame, unscaled_base_width) = if let Some(explicit_w) = config.width {
        let base_w = explicit_w.max(16);
        let scaled_w = scaled_static_width(base_w, sf);
        let scaled_h = config
            .height
            .map(|h| ((h.max(16) as f32) * sf).round().clamp(48.0, 2400.0) as u32);
        let frame = sprite_source.load_frame(1.0, Some(scaled_w), scaled_h)?;
        (frame, base_w)
    } else if is_embedded && config.height.is_none() {
        let base_w = DEFAULT_EMBEDDED_FALLBACK_WIDTH_PX;
        let scaled_w = scaled_static_width(base_w, sf);
        let frame = sprite_source.load_frame(1.0, Some(scaled_w), None)?;
        (frame, base_w)
    } else {
        let scaled_h = config
            .height
            .map(|h| ((h.max(16) as f32) * sf).round().clamp(48.0, 2400.0) as u32);
        let effective_scale = if scaled_h.is_some() {
            1.0
        } else {
            let base_scale = if config.scale.is_finite() && config.scale > 0.0 {
                config.scale
            } else {
                1.0
            };
            base_scale * sf
        };
        let frame = sprite_source.load_frame(effective_scale, None, scaled_h)?;
        let base_w = ((frame.width as f32) / sf).round().max(16.0) as u32;
        (frame, base_w)
    };
    let size = (frame.width, frame.height);
    let hit_mask = AlphaHitMask::from_rgba(
        &frame.straight_rgba,
        frame.width,
        frame.height,
        config.alpha_threshold,
    );
    let alpha_stats = frame.alpha_stats(config.alpha_threshold);
    if alpha_stats.above_threshold == 0 {
        return Err(WindowError::Platform("立绘没有可见像素".into()));
    }
    Ok(LoadedRenderSource {
        source: RenderSource::Static {
            frame,
            sprite_source,
            fallback_reason,
        },
        initial_size: size,
        unscaled_base_width,
        hit_mask,
        alpha_stats,
    })
}

#[cfg(feature = "live2d")]
fn alpha_stats_from_4bpp(pixels: &[u8], width: u32, height: u32, threshold: u8) -> AlphaStats {
    let mut fully_transparent = 0usize;
    let mut semi_transparent = 0usize;
    let mut fully_opaque = 0usize;
    let mut above_threshold = 0usize;
    for px in pixels.chunks_exact(4) {
        let a = px[3];
        match a {
            0 => fully_transparent += 1,
            255 => fully_opaque += 1,
            _ => semi_transparent += 1,
        }
        if a > threshold {
            above_threshold += 1;
        }
    }
    AlphaStats {
        width,
        height,
        total_pixels: (width as usize) * (height as usize),
        fully_transparent,
        semi_transparent,
        fully_opaque,
        above_threshold,
    }
}

/// First-time process creation can take seconds on Windows. Keep it off the
/// window thread while retaining one owner for both launch and child handles.
#[derive(Default)]
struct PanelProcess {
    starting: Option<std::thread::JoinHandle<Option<Child>>>,
    running: Option<Child>,
}

impl PanelProcess {
    fn finish_start(&mut self) {
        if let Some(start) = self.starting.take() {
            self.running = start.join().ok().flatten();
        }
    }

    fn busy(&mut self) -> bool {
        if self
            .starting
            .as_ref()
            .is_some_and(|start| !start.is_finished())
        {
            return true;
        }
        self.finish_start();
        if let Some(child) = &mut self.running {
            if matches!(child.try_wait(), Ok(None)) {
                return true;
            }
            self.running = None;
        }
        false
    }

    fn launch(&mut self, mut cmd: Command) {
        let result = std::thread::Builder::new()
            .name("meapet-open-panel".into())
            .spawn(move || match cmd.spawn() {
                Ok(child) => Some(child),
                Err(err) => {
                    eprintln!("[pet-window] could not launch panel: {err}");
                    None
                }
            });
        match result {
            Ok(start) => self.starting = Some(start),
            Err(err) => eprintln!("[pet-window] could not start panel worker: {err}"),
        }
    }
}

struct PetWindowApp {
    proxy: winit::event_loop::EventLoopProxy<PetUserEvent>,
    blink: Option<expressions::Blink>,
    sprite_generation: u64,
    config: PetWindowConfig,
    source: RenderSource,
    /// Immutable `size_factor == 1.0` logical base width so repeated resizes never accumulate drift.
    unscaled_base_width: u32,
    window_size: (u32, u32),
    size_factor: f32,
    live2d_scale: f32,
    live2d_offset: [f32; 2],
    fps: u32,
    hit_mask: AlphaHitMask,
    alpha_stats: AlphaStats,
    hit_mask_rect_count: usize,
    interaction: InteractionStateMachine,
    window: Option<Window>,
    backend: Option<Box<dyn PetRenderer>>,
    ipc_server: Option<Arc<IpcServer>>,
    on_render_source_ready: Option<RenderSourceReadyHook>,
    on_geometry_changed: Option<GeometryChangedHook>,
    on_pet_event: Option<PetEventHook>,
    on_chat_requested: Option<ChatRequestedHook>,
    on_standby_changed: Option<StandbyChangedHook>,
    on_visibility_changed: Option<VisibilityHook>,
    hidden: bool,
    panel: PanelProcess,
    last_motion: Option<String>,
    last_expression: Option<String>,
    last_chat_text: Option<String>,
    chat_count: u64,
    window_origin: ScreenPoint,
    last_client_cursor: ClientPoint,
    has_cursor_moved: bool,
    standby_click_through: bool,
    process_start: Instant,
    window_ready_at: Option<Instant>,
    startup_ms: u64,
    settle_deadline: Option<Instant>,
    metrics_deadline: Option<Instant>,
    cpu_sampler: Option<CpuSampler>,
    metrics_emitted: bool,
    fatal_error: Option<WindowError>,
}

impl PetWindowApp {
    fn resolve_initial_position(&self, event_loop: &ActiveEventLoop) -> (i32, i32) {
        if let Some(pos) = self.config.initial_position {
            return pos;
        }
        if let Some(monitor) = event_loop.primary_monitor() {
            let mon_pos = monitor.position();
            let mon_size = monitor.size();
            let margin = 48i32;
            let x = mon_pos.x + (mon_size.width as i32) - (self.window_size.0 as i32) - margin;
            let y = mon_pos.y + (mon_size.height as i32) - (self.window_size.1 as i32) - margin;
            return (x.max(mon_pos.x), y.max(mon_pos.y));
        }
        (120, 120)
    }

    fn current_screen_cursor(&self) -> ScreenPoint {
        if let Some(pt) = global_cursor_position() {
            return pt;
        }
        ScreenPoint {
            x: self.window_origin.x + self.last_client_cursor.x,
            y: self.window_origin.y + self.last_client_cursor.y,
        }
    }

    fn resolve_button_client_cursor(&mut self, screen: ScreenPoint) -> ClientPoint {
        let resolved = resolve_client_point(
            self.backend
                .as_ref()
                .and_then(|b| b.latest_pointer_client_pos()),
            self.has_cursor_moved.then_some(self.last_client_cursor),
            screen,
            self.window_origin,
        );
        self.last_client_cursor = resolved;
        resolved
    }

    fn render_mode_label(&self) -> &'static str {
        match &self.source {
            RenderSource::Static {
                fallback_reason: Some(_),
                ..
            } => "sprite_fallback",
            RenderSource::Static { .. } => "sprite",
            #[cfg(feature = "live2d")]
            RenderSource::Live2d { .. } => "live2d",
        }
    }

    fn build_snapshot(&self) -> PetSnapshot {
        #[cfg(feature = "live2d")]
        let (motion, expression) = match &self.source {
            RenderSource::Live2d { session, .. } => (
                self.last_motion
                    .clone()
                    .or_else(|| session.active_motion().map(str::to_string)),
                self.last_expression
                    .clone()
                    .or_else(|| session.active_expression().map(str::to_string)),
            ),
            RenderSource::Static { .. } => (self.last_motion.clone(), self.last_expression.clone()),
        };
        #[cfg(not(feature = "live2d"))]
        let (motion, expression) = (self.last_motion.clone(), self.last_expression.clone());

        PetSnapshot {
            render_mode: self.render_mode_label().to_string(),
            window_pos: [self.window_origin.x, self.window_origin.y],
            window_size: [self.window_size.0, self.window_size.1],
            standby_click_through: self.standby_click_through,
            last_motion: motion,
            last_expression: expression,
            last_chat_text: self.last_chat_text.clone(),
            chat_count: self.chat_count,
            size_factor: self.size_factor,
            live2d_scale: self.live2d_scale,
            live2d_offset: self.live2d_offset,
            fps: self.fps,
            voice_state: "idle".to_string(),
            watcher_enabled: false,
        }
    }

    fn switch_renderer(
        &mut self,
        model: Option<PathBuf>,
        sprite: Option<PathBuf>,
        kind: SwitchKind,
    ) -> Result<(), WindowError> {
        // Cubism's GL state belongs to a single current context. Release the
        // previous Live2D session on its owning thread before loading another.
        #[cfg(feature = "live2d")]
        if model.is_some() && matches!(self.source, RenderSource::Live2d { .. }) {
            self.switch_renderer(None, sprite.clone(), SwitchKind::Plugin)?;
        }
        let mut next = self.config.clone();
        next.initial_position = Some((
            self.window_origin.x + self.window_size.0 as i32 / 2,
            self.window_origin.y + self.window_size.1 as i32 / 2,
        ));
        if model.is_some() && model != next.live2d_model_path {
            // Never carry an earlier model's crop, pan or zoom into a new one.
            next.live2d_viewport_scale = 1.0;
            next.live2d_offset = [0.0; 2];
            next.viewport = Default::default();
        }
        next.live2d_model_path = model;
        next.sprite_path = sprite;
        next.fps = self.fps;
        // Keep the current static fallback and hit mask intact until ready.
        #[allow(unused_mut)]
        let mut loaded = load_render_source(&next, self.size_factor)?;
        if kind == SwitchKind::Picked
            && matches!(
                loaded.source,
                RenderSource::Static {
                    fallback_reason: Some(_),
                    ..
                }
            )
        {
            return Err(WindowError::Platform("选择的形象无法显示".into()));
        }
        #[cfg(feature = "live2d")]
        if kind == SwitchKind::FrameFailure {
            if let RenderSource::Static {
                ref mut fallback_reason,
                ..
            } = loaded.source
            {
                *fallback_reason = Some("Live2D 渲染中断".into());
            }
        }
        let (w, h) = loaded.initial_size;
        let x = self.window_origin.x + (self.window_size.0 as i32 - w as i32) / 2;
        let y = self.window_origin.y + self.window_size.1 as i32 - h as i32;
        let (x, y) = fit_pet(x, y, w, h);
        let (frame, mode, embedded, fallback) = match &loaded.source {
            RenderSource::Static {
                frame,
                sprite_source,
                fallback_reason,
            } => (
                frame,
                if fallback_reason.is_some() {
                    "sprite_fallback"
                } else {
                    "sprite"
                },
                matches!(sprite_source, StaticSpriteSource::Embedded { .. }),
                fallback_reason.as_deref(),
            ),
            #[cfg(feature = "live2d")]
            RenderSource::Live2d { session, .. } => (session.frame(), "live2d", false, None),
        };
        if let Some(backend) = self.backend.as_mut() {
            backend.update_hit_mask(loaded.hit_mask.clone())?;
            if let Err(err) = backend.present(frame, (x, y)) {
                let _ = backend.update_hit_mask(self.hit_mask.clone());
                return Err(err);
            }
        }
        if let Some(win) = self.window.as_ref() {
            let _ = win.request_inner_size(PhysicalSize::new(w, h));
        }
        if let Some(cb) = &self.on_render_source_ready {
            cb(mode, embedded, fallback);
        }
        if fallback.is_some() {
            next.live2d_model_path = None;
        }
        self.live2d_scale = next.live2d_viewport_scale;
        self.live2d_offset = next.live2d_offset;
        self.config = next;
        self.source = loaded.source;
        self.window_origin = ScreenPoint { x, y };
        self.window_size = (w, h);
        self.unscaled_base_width = loaded.unscaled_base_width;
        self.hit_mask = loaded.hit_mask;
        self.hit_mask_rect_count = self.hit_mask.to_rects().len();
        self.alpha_stats = loaded.alpha_stats;
        self.last_motion = None;
        self.last_expression = None;
        self.blink = None;
        self.sprite_generation = self.sprite_generation.wrapping_add(1);
        self.prepare_blink();
        #[allow(irrefutable_let_patterns)]
        if let RenderSource::Static { frame, .. } = &mut self.source {
            frame.release_buffers();
        }
        if let Some(cb) = &self.on_geometry_changed {
            cb(x, y, w, h);
        }
        eprintln!("[pet-window] renderer switched to {mode}");
        Ok(())
    }

    fn apply_display_tuning(
        &mut self,
        viewport: Option<meapet_config::Live2dViewport>,
        size_factor: Option<f32>,
        live2d_scale: Option<f32>,
        live2d_offset_x: Option<f32>,
        live2d_offset_y: Option<f32>,
        fps: Option<u32>,
    ) -> Result<String, String> {
        if let Some(sf) = size_factor.filter(|v| v.is_finite() && *v != self.size_factor) {
            let clamped = sf.clamp(0.3, 3.0);
            self.size_factor = clamped;
            #[allow(irrefutable_let_patterns)]
            if let RenderSource::Static {
                ref mut frame,
                ref sprite_source,
                ..
            } = self.source
            {
                let new_w = scaled_static_width(self.unscaled_base_width, clamped);
                let new_frame = sprite_source
                    .load_frame(1.0, Some(new_w), None)
                    .map_err(|e| e.to_string())?;
                let old_w = self.window_size.0 as i32;
                let old_h = self.window_size.1 as i32;
                let nw = new_frame.width;
                let nh = new_frame.height;
                // Anchor static PNG scaling at bottom-center per docs/design-system/pages/desktop.md
                let new_x = self.window_origin.x + (old_w - nw as i32) / 2;
                let new_y = self.window_origin.y + (old_h - nh as i32);
                let (new_x, new_y) = fit_pet(new_x, new_y, nw, nh);
                self.window_origin = ScreenPoint { x: new_x, y: new_y };
                self.window_size = (nw, nh);
                let new_mask = AlphaHitMask::from_rgba(
                    &new_frame.straight_rgba,
                    nw,
                    nh,
                    self.config.alpha_threshold,
                );
                self.hit_mask_rect_count = new_mask.to_rects().len();
                self.hit_mask = new_mask.clone();
                if let Some(win) = self.window.as_ref() {
                    let _ = win.request_inner_size(PhysicalSize::new(nw, nh));
                }
                if let Some(backend) = self.backend.as_mut() {
                    let _ = backend.update_hit_mask(new_mask);
                    backend
                        .present(&new_frame, (self.window_origin.x, self.window_origin.y))
                        .map_err(|e| e.to_string())?;
                }
                self.blink = None;
                self.sprite_generation = self.sprite_generation.wrapping_add(1);
                *frame = new_frame;
                self.prepare_blink();
                let RenderSource::Static { frame, .. } = &mut self.source else {
                    unreachable!()
                };
                frame.release_buffers();
                if let Some(ref cb) = self.on_geometry_changed {
                    cb(
                        self.window_origin.x,
                        self.window_origin.y,
                        self.window_size.0,
                        self.window_size.1,
                    );
                }
            }
        }
        if let Some(s) = live2d_scale.filter(|v| v.is_finite()) {
            self.live2d_scale = s.clamp(0.05, 3.0);
        }
        if let Some(ox) = live2d_offset_x.filter(|v| v.is_finite()) {
            self.live2d_offset[0] = ox.clamp(-1.0, 1.0);
        }
        if let Some(oy) = live2d_offset_y.filter(|v| v.is_finite()) {
            self.live2d_offset[1] = oy.clamp(-1.0, 1.0);
        }
        if let Some(new_fps) = fps {
            self.fps = new_fps.clamp(1, 120);
        }
        #[cfg(feature = "live2d")]
        if let RenderSource::Live2d {
            session,
            frame_interval,
            next_frame_at,
            ..
        } = &mut self.source
        {
            let (cw, ch) = session.sizing_extent();
            let work = live_work_area(
                (self.window_origin.x, self.window_origin.y),
                self.window_size,
            );
            let size = live2d_host::fit_surface(
                live2d_host::compute_aspect_preserving_size(
                    cw,
                    ch,
                    canvas_scale(self.config.scale, self.size_factor, self.live2d_scale),
                    self.config.width,
                    self.config.height,
                    live2d_host::DEFAULT_LIVE2D_LONG_EDGE,
                ),
                work,
            );
            session.set_viewport_tuning(1.0, self.live2d_offset[0], self.live2d_offset[1]);
            session.set_target_fps(self.fps);
            *frame_interval = Duration::from_secs_f64(1.0 / self.fps as f64);
            if size != session.full_size()
                || viewport
                    .as_ref()
                    .is_some_and(|v| v != &self.config.viewport)
            {
                let view = viewport.as_ref().unwrap_or(&self.config.viewport);
                // Use the requested anchor for both layouts. Moving the anchor
                // alone sets the pivot for future resizes without moving the pet.
                let old = session.layout().local_anchor(view.placement_anchor);
                session
                    .configure_surface(size, view)
                    .map_err(|e| e.to_string())?;
                session.render_frame(0.0, None).map_err(|e| e.to_string())?;
                let new = session.layout().local_anchor(view.placement_anchor);
                let x = self.window_origin.x + old.0 - new.0;
                let y = self.window_origin.y + old.1 - new.1;
                let (w, h) = session.dimensions();
                let (x, y) = fit_pet(x, y, w, h);
                let mask = AlphaHitMask::from_rgba(
                    &session.frame().premul_bgra,
                    w,
                    h,
                    self.config.alpha_threshold,
                );
                if let Some(win) = self.window.as_ref() {
                    let _ = win.request_inner_size(PhysicalSize::new(w, h));
                }
                if let Some(backend) = self.backend.as_mut() {
                    backend
                        .update_hit_mask(mask.clone())
                        .map_err(|e| e.to_string())?;
                    backend
                        .present(session.frame(), (x, y))
                        .map_err(|e| e.to_string())?;
                }
                self.window_origin = ScreenPoint { x, y };
                self.window_size = (w, h);
                self.hit_mask_rect_count = mask.to_rects().len();
                self.hit_mask = mask;
                *next_frame_at = Instant::now() + *frame_interval;
                if let Some(cb) = &self.on_geometry_changed {
                    cb(x, y, w, h);
                }
            }
        }
        if let Some(viewport) = viewport {
            self.config.viewport = viewport;
        }
        self.config.size_factor = self.size_factor;
        self.config.live2d_viewport_scale = self.live2d_scale;
        self.config.live2d_offset = self.live2d_offset;
        Ok(format!(
            "display updated: size_factor={:.2} live2d_scale={:.2} offset=({:.2},{:.2}) fps={}",
            self.size_factor,
            self.live2d_scale,
            self.live2d_offset[0],
            self.live2d_offset[1],
            self.fps
        ))
    }

    fn apply_motion(&mut self, group: &str, index: Option<i32>) -> Result<String, String> {
        let label = match index {
            Some(idx) if idx >= 0 => format!("{group}:{idx}"),
            _ => group.to_string(),
        };
        match &mut self.source {
            #[cfg(feature = "live2d")]
            RenderSource::Live2d { session, .. } => match session.trigger_motion(group, index) {
                Ok(started) => {
                    self.last_motion = Some(started.clone());
                    Ok(format!("live2d motion started: {started}"))
                }
                Err(err) => Err(err.to_string()),
            },
            RenderSource::Static { .. } => {
                self.last_motion = Some(label.clone());
                Ok(format!("recorded motion '{label}' (static sprite mode)"))
            }
        }
    }

    fn prepare_blink(&mut self) {
        #[allow(irrefutable_let_patterns)]
        let RenderSource::Static {
            sprite_source: StaticSpriteSource::Path(path),
            frame,
            ..
        } = &self.source
        else {
            return;
        };
        let Some(closed) = self.config.expression_image(path, "blink") else {
            return;
        };
        if path == &closed
            || path
                .file_stem()
                .and_then(|s| s.to_str())
                .is_some_and(|s| s.ends_with("_012"))
        {
            return;
        }
        let size = self.window_size;
        if u64::from(size.0) * u64::from(size.1) > 2_000_000 {
            return;
        }
        let proxy = self.proxy.clone();
        let generation = self.sprite_generation;
        self.blink = Some(expressions::Blink::new(frame));
        let _ = std::thread::Builder::new()
            .name("mea-blink".into())
            .spawn(move || {
                if let Ok(image) = PremultipliedFrame::load_from_path(&closed, 1.0, Some(size)) {
                    let _ = proxy.send_event(PetUserEvent::BlinkReady(generation, Box::new(image)));
                }
            });
    }

    fn apply_expression(&mut self, name: &str) -> Result<String, String> {
        match &mut self.source {
            #[cfg(feature = "live2d")]
            RenderSource::Live2d { session, .. } => match session.set_expression(name) {
                Ok(()) => {
                    self.last_expression = Some(name.to_string());
                    Ok(format!("live2d expression applied: {name}"))
                }
                Err(err) => Err(err.to_string()),
            },
            RenderSource::Static { sprite_source, .. } => {
                if let StaticSpriteSource::Path(current) = sprite_source {
                    if let Some(next) = self.config.expression_image(current, name) {
                        if *current != next {
                            let image = PremultipliedFrame::load_from_path(
                                &next,
                                1.0,
                                Some(self.window_size),
                            )
                            .map_err(|e| e.to_string())?;
                            let mask = AlphaHitMask::from_rgba(
                                &image.straight_rgba,
                                image.width,
                                image.height,
                                self.config.alpha_threshold,
                            );
                            if let Some(backend) = self.backend.as_mut() {
                                backend
                                    .present(&image, (self.window_origin.x, self.window_origin.y))
                                    .map_err(|e| e.to_string())?;
                                backend
                                    .update_hit_mask(mask.clone())
                                    .map_err(|e| e.to_string())?;
                            }
                            self.hit_mask_rect_count = mask.to_rects().len();
                            self.hit_mask = mask;
                            *current = next;
                            self.sprite_generation = self.sprite_generation.wrapping_add(1);
                            self.blink = None;
                            #[allow(irrefutable_let_patterns)]
                            if let RenderSource::Static { frame, .. } = &mut self.source {
                                *frame = image;
                            }
                            self.prepare_blink();
                            #[allow(irrefutable_let_patterns)]
                            if let RenderSource::Static { frame, .. } = &mut self.source {
                                frame.release_buffers();
                            }
                        }
                        self.last_expression = Some(name.to_string());
                        return Ok(format!("sprite expression applied: {name}"));
                    }
                }
                self.last_expression = Some(name.to_string());
                Ok(format!("recorded expression '{name}' (static sprite mode)"))
            }
        }
    }

    fn set_visibility(&mut self, visible: bool) -> bool {
        let Some(notify) = &self.on_visibility_changed else {
            return false;
        };
        let already_visible = !self.hidden;
        if visible == already_visible {
            return true;
        }
        if !self
            .backend
            .as_mut()
            .is_some_and(|b| b.set_visibility(visible))
        {
            return false;
        }
        self.hidden = !visible;
        notify(visible);
        true
    }

    fn summon_or_focus_panel(&mut self, reason: &str) {
        let Some(ref server) = self.ipc_server else {
            eprintln!("[pet-window] double_click ignored: IPC disabled (--no-ipc)");
            return;
        };

        // If a panel is already connected, bring it to front over IPC (no duplicate panel).
        let delivered = server.broadcast_show_panel(reason);
        if delivered > 0 {
            eprintln!(
                "[pet-window] summon_panel broadcast ShowPanel reason={reason} delivered={delivered}"
            );
            return;
        }

        if self.panel.busy() {
            return;
        }

        let current_exe = std::env::current_exe().ok();
        let Some(panel_bin) =
            resolve_panel_binary(self.config.panel_bin.as_deref(), current_exe.as_deref())
        else {
            eprintln!(
                "[pet-window] summon_panel failed: meapet-panel binary not found (pass --panel-bin <path>)"
            );
            return;
        };

        let endpoint = server.endpoint().to_string();
        let mut cmd = Command::new(&panel_bin);
        cmd.arg("--ipc-endpoint").arg(&endpoint);
        cmd.env("MEAPET_PANEL_TARGET", reason);
        cmd.env("MEAPET_PANEL_OWNER_ENDPOINT", &endpoint);
        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        self.panel.launch(cmd);
    }

    fn handle_ipc_command(
        &mut self,
        request: PanelToPet,
        event_loop: &ActiveEventLoop,
    ) -> PetToPanel {
        let id = request.id;
        match request.command {
            PanelCommand::Ping | PanelCommand::RegisterPanel => make_pong(&request),
            PanelCommand::GetLive2dPreview => {
                #[cfg(feature = "live2d")]
                if let RenderSource::Live2d { session, .. } = &self.source {
                    let (width, height) = session.full_size();
                    let image = session.preview();
                    let (canvas_x, canvas_y) = session
                        .layout()
                        .full_origin(self.window_origin.x, self.window_origin.y);
                    return PetToPanel::JsonResponse {
                        id,
                        ok: image.is_ok(),
                        detail: image.as_ref().err().cloned().unwrap_or_default(),
                        payload: serde_json::json!({
                            "image": image.ok(), "width":width, "height":height,
                            "canvas_x":canvas_x, "canvas_y":canvas_y,
                        }),
                    };
                }
                PetToPanel::JsonResponse {
                    id,
                    ok: false,
                    detail: "请先启用 Live2D 并保存，再刷新预览。".into(),
                    payload: serde_json::json!({}),
                }
            }
            PanelCommand::GetState => PetToPanel::StateSnapshot {
                id,
                state: self.build_snapshot(),
            },
            PanelCommand::SubmitChat {
                text,
                motion_group,
                motion_index,
                ..
            } => {
                self.last_chat_text = Some(text.clone());
                self.chat_count += 1;
                eprintln!(
                    "[pet-window] ipc_submit_chat id={id} count={}",
                    self.chat_count
                );
                let mut ok = true;
                let mut detail = format!(
                    "chat accepted (#{}): {} chars",
                    self.chat_count,
                    text.chars().count()
                );
                if let Some(group) = motion_group.filter(|g| !g.trim().is_empty()) {
                    match self.apply_motion(&group, motion_index) {
                        Ok(msg) => detail = format!("{detail}; {msg}"),
                        Err(err) => {
                            ok = false;
                            detail = format!("{detail}; motion error: {err}");
                        }
                    }
                }
                PetToPanel::CommandAck {
                    id,
                    ok,
                    detail,
                    state: self.build_snapshot(),
                }
            }
            PanelCommand::TriggerMotion { group, index } => {
                let idx = if index >= 0 { Some(index) } else { None };
                match self.apply_motion(&group, idx) {
                    Ok(detail) => {
                        eprintln!("[pet-window] ipc_trigger_motion id={id} {detail}");
                        PetToPanel::CommandAck {
                            id,
                            ok: true,
                            detail,
                            state: self.build_snapshot(),
                        }
                    }
                    Err(err) => {
                        eprintln!("[pet-window] ipc_trigger_motion id={id} error={err}");
                        PetToPanel::CommandAck {
                            id,
                            ok: false,
                            detail: err,
                            state: self.build_snapshot(),
                        }
                    }
                }
            }
            PanelCommand::SetExpression { name } => match self.apply_expression(&name) {
                Ok(detail) => {
                    eprintln!("[pet-window] ipc_set_expression id={id} {detail}");
                    PetToPanel::CommandAck {
                        id,
                        ok: true,
                        detail,
                        state: self.build_snapshot(),
                    }
                }
                Err(err) => {
                    eprintln!("[pet-window] ipc_set_expression id={id} error={err}");
                    PetToPanel::CommandAck {
                        id,
                        ok: false,
                        detail: err,
                        state: self.build_snapshot(),
                    }
                }
            },
            PanelCommand::SetStandbyClickThrough { enabled } => {
                self.standby_click_through = enabled;
                let res = self
                    .backend
                    .as_mut()
                    .map(|b| b.set_standby_click_through(enabled))
                    .unwrap_or(Ok(()));
                if let Some(ref cb) = self.on_standby_changed {
                    cb(enabled);
                }
                match res {
                    Ok(()) => {
                        eprintln!(
                            "[pet-window] ipc_standby_click_through id={id} enabled={enabled}"
                        );
                        PetToPanel::CommandAck {
                            id,
                            ok: true,
                            detail: format!("standby_click_through={enabled}"),
                            state: self.build_snapshot(),
                        }
                    }
                    Err(err) => PetToPanel::CommandAck {
                        id,
                        ok: false,
                        detail: err.to_string(),
                        state: self.build_snapshot(),
                    },
                }
            }
            PanelCommand::UpdatePetDisplay {
                size_factor,
                live2d_scale,
                live2d_offset_x,
                live2d_offset_y,
                fps,
                ..
            } => match self.apply_display_tuning(
                None,
                size_factor,
                live2d_scale,
                live2d_offset_x,
                live2d_offset_y,
                fps,
            ) {
                Ok(detail) => PetToPanel::CommandAck {
                    id,
                    ok: true,
                    detail,
                    state: self.build_snapshot(),
                },
                Err(detail) => PetToPanel::CommandAck {
                    id,
                    ok: false,
                    detail,
                    state: self.build_snapshot(),
                },
            },
            PanelCommand::Shutdown => {
                eprintln!("[pet-window] ipc_shutdown id={id}; exiting");
                event_loop.exit();
                PetToPanel::CommandAck {
                    id,
                    ok: true,
                    detail: "shutting down".to_string(),
                    state: self.build_snapshot(),
                }
            }
            _ => PetToPanel::JsonResponse {
                id,
                ok: false,
                detail: "standalone meapet-pet-window does not host AppRuntime; run meapet-desktop"
                    .to_string(),
                payload: serde_json::json!({}),
            },
        }
    }

    fn handle_button(
        &mut self,
        ptr_button: PointerButton,
        state: ElementState,
        event_loop: &ActiveEventLoop,
    ) {
        let screen = self.current_screen_cursor();
        let client = self.resolve_button_client_cursor(screen);

        match state {
            ElementState::Pressed => {
                let is_opaque = self.hit_mask.is_opaque(client.x, client.y);
                let zone = self.hit_mask.classify_zone(client.x, client.y);
                let events = self.interaction.on_window_button_down(
                    ptr_button,
                    client,
                    screen,
                    self.window_origin,
                    self.window_size.1,
                    is_opaque.then_some(zone),
                );
                if ptr_button == PointerButton::Left && is_opaque {
                    if let Some(win) = self.window.as_ref() {
                        set_pointer_capture(win, true);
                    }
                }
                self.handle_pet_events(events, event_loop);
            }
            ElementState::Released => {
                if ptr_button == PointerButton::Left {
                    if let Some(win) = self.window.as_ref() {
                        set_pointer_capture(win, false);
                    }
                }
                let events =
                    self.interaction
                        .on_button_up(ptr_button, client, screen, Instant::now());
                self.handle_pet_events(events, event_loop);
            }
        }
    }

    #[cfg(target_os = "linux")]
    fn layer_pointer(
        &mut self,
        event: meapet_layer_shell::PointerEvent,
        event_loop: &ActiveEventLoop,
    ) {
        use meapet_layer_shell::PointerEvent;
        match event {
            PointerEvent::Motion { x, y } => {
                self.last_client_cursor = ClientPoint { x, y };
                self.has_cursor_moved = true;
                let events = self
                    .interaction
                    .on_pointer_move(self.current_screen_cursor());
                self.handle_pet_events(events, event_loop);
            }
            PointerEvent::Button { code, pressed } => {
                let button = match code {
                    0x110 => PointerButton::Left,
                    0x111 => PointerButton::Right,
                    0x112 => PointerButton::Middle,
                    _ => return,
                };
                self.handle_button(
                    button,
                    if pressed {
                        ElementState::Pressed
                    } else {
                        ElementState::Released
                    },
                    event_loop,
                );
            }
            PointerEvent::Leave => {
                self.has_cursor_moved = false;
                let events = self.interaction.on_capture_lost();
                self.handle_pet_events(events, event_loop);
            }
            PointerEvent::Closed => event_loop.exit(),
        }
    }

    fn handle_pet_events(&mut self, events: Vec<PetEvent>, event_loop: &ActiveEventLoop) {
        for event in events {
            if let Some(ref cb) = self.on_pet_event {
                cb(event);
            }
            match event {
                PetEvent::Click {
                    button,
                    client,
                    screen,
                    zone,
                } => {
                    eprintln!(
                        "[pet-window] click button={button:?} zone={} client=({}, {}) screen=({}, {})",
                        zone.as_str(),
                        client.x,
                        client.y,
                        screen.x,
                        screen.y
                    );
                    #[cfg(feature = "live2d")]
                    if button == PointerButton::Left {
                        if let RenderSource::Live2d { session, .. } = &mut self.source {
                            session.trigger_zone_motion(zone);
                        }
                    }
                }
                PetEvent::HeadPat => {
                    #[cfg(feature = "live2d")]
                    if let RenderSource::Live2d { session, .. } = &mut self.source {
                        session.trigger_zone_motion(crate::hit_mask::InteractionZone::Upper);
                    }
                }
                PetEvent::DoubleClick {
                    client,
                    screen,
                    zone,
                } => {
                    eprintln!(
                        "[pet-window] double_click zone={} client=({}, {}) screen=({}, {})",
                        zone.as_str(),
                        client.x,
                        client.y,
                        screen.x,
                        screen.y
                    );
                    if !self.on_chat_requested.as_ref().is_some_and(|open| open()) {
                        self.summon_or_focus_panel("pet_double_click");
                    }
                }
                PetEvent::RightClick {
                    client,
                    screen,
                    zone,
                } => {
                    eprintln!(
                        "[pet-window] right_click zone={} client=({}, {}) screen=({}, {})",
                        zone.as_str(),
                        client.x,
                        client.y,
                        screen.x,
                        screen.y
                    );
                    if self.config.right_click_quits {
                        eprintln!("[pet-window] exiting due to --right-click-quits");
                        event_loop.exit();
                    }
                }
                PetEvent::DragStart {
                    window_origin,
                    grab_screen,
                } => {
                    eprintln!(
                        "[pet-window] drag_start origin=({}, {}) grab=({}, {})",
                        window_origin.x, window_origin.y, grab_screen.x, grab_screen.y
                    );
                }
                PetEvent::DragMove { new_window_origin } => {
                    self.window_origin = new_window_origin;
                    if let Some(backend) = self.backend.as_mut() {
                        if let Err(err) =
                            backend.set_position(new_window_origin.x, new_window_origin.y)
                        {
                            eprintln!("[pet-window] set_position error: {err}");
                        }
                    } else if let Some(win) = self.window.as_ref() {
                        win.set_outer_position(PhysicalPosition::new(
                            new_window_origin.x,
                            new_window_origin.y,
                        ));
                    }
                    if let Some(ref cb) = self.on_geometry_changed {
                        cb(
                            self.window_origin.x,
                            self.window_origin.y,
                            self.window_size.0,
                            self.window_size.1,
                        );
                    }
                }
                PetEvent::DragEnd {
                    final_window_origin,
                } => {
                    self.window_origin = final_window_origin;
                    // Drag freely across displays. Only settle after release,
                    // once the target monitor and its actual work area are known.
                    #[cfg(feature = "live2d")]
                    if matches!(self.source, RenderSource::Live2d { .. }) {
                        if let Err(err) =
                            self.apply_display_tuning(None, None, None, None, None, None)
                        {
                            eprintln!("[pet-window] monitor change: {err}");
                        }
                        let (x, y) = fit_pet(
                            self.window_origin.x,
                            self.window_origin.y,
                            self.window_size.0,
                            self.window_size.1,
                        );
                        if (x, y) != (self.window_origin.x, self.window_origin.y) {
                            self.window_origin = ScreenPoint { x, y };
                            if let Some(backend) = self.backend.as_mut() {
                                let _ = backend.set_position(x, y);
                            } else if let Some(win) = self.window.as_ref() {
                                win.set_outer_position(PhysicalPosition::new(x, y));
                            }
                        }
                    }
                    if let Some(ref cb) = self.on_geometry_changed {
                        cb(
                            self.window_origin.x,
                            self.window_origin.y,
                            self.window_size.0,
                            self.window_size.1,
                        );
                    }
                    eprintln!(
                        "[pet-window] drag_end origin=({}, {})",
                        final_window_origin.x, final_window_origin.y
                    );
                }
            }
        }
    }

    #[cfg(feature = "live2d")]
    fn tick_live2d_if_due(&mut self, now: Instant) -> Option<Instant> {
        let RenderSource::Live2d {
            session,
            frame_interval,
            next_frame_at,
            last_tick_at,
            hit_mask_counter,
        } = &mut self.source
        else {
            return None;
        };

        if now < *next_frame_at {
            return Some(*next_frame_at);
        }

        let dt = now
            .saturating_duration_since(*last_tick_at)
            .as_secs_f32()
            .clamp(1.0 / 240.0, 0.1);
        *last_tick_at = now;
        let next = now + *frame_interval;
        *next_frame_at = next;

        // Global cursor mouse-follow (works even when cursor is outside the pet window).
        let gaze_target = if !self.interaction.is_dragging() {
            global_cursor_position()
                .or_else(|| {
                    self.has_cursor_moved.then_some(ScreenPoint {
                        x: self.window_origin.x + self.last_client_cursor.x,
                        y: self.window_origin.y + self.last_client_cursor.y,
                    })
                })
                .map(|cursor| {
                    let (w, h) = session.full_size();
                    let (left, top) = session
                        .layout()
                        .full_origin(self.window_origin.x, self.window_origin.y);
                    GazeTracker::normalize_screen_cursor(cursor.x, cursor.y, left, top, w, h)
                })
        } else {
            None
        };

        if session.render_frame(dt, gaze_target).is_err() {
            eprintln!("[pet-window] live2d render interrupted, restoring static source");
            return match self.switch_renderer(
                None,
                self.config.sprite_path.clone(),
                SwitchKind::FrameFailure,
            ) {
                Ok(()) => None,
                Err(_) => Some(next),
            };
        }

        if let Some(backend) = self.backend.as_mut() {
            if let Err(err) = backend.present(
                session.frame(),
                (self.window_origin.x, self.window_origin.y),
            ) {
                eprintln!("[pet-window] live2d present error: {err}");
            }

            // Refresh dynamic pixel-alpha hit mask at ~20 Hz (every 3rd frame) so click-through
            // tracks model sway/motions with negligible CPU overhead.
            *hit_mask_counter = hit_mask_counter.wrapping_add(1);
            if (*hit_mask_counter) % 3 == 0 {
                let (w, h) = session.dimensions();
                let new_mask = AlphaHitMask::from_rgba(
                    &session.frame().premul_bgra,
                    w,
                    h,
                    self.config.alpha_threshold,
                );
                let _ = backend.update_hit_mask(new_mask.clone());
                self.hit_mask = new_mask;
            }
        }

        Some(next)
    }

    fn update_wait_schedule(&mut self, event_loop: &ActiveEventLoop) {
        let now = Instant::now();
        let mut earliest_deadline: Option<Instant> = None;

        if let Some(blink) = self
            .blink
            .as_mut()
            .filter(|b| !self.hidden && b.closed.is_some())
        {
            if let Some(frame) = blink.tick(now) {
                if let Some(backend) = self.backend.as_mut() {
                    let _ = backend.present(frame, (self.window_origin.x, self.window_origin.y));
                }
            }
            earliest_deadline = Some(blink.deadline);
        }

        #[cfg(feature = "live2d")]
        if !self.hidden {
            if let Some(next_frame) = self.tick_live2d_if_due(now) {
                earliest_deadline = Some(next_frame);
            }
        }

        if !self.metrics_emitted {
            if self.cpu_sampler.is_none() {
                if let Some(settle) = self.settle_deadline {
                    if now >= settle {
                        self.cpu_sampler = Some(CpuSampler::start());
                    } else {
                        earliest_deadline = Some(match earliest_deadline {
                            Some(cur) => cur.min(settle),
                            None => settle,
                        });
                    }
                }
            }

            if let Some(deadline) = self.metrics_deadline {
                if now >= deadline {
                    self.emit_metrics_report();
                    self.metrics_emitted = true;
                    if self.config.exit_after_metrics {
                        event_loop.exit();
                        return;
                    }
                } else {
                    earliest_deadline = Some(match earliest_deadline {
                        Some(cur) => cur.min(deadline),
                        None => deadline,
                    });
                }
            }
        }

        match earliest_deadline {
            Some(ts) => event_loop.set_control_flow(ControlFlow::WaitUntil(ts)),
            None => event_loop.set_control_flow(ControlFlow::Wait),
        }
    }

    fn emit_metrics_report(&mut self) {
        let (idle_cpu_percent, cpu_sample_window_ms) = self
            .cpu_sampler
            .as_ref()
            .map(CpuSampler::sample_percent)
            .unwrap_or((0.0, 0));
        let memory = sample_memory();
        let native_window = self
            .backend
            .as_ref()
            .map(|b| b.inspect_native_state())
            .unwrap_or_default();
        let live_hit_test = self
            .backend
            .as_ref()
            .and_then(|b| b.probe_live_hit_test(&self.hit_mask));
        let settle_ms = match (self.window_ready_at, self.settle_deadline) {
            (Some(ready), Some(settle)) => {
                settle.saturating_duration_since(ready).as_millis() as u64
            }
            _ => 0,
        };

        let (render_mode, sprite_path_str, fallback_reason, live2d_report) = match &self.source {
            RenderSource::Static {
                sprite_source,
                fallback_reason,
                ..
            } => (
                if fallback_reason.is_some() {
                    "sprite_fallback".to_string()
                } else {
                    "sprite".to_string()
                },
                sprite_source.display_label(),
                fallback_reason.clone(),
                None,
            ),
            #[cfg(feature = "live2d")]
            RenderSource::Live2d { session, .. } => {
                let (w, h) = session.dimensions();
                self.alpha_stats = alpha_stats_from_4bpp(
                    &session.frame().premul_bgra,
                    w,
                    h,
                    self.config.alpha_threshold,
                );
                self.hit_mask_rect_count = self.hit_mask.to_rects().len();
                let l2d = session.metrics_report();
                let model_str = l2d.model_path.clone();
                ("live2d".to_string(), model_str, None, Some(l2d))
            }
        };

        let report = Gate1MetricsReport {
            render_mode,
            sprite_path: sprite_path_str,
            live2d_fallback_reason: fallback_reason,
            ipc_endpoint: self.ipc_server.as_ref().map(|s| s.endpoint().to_string()),
            ipc_address: self.ipc_server.as_ref().map(|s| s.address().to_string()),
            alpha_threshold: self.config.alpha_threshold,
            alpha_stats: self.alpha_stats,
            hit_mask_rect_count: self.hit_mask_rect_count,
            startup_ms: self.startup_ms,
            settle_ms,
            cpu_sample_window_ms,
            idle_cpu_percent: (idle_cpu_percent * 1000.0).round() / 1000.0,
            memory: MemoryMetrics {
                working_set_mb: (memory.working_set_mb * 100.0).round() / 100.0,
                private_bytes_mb: (memory.private_bytes_mb * 100.0).round() / 100.0,
            },
            native_window,
            live_hit_test,
            live2d: live2d_report,
            budget_rss_under_40mb: memory.working_set_mb < 40.0,
            budget_idle_cpu_under_2pct: idle_cpu_percent < 2.0,
        };

        if let Ok(json) = serde_json::to_string_pretty(&report) {
            println!("{json}");
        }
    }
}

impl ApplicationHandler<PetUserEvent> for PetWindowApp {
    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: PetUserEvent) {
        match event {
            PetUserEvent::BlinkReady(generation, frame) => {
                if generation == self.sprite_generation {
                    if let Some(blink) = self.blink.as_mut() {
                        blink.closed = Some(*frame);
                    }
                }
            }
            #[cfg(target_os = "linux")]
            PetUserEvent::LayerPointer(event) => self.layer_pointer(event, event_loop),
            PetUserEvent::IpcCommand { request, reply_tx } => {
                let reply = self.handle_ipc_command(request, event_loop);
                let _ = reply_tx.send(reply);
            }
            PetUserEvent::Control(action) => match action {
                PetControlAction::SummonPanel { reason } => {
                    self.summon_or_focus_panel(&reason);
                }
                PetControlAction::ToggleVisibility => {
                    self.set_visibility(self.hidden);
                }
                PetControlAction::TriggerMotion { group, index } => {
                    let _ = self.apply_motion(&group, index);
                }
                PetControlAction::SetExpression { name } => {
                    let _ = self.apply_expression(&name);
                }
                PetControlAction::ToggleStandbyClickThrough => {
                    self.standby_click_through = !self.standby_click_through;
                    if let Some(backend) = self.backend.as_mut() {
                        let _ = backend.set_standby_click_through(self.standby_click_through);
                    }
                    if let Some(ref cb) = self.on_standby_changed {
                        cb(self.standby_click_through);
                    }
                }
                PetControlAction::SetStandbyClickThrough { enabled } => {
                    self.standby_click_through = enabled;
                    if let Some(backend) = self.backend.as_mut() {
                        let _ = backend.set_standby_click_through(enabled);
                    }
                    if let Some(ref cb) = self.on_standby_changed {
                        cb(enabled);
                    }
                }
                PetControlAction::SetAppearance {
                    model,
                    sprite,
                    on_ready,
                } => {
                    let kind = if on_ready.is_some() {
                        SwitchKind::Picked
                    } else {
                        SwitchKind::Plugin
                    };
                    let result = self.switch_renderer(model, sprite, kind);
                    if let Some(cb) = on_ready {
                        cb(result.is_ok());
                    } else if result.is_err() {
                        eprintln!("[pet-window] appearance switch failed, keeping previous source");
                    }
                }
                PetControlAction::SwitchRenderer { model, on_ready } => {
                    let requested_live = model.is_some();
                    let result = self.switch_renderer(
                        model,
                        self.config.sprite_path.clone(),
                        SwitchKind::Plugin,
                    );
                    if let Err(ref err) = result {
                        eprintln!("[pet-window] renderer switch failed: {err}");
                    }
                    if let Some(cb) = on_ready {
                        cb(result.is_ok()
                            && self.config.live2d_model_path.is_some() == requested_live);
                    }
                }
                PetControlAction::ApplyDisplayTuning {
                    viewport,
                    size_factor,
                    live2d_scale,
                    live2d_offset_x,
                    live2d_offset_y,
                    fps,
                } => {
                    if let Err(err) = self.apply_display_tuning(
                        viewport,
                        size_factor,
                        live2d_scale,
                        live2d_offset_x,
                        live2d_offset_y,
                        fps,
                    ) {
                        eprintln!("[pet-window] display tuning failed: {err}");
                    }
                }
                PetControlAction::SetPosition { x, y } => {
                    self.window_origin = ScreenPoint { x, y };
                    if let Some(backend) = self.backend.as_mut() {
                        let _ = backend.set_position(x, y);
                    } else if let Some(win) = self.window.as_ref() {
                        win.set_outer_position(PhysicalPosition::new(x, y));
                    }
                    if let Some(ref cb) = self.on_geometry_changed {
                        cb(x, y, self.window_size.0, self.window_size.1);
                    }
                }
                PetControlAction::RecordChat { text } => {
                    self.last_chat_text = Some(text);
                    self.chat_count += 1;
                }
                PetControlAction::Shutdown => {
                    event_loop.exit();
                }
            },
        }
    }

    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }

        let (x, y) = self.resolve_initial_position(event_loop);
        let initial_pos = fit_pet(x, y, self.window_size.0, self.window_size.1);
        self.window_origin = ScreenPoint {
            x: initial_pos.0,
            y: initial_pos.1,
        };

        let mut attrs = WindowAttributes::default()
            .with_title("MeaPet")
            .with_inner_size(PhysicalSize::new(self.window_size.0, self.window_size.1))
            .with_position(PhysicalPosition::new(initial_pos.0, initial_pos.1))
            .with_decorations(false)
            .with_resizable(false)
            .with_window_level(WindowLevel::AlwaysOnTop)
            .with_visible(false);

        // On Windows we drive per-pixel alpha via WS_EX_LAYERED + UpdateLayeredWindow rather than
        // DwmEnableBlurBehindWindow; on Linux we request an ARGB transparent visual from winit.
        #[cfg(not(target_os = "windows"))]
        {
            attrs = attrs.with_transparent(true);
        }

        #[cfg(target_os = "windows")]
        {
            use winit::platform::windows::WindowAttributesExtWindows;
            attrs = attrs.with_skip_taskbar(self.config.skip_taskbar);
        }

        let window = match event_loop.create_window(attrs) {
            Ok(w) => w,
            Err(err) => {
                self.fatal_error = Some(WindowError::EventLoop(err.to_string()));
                event_loop.exit();
                return;
            }
        };

        let attach_opts = BackendAttachOptions {
            initial_position: initial_pos,
            skip_taskbar: self.config.skip_taskbar,
            clip_visual_alpha: self.config.clip_visual_alpha,
        };

        let mut backend = match attach_backend(&window, self.hit_mask.clone(), attach_opts) {
            Ok(b) => b,
            Err(err) => {
                self.fatal_error = Some(err);
                event_loop.exit();
                return;
            }
        };

        #[cfg(target_os = "linux")]
        if backend.backend_kind() == RenderBackendKind::LinuxWaylandLayer {
            let (tx, rx) = mpsc::channel();
            let proxy = self.proxy.clone();
            if let Err(err) = backend.listen(tx).and_then(|_| {
                std::thread::Builder::new()
                    .name("meapet-layer-input".into())
                    .spawn(move || {
                        for ev in rx {
                            if proxy.send_event(PetUserEvent::LayerPointer(ev)).is_err() {
                                break;
                            }
                        }
                    })
                    .map(|_| ())
                    .map_err(|e| WindowError::Platform(e.to_string()))
            }) {
                self.fatal_error = Some(err);
                event_loop.exit();
                return;
            }
        }

        meapet_config::boot::mark("window.attached");
        let present_res = match &self.source {
            RenderSource::Static { frame, .. } => backend.present(frame, initial_pos),
            #[cfg(feature = "live2d")]
            RenderSource::Live2d { session, .. } => backend.present(session.frame(), initial_pos),
        };
        if let Err(err) = present_res {
            self.fatal_error = Some(err);
            event_loop.exit();
            return;
        }

        // On Windows, Win32LayeredBackend::present reveals the window via ShowWindow(SW_SHOWNOACTIVATE)
        // after UpdateLayeredWindow so winit's set_visible cannot overwrite WS_EX_LAYERED.
        // On Wayland layer-shell, `meapet-layer-shell` owns the visible overlay surface directly,
        // so keeping the auxiliary winit window hidden avoids spawning a duplicate blank xdg_toplevel.
        #[cfg(not(target_os = "windows"))]
        if backend.backend_kind() != RenderBackendKind::LinuxWaylandLayer {
            window.set_visible(true);
        }

        self.prepare_blink();
        // Release temporary uncompressed pixel buffers once presented for static sprites,
        // keeping resident memory footprint minimal while idle.
        match &mut self.source {
            RenderSource::Static { frame, .. } => frame.release_buffers(),
            #[cfg(feature = "live2d")]
            RenderSource::Live2d { .. } => {}
        }

        meapet_config::boot::mark("window.presented");
        let ready_at = Instant::now();
        self.startup_ms = ready_at
            .saturating_duration_since(self.process_start)
            .as_millis() as u64;
        self.window_ready_at = Some(ready_at);

        let info = backend.inspect_native_state();
        let mode_label = match &self.source {
            RenderSource::Static {
                fallback_reason: Some(_),
                ..
            } => "sprite_fallback",
            RenderSource::Static { .. } => "sprite",
            #[cfg(feature = "live2d")]
            RenderSource::Live2d { .. } => "live2d",
        };
        eprintln!(
            "[pet-window] ready mode={mode_label} backend={} size={}x{} pos=({}, {}) hwnd=0x{:X} ex_style={} startup={}ms (Esc=close, Space=toggle standby click-through)",
            info.backend,
            self.window_size.0,
            self.window_size.1,
            info.x,
            info.y,
            info.native_handle,
            info.ex_style_hex.as_deref().unwrap_or("n/a"),
            self.startup_ms
        );
        #[cfg(feature = "live2d")]
        if let RenderSource::Live2d { session, .. } = &self.source {
            let (cw, ch) = session.canvas_pixels();
            eprintln!(
                "[pet-window] live2d canvas={cw:.0}x{ch:.0} frames_rendered={} fps_target={}",
                session.frames_rendered(),
                self.config.fps.clamp(1, 120)
            );
        }

        if self.standby_click_through {
            let _ = backend.set_standby_click_through(true);
        }
        if let Some(ref cb) = self.on_geometry_changed {
            cb(
                self.window_origin.x,
                self.window_origin.y,
                self.window_size.0,
                self.window_size.1,
            );
        }
        self.window = Some(window);
        self.backend = Some(backend);
        meapet_config::boot::mark("window.ready");
        meapet_config::boot::finish();

        if let Some(total_ms) = self.config.metrics_after_ms {
            let settle_ms = (total_ms / 3).clamp(250, 1000).min(total_ms);
            let settle_at = ready_at + Duration::from_millis(settle_ms);
            let metrics_at = ready_at + Duration::from_millis(total_ms);
            self.settle_deadline = Some(settle_at);
            self.metrics_deadline = Some(metrics_at);
        }

        self.update_wait_schedule(event_loop);
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        _window_id: WindowId,
        event: WindowEvent,
    ) {
        match event {
            WindowEvent::CloseRequested => {
                if !self.set_visibility(false) {
                    event_loop.exit();
                }
            }
            WindowEvent::RedrawRequested => {
                if let Some(backend) = self.backend.as_mut() {
                    if let Err(err) = backend.redraw() {
                        eprintln!("[pet-window] redraw error: {err}");
                    }
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                self.last_client_cursor = ClientPoint {
                    x: position.x.round() as i32,
                    y: position.y.round() as i32,
                };
                self.has_cursor_moved = true;
                if self.interaction.is_left_active() {
                    let screen = self.current_screen_cursor();
                    let events = self.interaction.on_pointer_move(screen);
                    self.handle_pet_events(events, event_loop);
                }
            }
            WindowEvent::MouseInput { state, button, .. } => {
                let ptr_button = match button {
                    MouseButton::Left => PointerButton::Left,
                    MouseButton::Right => PointerButton::Right,
                    MouseButton::Middle => PointerButton::Middle,
                    _ => return,
                };

                if let Some(win) = self.window.as_ref() {
                    if let Some(origin) = window_screen_origin(win) {
                        self.window_origin = origin;
                    }
                }
                self.handle_button(ptr_button, state, event_loop);
            }
            WindowEvent::Focused(false) => {
                if self.interaction.is_left_active() {
                    if let Some(win) = self.window.as_ref() {
                        set_pointer_capture(win, false);
                    }
                    let events = self.interaction.on_capture_lost();
                    self.handle_pet_events(events, event_loop);
                }
            }
            WindowEvent::KeyboardInput {
                event:
                    KeyEvent {
                        logical_key,
                        state: ElementState::Pressed,
                        repeat: false,
                        ..
                    },
                ..
            } => match logical_key {
                Key::Named(NamedKey::Escape) => {
                    if !self.set_visibility(false) {
                        event_loop.exit();
                    }
                }
                Key::Named(NamedKey::Space) => {
                    self.standby_click_through = !self.standby_click_through;
                    if let Some(backend) = self.backend.as_mut() {
                        let _ = backend.set_standby_click_through(self.standby_click_through);
                    }
                    eprintln!(
                        "[pet-window] standby_click_through={}",
                        self.standby_click_through
                    );
                }
                _ => {}
            },
            _ => {}
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        self.update_wait_schedule(event_loop);
    }
}

/// Resolves the best client-space cursor position for a button event, ensuring clicks
/// arriving without a preceding `CursorMoved` event never fall back to a stale `(0, 0)`.
pub(crate) fn resolve_client_point(
    native_client: Option<ClientPoint>,
    last_moved_client: Option<ClientPoint>,
    screen: ScreenPoint,
    window_origin: ScreenPoint,
) -> ClientPoint {
    if let Some(pt) = native_client {
        return pt;
    }
    if let Some(pt) = last_moved_client {
        return pt;
    }
    ClientPoint {
        x: screen.x - window_origin.x,
        y: screen.y - window_origin.y,
    }
}

/// Legacy comparison builds can supply an explicit --panel-bin. Windows
/// automatic discovery never starts a stale Tauri sibling from target/.
pub(crate) fn resolve_panel_binary(
    explicit: Option<&Path>,
    current_exe: Option<&Path>,
) -> Option<PathBuf> {
    if let Some(p) = explicit {
        return Some(p.to_path_buf());
    }
    let exe_dir = current_exe?.parent()?;
    let bin_name = if cfg!(target_os = "windows") {
        "meapet-native-panel.exe"
    } else {
        "meapet-panel"
    };
    let candidate = exe_dir.join(bin_name);
    if candidate.is_file() {
        Some(candidate)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pending_panel_start_is_exclusive_and_a_failed_launch_can_be_retried() {
        let (release, pending) = std::sync::mpsc::channel::<()>();
        let mut panel = PanelProcess {
            starting: Some(std::thread::spawn(move || {
                pending
                    .recv_timeout(std::time::Duration::from_secs(5))
                    .unwrap();
                None
            })),
            running: None,
        };
        assert!(panel.busy());
        assert!(panel.busy());
        release.send(()).unwrap();
        panel.finish_start();
        assert!(!panel.busy());
    }

    #[test]
    fn resolve_panel_binary_prefers_explicit_override() {
        let explicit = PathBuf::from(r"C:\custom\meapet-panel.exe");
        assert_eq!(resolve_panel_binary(Some(&explicit), None), Some(explicit));
    }

    #[test]
    fn resolve_panel_binary_discovers_sibling_executable() {
        let dir =
            std::env::temp_dir().join(format!("meapet_panel_sibling_test_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let current = dir.join("meapet-pet-window.exe");
        let sibling_name = if cfg!(target_os = "windows") {
            "meapet-native-panel.exe"
        } else {
            "meapet-panel"
        };
        let sibling = dir.join(sibling_name);
        std::fs::write(&sibling, b"").expect("create dummy sibling");

        assert_eq!(
            resolve_panel_binary(None, Some(&current)),
            Some(sibling.clone())
        );

        let _ = std::fs::remove_file(&sibling);
        #[cfg(windows)]
        {
            let legacy = dir.join("meapet-panel.exe");
            std::fs::write(&legacy, b"").unwrap();
            assert!(resolve_panel_binary(None, Some(&current)).is_none());
            std::fs::remove_file(legacy).unwrap();
        }
        let _ = std::fs::remove_dir(&dir);
    }

    #[test]
    fn resolve_client_point_prefers_native_then_moved_then_screen_delta() {
        let origin = ScreenPoint { x: 1000, y: 200 };
        let screen = ScreenPoint { x: 1150, y: 500 };

        // 1. Native button lParam wins even if CursorMoved never fired
        assert_eq!(
            resolve_client_point(Some(ClientPoint { x: 158, y: 313 }), None, screen, origin),
            ClientPoint { x: 158, y: 313 }
        );

        // 2. Falls back to last CursorMoved if native hook has no value
        assert_eq!(
            resolve_client_point(None, Some(ClientPoint { x: 42, y: 84 }), screen, origin),
            ClientPoint { x: 42, y: 84 }
        );

        // 3. Falls back to screen - window_origin if neither native nor CursorMoved fired
        assert_eq!(
            resolve_client_point(None, None, screen, origin),
            ClientPoint { x: 150, y: 300 }
        );
    }
}

#[cfg(test)]
mod placeholder_tests {
    use super::*;

    #[test]
    fn single_file_picker_never_opens_an_unselected_expression_or_blink_image() {
        let dir = std::env::temp_dir().join(format!(
            "single-image-{}",
            meapet_config::generate_hex_id(8)
        ));
        std::fs::create_dir(&dir).unwrap();
        let selected = dir.join("measurement_001.png");
        let neighbor = dir.join("measurement_011.png");
        std::fs::write(&neighbor, []).unwrap();
        let mut config = PetWindowConfig::placeholder();
        config.sprite_path = Some(selected.clone());
        for name in ["blink", "talking", "011"] {
            assert_eq!(
                expressions::expression_path(&selected, name),
                Some(neighbor.clone())
            );
            assert_eq!(config.expression_image(&selected, name), None);
        }
        std::fs::remove_file(neighbor).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn user_webp_preserves_alpha_size_and_rejects_an_invisible_replacement() {
        let path = std::env::temp_dir().join(format!(
            "mea-合成立绘-{}.webp",
            meapet_config::generate_hex_id(8)
        ));
        let mut image = image::RgbaImage::new(80, 120);
        for y in 20..100 {
            for x in 12..68 {
                image.put_pixel(x, y, image::Rgba([72, 80, 96, 220]));
            }
        }
        image.save(&path).unwrap();
        let mut cfg = PetWindowConfig::placeholder();
        cfg.sprite_path = Some(path.clone());
        let picture = load_render_source(&cfg, 1.25).unwrap();
        let (w, h) = picture.initial_size;
        assert!((3 * w).abs_diff(2 * h) <= 2);
        assert!(
            picture.alpha_stats.fully_transparent > 0 && picture.alpha_stats.above_threshold > 0
        );
        assert!(matches!(
            picture.source,
            RenderSource::Static {
                fallback_reason: None,
                ..
            }
        ));
        image::RgbaImage::new(80, 120).save(&path).unwrap();
        let empty = load_render_source(&cfg, 1.0).unwrap();
        assert_eq!(empty.initial_size, (128, 128));
        assert!(matches!(
            empty.source,
            RenderSource::Static {
                fallback_reason: Some(_),
                ..
            }
        ));
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn switching_from_a_small_photo_respects_monitor_origins_and_work_area() {
        use meapet_config::{fit_resized_window, ScreenRect};
        let work = [
            ScreenRect {
                x: -1200,
                y: 0,
                width: 1200,
                height: 900,
            },
            ScreenRect {
                x: 0,
                y: 0,
                width: 1440,
                height: 860,
            },
        ];
        assert_eq!(
            fit_resized_window(
                ScreenRect {
                    x: -133,
                    y: -491,
                    width: 750,
                    height: 750
                },
                &work
            ),
            (0, 0)
        );
        assert_eq!(
            fit_resized_window(
                ScreenRect {
                    x: -1220,
                    y: 501,
                    width: 240,
                    height: 400
                },
                &work
            ),
            (-1200, 500)
        );
    }

    #[test]
    fn uncustomized_window_and_bad_asset_are_plain_gray_squares() {
        let mut cfg = PetWindowConfig::placeholder();
        cfg.width = Some(128);
        for broken in [false, true] {
            if broken {
                cfg.sprite_path = Some(PathBuf::from("not-installed-resource.png"));
            }
            let source = load_render_source(&cfg, 1.0).unwrap();
            assert_eq!(source.initial_size, (128, 128));
            match source.source {
                RenderSource::Static { frame, .. } => assert!(frame
                    .straight_rgba
                    .chunks_exact(4)
                    .all(|px| px == [128, 128, 128, 255])),
                #[cfg(feature = "live2d")]
                _ => panic!("placeholder must use the static renderer"),
            }
        }
    }
}
