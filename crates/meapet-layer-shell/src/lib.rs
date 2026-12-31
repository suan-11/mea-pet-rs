//! MeaPet Wayland `zwlr_layer_shell_v1` transparent overlay and click-through bridge.
//!
//! Migrated from legacy `mea-pet-public` (`native/layer_shell`):
//! - On **Linux** (`target_os = "linux"`), drives a single Wayland connection +
//!   dedicated socket pump thread + 3-slot `wl_shm` `memfd` buffer ring with
//!   panic-guarded poison/recovery semantics.
//! - On **non-Linux** targets (Windows, macOS, etc.), exposes the identical
//!   safe Rust API and pixel-format utilities (`format`), returning
//!   [`LayerShellError::UnsupportedPlatform`] for Wayland runtime operations so
//!   cross-platform workspace builds (`cargo check/test --workspace`) succeed
//!   with zero Wayland dependencies.
//! - Enable the optional `c-abi` feature on Linux to also export the 12 legacy
//!   `#[no_mangle] extern "C"` symbols (`layer_shell_init`, etc.).

use std::error::Error;
use std::fmt;

pub mod format;

#[cfg(all(target_os = "linux", any(feature = "c-abi", test)))]
pub mod ffi;
#[cfg(target_os = "linux")]
mod handles;
#[cfg(target_os = "linux")]
mod pump;
#[cfg(target_os = "linux")]
mod ring;
#[cfg(target_os = "linux")]
mod state;
#[cfg(target_os = "linux")]
mod wayland;

pub use format::{
    choose_format, convert_rgba, resolve_force, PixelFormat, BYTES_PER_PIXEL,
    WL_SHM_FORMAT_ABGR8888, WL_SHM_FORMAT_ARGB8888,
};

/// Maximum single edge (width or height) accepted by the layer-shell bridge.
pub const MAX_SURFACE_EDGE: u32 = 8192;

/// Maximum pixel area (`width * height`) accepted by the layer-shell bridge.
pub const MAX_SURFACE_AREA: u64 = 16_777_216;

/// Opaque, generation-tagged handle to a Wayland layer surface.
///
/// Internally packs `(id: u32, generation: u32)` as a non-zero `u64`; stale or
/// forged handles are deterministically rejected rather than dereferenced.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct LayerSurfaceHandle(u64);

impl LayerSurfaceHandle {
    /// Returns the raw packed non-zero handle bits.
    pub const fn raw(self) -> u64 {
        self.0
    }

    /// Reconstructs a handle from raw packed bits, rejecting `0`.
    pub const fn from_raw(raw: u64) -> Option<Self> {
        if raw == 0 {
            None
        } else {
            Some(Self(raw))
        }
    }
}

/// Process-lifetime monotonic diagnostic counters (diagnostics only; never drive
/// control-flow decisions).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LayerShellCounters {
    pub dropped_busy: u64,
    pub dropped_unconfigured: u64,
    pub dropped_mismatch: u64,
    pub releases: u64,
}

/// Error taxonomy returned by the safe Rust [`LayerShell`] API.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LayerShellError {
    /// Wayland `zwlr_layer_shell_v1` is only available on Linux.
    UnsupportedPlatform,
    /// No Wayland session reachable (`WAYLAND_DISPLAY` unset or socket dead).
    NoDisplay(String),
    /// Compositor does not advertise a required Wayland global (`wl_compositor`,
    /// `wl_shm`, or `zwlr_layer_shell_v1`).
    MissingGlobal(String),
    /// Internal failure (e.g., pump thread startup or poisoned state).
    Internal(String),
    /// Requested dimensions violate bounds (`1..=8192` per edge, area `<= 16_777_216`).
    InvalidSize(String),
    /// RGBA slice length does not match `width * height * 4`.
    BufferLengthMismatch { expected: usize, actual: usize },
    /// Operation rejected by the bridge (uninitialized, poisoned, stale/closed handle, etc.).
    OperationFailed(String),
}

impl fmt::Display for LayerShellError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LayerShellError::UnsupportedPlatform => {
                write!(f, "Wayland layer-shell is only supported on Linux")
            }
            LayerShellError::NoDisplay(msg) => write!(f, "no Wayland session: {msg}"),
            LayerShellError::MissingGlobal(msg) => write!(f, "missing Wayland global: {msg}"),
            LayerShellError::Internal(msg) => write!(f, "layer-shell internal error: {msg}"),
            LayerShellError::InvalidSize(msg) => write!(f, "invalid surface size: {msg}"),
            LayerShellError::BufferLengthMismatch { expected, actual } => write!(
                f,
                "RGBA pixel buffer length mismatch: expected {expected} bytes, got {actual}"
            ),
            LayerShellError::OperationFailed(msg) => {
                write!(f, "layer-shell operation failed: {msg}")
            }
        }
    }
}

impl Error for LayerShellError {}

/// Validates `(width, height)` against the layer-shell protocol bounds
/// (`1..=8192` per edge and `width * height <= 16_777_216`).
pub fn validate_surface_size(width: u32, height: u32) -> Result<(), LayerShellError> {
    if width == 0 || height == 0 {
        return Err(LayerShellError::InvalidSize(format!(
            "size {width}x{height}: width and height must be > 0"
        )));
    }
    if width > MAX_SURFACE_EDGE || height > MAX_SURFACE_EDGE {
        return Err(LayerShellError::InvalidSize(format!(
            "size {width}x{height}: edge exceeds {MAX_SURFACE_EDGE}"
        )));
    }
    let area = (width as u64) * (height as u64);
    if area > MAX_SURFACE_AREA {
        return Err(LayerShellError::InvalidSize(format!(
            "size {width}x{height}: area {area} exceeds {MAX_SURFACE_AREA} px"
        )));
    }
    Ok(())
}

/// Computes the expected RGBA8888 byte length for a validated `(width, height)`.
fn checked_rgba_len(width: u32, height: u32) -> Result<usize, LayerShellError> {
    validate_surface_size(width, height)?;
    let pixels = (width as usize)
        .checked_mul(height as usize)
        .ok_or_else(|| LayerShellError::InvalidSize(format!("{width}x{height} overflows usize")))?;
    pixels
        .checked_mul(BYTES_PER_PIXEL)
        .ok_or_else(|| LayerShellError::InvalidSize(format!("{width}x{height}x4 overflows usize")))
}

/// Safe Rust entry point to the process-wide Wayland layer-shell bridge.
pub struct LayerShell;

/// Surface-local logical coordinates. Button codes use Linux evdev numbering.
#[derive(Clone, Copy, Debug)]
pub enum PointerEvent {
    Motion { x: i32, y: i32 },
    Button { code: u32, pressed: bool },
    Leave,
    Closed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InputRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl LayerShell {
    /// Returns `true` on Linux (where `zwlr_layer_shell_v1` is compiled in) and
    /// `false` on non-Linux platforms.
    pub const fn is_supported_platform() -> bool {
        cfg!(target_os = "linux")
    }

    /// Initializes the Wayland connection and background pump thread.
    ///
    /// Idempotent when already initialized; automatically tears down and rebuilds
    /// from a poisoned state. Returns [`LayerShellError::UnsupportedPlatform`] on
    /// non-Linux targets.
    pub fn init() -> Result<(), LayerShellError> {
        platform::init()
    }

    /// Destroys all active surfaces, retires the pump thread, and closes the
    /// Wayland connection. Safe to call repeatedly or when uninitialized.
    pub fn cleanup() {
        platform::cleanup();
    }

    /// Creates a top-left anchored overlay layer surface (starts click-through).
    pub fn create_surface(
        width: u32,
        height: u32,
        x: i32,
        y: i32,
    ) -> Result<LayerSurfaceHandle, LayerShellError> {
        validate_surface_size(width, height)?;
        platform::create_surface(width, height, x, y)
    }

    /// Toggles full click-through (`true` = empty input region; `false` = clickable
    /// over the configured logical size).
    pub fn set_click_through(
        handle: LayerSurfaceHandle,
        enabled: bool,
    ) -> Result<(), LayerShellError> {
        platform::set_click_through(handle, enabled)
    }

    /// Submits an RGBA8888 frame (`width * height * 4` bytes) using automatic
    /// compositor format selection (`ABGR8888` when advertised, else `ARGB8888`).
    pub fn update_pixels(
        handle: LayerSurfaceHandle,
        rgba: &[u8],
        width: u32,
        height: u32,
    ) -> Result<(), LayerShellError> {
        Self::update_pixels_with_format(handle, rgba, width, height, 0)
    }

    /// Submits an RGBA8888 frame with an explicit `wl_shm` fourcc override
    /// (`0` = auto, [`WL_SHM_FORMAT_ABGR8888`] = force ABGR).
    pub fn update_pixels_with_format(
        handle: LayerSurfaceHandle,
        rgba: &[u8],
        width: u32,
        height: u32,
        force_fourcc: u32,
    ) -> Result<(), LayerShellError> {
        let expected = checked_rgba_len(width, height)?;
        if rgba.len() != expected {
            return Err(LayerShellError::BufferLengthMismatch {
                expected,
                actual: rgba.len(),
            });
        }
        platform::update_pixels_with_format(handle, rgba, width, height, force_fourcc)
    }

    /// Detaches the active buffer (`attach(NULL)`) to clear the surface contents.
    pub fn clear(handle: LayerSurfaceHandle) -> Result<(), LayerShellError> {
        platform::clear(handle)
    }

    /// Updates surface margin position relative to top-left `(x, y)`.
    pub fn set_position(handle: LayerSurfaceHandle, x: i32, y: i32) -> Result<(), LayerShellError> {
        platform::set_position(handle, x, y)
    }

    /// Requests a new surface size (applied once the compositor sends `configure`).
    pub fn set_size(
        handle: LayerSurfaceHandle,
        width: u32,
        height: u32,
    ) -> Result<(), LayerShellError> {
        validate_surface_size(width, height)?;
        platform::set_size(handle, width, height)
    }

    /// Reads back the compositor-configured logical size, or `Ok(None)` before the
    /// first `configure` event arrives.
    pub fn logical_size(handle: LayerSurfaceHandle) -> Result<Option<(u32, u32)>, LayerShellError> {
        platform::logical_size(handle)
    }

    /// Destroys a single layer surface and releases its shm buffer ring.
    pub fn destroy_surface(handle: LayerSurfaceHandle) -> Result<(), LayerShellError> {
        platform::destroy_surface(handle)
    }

    /// Returns the most recent sticky diagnostic error string (empty if none).
    pub fn last_error() -> String {
        platform::last_error()
    }

    /// Returns a snapshot of process-lifetime diagnostic counters.
    pub fn counters() -> LayerShellCounters {
        platform::counters()
    }
}

/// RAII wrapper around a [`LayerSurfaceHandle`] that automatically destroys the
/// surface on drop.
#[derive(Debug)]
pub struct LayerSurface {
    handle: LayerSurfaceHandle,
}

impl LayerSurface {
    /// Replace the interactive silhouette. Standby temporarily overrides it with an empty region.
    #[cfg(target_os = "linux")]
    pub fn set_input_rects(&self, rects: Vec<InputRect>) -> Result<(), LayerShellError> {
        use crate::state::{guarded, sticky_text, Phase};
        guarded(
            "LayerSurface::set_input_rects",
            |b| {
                let h = self.handle.raw();
                b.guard_ctx(h)
                    .map_err(|s| LayerShellError::OperationFailed(s.into()))?;
                let ctx = &mut b.live_entry_mut(h).unwrap().ctx;
                if ctx.input_rects.as_ref() == Some(&rects) {
                    return Ok(());
                }
                ctx.input_rects = Some(rects);
                if !ctx.click_through {
                    b.refresh_input_region(h);
                }
                if b.phase == Phase::Poisoned {
                    return Err(LayerShellError::Internal(sticky_text()));
                }
                Ok(())
            },
            |_| Err(LayerShellError::Internal(sticky_text())),
        )
    }

    /// Forward events from this surface's Wayland connection to a UI event loop.
    #[cfg(target_os = "linux")]
    pub fn listen(&self, tx: std::sync::mpsc::Sender<PointerEvent>) -> Result<(), LayerShellError> {
        use crate::state::{guarded, sticky_text};
        guarded(
            "LayerSurface::listen",
            |b| {
                let h = self.handle.raw();
                b.guard_ctx(h)
                    .map_err(|s| LayerShellError::OperationFailed(s.into()))?;
                b.live_entry_mut(h).unwrap().ctx.pointer_tx = Some(tx);
                Ok(())
            },
            |_| Err(LayerShellError::Internal(sticky_text())),
        )
    }

    /// Creates a new layer surface via [`LayerShell::create_surface`].
    pub fn new(width: u32, height: u32, x: i32, y: i32) -> Result<Self, LayerShellError> {
        let handle = LayerShell::create_surface(width, height, x, y)?;
        Ok(Self { handle })
    }

    /// Returns the underlying opaque handle.
    pub const fn handle(&self) -> LayerSurfaceHandle {
        self.handle
    }

    pub fn set_click_through(&self, enabled: bool) -> Result<(), LayerShellError> {
        LayerShell::set_click_through(self.handle, enabled)
    }

    pub fn update_pixels(
        &self,
        rgba: &[u8],
        width: u32,
        height: u32,
    ) -> Result<(), LayerShellError> {
        LayerShell::update_pixels(self.handle, rgba, width, height)
    }

    pub fn update_pixels_with_format(
        &self,
        rgba: &[u8],
        width: u32,
        height: u32,
        force_fourcc: u32,
    ) -> Result<(), LayerShellError> {
        LayerShell::update_pixels_with_format(self.handle, rgba, width, height, force_fourcc)
    }

    pub fn clear(&self) -> Result<(), LayerShellError> {
        LayerShell::clear(self.handle)
    }

    pub fn set_position(&self, x: i32, y: i32) -> Result<(), LayerShellError> {
        LayerShell::set_position(self.handle, x, y)
    }

    pub fn set_size(&self, width: u32, height: u32) -> Result<(), LayerShellError> {
        LayerShell::set_size(self.handle, width, height)
    }

    pub fn logical_size(&self) -> Result<Option<(u32, u32)>, LayerShellError> {
        LayerShell::logical_size(self.handle)
    }
}

impl Drop for LayerSurface {
    fn drop(&mut self) {
        let _ = LayerShell::destroy_surface(self.handle);
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use std::ptr;

    use crate::state::{guarded, sticky_text, Phase, StalePump};
    use crate::{LayerShellCounters, LayerShellError, LayerSurfaceHandle};

    pub(crate) fn init() -> Result<(), LayerShellError> {
        let stale = guarded(
            "LayerShell::init",
            |b| b.begin_init(),
            |_| StalePump::Took(None),
        );
        match stale {
            StalePump::AlreadyReady => return Ok(()),
            StalePump::Took(pump) => {
                if let Some(pump) = pump {
                    let _ = pump.quit_and_join();
                }
            }
        }
        let rc = guarded("LayerShell::init", |b| b.finish_init(), |_| -3);
        match rc {
            0 => Ok(()),
            -1 => Err(LayerShellError::NoDisplay(sticky_text())),
            -2 => Err(LayerShellError::MissingGlobal(sticky_text())),
            _ => Err(LayerShellError::Internal(sticky_text())),
        }
    }

    pub(crate) fn cleanup() {
        let pump = guarded("LayerShell::cleanup", |b| b.teardown(), |_| None);
        if let Some(pump) = pump {
            if let Some(reason) = pump.quit_and_join() {
                guarded(
                    "LayerShell::cleanup",
                    move |b| b.set_sticky_error(&reason),
                    |_| (),
                );
            }
        }
    }

    pub(crate) fn create_surface(
        width: u32,
        height: u32,
        x: i32,
        y: i32,
    ) -> Result<LayerSurfaceHandle, LayerShellError> {
        let raw = guarded(
            "LayerShell::create_surface",
            |b| b.create_context(ptr::null_mut(), width as i64, height as i64, x, y),
            |_| None,
        );
        match raw {
            Some(v) => Ok(LayerSurfaceHandle(v)),
            None => Err(LayerShellError::OperationFailed(sticky_text())),
        }
    }

    pub(crate) fn set_click_through(
        handle: LayerSurfaceHandle,
        enabled: bool,
    ) -> Result<(), LayerShellError> {
        guarded(
            "LayerShell::set_click_through",
            |b| {
                if let Err(why) = b.guard_ctx(handle.raw()) {
                    let msg = format!("layer_set_click_through: {why}");
                    b.set_sticky_error(&msg);
                    return Err(LayerShellError::OperationFailed(msg));
                }
                b.set_click_through(handle.raw(), i32::from(enabled));
                if b.phase == Phase::Poisoned {
                    return Err(LayerShellError::Internal(sticky_text()));
                }
                Ok(())
            },
            |_| Err(LayerShellError::Internal(sticky_text())),
        )
    }

    pub(crate) fn update_pixels_with_format(
        handle: LayerSurfaceHandle,
        rgba: &[u8],
        width: u32,
        height: u32,
        force_fourcc: u32,
    ) -> Result<(), LayerShellError> {
        guarded(
            "LayerShell::update_pixels",
            |b| {
                if let Err(why) = b.guard_ctx(handle.raw()) {
                    let msg = format!("layer_update_pixels: {why}");
                    b.set_sticky_error(&msg);
                    return Err(LayerShellError::OperationFailed(msg));
                }
                b.update_pixels(
                    handle.raw(),
                    rgba.as_ptr(),
                    width as i64,
                    height as i64,
                    force_fourcc,
                );
                if b.phase == Phase::Poisoned {
                    return Err(LayerShellError::Internal(sticky_text()));
                }
                Ok(())
            },
            |_| Err(LayerShellError::Internal(sticky_text())),
        )
    }

    pub(crate) fn clear(handle: LayerSurfaceHandle) -> Result<(), LayerShellError> {
        guarded(
            "LayerShell::clear",
            |b| {
                if let Err(why) = b.guard_ctx(handle.raw()) {
                    let msg = format!("layer_clear: {why}");
                    b.set_sticky_error(&msg);
                    return Err(LayerShellError::OperationFailed(msg));
                }
                b.clear(handle.raw());
                if b.phase == Phase::Poisoned {
                    return Err(LayerShellError::Internal(sticky_text()));
                }
                Ok(())
            },
            |_| Err(LayerShellError::Internal(sticky_text())),
        )
    }

    pub(crate) fn set_position(
        handle: LayerSurfaceHandle,
        x: i32,
        y: i32,
    ) -> Result<(), LayerShellError> {
        guarded(
            "LayerShell::set_position",
            |b| {
                if let Err(why) = b.guard_ctx(handle.raw()) {
                    let msg = format!("layer_set_position: {why}");
                    b.set_sticky_error(&msg);
                    return Err(LayerShellError::OperationFailed(msg));
                }
                b.set_position(handle.raw(), x, y);
                if b.phase == Phase::Poisoned {
                    return Err(LayerShellError::Internal(sticky_text()));
                }
                Ok(())
            },
            |_| Err(LayerShellError::Internal(sticky_text())),
        )
    }

    pub(crate) fn set_size(
        handle: LayerSurfaceHandle,
        width: u32,
        height: u32,
    ) -> Result<(), LayerShellError> {
        guarded(
            "LayerShell::set_size",
            |b| {
                if let Err(why) = b.guard_ctx(handle.raw()) {
                    let msg = format!("layer_set_size: {why}");
                    b.set_sticky_error(&msg);
                    return Err(LayerShellError::OperationFailed(msg));
                }
                b.set_size(handle.raw(), width as i64, height as i64);
                if b.phase == Phase::Poisoned {
                    return Err(LayerShellError::Internal(sticky_text()));
                }
                Ok(())
            },
            |_| Err(LayerShellError::Internal(sticky_text())),
        )
    }

    pub(crate) fn logical_size(
        handle: LayerSurfaceHandle,
    ) -> Result<Option<(u32, u32)>, LayerShellError> {
        guarded(
            "LayerShell::logical_size",
            |b| {
                if let Err(why) = b.guard_ctx(handle.raw()) {
                    let msg = format!("layer_logical_size: {why}");
                    b.set_sticky_error(&msg);
                    return Err(LayerShellError::OperationFailed(msg));
                }
                Ok(b.logical_size(handle.raw())
                    .map(|(w, h)| (w as u32, h as u32)))
            },
            |_| Err(LayerShellError::Internal(sticky_text())),
        )
    }

    pub(crate) fn destroy_surface(handle: LayerSurfaceHandle) -> Result<(), LayerShellError> {
        guarded(
            "LayerShell::destroy_surface",
            |b| {
                if let Err(why) = b.guard_phase() {
                    let msg = format!("layer_destroy_context: {why}");
                    b.set_sticky_error(&msg);
                    return Err(LayerShellError::OperationFailed(msg));
                }
                if b.live_entry(handle.raw()).is_none() {
                    let msg = "layer_destroy_context: unknown, stale or foreign handle (§4.4)";
                    b.set_sticky_error(msg);
                    return Err(LayerShellError::OperationFailed(msg.to_string()));
                }
                b.destroy_context(handle.raw());
                if b.phase == Phase::Poisoned {
                    return Err(LayerShellError::Internal(sticky_text()));
                }
                Ok(())
            },
            |_| Err(LayerShellError::Internal(sticky_text())),
        )
    }

    pub(crate) fn last_error() -> String {
        sticky_text()
    }

    pub(crate) fn counters() -> LayerShellCounters {
        guarded(
            "LayerShell::counters",
            |b| LayerShellCounters {
                dropped_busy: b.counters.dropped_busy,
                dropped_unconfigured: b.counters.dropped_unconfigured,
                dropped_mismatch: b.counters.dropped_mismatch,
                releases: b.counters.releases,
            },
            |_| LayerShellCounters::default(),
        )
    }
}

#[cfg(not(target_os = "linux"))]
mod platform {
    use crate::{LayerShellCounters, LayerShellError, LayerSurfaceHandle};

    pub(crate) fn init() -> Result<(), LayerShellError> {
        Err(LayerShellError::UnsupportedPlatform)
    }

    pub(crate) fn cleanup() {}

    pub(crate) fn create_surface(
        _width: u32,
        _height: u32,
        _x: i32,
        _y: i32,
    ) -> Result<LayerSurfaceHandle, LayerShellError> {
        Err(LayerShellError::UnsupportedPlatform)
    }

    pub(crate) fn set_click_through(
        _handle: LayerSurfaceHandle,
        _enabled: bool,
    ) -> Result<(), LayerShellError> {
        Err(LayerShellError::UnsupportedPlatform)
    }

    pub(crate) fn update_pixels_with_format(
        _handle: LayerSurfaceHandle,
        _rgba: &[u8],
        _width: u32,
        _height: u32,
        _force_fourcc: u32,
    ) -> Result<(), LayerShellError> {
        Err(LayerShellError::UnsupportedPlatform)
    }

    pub(crate) fn clear(_handle: LayerSurfaceHandle) -> Result<(), LayerShellError> {
        Err(LayerShellError::UnsupportedPlatform)
    }

    pub(crate) fn set_position(
        _handle: LayerSurfaceHandle,
        _x: i32,
        _y: i32,
    ) -> Result<(), LayerShellError> {
        Err(LayerShellError::UnsupportedPlatform)
    }

    pub(crate) fn set_size(
        _handle: LayerSurfaceHandle,
        _width: u32,
        _height: u32,
    ) -> Result<(), LayerShellError> {
        Err(LayerShellError::UnsupportedPlatform)
    }

    pub(crate) fn logical_size(
        _handle: LayerSurfaceHandle,
    ) -> Result<Option<(u32, u32)>, LayerShellError> {
        Err(LayerShellError::UnsupportedPlatform)
    }

    pub(crate) fn destroy_surface(_handle: LayerSurfaceHandle) -> Result<(), LayerShellError> {
        Err(LayerShellError::UnsupportedPlatform)
    }

    pub(crate) fn last_error() -> String {
        String::new()
    }

    pub(crate) fn counters() -> LayerShellCounters {
        LayerShellCounters::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn surface_size_validation_enforces_protocol_bounds() {
        assert!(validate_surface_size(1, 1).is_ok());
        assert!(validate_surface_size(400, 600).is_ok());
        assert!(validate_surface_size(8192, 2048).is_ok()); // area == 16_777_216
        assert!(validate_surface_size(4096, 4096).is_ok()); // area == 16_777_216

        assert!(matches!(
            validate_surface_size(0, 100),
            Err(LayerShellError::InvalidSize(_))
        ));
        assert!(matches!(
            validate_surface_size(100, 0),
            Err(LayerShellError::InvalidSize(_))
        ));
        assert!(matches!(
            validate_surface_size(8193, 1),
            Err(LayerShellError::InvalidSize(_))
        ));
        assert!(matches!(
            validate_surface_size(1, 8193),
            Err(LayerShellError::InvalidSize(_))
        ));
        assert!(matches!(
            validate_surface_size(8192, 2049),
            Err(LayerShellError::InvalidSize(_))
        ));
    }

    #[test]
    fn handle_raw_roundtrip_rejects_zero() {
        assert_eq!(LayerSurfaceHandle::from_raw(0), None);
        let h = LayerSurfaceHandle::from_raw(0x0000_0001_0000_0000).expect("non-zero");
        assert_eq!(h.raw(), 0x0000_0001_0000_0000);
    }

    #[test]
    fn update_pixels_rejects_buffer_length_mismatch_before_platform_call() {
        let handle = LayerSurfaceHandle::from_raw(1).unwrap();
        let err = LayerShell::update_pixels(handle, &[0u8; 12], 2, 2).unwrap_err();
        assert_eq!(
            err,
            LayerShellError::BufferLengthMismatch {
                expected: 16,
                actual: 12,
            }
        );
    }

    #[cfg(not(target_os = "linux"))]
    #[test]
    fn non_linux_stubs_return_unsupported_platform_safely() {
        assert!(!LayerShell::is_supported_platform());
        assert_eq!(
            LayerShell::init(),
            Err(LayerShellError::UnsupportedPlatform)
        );
        LayerShell::cleanup();
        assert_eq!(
            LayerShell::create_surface(400, 400, 0, 0),
            Err(LayerShellError::UnsupportedPlatform)
        );
        assert!(matches!(
            LayerSurface::new(400, 400, 0, 0),
            Err(LayerShellError::UnsupportedPlatform)
        ));
        let dummy = LayerSurfaceHandle::from_raw(1).unwrap();
        assert_eq!(
            LayerShell::set_click_through(dummy, true),
            Err(LayerShellError::UnsupportedPlatform)
        );
        assert_eq!(
            LayerShell::update_pixels(dummy, &[0u8; 16], 2, 2),
            Err(LayerShellError::UnsupportedPlatform)
        );
        assert_eq!(
            LayerShell::clear(dummy),
            Err(LayerShellError::UnsupportedPlatform)
        );
        assert_eq!(
            LayerShell::set_position(dummy, 10, 20),
            Err(LayerShellError::UnsupportedPlatform)
        );
        assert_eq!(
            LayerShell::set_size(dummy, 100, 100),
            Err(LayerShellError::UnsupportedPlatform)
        );
        assert_eq!(
            LayerShell::logical_size(dummy),
            Err(LayerShellError::UnsupportedPlatform)
        );
        assert_eq!(
            LayerShell::destroy_surface(dummy),
            Err(LayerShellError::UnsupportedPlatform)
        );
        assert_eq!(LayerShell::last_error(), "");
        assert_eq!(LayerShell::counters(), LayerShellCounters::default());
    }
}
