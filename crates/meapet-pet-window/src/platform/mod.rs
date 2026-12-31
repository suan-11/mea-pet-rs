//! Platform-specific transparent window & click-through backends.
//!
//! - Windows (`#[cfg(target_os = "windows")]`): `WS_EX_LAYERED` + premultiplied BGRA
//!   `UpdateLayeredWindow` + `SetWindowSubclass` `WM_NCHITTEST` per-pixel alpha hit-testing.
//! - Linux X11 (`#[cfg(target_os = "linux")]`): X Shape Extension (`ShapeInput`) driven by
//!   [`crate::hit_mask::AlphaHitMask::to_rects`].
//! - Linux Wayland (`#[cfg(target_os = "linux")]`): `zwlr_layer_shell_v1` integration via the
//!   workspace `meapet-layer-shell` crate.

#[cfg(target_os = "windows")]
pub mod win32;

#[cfg(target_os = "linux")]
pub mod wayland;
#[cfg(target_os = "linux")]
pub mod x11;

use winit::window::Window;

use crate::hit_mask::AlphaHitMask;
use crate::interaction::ScreenPoint;
use crate::renderer::{PetRenderer, WindowError};

/// Options passed when attaching a native transparent backend to a `winit` window.
#[derive(Clone, Copy, Debug)]
pub struct BackendAttachOptions {
    pub initial_position: (i32, i32),
    pub skip_taskbar: bool,
    pub clip_visual_alpha: bool,
}

/// Attaches the appropriate native transparent/click-through backend for the current OS/session.
pub fn attach_backend(
    window: &Window,
    initial_mask: AlphaHitMask,
    options: BackendAttachOptions,
) -> Result<Box<dyn PetRenderer>, WindowError> {
    #[cfg(target_os = "windows")]
    {
        let backend = win32::Win32LayeredBackend::attach(window, initial_mask, options)?;
        Ok(Box::new(backend))
    }

    #[cfg(target_os = "linux")]
    {
        let _ = options.clip_visual_alpha;
        use raw_window_handle::{HasDisplayHandle, RawDisplayHandle};
        if matches!(
            window.display_handle().map(|h| h.as_raw()),
            Ok(RawDisplayHandle::Wayland(_))
        ) {
            return Ok(Box::new(wayland::WaylandLayerBackend::attach(
                initial_mask,
                options,
            )?));
        }
        let backend = x11::X11ShapeBackend::attach(window, initial_mask, options)?;
        Ok(Box::new(backend))
    }

    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    {
        let _ = (window, initial_mask, options);
        Err(WindowError::Platform(
            "unsupported platform: only Windows and Linux (X11/Wayland) are supported".to_string(),
        ))
    }
}

/// Returns the current global physical cursor position if supported by the OS.
pub fn global_cursor_position() -> Option<ScreenPoint> {
    #[cfg(target_os = "windows")]
    {
        win32::cursor_screen_pos()
    }
    #[cfg(not(target_os = "windows"))]
    {
        None
    }
}

/// Returns the window's current global physical top-left origin.
pub fn window_screen_origin(window: &Window) -> Option<ScreenPoint> {
    #[cfg(target_os = "windows")]
    {
        if let Some(pt) = win32::window_origin_from_winit(window) {
            return Some(pt);
        }
    }
    window
        .outer_position()
        .ok()
        .map(|pos| ScreenPoint { x: pos.x, y: pos.y })
}

/// Captures or releases mouse pointer events during a drag gesture so fast drags stay attached.
pub fn set_pointer_capture(window: &Window, capture: bool) {
    #[cfg(target_os = "windows")]
    {
        win32::set_mouse_capture_for_winit(window, capture);
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (window, capture);
    }
}

/// Returns visible monitor work areas `(x, y, width, height)` excluding taskbars when supported.
pub fn monitor_work_areas() -> Vec<(i32, i32, u32, u32)> {
    #[cfg(target_os = "windows")]
    {
        win32::monitor_work_areas()
    }
    #[cfg(not(target_os = "windows"))]
    {
        Vec::new()
    }
}
