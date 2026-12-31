//! Live2D offscreen OpenGL FBO rendering host and pure math/pixel helpers.
//!
//! Pure helpers (`compute_aspect_preserving_size`, `parse_motion_spec`,
//! `flip_and_swizzle_gl_rgba_to_premul_bgra`, `count_differing_pixels`, `GazeTracker`)
//! compile unconditionally with zero Cubism SDK dependency.
//!
//! The actual `Live2dSession` and offscreen OpenGL FBO backend are gated behind
//! `#[cfg(feature = "live2d")]`.

use serde::Serialize;

/// Default Live2D long-edge size (px) when neither `--width` nor `--height` is provided.
/// For a `5000x7000` (5:7) model at `scale = 1.0`, this yields `429x600`.
pub const DEFAULT_LIVE2D_LONG_EDGE: u32 = 600;

/// Live2D runtime diagnostics reported in `--smoke-test` / `--metrics-after-ms` JSON.
#[derive(Clone, Debug, Serialize)]
pub struct Live2dMetricsReport {
    pub model_path: String,
    pub canvas_pixels: [f32; 2],
    pub canvas_aspect_ratio: f32,
    pub window_aspect_ratio: f32,
    pub target_fps: u32,
    pub frames_rendered: u64,
    pub avg_frame_ms: f64,
    pub measured_fps: f64,
    pub max_rgb_exceeding_alpha: u64,
    pub animated_pixel_diff_count: usize,
    pub active_motion: Option<String>,
    pub active_expression: Option<String>,
}

/// Limit both dimensions with one factor before allocating GL and Win32 buffers.
/// The requested zoom is retained, so moving to a larger screen restores it.
#[cfg_attr(not(any(feature = "live2d", test)), allow(dead_code))]
pub(crate) fn fit_surface(size: (u32, u32), available: Option<(u32, u32)>) -> (u32, u32) {
    let (w, h) = size;
    let (aw, ah) = available.unwrap_or((4096, 4096));
    let k = (aw.clamp(1, 4096) as f64 / w.max(1) as f64)
        .min(ah.clamp(1, 4096) as f64 / h.max(1) as f64)
        .min(1.0);
    (
        (w as f64 * k).round().max(1.) as u32,
        (h as f64 * k).round().max(1.) as u32,
    )
}

/// Computes an aspect-preserving `(width, height)` from a canvas size and optional CLI overrides.
pub fn compute_aspect_preserving_size(
    canvas_w: f32,
    canvas_h: f32,
    scale: f32,
    explicit_width: Option<u32>,
    explicit_height: Option<u32>,
    default_long_edge: u32,
) -> (u32, u32) {
    let cw = if canvas_w.is_finite() && canvas_w > 0.0 {
        canvas_w
    } else {
        5.0
    };
    let ch = if canvas_h.is_finite() && canvas_h > 0.0 {
        canvas_h
    } else {
        7.0
    };
    let s = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };

    match (explicit_width, explicit_height) {
        (Some(w), Some(h)) => (w.max(1), h.max(1)),
        (Some(w), None) => {
            let w = w.max(1);
            let h = ((w as f32) * (ch / cw)).round().max(1.0) as u32;
            (w, h)
        }
        (None, Some(h)) => {
            let h = h.max(1);
            let w = ((h as f32) * (cw / ch)).round().max(1.0) as u32;
            (w, h)
        }
        (None, None) => {
            let long_edge = (default_long_edge.max(1) as f32) * s;
            let ratio = long_edge / cw.max(ch);
            let w = (cw * ratio).round().max(1.0) as u32;
            let h = (ch * ratio).round().max(1.0) as u32;
            (w, h)
        }
    }
}

/// Parses `"Group"` or `"Group:Index"` (e.g. `"Idle:0"`, `"Angry:0"`, `"Idle"`).
pub fn parse_motion_spec(spec: &str) -> (&str, Option<i32>) {
    if let Some((group, idx_str)) = spec.rsplit_once(':') {
        if let Ok(idx) = idx_str.parse::<i32>() {
            return (group, Some(idx));
        }
    }
    (spec, None)
}

/// Vertically flips OpenGL bottom-up premultiplied `[R, G, B, A]` pixels into top-down
/// premultiplied `[B, G, R, A]` (and optionally unpremultiplied straight `[R, G, B, A]`).
///
/// Returns the exact count of pixels where `r > a || g > a || b > a` BEFORE clamping
/// (must be `0` when Cubism premultiplied rendering is properly configured).
pub fn flip_and_swizzle_gl_rgba_to_premul_bgra(
    gl_rgba: &[u8],
    width: u32,
    height: u32,
    out_bgra: &mut [u8],
    mut out_straight_rgba: Option<&mut [u8]>,
) -> u64 {
    let row_bytes = (width as usize) * 4;
    let total_bytes = row_bytes * (height as usize);
    assert_eq!(gl_rgba.len(), total_bytes, "gl_rgba length mismatch");
    assert_eq!(out_bgra.len(), total_bytes, "out_bgra length mismatch");
    if let Some(ref s) = out_straight_rgba {
        assert_eq!(s.len(), total_bytes, "out_straight_rgba length mismatch");
    }

    let mut violations = 0u64;
    let h = height as usize;

    for dst_y in 0..h {
        let src_y = h - 1 - dst_y;
        let src_row = &gl_rgba[src_y * row_bytes..(src_y + 1) * row_bytes];
        let dst_bgra_row = &mut out_bgra[dst_y * row_bytes..(dst_y + 1) * row_bytes];

        if let Some(ref mut straight) = out_straight_rgba {
            let dst_straight_row = &mut straight[dst_y * row_bytes..(dst_y + 1) * row_bytes];
            for ((src_px, bgra_px), straight_px) in src_row
                .chunks_exact(4)
                .zip(dst_bgra_row.chunks_exact_mut(4))
                .zip(dst_straight_row.chunks_exact_mut(4))
            {
                let a = src_px[3];
                if src_px[0] > a || src_px[1] > a || src_px[2] > a {
                    violations += 1;
                }
                if a == 0 {
                    bgra_px.copy_from_slice(&[0, 0, 0, 0]);
                    straight_px.copy_from_slice(&[0, 0, 0, 0]);
                } else {
                    let r = src_px[0].min(a);
                    let g = src_px[1].min(a);
                    let b = src_px[2].min(a);
                    bgra_px[0] = b;
                    bgra_px[1] = g;
                    bgra_px[2] = r;
                    bgra_px[3] = a;
                    if a == 255 {
                        straight_px.copy_from_slice(&[r, g, b, 255]);
                    } else {
                        let a16 = u16::from(a);
                        let half = a16 / 2;
                        straight_px[0] = ((u16::from(r) * 255 + half) / a16).min(255) as u8;
                        straight_px[1] = ((u16::from(g) * 255 + half) / a16).min(255) as u8;
                        straight_px[2] = ((u16::from(b) * 255 + half) / a16).min(255) as u8;
                        straight_px[3] = a;
                    }
                }
            }
        } else {
            for (src_px, bgra_px) in src_row
                .chunks_exact(4)
                .zip(dst_bgra_row.chunks_exact_mut(4))
            {
                let a = src_px[3];
                if src_px[0] > a || src_px[1] > a || src_px[2] > a {
                    violations += 1;
                }
                if a == 0 {
                    bgra_px.copy_from_slice(&[0, 0, 0, 0]);
                } else {
                    bgra_px[0] = src_px[2].min(a); // B
                    bgra_px[1] = src_px[1].min(a); // G
                    bgra_px[2] = src_px[0].min(a); // R
                    bgra_px[3] = a;
                }
            }
        }
    }

    violations
}

/// Counts pixels differing by more than `tolerance` on any channel between two 4-bpp buffers.
pub fn count_differing_pixels(a: &[u8], b: &[u8], tolerance: u8) -> usize {
    if a.len() != b.len() {
        return 0;
    }
    a.chunks_exact(4)
        .zip(b.chunks_exact(4))
        .filter(|(pa, pb)| {
            pa[0].abs_diff(pb[0]) > tolerance
                || pa[1].abs_diff(pb[1]) > tolerance
                || pa[2].abs_diff(pb[2]) > tolerance
                || pa[3].abs_diff(pb[3]) > tolerance
        })
        .count()
}

/// Exponentially smoothed normalized gaze tracker (`[-1.0, 1.0]` on X and Y).
#[derive(Clone, Copy, Debug)]
pub struct GazeTracker {
    current_x: f32,
    current_y: f32,
    smooth_time_secs: f32,
}

impl Default for GazeTracker {
    fn default() -> Self {
        Self {
            current_x: 0.0,
            current_y: 0.0,
            smooth_time_secs: 0.12,
        }
    }
}

impl GazeTracker {
    /// Computes normalized cursor target in `[-1.0, 1.0]` relative to pet window rectangle.
    /// Positive X = right of center; positive Y = above center (Live2D Y-up convention).
    pub fn normalize_screen_cursor(
        cursor_x: i32,
        cursor_y: i32,
        win_x: i32,
        win_y: i32,
        win_w: u32,
        win_h: u32,
    ) -> (f32, f32) {
        let half_w = (win_w.max(1) as f32) * 0.5;
        let half_h = (win_h.max(1) as f32) * 0.5;
        let cx = win_x as f32 + half_w;
        let cy = win_y as f32 + half_h;
        // Scale by 1.5x window half-extent so off-window cursor tracking remains smooth.
        let nx = ((cursor_x as f32 - cx) / (half_w * 1.5)).clamp(-1.0, 1.0);
        let ny = -((cursor_y as f32 - cy) / (half_h * 1.5)).clamp(-1.0, 1.0);
        (nx, ny)
    }

    pub fn update(&mut self, target_x: f32, target_y: f32, dt_secs: f32) -> (f32, f32) {
        let tx = target_x.clamp(-1.0, 1.0);
        let ty = target_y.clamp(-1.0, 1.0);
        let dt = dt_secs.clamp(0.0, 0.25);
        let alpha = 1.0 - (-dt / self.smooth_time_secs.max(1e-3)).exp();
        self.current_x += (tx - self.current_x) * alpha;
        self.current_y += (ty - self.current_y) * alpha;
        (self.current_x, self.current_y)
    }
}

/// Validate required fields before passing a descriptor to the C++ parser.
/// The appearance importer separately checks the location of every asset.
#[cfg(any(test, feature = "live2d"))]
fn valid_descriptor(raw: &[u8]) -> bool {
    let raw = raw.strip_prefix(b"\xef\xbb\xbf").unwrap_or(raw);
    let Ok(v) = serde_json::from_slice::<serde_json::Value>(raw) else {
        return false;
    };
    let path = |v: &serde_json::Value| {
        v.as_str()
            .is_some_and(|s| !s.trim().is_empty() && !s.chars().any(char::is_control))
    };
    let refs = &v["FileReferences"];
    path(&refs["Moc"])
        && refs["Textures"]
            .as_array()
            .is_some_and(|items| !items.is_empty() && items.iter().all(path))
        && refs.get("Expressions").is_none_or(|items| {
            items.as_array().is_some_and(|items| {
                items
                    .iter()
                    .all(|item| item["Name"].is_string() && path(&item["File"]))
            })
        })
        && refs.get("Motions").is_none_or(|groups| {
            groups.as_object().is_some_and(|groups| {
                groups.values().all(|items| {
                    items
                        .as_array()
                        .is_some_and(|items| items.iter().all(|item| path(&item["File"])))
                })
            })
        })
}

#[cfg(feature = "live2d")]
mod runtime {
    use std::ffi::c_void;
    use std::path::{Path, PathBuf};
    use std::ptr;
    use std::time::Instant;

    use meapet_live2d_sys::{Live2dModel, Live2dRuntime, MotionPriority};

    use super::{
        compute_aspect_preserving_size, count_differing_pixels,
        flip_and_swizzle_gl_rgba_to_premul_bgra, parse_motion_spec, GazeTracker,
        Live2dMetricsReport, DEFAULT_LIVE2D_LONG_EDGE,
    };
    use crate::hit_mask::InteractionZone;
    use crate::image_surface::PremultipliedFrame;
    use crate::renderer::WindowError;

    const GL_FRAMEBUFFER: u32 = 0x8D40;
    const GL_RENDERBUFFER: u32 = 0x8D41;
    const GL_COLOR_ATTACHMENT0: u32 = 0x8CE0;
    const GL_DEPTH_STENCIL_ATTACHMENT: u32 = 0x821A;
    const GL_DEPTH24_STENCIL8: u32 = 0x88F0;
    const GL_FRAMEBUFFER_COMPLETE: u32 = 0x8CD5;
    const GL_TEXTURE_2D: u32 = 0x0DE1;
    const GL_TEXTURE_MIN_FILTER: u32 = 0x2801;
    const GL_TEXTURE_MAG_FILTER: u32 = 0x2800;
    const GL_LINEAR: i32 = 0x2601;
    const GL_RGBA8: i32 = 0x8058;
    const GL_RGBA: u32 = 0x1908;
    const GL_UNSIGNED_BYTE: u32 = 0x1401;
    const GL_COLOR_BUFFER_BIT: u32 = 0x0000_4000;
    const GL_DEPTH_BUFFER_BIT: u32 = 0x0000_0100;
    const GL_STENCIL_BUFFER_BIT: u32 = 0x0000_0400;

    type GlGenFramebuffersFn = unsafe extern "system" fn(i32, *mut u32);
    type GlDeleteFramebuffersFn = unsafe extern "system" fn(i32, *const u32);
    type GlBindFramebufferFn = unsafe extern "system" fn(u32, u32);
    type GlFramebufferTexture2dFn = unsafe extern "system" fn(u32, u32, u32, u32, i32);
    type GlCheckFramebufferStatusFn = unsafe extern "system" fn(u32) -> u32;
    type GlGenRenderbuffersFn = unsafe extern "system" fn(i32, *mut u32);
    type GlDeleteRenderbuffersFn = unsafe extern "system" fn(i32, *const u32);
    type GlBindRenderbufferFn = unsafe extern "system" fn(u32, u32);
    type GlRenderbufferStorageFn = unsafe extern "system" fn(u32, u32, i32, i32);
    type GlFramebufferRenderbufferFn = unsafe extern "system" fn(u32, u32, u32, u32);

    type GlGenTexturesFn = unsafe extern "system" fn(i32, *mut u32);
    type GlDeleteTexturesFn = unsafe extern "system" fn(i32, *const u32);
    type GlBindTextureFn = unsafe extern "system" fn(u32, u32);
    type GlTexImage2dFn =
        unsafe extern "system" fn(u32, i32, i32, i32, i32, i32, u32, u32, *const c_void);
    type GlTexParameteriFn = unsafe extern "system" fn(u32, u32, i32);
    type GlViewportFn = unsafe extern "system" fn(i32, i32, i32, i32);
    type GlClearColorFn = unsafe extern "system" fn(f32, f32, f32, f32);
    type GlClearFn = unsafe extern "system" fn(u32);
    type GlFinishFn = unsafe extern "system" fn();
    type GlGetErrorFn = unsafe extern "system" fn() -> u32;
    type GlReadPixelsFn = unsafe extern "system" fn(i32, i32, i32, i32, u32, u32, *mut c_void);

    struct GlFns {
        gen_framebuffers: GlGenFramebuffersFn,
        delete_framebuffers: GlDeleteFramebuffersFn,
        bind_framebuffer: GlBindFramebufferFn,
        framebuffer_texture_2d: GlFramebufferTexture2dFn,
        check_framebuffer_status: GlCheckFramebufferStatusFn,
        gen_renderbuffers: GlGenRenderbuffersFn,
        delete_renderbuffers: GlDeleteRenderbuffersFn,
        bind_renderbuffer: GlBindRenderbufferFn,
        renderbuffer_storage: GlRenderbufferStorageFn,
        framebuffer_renderbuffer: GlFramebufferRenderbufferFn,
        gen_textures: GlGenTexturesFn,
        delete_textures: GlDeleteTexturesFn,
        bind_texture: GlBindTextureFn,
        tex_image_2d: GlTexImage2dFn,
        tex_parameteri: GlTexParameteriFn,
        viewport: GlViewportFn,
        clear_color: GlClearColorFn,
        clear: GlClearFn,
        finish: GlFinishFn,
        get_error: GlGetErrorFn,
        read_pixels: GlReadPixelsFn,
    }

    #[cfg(target_os = "windows")]
    mod gl_ctx {
        use std::ffi::{c_void, CString};
        use std::ptr;
        use std::sync::atomic::{AtomicU64, Ordering};

        use windows_sys::Win32::Foundation::{FreeLibrary, HWND, LPARAM, LRESULT, WPARAM};
        use windows_sys::Win32::Graphics::Gdi::{GetDC, ReleaseDC, HDC};
        use windows_sys::Win32::Graphics::OpenGL::{
            wglCreateContext, wglDeleteContext, wglGetCurrentContext, wglGetCurrentDC,
            wglGetProcAddress, wglMakeCurrent, ChoosePixelFormat, SetPixelFormat, HGLRC,
            PFD_DOUBLEBUFFER, PFD_DRAW_TO_WINDOW, PFD_MAIN_PLANE, PFD_SUPPORT_OPENGL,
            PFD_TYPE_RGBA, PIXELFORMATDESCRIPTOR,
        };
        use windows_sys::Win32::System::LibraryLoader::{
            GetModuleHandleW, GetProcAddress, LoadLibraryA,
        };
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassW, UnregisterClassW,
            WNDCLASSW, WS_POPUP,
        };

        use crate::renderer::WindowError;

        static CLASS_COUNTER: AtomicU64 = AtomicU64::new(1);

        unsafe extern "system" fn offscreen_wnd_proc(
            hwnd: HWND,
            msg: u32,
            wparam: WPARAM,
            lparam: LPARAM,
        ) -> LRESULT {
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }

        pub struct OffscreenGlContext {
            class_name: Vec<u16>,
            hinstance: *mut c_void,
            hwnd: HWND,
            hdc: HDC,
            hglrc: HGLRC,
            opengl32: *mut c_void,
        }

        impl OffscreenGlContext {
            pub fn new() -> Result<Self, WindowError> {
                let id = CLASS_COUNTER.fetch_add(1, Ordering::Relaxed);
                let class_str = format!("MeapetLive2dOffscreenWgl_{id}\0");
                let class_name: Vec<u16> = class_str.encode_utf16().collect();
                let hinstance = unsafe { GetModuleHandleW(ptr::null()) };

                let wc = WNDCLASSW {
                    style: 0,
                    lpfnWndProc: Some(offscreen_wnd_proc),
                    cbClsExtra: 0,
                    cbWndExtra: 0,
                    hInstance: hinstance,
                    hIcon: ptr::null_mut(),
                    hCursor: ptr::null_mut(),
                    hbrBackground: ptr::null_mut(),
                    lpszMenuName: ptr::null(),
                    lpszClassName: class_name.as_ptr(),
                };
                if unsafe { RegisterClassW(&wc) } == 0 {
                    return Err(WindowError::Platform(
                        "RegisterClassW failed for offscreen WGL context".to_string(),
                    ));
                }

                // Never shown (WS_POPUP without WS_VISIBLE): purely hosts the WGL context.
                let hwnd = unsafe {
                    CreateWindowExW(
                        0,
                        class_name.as_ptr(),
                        class_name.as_ptr(),
                        WS_POPUP,
                        0,
                        0,
                        16,
                        16,
                        ptr::null_mut(),
                        ptr::null_mut(),
                        hinstance,
                        ptr::null(),
                    )
                };
                if hwnd.is_null() {
                    unsafe { UnregisterClassW(class_name.as_ptr(), hinstance) };
                    return Err(WindowError::Platform(
                        "CreateWindowExW failed for offscreen WGL context".to_string(),
                    ));
                }

                let hdc = unsafe { GetDC(hwnd) };
                if hdc.is_null() {
                    unsafe {
                        DestroyWindow(hwnd);
                        UnregisterClassW(class_name.as_ptr(), hinstance);
                    }
                    return Err(WindowError::Platform(
                        "GetDC failed for offscreen WGL context".to_string(),
                    ));
                }

                let pfd = PIXELFORMATDESCRIPTOR {
                    nSize: std::mem::size_of::<PIXELFORMATDESCRIPTOR>() as u16,
                    nVersion: 1,
                    dwFlags: PFD_DRAW_TO_WINDOW | PFD_SUPPORT_OPENGL | PFD_DOUBLEBUFFER,
                    iPixelType: PFD_TYPE_RGBA,
                    cColorBits: 32,
                    cRedBits: 0,
                    cRedShift: 0,
                    cGreenBits: 0,
                    cGreenShift: 0,
                    cBlueBits: 0,
                    cBlueShift: 0,
                    cAlphaBits: 8,
                    cAlphaShift: 0,
                    cAccumBits: 0,
                    cAccumRedBits: 0,
                    cAccumGreenBits: 0,
                    cAccumBlueBits: 0,
                    cAccumAlphaBits: 0,
                    cDepthBits: 24,
                    cStencilBits: 8,
                    cAuxBuffers: 0,
                    iLayerType: PFD_MAIN_PLANE as u8,
                    bReserved: 0,
                    dwLayerMask: 0,
                    dwVisibleMask: 0,
                    dwDamageMask: 0,
                };
                let pf = unsafe { ChoosePixelFormat(hdc, &pfd) };
                if pf == 0 || unsafe { SetPixelFormat(hdc, pf, &pfd) } == 0 {
                    unsafe {
                        ReleaseDC(hwnd, hdc);
                        DestroyWindow(hwnd);
                        UnregisterClassW(class_name.as_ptr(), hinstance);
                    }
                    return Err(WindowError::Platform(
                        "ChoosePixelFormat/SetPixelFormat failed for WGL".to_string(),
                    ));
                }

                let hglrc = unsafe { wglCreateContext(hdc) };
                if hglrc.is_null() {
                    unsafe {
                        ReleaseDC(hwnd, hdc);
                        DestroyWindow(hwnd);
                        UnregisterClassW(class_name.as_ptr(), hinstance);
                    }
                    return Err(WindowError::Platform("wglCreateContext failed".to_string()));
                }

                if unsafe { wglMakeCurrent(hdc, hglrc) } == 0 {
                    unsafe {
                        wglDeleteContext(hglrc);
                        ReleaseDC(hwnd, hdc);
                        DestroyWindow(hwnd);
                        UnregisterClassW(class_name.as_ptr(), hinstance);
                    }
                    return Err(WindowError::Platform("wglMakeCurrent failed".to_string()));
                }

                let opengl32 = unsafe { LoadLibraryA(c"opengl32.dll".as_ptr().cast()) };
                Ok(Self {
                    class_name,
                    hinstance,
                    hwnd,
                    hdc,
                    hglrc,
                    opengl32,
                })
            }

            pub fn make_current(&self) -> Result<(), WindowError> {
                // Rebinding the same WGL pair can flush the driver. Check both
                // handles, as another renderer may have run on this thread.
                if unsafe { wglGetCurrentContext() == self.hglrc && wglGetCurrentDC() == self.hdc }
                {
                    return Ok(());
                }
                if unsafe { wglMakeCurrent(self.hdc, self.hglrc) } == 0 {
                    return Err(WindowError::Platform("wglMakeCurrent failed".to_string()));
                }
                Ok(())
            }

            pub fn get_proc_address(&self, name: &str) -> Result<*const c_void, WindowError> {
                let cname = CString::new(name)
                    .map_err(|_| WindowError::Platform(format!("invalid GL proc '{name}'")))?;
                let p = unsafe { wglGetProcAddress(cname.as_ptr().cast()) };
                let addr = p.map(|f| f as usize).unwrap_or(0);
                // wglGetProcAddress returns 0, 1, 2, 3, or -1 for OpenGL 1.1 core functions
                // exported directly from opengl32.dll.
                if addr > 3 && addr != usize::MAX {
                    return Ok(addr as *const c_void);
                }
                if !self.opengl32.is_null() {
                    let sym = unsafe { GetProcAddress(self.opengl32, cname.as_ptr().cast()) };
                    if let Some(f) = sym {
                        return Ok(f as *const c_void);
                    }
                }
                Err(WindowError::Platform(format!(
                    "OpenGL procedure '{name}' not found"
                )))
            }
        }

        impl Drop for OffscreenGlContext {
            fn drop(&mut self) {
                unsafe {
                    wglMakeCurrent(ptr::null_mut(), ptr::null_mut());
                    if !self.hglrc.is_null() {
                        wglDeleteContext(self.hglrc);
                    }
                    if !self.hdc.is_null() {
                        ReleaseDC(self.hwnd, self.hdc);
                    }
                    if !self.hwnd.is_null() {
                        DestroyWindow(self.hwnd);
                    }
                    UnregisterClassW(self.class_name.as_ptr(), self.hinstance);
                    if !self.opengl32.is_null() {
                        FreeLibrary(self.opengl32);
                    }
                }
            }
        }
    }

    #[cfg(target_os = "linux")]
    mod gl_ctx {
        use std::ffi::{c_void, CString};
        use std::os::raw::{c_char, c_int, c_uint};
        use std::ptr;

        use crate::renderer::WindowError;

        const EGL_DEFAULT_DISPLAY: *mut c_void = ptr::null_mut();
        const EGL_NO_DISPLAY: *mut c_void = ptr::null_mut();
        const EGL_NO_CONTEXT: *mut c_void = ptr::null_mut();
        const EGL_NO_SURFACE: *mut c_void = ptr::null_mut();
        const EGL_NONE: c_int = 0x3038;
        const EGL_SURFACE_TYPE: c_int = 0x3033;
        const EGL_PBUFFER_BIT: c_int = 0x0001;
        const EGL_RENDERABLE_TYPE: c_int = 0x3040;
        const EGL_OPENGL_BIT: c_int = 0x0008;
        const EGL_RED_SIZE: c_int = 0x3024;
        const EGL_GREEN_SIZE: c_int = 0x3023;
        const EGL_BLUE_SIZE: c_int = 0x3022;
        const EGL_ALPHA_SIZE: c_int = 0x3021;
        const EGL_DEPTH_SIZE: c_int = 0x3025;
        const EGL_STENCIL_SIZE: c_int = 0x3026;
        const EGL_WIDTH: c_int = 0x3057;
        const EGL_HEIGHT: c_int = 0x3056;
        const EGL_OPENGL_API: c_uint = 0x30A2;

        type EglGetDisplayFn = unsafe extern "C" fn(*mut c_void) -> *mut c_void;
        type EglInitializeFn = unsafe extern "C" fn(*mut c_void, *mut c_int, *mut c_int) -> c_uint;
        type EglBindApiFn = unsafe extern "C" fn(c_uint) -> c_uint;
        type EglChooseConfigFn = unsafe extern "C" fn(
            *mut c_void,
            *const c_int,
            *mut *mut c_void,
            c_int,
            *mut c_int,
        ) -> c_uint;
        type EglCreatePbufferSurfaceFn =
            unsafe extern "C" fn(*mut c_void, *mut c_void, *const c_int) -> *mut c_void;
        type EglCreateContextFn = unsafe extern "C" fn(
            *mut c_void,
            *mut c_void,
            *mut c_void,
            *const c_int,
        ) -> *mut c_void;
        type EglMakeCurrentFn =
            unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void, *mut c_void) -> c_uint;
        type EglDestroySurfaceFn = unsafe extern "C" fn(*mut c_void, *mut c_void) -> c_uint;
        type EglDestroyContextFn = unsafe extern "C" fn(*mut c_void, *mut c_void) -> c_uint;
        type EglTerminateFn = unsafe extern "C" fn(*mut c_void) -> c_uint;
        type EglGetProcAddressFn = unsafe extern "C" fn(*const c_char) -> *const c_void;

        unsafe fn dlsym_req(lib: *mut c_void, name: &str) -> Result<*mut c_void, WindowError> {
            let cname = CString::new(name)
                .map_err(|_| WindowError::Platform(format!("invalid symbol '{name}'")))?;
            let p = libc::dlsym(lib, cname.as_ptr());
            if p.is_null() {
                return Err(WindowError::Platform(format!("missing symbol '{name}'")));
            }
            Ok(p)
        }

        pub struct OffscreenGlContext {
            lib_egl: *mut c_void,
            lib_gl: *mut c_void,
            display: *mut c_void,
            surface: *mut c_void,
            context: *mut c_void,
            make_current_fn: EglMakeCurrentFn,
            destroy_surface_fn: EglDestroySurfaceFn,
            destroy_context_fn: EglDestroyContextFn,
            terminate_fn: EglTerminateFn,
            get_proc_address_fn: EglGetProcAddressFn,
        }

        impl OffscreenGlContext {
            pub fn new() -> Result<Self, WindowError> {
                unsafe {
                    let lib_egl =
                        libc::dlopen(c"libEGL.so.1".as_ptr(), libc::RTLD_LAZY | libc::RTLD_LOCAL);
                    if lib_egl.is_null() {
                        return Err(WindowError::Platform(
                            "failed to dlopen libEGL.so.1 for offscreen Live2D context".to_string(),
                        ));
                    }
                    let lib_gl =
                        libc::dlopen(c"libGL.so.1".as_ptr(), libc::RTLD_LAZY | libc::RTLD_LOCAL);

                    let get_display = std::mem::transmute::<*mut c_void, EglGetDisplayFn>(
                        dlsym_req(lib_egl, "eglGetDisplay")?,
                    );
                    let initialize = std::mem::transmute::<*mut c_void, EglInitializeFn>(
                        dlsym_req(lib_egl, "eglInitialize")?,
                    );
                    let bind_api = std::mem::transmute::<*mut c_void, EglBindApiFn>(dlsym_req(
                        lib_egl,
                        "eglBindAPI",
                    )?);
                    let choose_config = std::mem::transmute::<*mut c_void, EglChooseConfigFn>(
                        dlsym_req(lib_egl, "eglChooseConfig")?,
                    );
                    let create_pbuffer =
                        std::mem::transmute::<*mut c_void, EglCreatePbufferSurfaceFn>(dlsym_req(
                            lib_egl,
                            "eglCreatePbufferSurface",
                        )?);
                    let create_ctx = std::mem::transmute::<*mut c_void, EglCreateContextFn>(
                        dlsym_req(lib_egl, "eglCreateContext")?,
                    );
                    let make_current_fn = std::mem::transmute::<*mut c_void, EglMakeCurrentFn>(
                        dlsym_req(lib_egl, "eglMakeCurrent")?,
                    );
                    let destroy_surface_fn = std::mem::transmute::<*mut c_void, EglDestroySurfaceFn>(
                        dlsym_req(lib_egl, "eglDestroySurface")?,
                    );
                    let destroy_context_fn = std::mem::transmute::<*mut c_void, EglDestroyContextFn>(
                        dlsym_req(lib_egl, "eglDestroyContext")?,
                    );
                    let terminate_fn = std::mem::transmute::<*mut c_void, EglTerminateFn>(
                        dlsym_req(lib_egl, "eglTerminate")?,
                    );
                    let get_proc_address_fn = std::mem::transmute::<*mut c_void, EglGetProcAddressFn>(
                        dlsym_req(lib_egl, "eglGetProcAddress")?,
                    );

                    let display = get_display(EGL_DEFAULT_DISPLAY);
                    if display == EGL_NO_DISPLAY {
                        libc::dlclose(lib_egl);
                        if !lib_gl.is_null() {
                            libc::dlclose(lib_gl);
                        }
                        return Err(WindowError::Platform("eglGetDisplay failed".to_string()));
                    }
                    let mut major = 0;
                    let mut minor = 0;
                    if initialize(display, &mut major, &mut minor) == 0
                        || bind_api(EGL_OPENGL_API) == 0
                    {
                        terminate_fn(display);
                        libc::dlclose(lib_egl);
                        if !lib_gl.is_null() {
                            libc::dlclose(lib_gl);
                        }
                        return Err(WindowError::Platform(
                            "eglInitialize/eglBindAPI(EGL_OPENGL_API) failed".to_string(),
                        ));
                    }

                    let cfg_attribs = [
                        EGL_SURFACE_TYPE,
                        EGL_PBUFFER_BIT,
                        EGL_RENDERABLE_TYPE,
                        EGL_OPENGL_BIT,
                        EGL_RED_SIZE,
                        8,
                        EGL_GREEN_SIZE,
                        8,
                        EGL_BLUE_SIZE,
                        8,
                        EGL_ALPHA_SIZE,
                        8,
                        EGL_DEPTH_SIZE,
                        24,
                        EGL_STENCIL_SIZE,
                        8,
                        EGL_NONE,
                    ];
                    let mut config = ptr::null_mut();
                    let mut num_cfg = 0;
                    if choose_config(display, cfg_attribs.as_ptr(), &mut config, 1, &mut num_cfg)
                        == 0
                        || num_cfg < 1
                    {
                        terminate_fn(display);
                        libc::dlclose(lib_egl);
                        if !lib_gl.is_null() {
                            libc::dlclose(lib_gl);
                        }
                        return Err(WindowError::Platform("eglChooseConfig failed".to_string()));
                    }

                    let pbuf_attribs = [EGL_WIDTH, 16, EGL_HEIGHT, 16, EGL_NONE];
                    let surface = create_pbuffer(display, config, pbuf_attribs.as_ptr());
                    let context = create_ctx(display, config, EGL_NO_CONTEXT, ptr::null());
                    if surface == EGL_NO_SURFACE
                        || context == EGL_NO_CONTEXT
                        || make_current_fn(display, surface, surface, context) == 0
                    {
                        if context != EGL_NO_CONTEXT {
                            destroy_context_fn(display, context);
                        }
                        if surface != EGL_NO_SURFACE {
                            destroy_surface_fn(display, surface);
                        }
                        terminate_fn(display);
                        libc::dlclose(lib_egl);
                        if !lib_gl.is_null() {
                            libc::dlclose(lib_gl);
                        }
                        return Err(WindowError::Platform(
                            "EGL offscreen context/surface creation failed".to_string(),
                        ));
                    }

                    Ok(Self {
                        lib_egl,
                        lib_gl,
                        display,
                        surface,
                        context,
                        make_current_fn,
                        destroy_surface_fn,
                        destroy_context_fn,
                        terminate_fn,
                        get_proc_address_fn,
                    })
                }
            }

            pub fn make_current(&self) -> Result<(), WindowError> {
                if unsafe {
                    (self.make_current_fn)(self.display, self.surface, self.surface, self.context)
                } == 0
                {
                    return Err(WindowError::Platform("eglMakeCurrent failed".to_string()));
                }
                Ok(())
            }

            pub fn get_proc_address(&self, name: &str) -> Result<*const c_void, WindowError> {
                let cname = CString::new(name)
                    .map_err(|_| WindowError::Platform(format!("invalid GL proc '{name}'")))?;
                let p = unsafe { (self.get_proc_address_fn)(cname.as_ptr()) };
                if !p.is_null() {
                    return Ok(p);
                }
                if !self.lib_gl.is_null() {
                    let sym = unsafe { libc::dlsym(self.lib_gl, cname.as_ptr()) };
                    if !sym.is_null() {
                        return Ok(sym.cast_const());
                    }
                }
                Err(WindowError::Platform(format!(
                    "OpenGL procedure '{name}' not found"
                )))
            }
        }

        impl Drop for OffscreenGlContext {
            fn drop(&mut self) {
                unsafe {
                    (self.make_current_fn)(
                        self.display,
                        EGL_NO_SURFACE,
                        EGL_NO_SURFACE,
                        EGL_NO_CONTEXT,
                    );
                    if self.context != EGL_NO_CONTEXT {
                        (self.destroy_context_fn)(self.display, self.context);
                    }
                    if self.surface != EGL_NO_SURFACE {
                        (self.destroy_surface_fn)(self.display, self.surface);
                    }
                    if self.display != EGL_NO_DISPLAY {
                        (self.terminate_fn)(self.display);
                    }
                    if !self.lib_gl.is_null() {
                        libc::dlclose(self.lib_gl);
                    }
                    if !self.lib_egl.is_null() {
                        libc::dlclose(self.lib_egl);
                    }
                }
            }
        }
    }

    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    mod gl_ctx {
        use crate::renderer::WindowError;
        use std::ffi::c_void;

        pub struct OffscreenGlContext;
        impl OffscreenGlContext {
            pub fn new() -> Result<Self, WindowError> {
                Err(WindowError::Platform(
                    "offscreen Live2D OpenGL context is only implemented on Windows and Linux"
                        .to_string(),
                ))
            }
            pub fn make_current(&self) -> Result<(), WindowError> {
                Ok(())
            }
            pub fn get_proc_address(&self, name: &str) -> Result<*const c_void, WindowError> {
                Err(WindowError::Platform(format!(
                    "unsupported platform ({name})"
                )))
            }
        }
    }

    use gl_ctx::OffscreenGlContext;

    impl GlFns {
        fn load(ctx: &OffscreenGlContext) -> Result<Self, WindowError> {
            macro_rules! load {
                ($name:literal, $ty:ty) => {
                    unsafe {
                        std::mem::transmute::<*const c_void, $ty>(ctx.get_proc_address($name)?)
                    }
                };
            }
            Ok(Self {
                gen_framebuffers: load!("glGenFramebuffers", GlGenFramebuffersFn),
                delete_framebuffers: load!("glDeleteFramebuffers", GlDeleteFramebuffersFn),
                bind_framebuffer: load!("glBindFramebuffer", GlBindFramebufferFn),
                framebuffer_texture_2d: load!("glFramebufferTexture2D", GlFramebufferTexture2dFn),
                check_framebuffer_status: load!(
                    "glCheckFramebufferStatus",
                    GlCheckFramebufferStatusFn
                ),
                gen_renderbuffers: load!("glGenRenderbuffers", GlGenRenderbuffersFn),
                delete_renderbuffers: load!("glDeleteRenderbuffers", GlDeleteRenderbuffersFn),
                bind_renderbuffer: load!("glBindRenderbuffer", GlBindRenderbufferFn),
                renderbuffer_storage: load!("glRenderbufferStorage", GlRenderbufferStorageFn),
                framebuffer_renderbuffer: load!(
                    "glFramebufferRenderbuffer",
                    GlFramebufferRenderbufferFn
                ),
                gen_textures: load!("glGenTextures", GlGenTexturesFn),
                delete_textures: load!("glDeleteTextures", GlDeleteTexturesFn),
                bind_texture: load!("glBindTexture", GlBindTextureFn),
                tex_image_2d: load!("glTexImage2D", GlTexImage2dFn),
                tex_parameteri: load!("glTexParameteri", GlTexParameteriFn),
                viewport: load!("glViewport", GlViewportFn),
                clear_color: load!("glClearColor", GlClearColorFn),
                clear: load!("glClear", GlClearFn),
                finish: load!("glFinish", GlFinishFn),
                get_error: load!("glGetError", GlGetErrorFn),
                read_pixels: load!("glReadPixels", GlReadPixelsFn),
            })
        }
    }

    struct OffscreenFbo {
        fbo: u32,
        color_tex: u32,
        depth_stencil_rbo: u32,
        width: u32,
        height: u32,
        delete_framebuffers: GlDeleteFramebuffersFn,
        delete_textures: GlDeleteTexturesFn,
        delete_renderbuffers: GlDeleteRenderbuffersFn,
    }

    impl OffscreenFbo {
        fn new(gl: &GlFns, width: u32, height: u32) -> Result<Self, WindowError> {
            // Bound both driver allocations and the CPU readback/copy buffers.
            if width == 0
                || height == 0
                || width > 16384
                || height > 16384
                || u64::from(width) * u64::from(height) > 16 * 1024 * 1024
            {
                return Err(WindowError::Platform(
                    "invalid Live2D render surface size".into(),
                ));
            }
            let mut color_tex = 0u32;
            let mut depth_stencil_rbo = 0u32;
            let mut fbo = 0u32;
            unsafe {
                (gl.gen_textures)(1, &mut color_tex);
                (gl.bind_texture)(GL_TEXTURE_2D, color_tex);
                (gl.tex_image_2d)(
                    GL_TEXTURE_2D,
                    0,
                    GL_RGBA8,
                    width as i32,
                    height as i32,
                    0,
                    GL_RGBA,
                    GL_UNSIGNED_BYTE,
                    ptr::null(),
                );
                (gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
                (gl.tex_parameteri)(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);

                (gl.gen_renderbuffers)(1, &mut depth_stencil_rbo);
                (gl.bind_renderbuffer)(GL_RENDERBUFFER, depth_stencil_rbo);
                (gl.renderbuffer_storage)(
                    GL_RENDERBUFFER,
                    GL_DEPTH24_STENCIL8,
                    width as i32,
                    height as i32,
                );

                (gl.gen_framebuffers)(1, &mut fbo);
                (gl.bind_framebuffer)(GL_FRAMEBUFFER, fbo);
                (gl.framebuffer_texture_2d)(
                    GL_FRAMEBUFFER,
                    GL_COLOR_ATTACHMENT0,
                    GL_TEXTURE_2D,
                    color_tex,
                    0,
                );
                (gl.framebuffer_renderbuffer)(
                    GL_FRAMEBUFFER,
                    GL_DEPTH_STENCIL_ATTACHMENT,
                    GL_RENDERBUFFER,
                    depth_stencil_rbo,
                );

                let status = (gl.check_framebuffer_status)(GL_FRAMEBUFFER);
                if status != GL_FRAMEBUFFER_COMPLETE
                    || fbo == 0
                    || color_tex == 0
                    || depth_stencil_rbo == 0
                    || (gl.get_error)() != 0
                {
                    (gl.delete_framebuffers)(1, &fbo);
                    (gl.delete_renderbuffers)(1, &depth_stencil_rbo);
                    (gl.delete_textures)(1, &color_tex);
                    return Err(WindowError::Platform(format!(
                        "offscreen Live2D FBO incomplete: 0x{status:X}"
                    )));
                }
            }
            Ok(Self {
                fbo,
                color_tex,
                depth_stencil_rbo,
                width,
                height,
                delete_framebuffers: gl.delete_framebuffers,
                delete_textures: gl.delete_textures,
                delete_renderbuffers: gl.delete_renderbuffers,
            })
        }
    }

    impl Drop for OffscreenFbo {
        fn drop(&mut self) {
            unsafe {
                if self.fbo != 0 {
                    (self.delete_framebuffers)(1, &self.fbo);
                }
                if self.depth_stencil_rbo != 0 {
                    (self.delete_renderbuffers)(1, &self.depth_stencil_rbo);
                }
                if self.color_tex != 0 {
                    (self.delete_textures)(1, &self.color_tex);
                }
            }
        }
    }

    /// Complete offscreen Live2D session owning model, FBO, GL context, and Cubism runtime
    /// in teardown order: model, FBO, Cubism static renderer, GL context.
    pub struct Live2dSession {
        // IMPORTANT: Do not reorder these 4 fields! Rust drops struct fields top-to-bottom.
        model: Live2dModel,
        fbo: OffscreenFbo,
        _runtime: Live2dRuntime,
        gl_ctx: OffscreenGlContext,

        gl: GlFns,
        model_path: PathBuf,
        canvas_pixels: (f32, f32),
        sizing_extent: (f32, f32),
        target_fps: u32,
        viewport_scale: f32,
        viewport_offset: (f32, f32),
        gl_readback: Vec<u8>,
        frame: PremultipliedFrame,
        viewport: crate::viewport::Viewport,
        first_frame_bgra: Option<Vec<u8>>,
        gaze: GazeTracker,
        active_motion: Option<String>,
        active_expression: Option<String>,

        frames_rendered: u64,
        total_render_ms: f64,
        max_rgb_exceeding_alpha: u64,
        max_animated_pixel_diff: usize,
        session_started_at: Instant,
    }

    impl Drop for Live2dSession {
        fn drop(&mut self) {
            // Model/FBO deletion and Cubism's final StaticRelease all need
            // their owning GL context. Its field must be the last to drop.
            let _ = self.gl_ctx.make_current();
        }
    }

    impl Live2dSession {
        #[allow(clippy::too_many_arguments)]
        pub fn new(
            model_path: &Path,
            scale: f32,
            explicit_width: Option<u32>,
            explicit_height: Option<u32>,
            target_fps: u32,
            initial_motion: Option<&str>,
            initial_expression: Option<&str>,
            need_straight_rgba: bool,
            work_area: Option<(u32, u32)>,
        ) -> Result<Self, WindowError> {
            // Reject malformed input before creating a context or calling the SDK.
            use std::io::Read;
            const MAX_DESCRIPTOR: u64 = 1024 * 1024;
            let mut bytes = Vec::new();
            if !model_path.is_file() {
                return Err(WindowError::Platform("Live2D model3.json not found".into()));
            }
            let file = std::fs::File::open(model_path)
                .map_err(|_| WindowError::Platform("Live2D descriptor unavailable".into()))?;
            if !file
                .metadata()
                .is_ok_and(|m| m.is_file() && m.len() <= MAX_DESCRIPTOR)
                || file
                    .take(MAX_DESCRIPTOR + 1)
                    .read_to_end(&mut bytes)
                    .is_err()
                || bytes.len() > MAX_DESCRIPTOR as usize
                || !super::valid_descriptor(&bytes)
            {
                return Err(WindowError::Platform("invalid Live2D model3.json".into()));
            }
            use meapet_config::boot;
            boot::mark("live2d.descriptor");
            let gl_ctx = OffscreenGlContext::new()?;
            let gl = GlFns::load(&gl_ctx)?;
            boot::mark("gl.context");
            let runtime = Live2dRuntime::init()
                .map_err(|e| WindowError::Platform(format!("Live2dRuntime::init: {e}")))?;
            runtime
                .gl_init()
                .map_err(|e| WindowError::Platform(format!("Live2dRuntime::gl_init: {e}")))?;

            boot::mark("cubism.init");
            extern "C" fn record(stage: *const std::ffi::c_char) {
                // The shim passes only fixed, NUL-terminated diagnostic labels.
                if let Ok(label) = unsafe { std::ffi::CStr::from_ptr(stage) }.to_str() {
                    meapet_config::boot::mark(label);
                }
            }
            let trace = boot::active();
            if trace {
                unsafe { meapet_live2d_sys::ffi::meapet_live2d_set_load_trace(Some(record)) };
            }
            let result = runtime.load_model(model_path);
            if trace {
                unsafe { meapet_live2d_sys::ffi::meapet_live2d_set_load_trace(None) };
            }
            let mut model = result
                .map_err(|e| WindowError::Platform(format!("Live2dRuntime::load_model: {e}")))?;
            boot::mark("live2d.loaded");

            let (cw, ch) = model
                .canvas_pixels()
                .map_err(|e| WindowError::Platform(format!("canvas_pixels: {e}")))?;
            let [left, bottom, right, top] = model
                .framing()
                .map_err(|e| WindowError::Platform(format!("model framing: {e}")))?;
            // Explicit canvas captures retain their requested aspect. Ordinary
            // desktop windows don't allocate space for unused canvas margins.
            let sizing_extent = if explicit_width.is_some() || explicit_height.is_some() {
                (cw, ch)
            } else {
                (right - left, top - bottom)
            };
            let (win_w, win_h) = super::fit_surface(
                compute_aspect_preserving_size(
                    sizing_extent.0,
                    sizing_extent.1,
                    scale,
                    explicit_width,
                    explicit_height,
                    DEFAULT_LIVE2D_LONG_EDGE,
                ),
                work_area,
            );

            let fbo = OffscreenFbo::new(&gl, win_w, win_h)?;
            boot::mark("live2d.target");
            model
                .resize(win_w, win_h)
                .map_err(|e| WindowError::Platform(format!("model.resize: {e}")))?;
            model
                .set_auto_blink(true)
                .map_err(|e| WindowError::Platform(format!("set_auto_blink: {e}")))?;
            model
                .set_auto_breath(true)
                .map_err(|e| WindowError::Platform(format!("set_auto_breath: {e}")))?;

            let mut active_motion = None;
            if let Some(spec) = initial_motion {
                let (group, index) = parse_motion_spec(spec);
                match model.start_motion(group, index, MotionPriority::Force) {
                    Ok(()) => active_motion = Some(spec.to_string()),
                    Err(err) => {
                        eprintln!("[pet-window] live2d initial motion '{spec}' skipped: {err}");
                    }
                }
            } else if model
                .start_motion("Idle", Some(0), MotionPriority::Idle)
                .is_ok()
            {
                active_motion = Some("Idle:0".to_string());
            }

            let mut active_expression = None;
            if let Some(expr) = initial_expression {
                match model.set_expression(expr) {
                    Ok(()) => active_expression = Some(expr.to_string()),
                    Err(err) => {
                        eprintln!("[pet-window] live2d expression '{expr}' skipped: {err}");
                    }
                }
            }

            let byte_len = (win_w as usize) * (win_h as usize) * 4;
            let frame = PremultipliedFrame {
                width: win_w,
                height: win_h,
                straight_rgba: if need_straight_rgba {
                    vec![0u8; byte_len]
                } else {
                    Vec::new()
                },
                premul_rgba: Vec::new(),
                premul_bgra: vec![0u8; byte_len],
            };

            Ok(Self {
                model,
                fbo,
                _runtime: runtime,
                gl_ctx,
                gl,
                model_path: model_path.to_path_buf(),
                canvas_pixels: (cw, ch),
                sizing_extent,
                target_fps: target_fps.clamp(1, 120),
                viewport_scale: 1.0,
                viewport_offset: (0.0, 0.0),
                gl_readback: vec![0u8; byte_len],
                frame,
                viewport: crate::viewport::Viewport::new((win_w, win_h), &Default::default()),
                first_frame_bgra: Some(Vec::new()),
                gaze: GazeTracker::default(),
                active_motion,
                active_expression,
                frames_rendered: 0,
                total_render_ms: 0.0,
                max_rgb_exceeding_alpha: 0,
                max_animated_pixel_diff: 0,
                session_started_at: Instant::now(),
            })
        }

        pub fn dimensions(&self) -> (u32, u32) {
            (self.frame().width, self.frame().height)
        }

        pub(crate) fn full_size(&self) -> (u32, u32) {
            (self.fbo.width, self.fbo.height)
        }

        /// Full-frame comparison is only for the animation smoke report.
        pub(crate) fn collect_animation_diff(&mut self, enabled: bool) {
            self.first_frame_bgra = enabled.then(Vec::new);
        }

        pub(crate) fn layout(&self) -> crate::viewport::Layout {
            self.viewport.layout
        }

        pub(crate) fn preview(&self) -> Result<String, String> {
            crate::viewport::preview(&self.frame)
        }

        pub(crate) fn configure_surface(
            &mut self,
            full_size: (u32, u32),
            viewport: &meapet_config::Live2dViewport,
        ) -> Result<(), WindowError> {
            let (w, h) = full_size;
            if self.full_size() != full_size {
                self.gl_ctx.make_current()?;
                // Allocate the replacement first. Keep the model, motion and
                // GL context alive across resizes, including while hidden.
                let next = OffscreenFbo::new(&self.gl, w, h)?;
                self.model
                    .resize(w, h)
                    .map_err(|e| WindowError::Platform(format!("model.resize: {e}")))?;
                self.fbo = next;
                let len = w as usize * h as usize * 4;
                self.gl_readback.resize(len, 0);
                self.frame.width = w;
                self.frame.height = h;
                self.frame.premul_bgra.resize(len, 0);
                if !self.frame.straight_rgba.is_empty() {
                    self.frame.straight_rgba.resize(len, 0);
                }
                if let Some(baseline) = &mut self.first_frame_bgra {
                    baseline.clear();
                }
            }
            self.viewport = crate::viewport::Viewport::new(full_size, viewport);
            Ok(())
        }

        pub fn canvas_pixels(&self) -> (f32, f32) {
            self.canvas_pixels
        }

        pub(crate) fn sizing_extent(&self) -> (f32, f32) {
            self.sizing_extent
        }

        pub fn frame(&self) -> &PremultipliedFrame {
            self.viewport.visible(&self.frame)
        }

        pub fn frames_rendered(&self) -> u64 {
            self.frames_rendered
        }

        pub fn active_motion(&self) -> Option<&str> {
            self.active_motion.as_deref()
        }

        pub fn active_expression(&self) -> Option<&str> {
            self.active_expression.as_deref()
        }

        pub fn set_viewport_tuning(&mut self, scale: f32, offset_x: f32, offset_y: f32) {
            if scale.is_finite() {
                self.viewport_scale = scale.clamp(0.3, 3.0);
            }
            if offset_x.is_finite() {
                self.viewport_offset.0 = offset_x.clamp(-1.0, 1.0);
            }
            if offset_y.is_finite() {
                self.viewport_offset.1 = offset_y.clamp(-1.0, 1.0);
            }
        }

        pub fn set_target_fps(&mut self, fps: u32) {
            self.target_fps = fps.clamp(1, 120);
        }

        /// Triggers an explicit Live2D motion group and optional index.
        pub fn trigger_motion(
            &mut self,
            group: &str,
            index: Option<i32>,
        ) -> Result<String, WindowError> {
            self.gl_ctx.make_current()?;
            self.model
                .start_motion(group, index, MotionPriority::Force)
                .map_err(|e| WindowError::Platform(format!("start_motion('{group}'): {e}")))?;
            let label = match index {
                Some(idx) if idx >= 0 => format!("{group}:{idx}"),
                _ => group.to_string(),
            };
            self.active_motion = Some(label.clone());
            Ok(label)
        }

        /// Applies a named Live2D expression.
        pub fn set_expression(&mut self, name: &str) -> Result<(), WindowError> {
            self.gl_ctx.make_current()?;
            if let Err(err) = self.model.set_expression(name) {
                // The original Mea model has motions, but no .exp3.json files.
                // Keep custom model expressions first, then map the legacy moods.
                match name {
                    "happy" | "curious" => {
                        self.trigger_motion("Idle", Some(0))?;
                    }
                    "angry" | "annoyed" => {
                        self.trigger_motion("Angry", Some(0))?;
                    }
                    "neutral" | "001" | "011" | "012" => {}
                    _ => {
                        return Err(WindowError::Platform(format!(
                            "set_expression('{name}'): {err}"
                        )))
                    }
                }
            }
            self.active_expression = Some(name.to_string());
            Ok(())
        }

        /// Triggers a Live2D motion corresponding to the clicked pet interaction zone.
        pub fn trigger_zone_motion(&mut self, zone: InteractionZone) {
            let group = match zone {
                InteractionZone::Upper => "Idle",
                InteractionZone::LowerLeft | InteractionZone::LowerRight => "Angry",
            };
            match self
                .model
                .start_motion(group, Some(0), MotionPriority::Force)
            {
                Ok(()) => {
                    self.active_motion = Some(format!("{group}:0"));
                    eprintln!(
                        "[pet-window] live2d motion triggered: {group}:0 (zone={})",
                        zone.as_str()
                    );
                }
                Err(err) => {
                    eprintln!("[pet-window] live2d motion '{group}:0' failed: {err}");
                }
            }
        }

        /// Steps simulation, updates gaze parameters, renders into the transparent RGBA8 FBO,
        /// and flips/swizzles into `self.frame`.
        pub fn render_frame(
            &mut self,
            dt_secs: f32,
            gaze_target: Option<(f32, f32)>,
        ) -> Result<(), WindowError> {
            let tick_start = Instant::now();
            self.gl_ctx.make_current()?;

            if let Some((tx, ty)) = gaze_target {
                let (gx, gy) = self.gaze.update(tx, ty, dt_secs);
                let _ = self.model.set_dragging(gx, gy);
                let _ = self.model.set_param("ParamAngleX", gx * 30.0, 0.75);
                let _ = self.model.set_param("ParamAngleY", gy * 30.0, 0.75);
                let _ = self.model.set_param("ParamAngleZ", gx * 10.0, 0.75);
                let _ = self.model.set_param("ParamEyeBallX", gx, 0.85);
                let _ = self.model.set_param("ParamEyeBallY", gy, 0.85);
                let _ = self.model.set_param("ParamBodyAngleX", gx * 10.0, 0.75);
                let _ = self.model.set_param("ParamBodyAngleZ", gx * 10.0, 0.75);
            }

            let w = self.fbo.width as i32;
            let h = self.fbo.height as i32;
            let vw = ((w as f32) * self.viewport_scale).round().max(1.0) as i32;
            let vh = ((h as f32) * self.viewport_scale).round().max(1.0) as i32;
            let vx = (((w - vw) as f32) * 0.5 + self.viewport_offset.0 * (w as f32)).round() as i32;
            let vy = (((h - vh) as f32) * 0.5 - self.viewport_offset.1 * (h as f32)).round() as i32;
            unsafe {
                (self.gl.bind_framebuffer)(GL_FRAMEBUFFER, self.fbo.fbo);
                (self.gl.viewport)(0, 0, w, h);
                (self.gl.clear_color)(0.0, 0.0, 0.0, 0.0);
                (self.gl.clear)(GL_COLOR_BUFFER_BIT | GL_DEPTH_BUFFER_BIT | GL_STENCIL_BUFFER_BIT);
                (self.gl.viewport)(vx, vy, vw, vh);
            }

            if self.frames_rendered == 0 {
                meapet_config::boot::mark("draw.begin");
            }
            self.model
                .update_and_draw(dt_secs)
                .map_err(|e| WindowError::Platform(format!("update_and_draw: {e}")))?;
            if self.frames_rendered == 0 {
                meapet_config::boot::mark("draw.submit");
            }

            unsafe {
                // Client-memory readback already waits for this frame. Keep
                // an occasional full drain on WGL: eliminating it entirely
                // retained extra driver memory in the idle measurements.
                // Only rendered frames count; this never wakes a hidden pet.
                if !cfg!(windows)
                    || self
                        .frames_rendered
                        .is_multiple_of(u64::from(self.target_fps.max(1)))
                {
                    (self.gl.finish)();
                }
                (self.gl.read_pixels)(
                    0,
                    0,
                    w,
                    h,
                    GL_RGBA,
                    GL_UNSIGNED_BYTE,
                    self.gl_readback.as_mut_ptr().cast::<c_void>(),
                );
                // Never publish an old or partially read frame on driver failure.
                let error = (self.gl.get_error)();
                if error != 0 {
                    return Err(WindowError::Platform(format!(
                        "Live2D render/readback failed (OpenGL 0x{error:X})"
                    )));
                }
            }

            if self.frames_rendered == 0 {
                meapet_config::boot::mark("draw.readback");
            }
            let straight_opt = if self.frame.straight_rgba.is_empty() {
                None
            } else {
                Some(self.frame.straight_rgba.as_mut_slice())
            };
            let violations = flip_and_swizzle_gl_rgba_to_premul_bgra(
                &self.gl_readback,
                self.fbo.width,
                self.fbo.height,
                &mut self.frame.premul_bgra,
                straight_opt,
            );
            self.max_rgb_exceeding_alpha = self.max_rgb_exceeding_alpha.max(violations);

            if let Some(baseline) = &mut self.first_frame_bgra {
                if baseline.is_empty() {
                    baseline.extend_from_slice(&self.frame.premul_bgra);
                } else {
                    let diff = count_differing_pixels(baseline, &self.frame.premul_bgra, 2);
                    self.max_animated_pixel_diff = self.max_animated_pixel_diff.max(diff);
                }
            }

            self.viewport.update(&self.frame);
            self.frames_rendered += 1;
            self.total_render_ms += tick_start.elapsed().as_secs_f64() * 1000.0;
            Ok(())
        }

        pub fn metrics_report(&self) -> Live2dMetricsReport {
            let elapsed_secs = self.session_started_at.elapsed().as_secs_f64().max(1e-6);
            let avg_frame_ms = if self.frames_rendered > 0 {
                self.total_render_ms / (self.frames_rendered as f64)
            } else {
                0.0
            };
            let measured_fps = (self.frames_rendered as f64) / elapsed_secs;
            let (cw, ch) = self.canvas_pixels;
            let canvas_aspect = if ch > 0.0 { cw / ch } else { 0.0 };
            let window_aspect = if self.fbo.height > 0 {
                (self.fbo.width as f32) / (self.fbo.height as f32)
            } else {
                0.0
            };
            Live2dMetricsReport {
                model_path: self.model_path.display().to_string(),
                canvas_pixels: [cw, ch],
                canvas_aspect_ratio: (canvas_aspect * 10_000.0).round() / 10_000.0,
                window_aspect_ratio: (window_aspect * 10_000.0).round() / 10_000.0,
                target_fps: self.target_fps,
                frames_rendered: self.frames_rendered,
                avg_frame_ms: (avg_frame_ms * 100.0).round() / 100.0,
                measured_fps: (measured_fps * 100.0).round() / 100.0,
                max_rgb_exceeding_alpha: self.max_rgb_exceeding_alpha,
                animated_pixel_diff_count: self.max_animated_pixel_diff,
                active_motion: self.active_motion.clone(),
                active_expression: self.active_expression.clone(),
            }
        }
    }
}

#[cfg(feature = "live2d")]
pub use runtime::Live2dSession;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_surface_uses_one_scale_on_portrait_landscape_and_small_displays() {
        assert_eq!(fit_surface((1200, 2400), Some((1366, 720))), (360, 720));
        assert_eq!(fit_surface((2400, 1200), Some((800, 1080))), (800, 400));
        assert_eq!(fit_surface((180, 300), Some((1366, 720))), (180, 300));
        assert_eq!(fit_surface((u32::MAX, 1), None), (4096, 1));
        assert_eq!(fit_surface((1000, 1000), Some((390, 730))), (390, 390));
        assert_eq!(fit_surface((1, 2000), Some((200, 40))), (1, 40));
    }

    #[test]
    fn descriptor_rejects_incomplete_foreign_data_before_native_load() {
        let valid = br#"{"FileReferences":{"Moc":"a.moc3","Textures":["a.png"]}}"#;
        assert!(valid_descriptor(valid));
        assert!(valid_descriptor(
            &[b"\xef\xbb\xbf".as_slice(), valid.as_slice()].concat()
        ));
        for invalid in [
            "{",
            "{}",
            r#"{"FileReferences":{"Moc":"x","Textures":[]}}"#,
            r#"{"FileReferences":{"Moc":"x","Textures":[null]}}"#,
            r#"{"FileReferences":{"Moc":"x","Textures":["a.png"],"Motions":{"Idle":[{}]}}}"#,
            r#"{"FileReferences":{"Moc":"x\u0000","Textures":["a.png"]}}"#,
        ] {
            assert!(!valid_descriptor(invalid.as_bytes()));
        }
    }

    #[test]
    fn aspect_preserving_size_matches_5000x7000_canvas_ratio() {
        // Default long edge 600 at scale 1.0 -> 429x600 (5:7 ratio)
        let (w, h) = compute_aspect_preserving_size(5000.0, 7000.0, 1.0, None, None, 600);
        assert_eq!((w, h), (429, 600));
        assert!(((w as f32 / h as f32) - (5.0 / 7.0)).abs() < 0.002);

        // Single-axis --height 700 -> exact 500x700
        assert_eq!(
            compute_aspect_preserving_size(5000.0, 7000.0, 1.0, None, Some(700), 600),
            (500, 700)
        );
        // Single-axis --width 250 -> exact 250x350
        assert_eq!(
            compute_aspect_preserving_size(5000.0, 7000.0, 1.0, Some(250), None, 600),
            (250, 350)
        );
        // Explicit both -> exact override
        assert_eq!(
            compute_aspect_preserving_size(5000.0, 7000.0, 1.0, Some(300), Some(400), 600),
            (300, 400)
        );
    }

    #[test]
    fn parse_motion_spec_handles_group_with_and_without_index() {
        assert_eq!(parse_motion_spec("Idle"), ("Idle", None));
        assert_eq!(parse_motion_spec("Idle:0"), ("Idle", Some(0)));
        assert_eq!(parse_motion_spec("Angry:2"), ("Angry", Some(2)));
        assert_eq!(parse_motion_spec("Custom:Group"), ("Custom:Group", None));
    }

    #[test]
    fn flip_and_swizzle_reverses_rows_checks_premul_and_swaps_rb() {
        // 2x2 GL bottom-up RGBA:
        // GL row 0 (bottom): [transparent(0,0,0,0), premul(100,50,25,200)]
        // GL row 1 (top):    [premul(255,128,64,255), violation(200,50,50,100)]
        let gl_rgba = [
            0, 0, 0, 0, 100, 50, 25, 200, // bottom row
            255, 128, 64, 255, 200, 50, 50, 100, // top row
        ];
        let mut bgra = [0u8; 16];
        let mut straight = [0u8; 16];
        let violations =
            flip_and_swizzle_gl_rgba_to_premul_bgra(&gl_rgba, 2, 2, &mut bgra, Some(&mut straight));
        assert_eq!(violations, 1);
        // Top row in top-down output comes from GL row 1
        assert_eq!(&bgra[0..4], &[64, 128, 255, 255]);
        assert_eq!(&bgra[4..8], &[50, 50, 100, 100]); // R clamped to A=100
                                                      // Bottom row in top-down output comes from GL row 0
        assert_eq!(&bgra[8..12], &[0, 0, 0, 0]);
        assert_eq!(&bgra[12..16], &[25, 50, 100, 200]);
        // Straight RGBA check
        assert_eq!(&straight[0..4], &[255, 128, 64, 255]);
        assert_eq!(&straight[8..12], &[0, 0, 0, 0]);
    }

    #[test]
    fn gaze_tracker_normalizes_and_converges_smoothly() {
        // Window at (100, 100), size 400x600 -> center (300, 400)
        let (nx, ny) = GazeTracker::normalize_screen_cursor(300, 400, 100, 100, 400, 600);
        assert!(nx.abs() < 1e-5 && ny.abs() < 1e-5);

        let (rx, ry) = GazeTracker::normalize_screen_cursor(900, -100, 100, 100, 400, 600);
        assert!((rx - 1.0).abs() < 1e-5);
        assert!((ry - 1.0).abs() < 1e-5); // cursor far above window => clamped to +1.0

        let mut tracker = GazeTracker::default();
        let (x1, y1) = tracker.update(1.0, -0.5, 0.016);
        assert!(x1 > 0.0 && x1 < 1.0);
        assert!(y1 < 0.0 && y1 > -0.5);
        let (mut x, mut y) = (x1, y1);
        for _ in 0..60 {
            (x, y) = tracker.update(1.0, -0.5, 0.016);
        }
        assert!((x - 1.0).abs() < 0.01);
        assert!((y - (-0.5)).abs() < 0.01);
    }

    #[test]
    fn count_differing_pixels_detects_real_animation_deltas() {
        let a = [0, 0, 0, 0, 100, 100, 100, 255];
        let b = [0, 0, 0, 0, 101, 100, 100, 255];
        let c = [0, 0, 0, 0, 110, 100, 100, 255];
        assert_eq!(count_differing_pixels(&a, &b, 2), 0);
        assert_eq!(count_differing_pixels(&a, &c, 2), 1);
    }
}
