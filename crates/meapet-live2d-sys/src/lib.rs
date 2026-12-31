//! Thin C++ FFI and safe Rust wrapper around Live2D Cubism Native SDK.
//!
//! Compilation of the proprietary Live2D Cubism Native SDK is gated behind
//! `feature = "cubism"`:
//! - With default features (`cubism` disabled), the crate compiles with zero
//!   C++ or SDK dependencies and returns [`Live2dError::FeatureDisabled`] from
//!   runtime entry points so headless/CI builds and PNG-only builds never fail.
//! - With `feature = "cubism"`, `build.rs` compiles Cubism Framework + our
//!   15-function C ABI shim (`csrc/`) and links `Live2DCubismCore` statically.
//!
//! # OpenGL Context Note
//! Cubism Native 5-r.5's OpenGL renderer uses GLSL `#version 120` shaders and
//! client-side vertex arrays, so the active OpenGL context passed to
//! [`Live2dRuntime::gl_init`] and [`Live2dModel::update_and_draw`] must be an
//! OpenGL **Compatibility Profile** context (e.g. default WGL `wglCreateContext`
//! on Windows or GLX/EGL compatibility profile on Linux).

use std::error::Error;
use std::fmt;
use std::marker::PhantomData;
use std::path::Path;

#[cfg(feature = "cubism")]
pub mod ffi;

/// Exact count of functions exposed across the C ABI boundary (`csrc/meapet_live2d.h`).
pub const C_ABI_FUNCTION_COUNT: usize = 15;

/// Returns `true` when compiled with `feature = "cubism"` (Live2D Cubism Native linked).
pub const fn is_cubism_enabled() -> bool {
    cfg!(feature = "cubism")
}

/// Priority level passed to [`Live2dModel::start_motion`].
#[repr(i32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MotionPriority {
    None = 0,
    Idle = 1,
    Normal = 2,
    Force = 3,
}

/// Error type for [`Live2dRuntime`] and [`Live2dModel`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Live2dError {
    /// Crate was compiled without `feature = "cubism"`.
    FeatureDisabled,
    /// Path or identifier contained an interior NUL byte or non-UTF-8 characters.
    InvalidString(String),
    /// `meapet_live2d_init` failed.
    InitFailed(String),
    /// `meapet_live2d_gl_init` failed (e.g. no active OpenGL context or missing GL procs).
    GlInitFailed(String),
    /// Failed to load `.model3.json`, `.moc3`, or PNG textures.
    LoadFailed(String),
    /// Invalid viewport dimensions (zero width or height).
    InvalidDimensions { width: u32, height: u32 },
    /// Runtime model operation failed.
    OperationFailed(String),
}

impl fmt::Display for Live2dError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Live2dError::FeatureDisabled => {
                write!(
                    f,
                    "Live2D support is disabled (enable `meapet-live2d-sys/cubism`)"
                )
            }
            Live2dError::InvalidString(msg) => write!(f, "invalid Live2D string/path: {msg}"),
            Live2dError::InitFailed(msg) => write!(f, "Live2D Cubism init failed: {msg}"),
            Live2dError::GlInitFailed(msg) => write!(f, "Live2D OpenGL init failed: {msg}"),
            Live2dError::LoadFailed(msg) => write!(f, "Live2D model load failed: {msg}"),
            Live2dError::InvalidDimensions { width, height } => {
                write!(f, "invalid Live2D viewport dimensions: {width}x{height}")
            }
            Live2dError::OperationFailed(msg) => write!(f, "Live2D operation failed: {msg}"),
        }
    }
}

impl Error for Live2dError {}

#[cfg(feature = "cubism")]
mod imp {
    use std::ffi::{CStr, CString};
    use std::path::Path;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use crate::ffi;
    use crate::{Live2dError, MotionPriority};

    static ACTIVE_RUNTIMES: AtomicUsize = AtomicUsize::new(0);

    pub(crate) fn last_error_string() -> String {
        // SAFETY: `meapet_live2d_get_last_error` always returns a valid NUL-terminated pointer.
        let ptr = unsafe { ffi::meapet_live2d_get_last_error() };
        if ptr.is_null() {
            return String::new();
        }
        unsafe { CStr::from_ptr(ptr) }
            .to_string_lossy()
            .into_owned()
    }

    fn err_or_default(fallback: &str) -> String {
        let msg = last_error_string();
        if msg.is_empty() {
            fallback.to_string()
        } else {
            msg
        }
    }

    fn to_cstring(s: &str, label: &str) -> Result<CString, Live2dError> {
        CString::new(s)
            .map_err(|_| Live2dError::InvalidString(format!("{label} contains interior NUL byte")))
    }

    pub(crate) fn runtime_init() -> Result<(), Live2dError> {
        let rc = unsafe { ffi::meapet_live2d_init() };
        if rc != 0 {
            return Err(Live2dError::InitFailed(err_or_default(&format!(
                "meapet_live2d_init returned {rc}"
            ))));
        }
        ACTIVE_RUNTIMES.fetch_add(1, Ordering::AcqRel);
        Ok(())
    }

    pub(crate) fn runtime_drop() {
        if ACTIVE_RUNTIMES.fetch_sub(1, Ordering::AcqRel) == 1 {
            unsafe {
                ffi::meapet_live2d_dispose();
            }
        }
    }

    pub(crate) fn gl_init() -> Result<(), Live2dError> {
        let rc = unsafe { ffi::meapet_live2d_gl_init() };
        if rc != 0 {
            return Err(Live2dError::GlInitFailed(err_or_default(&format!(
                "meapet_live2d_gl_init returned {rc}"
            ))));
        }
        Ok(())
    }

    pub(crate) struct ModelHandle(*mut ffi::MeapetLive2dModel);

    impl ModelHandle {
        pub(crate) fn load(model3_json_path: &Path) -> Result<Self, Live2dError> {
            let path_str = model3_json_path.to_str().ok_or_else(|| {
                Live2dError::InvalidString("model3.json path is not valid UTF-8".to_string())
            })?;
            let c_path = to_cstring(path_str, "model3_json_path")?;
            let ptr = unsafe { ffi::meapet_live2d_load(c_path.as_ptr()) };
            if ptr.is_null() {
                return Err(Live2dError::LoadFailed(err_or_default(
                    "meapet_live2d_load returned NULL",
                )));
            }
            Ok(Self(ptr))
        }

        pub(crate) fn framing(&self) -> Result<[f32; 4], Live2dError> {
            let mut bounds = [0.0; 4];
            let rc = unsafe { ffi::meapet_live2d_get_framing(self.0, bounds.as_mut_ptr()) };
            if rc != 0
                || !bounds.iter().all(|v| v.is_finite())
                || bounds[2] <= bounds[0]
                || bounds[3] <= bounds[1]
            {
                return Err(Live2dError::OperationFailed("invalid model bounds".into()));
            }
            Ok(bounds)
        }

        pub(crate) fn canvas_pixels(&self) -> Result<(f32, f32), Live2dError> {
            let mut w = 0.0f32;
            let mut h = 0.0f32;
            let rc = unsafe { ffi::meapet_live2d_get_canvas_pixels(self.0, &mut w, &mut h) };
            if rc != 0 {
                return Err(Live2dError::OperationFailed(err_or_default(&format!(
                    "get_canvas_pixels returned {rc}"
                ))));
            }
            Ok((w, h))
        }

        pub(crate) fn resize(&mut self, width: u32, height: u32) -> Result<(), Live2dError> {
            let rc = unsafe { ffi::meapet_live2d_resize(self.0, width, height) };
            if rc != 0 {
                return Err(Live2dError::OperationFailed(err_or_default(&format!(
                    "resize returned {rc}"
                ))));
            }
            Ok(())
        }

        pub(crate) fn update_and_draw(&mut self, delta_seconds: f32) -> Result<(), Live2dError> {
            let rc = unsafe { ffi::meapet_live2d_update_and_draw(self.0, delta_seconds) };
            if rc != 0 {
                return Err(Live2dError::OperationFailed(err_or_default(&format!(
                    "update_and_draw returned {rc}"
                ))));
            }
            Ok(())
        }

        pub(crate) fn set_param(
            &mut self,
            param_id: &str,
            value: f32,
            weight: f32,
        ) -> Result<(), Live2dError> {
            let c_id = to_cstring(param_id, "param_id")?;
            let rc = unsafe { ffi::meapet_live2d_set_param(self.0, c_id.as_ptr(), value, weight) };
            if rc != 0 {
                return Err(Live2dError::OperationFailed(err_or_default(&format!(
                    "set_param returned {rc}"
                ))));
            }
            Ok(())
        }

        pub(crate) fn start_motion(
            &mut self,
            group: &str,
            index: Option<i32>,
            priority: MotionPriority,
        ) -> Result<(), Live2dError> {
            let c_group = to_cstring(group, "motion group")?;
            let raw_idx = index.unwrap_or(-1);
            let rc = unsafe {
                ffi::meapet_live2d_start_motion(self.0, c_group.as_ptr(), raw_idx, priority as i32)
            };
            if rc != 0 {
                return Err(Live2dError::OperationFailed(err_or_default(&format!(
                    "start_motion returned {rc}"
                ))));
            }
            Ok(())
        }

        pub(crate) fn set_expression(&mut self, expression_id: &str) -> Result<(), Live2dError> {
            let c_id = to_cstring(expression_id, "expression_id")?;
            let rc = unsafe { ffi::meapet_live2d_set_expression(self.0, c_id.as_ptr()) };
            if rc != 0 {
                return Err(Live2dError::OperationFailed(err_or_default(&format!(
                    "set_expression returned {rc}"
                ))));
            }
            Ok(())
        }

        pub(crate) fn set_auto_blink(&mut self, enabled: bool) -> Result<(), Live2dError> {
            let rc = unsafe { ffi::meapet_live2d_set_auto_blink(self.0, i32::from(enabled)) };
            if rc != 0 {
                return Err(Live2dError::OperationFailed(err_or_default(&format!(
                    "set_auto_blink returned {rc}"
                ))));
            }
            Ok(())
        }

        pub(crate) fn set_auto_breath(&mut self, enabled: bool) -> Result<(), Live2dError> {
            let rc = unsafe { ffi::meapet_live2d_set_auto_breath(self.0, i32::from(enabled)) };
            if rc != 0 {
                return Err(Live2dError::OperationFailed(err_or_default(&format!(
                    "set_auto_breath returned {rc}"
                ))));
            }
            Ok(())
        }

        pub(crate) fn set_dragging(&mut self, x: f32, y: f32) -> Result<(), Live2dError> {
            let rc = unsafe { ffi::meapet_live2d_set_dragging(self.0, x, y) };
            if rc != 0 {
                return Err(Live2dError::OperationFailed(err_or_default(&format!(
                    "set_dragging returned {rc}"
                ))));
            }
            Ok(())
        }
    }

    impl Drop for ModelHandle {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    ffi::meapet_live2d_destroy(self.0);
                }
                self.0 = std::ptr::null_mut();
            }
        }
    }
}

#[cfg(not(feature = "cubism"))]
mod imp {
    use std::path::Path;

    use crate::{Live2dError, MotionPriority};

    pub(crate) fn last_error_string() -> String {
        String::new()
    }

    pub(crate) fn runtime_init() -> Result<(), Live2dError> {
        Err(Live2dError::FeatureDisabled)
    }

    pub(crate) fn runtime_drop() {}

    pub(crate) fn gl_init() -> Result<(), Live2dError> {
        Err(Live2dError::FeatureDisabled)
    }

    pub(crate) struct ModelHandle;

    impl ModelHandle {
        pub(crate) fn load(_model3_json_path: &Path) -> Result<Self, Live2dError> {
            Err(Live2dError::FeatureDisabled)
        }
        pub(crate) fn canvas_pixels(&self) -> Result<(f32, f32), Live2dError> {
            Err(Live2dError::FeatureDisabled)
        }
        pub(crate) fn framing(&self) -> Result<[f32; 4], Live2dError> {
            Err(Live2dError::FeatureDisabled)
        }
        pub(crate) fn resize(&mut self, _width: u32, _height: u32) -> Result<(), Live2dError> {
            Err(Live2dError::FeatureDisabled)
        }
        pub(crate) fn update_and_draw(&mut self, _delta_seconds: f32) -> Result<(), Live2dError> {
            Err(Live2dError::FeatureDisabled)
        }
        pub(crate) fn set_param(
            &mut self,
            _param_id: &str,
            _value: f32,
            _weight: f32,
        ) -> Result<(), Live2dError> {
            Err(Live2dError::FeatureDisabled)
        }
        pub(crate) fn start_motion(
            &mut self,
            _group: &str,
            _index: Option<i32>,
            _priority: MotionPriority,
        ) -> Result<(), Live2dError> {
            Err(Live2dError::FeatureDisabled)
        }
        pub(crate) fn set_expression(&mut self, _expression_id: &str) -> Result<(), Live2dError> {
            Err(Live2dError::FeatureDisabled)
        }
        pub(crate) fn set_auto_blink(&mut self, _enabled: bool) -> Result<(), Live2dError> {
            Err(Live2dError::FeatureDisabled)
        }
        pub(crate) fn set_auto_breath(&mut self, _enabled: bool) -> Result<(), Live2dError> {
            Err(Live2dError::FeatureDisabled)
        }
        pub(crate) fn set_dragging(&mut self, _x: f32, _y: f32) -> Result<(), Live2dError> {
            Err(Live2dError::FeatureDisabled)
        }
    }
}

/// Safe RAII guard for the Live2D Cubism Native Framework lifecycle (`init` / `dispose`).
///
/// `!Send` and `!Sync` because OpenGL calls must stay on the GL-context thread.
pub struct Live2dRuntime {
    _not_send_sync: PhantomData<*const ()>,
}

impl Live2dRuntime {
    /// Initializes the Cubism Native Framework (`meapet_live2d_init`).
    pub fn init() -> Result<Self, Live2dError> {
        imp::runtime_init()?;
        Ok(Self {
            _not_send_sync: PhantomData,
        })
    }

    /// Resolves required OpenGL procedures against the thread's current GL context.
    ///
    /// Must be called after an OpenGL Compatibility Profile context is made current
    /// on this thread and before [`Self::load_model`].
    pub fn gl_init(&self) -> Result<(), Live2dError> {
        imp::gl_init()
    }

    /// Loads a `.model3.json` model and binds its premultiplied PNG textures on the
    /// active OpenGL context.
    pub fn load_model(
        &self,
        model3_json_path: impl AsRef<Path>,
    ) -> Result<Live2dModel, Live2dError> {
        let handle = imp::ModelHandle::load(model3_json_path.as_ref())?;
        Ok(Live2dModel {
            handle,
            _not_send_sync: PhantomData,
        })
    }

    /// Returns the most recent native error string recorded by the C++ shim.
    pub fn last_error() -> String {
        imp::last_error_string()
    }
}

impl Drop for Live2dRuntime {
    fn drop(&mut self) {
        imp::runtime_drop();
    }
}

/// Safe RAII wrapper around a loaded Live2D Cubism model (`MeapetLive2dModel*`).
///
/// Automatically destroys GPU textures and Cubism model resources on `Drop`.
/// Must be dropped while the owning OpenGL context is still current (and before
/// [`Live2dRuntime`] is dropped).
pub struct Live2dModel {
    handle: imp::ModelHandle,
    _not_send_sync: PhantomData<*const ()>,
}

impl Live2dModel {
    /// Returns the model's true pixel canvas size `(width_px, height_px)`
    /// (e.g. `(5000.0, 7000.0)` for `mea.model3.json`).
    pub fn canvas_pixels(&self) -> Result<(f32, f32), Live2dError> {
        self.handle.canvas_pixels()
    }

    /// Stable, unclipped rest-pose bounds in model units [left, bottom, right, top].
    pub fn framing(&self) -> Result<[f32; 4], Live2dError> {
        self.handle.framing()
    }

    /// Updates the viewport / render-target dimensions used for aspect-preserving projection.
    pub fn resize(&mut self, width: u32, height: u32) -> Result<(), Live2dError> {
        if width == 0 || height == 0 {
            return Err(Live2dError::InvalidDimensions { width, height });
        }
        self.handle.resize(width, height)
    }

    /// Advances motions, eye-blink, breath, dragging, parameter overrides, and physics
    /// by `delta_seconds`, then draws the model into the currently bound GL framebuffer.
    pub fn update_and_draw(&mut self, delta_seconds: f32) -> Result<(), Live2dError> {
        self.handle.update_and_draw(delta_seconds)
    }

    /// Overrides a parameter by ID (e.g. `"ParamAngleX"`, `"ParamEyeBallX"`).
    /// Pass `weight <= 0.0` to clear a previously installed override.
    pub fn set_param(
        &mut self,
        param_id: &str,
        value: f32,
        weight: f32,
    ) -> Result<(), Live2dError> {
        self.handle.set_param(param_id, value, weight)
    }

    /// Starts a motion from `group`. Pass `index = None` to pick randomly within the group.
    pub fn start_motion(
        &mut self,
        group: &str,
        index: Option<i32>,
        priority: MotionPriority,
    ) -> Result<(), Live2dError> {
        self.handle.start_motion(group, index, priority)
    }

    /// Applies a named expression defined in `.model3.json`.
    pub fn set_expression(&mut self, expression_id: &str) -> Result<(), Live2dError> {
        self.handle.set_expression(expression_id)
    }

    /// Enables or disables automatic eye blinking.
    pub fn set_auto_blink(&mut self, enabled: bool) -> Result<(), Live2dError> {
        self.handle.set_auto_blink(enabled)
    }

    /// Enables or disables automatic breathing.
    pub fn set_auto_breath(&mut self, enabled: bool) -> Result<(), Live2dError> {
        self.handle.set_auto_breath(enabled)
    }

    /// Sets normalized gaze/drag target `x, y` in `[-1.0, 1.0]` smoothed by Cubism's
    /// `CubismTargetPoint`.
    pub fn set_dragging(&mut self, x: f32, y: f32) -> Result<(), Live2dError> {
        self.handle.set_dragging(x, y)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn feature_flag_reports_consistently() {
        assert_eq!(is_cubism_enabled(), cfg!(feature = "cubism"));
        assert!((12..=15).contains(&C_ABI_FUNCTION_COUNT));
    }

    #[cfg(not(feature = "cubism"))]
    #[test]
    fn disabled_feature_returns_feature_disabled_without_sdk() {
        assert!(!is_cubism_enabled());
        assert_eq!(
            Live2dRuntime::init().err(),
            Some(Live2dError::FeatureDisabled)
        );
        assert_eq!(Live2dRuntime::last_error(), "");
    }
}
