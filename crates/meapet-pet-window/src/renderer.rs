//! Renderer & native presentation trait designed for both Gate 1 (PNG/WebP layered software)
//! and Gate 2 (Live2D OpenGL via `glutin`/`glow` + `meapet-live2d-sys`).

use std::fmt;

use serde::Serialize;

use crate::hit_mask::AlphaHitMask;
use crate::image_surface::PremultipliedFrame;
use crate::interaction::ClientPoint;

/// Identifies which native transparent presentation backend is active.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RenderBackendKind {
    Win32Layered,
    LinuxX11Shape,
    LinuxWaylandLayer,
}

/// Live inspection snapshot of the native window handle, styles, and geometry.
#[derive(Clone, Debug, Default, Serialize)]
pub struct NativeWindowInfo {
    pub backend: String,
    pub native_handle: u64,
    pub ex_style_hex: Option<String>,
    pub ws_ex_layered: Option<bool>,
    pub ws_ex_topmost: Option<bool>,
    pub ws_ex_transparent: Option<bool>,
    pub ws_ex_toolwindow: Option<bool>,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// Result of a live OS hit-test probe against the active pet window.
#[derive(Clone, Debug, Serialize)]
pub struct HitTestProbeReport {
    pub transparent_point: Option<(i32, i32)>,
    pub transparent_result_code: Option<i32>,
    pub transparent_passed: bool,
    pub opaque_point: Option<(i32, i32)>,
    pub opaque_result_code: Option<i32>,
    pub opaque_passed: bool,
}

/// Errors produced by platform presentation backends.
#[derive(Debug)]
pub enum WindowError {
    Platform(String),
    EventLoop(String),
    Surface(crate::image_surface::SurfaceError),
}

impl fmt::Display for WindowError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WindowError::Platform(msg) => write!(f, "platform window error: {msg}"),
            WindowError::EventLoop(msg) => write!(f, "event loop error: {msg}"),
            WindowError::Surface(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for WindowError {}

impl From<crate::image_surface::SurfaceError> for WindowError {
    fn from(value: crate::image_surface::SurfaceError) -> Self {
        WindowError::Surface(value)
    }
}

/// Abstraction over platform-specific transparent frame presentation and hit-test enforcement.
///
/// Gate 1 uses software layered / shm backends (`Win32Layered`, `LinuxX11Shape`,
/// `LinuxWaylandLayer`). Gate 2 can plug an OpenGL Live2D renderer into this same
/// contract while reusing [`AlphaHitMask`] and [`crate::interaction::InteractionStateMachine`].
pub trait PetRenderer {
    #[cfg(target_os = "linux")]
    fn listen(
        &self,
        _tx: std::sync::mpsc::Sender<meapet_layer_shell::PointerEvent>,
    ) -> Result<(), WindowError> {
        Ok(())
    }

    fn backend_kind(&self) -> RenderBackendKind;

    /// Change visibility without recreating the renderer or losing the hit mask.
    /// A backend without a reliable restore path must decline the operation.
    fn set_visibility(&mut self, _visible: bool) -> bool {
        false
    }

    /// Presents a premultiplied frame to the native window surface at `position`.
    fn present(
        &mut self,
        frame: &PremultipliedFrame,
        position: (i32, i32),
    ) -> Result<(), WindowError>;

    /// Repaints the last presented frame if the platform requires expose-driven redraws (e.g. X11).
    fn redraw(&mut self) -> Result<(), WindowError> {
        Ok(())
    }

    /// Returns the most recent pointer client coordinates observed directly by the native
    /// window message hook (e.g. Win32 `WM_*BUTTONDOWN`/`WM_*BUTTONUP` `lParam`), ensuring
    /// clicks without a preceding `CursorMoved` event are never misattributed to `(0, 0)`.
    fn latest_pointer_client_pos(&self) -> Option<ClientPoint> {
        None
    }

    /// Moves the native window to global physical coordinates `(x, y)`.
    fn set_position(&mut self, x: i32, y: i32) -> Result<(), WindowError>;

    /// Updates the pixel-alpha hit-test mask used for transparent click-through.
    fn update_hit_mask(&mut self, mask: AlphaHitMask) -> Result<(), WindowError>;

    /// Toggles standby full-window click-through mode (whole window ignores mouse input).
    fn set_standby_click_through(&mut self, enabled: bool) -> Result<(), WindowError>;

    /// Returns a live snapshot of native window handles, extended styles, and bounds.
    fn inspect_native_state(&self) -> NativeWindowInfo;

    /// Runs a live native hit-test self-check (e.g. Win32 `WM_NCHITTEST` on the live HWND).
    fn probe_live_hit_test(&self, mask: &AlphaHitMask) -> Option<HitTestProbeReport>;
}
