//! Raw C ABI declarations for Live2D Cubism Native shim (`csrc/meapet_live2d.h`).

use std::ffi::c_char;

/// Opaque C handle to a loaded Live2D Cubism model and its OpenGL renderer.
#[repr(C)]
pub struct MeapetLive2dModel {
    _private: [u8; 0],
}

extern "C" {
    pub fn meapet_live2d_set_load_trace(listener: Option<extern "C" fn(*const c_char)>);
    pub fn meapet_live2d_init() -> i32;
    pub fn meapet_live2d_dispose();
    pub fn meapet_live2d_gl_init() -> i32;

    pub fn meapet_live2d_load(model3_json_path: *const c_char) -> *mut MeapetLive2dModel;
    pub fn meapet_live2d_destroy(model: *mut MeapetLive2dModel);

    pub fn meapet_live2d_get_framing(model: *const MeapetLive2dModel, out_bounds: *mut f32) -> i32;
    pub fn meapet_live2d_get_canvas_pixels(
        model: *const MeapetLive2dModel,
        out_width: *mut f32,
        out_height: *mut f32,
    ) -> i32;
    pub fn meapet_live2d_resize(model: *mut MeapetLive2dModel, width: u32, height: u32) -> i32;
    pub fn meapet_live2d_update_and_draw(model: *mut MeapetLive2dModel, delta_seconds: f32) -> i32;
    pub fn meapet_live2d_set_param(
        model: *mut MeapetLive2dModel,
        param_id: *const c_char,
        value: f32,
        weight: f32,
    ) -> i32;
    pub fn meapet_live2d_start_motion(
        model: *mut MeapetLive2dModel,
        group: *const c_char,
        index: i32,
        priority: i32,
    ) -> i32;
    pub fn meapet_live2d_set_expression(
        model: *mut MeapetLive2dModel,
        expression_id: *const c_char,
    ) -> i32;
    pub fn meapet_live2d_set_auto_blink(model: *mut MeapetLive2dModel, enabled: i32) -> i32;
    pub fn meapet_live2d_set_auto_breath(model: *mut MeapetLive2dModel, enabled: i32) -> i32;
    pub fn meapet_live2d_set_dragging(model: *mut MeapetLive2dModel, x: f32, y: f32) -> i32;
    pub fn meapet_live2d_get_last_error() -> *const c_char;
}
