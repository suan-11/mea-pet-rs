#![cfg(all(feature = "cubism", target_os = "windows"))]

//! Real Win32 WGL offscreen FBO integration test for `meapet-live2d-sys`.
//!
//! No-model gate: real hidden WGL context, Cubism initialization, FBO pixel
//! roundtrip, teardown and fresh context. Does not look for any artwork.
//! The separate opt-in test accepts a model the caller is authorized to use.

use std::ffi::{c_void, CString};
use std::path::Path;
use std::ptr;

use meapet_live2d_sys::Live2dRuntime;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{GetDC, ReleaseDC, HDC};
use windows_sys::Win32::Graphics::OpenGL::{
    glClear, glClearColor, glFinish, glGetError, glReadPixels, glViewport, wglCreateContext,
    wglDeleteContext, wglGetProcAddress, wglMakeCurrent, ChoosePixelFormat, SetPixelFormat,
    GL_COLOR_BUFFER_BIT, GL_DEPTH_BUFFER_BIT, GL_RGBA, GL_UNSIGNED_BYTE, HGLRC, PFD_DOUBLEBUFFER,
    PFD_DRAW_TO_WINDOW, PFD_MAIN_PLANE, PFD_SUPPORT_OPENGL, PFD_TYPE_RGBA, PIXELFORMATDESCRIPTOR,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassW, UnregisterClassW, WNDCLASSW,
    WS_OVERLAPPEDWINDOW,
};

const GL_FRAMEBUFFER: u32 = 0x8D40;
const GL_COLOR_ATTACHMENT0: u32 = 0x8CE0;
const GL_FRAMEBUFFER_COMPLETE: u32 = 0x8CD5;
const GL_TEXTURE_2D: u32 = 0x0DE1;
const GL_TEXTURE_MIN_FILTER: u32 = 0x2801;
const GL_TEXTURE_MAG_FILTER: u32 = 0x2800;
const GL_LINEAR: i32 = 0x2601;

type GlGenFramebuffersFn = unsafe extern "system" fn(i32, *mut u32);
type GlDeleteFramebuffersFn = unsafe extern "system" fn(i32, *const u32);
type GlBindFramebufferFn = unsafe extern "system" fn(u32, u32);
type GlFramebufferTexture2dFn = unsafe extern "system" fn(u32, u32, u32, u32, i32);
type GlCheckFramebufferStatusFn = unsafe extern "system" fn(u32) -> u32;

extern "system" {
    fn glGenTextures(n: i32, textures: *mut u32);
    fn glDeleteTextures(n: i32, textures: *const u32);
    fn glBindTexture(target: u32, texture: u32);
    fn glTexImage2D(
        target: u32,
        level: i32,
        internalformat: i32,
        width: i32,
        height: i32,
        border: i32,
        format: u32,
        ty: u32,
        pixels: *const c_void,
    );
    fn glTexParameteri(target: u32, pname: u32, param: i32);
}

unsafe extern "system" fn dummy_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

fn load_gl_proc(name: &str) -> *const c_void {
    let c = CString::new(name).unwrap();
    let p = unsafe { wglGetProcAddress(c.as_ptr().cast()) };
    let ptr = p.map(|f| f as *const c_void).unwrap_or(ptr::null());
    let address = ptr as usize;
    assert!(
        address > 3 && address != usize::MAX,
        "missing WGL procedure {name}"
    );
    ptr
}

struct OffscreenWglContext {
    class_name: Vec<u16>,
    hinstance: *mut c_void,
    hwnd: HWND,
    hdc: HDC,
    hglrc: HGLRC,
}

impl OffscreenWglContext {
    fn new(width: i32, height: i32) -> Self {
        let class_name: Vec<u16> = "MeapetLive2dTestWgl\0".encode_utf16().collect();
        let hinstance = unsafe { GetModuleHandleW(ptr::null()) };
        let wc = WNDCLASSW {
            style: 0,
            lpfnWndProc: Some(dummy_wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinstance,
            hIcon: ptr::null_mut(),
            hCursor: ptr::null_mut(),
            hbrBackground: ptr::null_mut(),
            lpszMenuName: ptr::null(),
            lpszClassName: class_name.as_ptr(),
        };
        unsafe { RegisterClassW(&wc) };

        let hwnd = unsafe {
            CreateWindowExW(
                0,
                class_name.as_ptr(),
                class_name.as_ptr(),
                WS_OVERLAPPEDWINDOW,
                0,
                0,
                width,
                height,
                ptr::null_mut(),
                ptr::null_mut(),
                hinstance,
                ptr::null(),
            )
        };
        assert!(!hwnd.is_null(), "CreateWindowExW failed");

        let hdc = unsafe { GetDC(hwnd) };
        assert!(!hdc.is_null(), "GetDC failed");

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
        assert!(pf != 0, "ChoosePixelFormat failed");
        let ok = unsafe { SetPixelFormat(hdc, pf, &pfd) };
        assert!(ok != 0, "SetPixelFormat failed");

        let hglrc = unsafe { wglCreateContext(hdc) };
        assert!(!hglrc.is_null(), "wglCreateContext failed");
        let made_current = unsafe { wglMakeCurrent(hdc, hglrc) };
        assert!(made_current != 0, "wglMakeCurrent failed");

        Self {
            class_name,
            hinstance,
            hwnd,
            hdc,
            hglrc,
        }
    }
}

impl Drop for OffscreenWglContext {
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
        }
    }
}

static GL_TEST: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
fn offscreen_wgl_initializes_without_model() {
    let _guard = GL_TEST.lock().unwrap_or_else(|e| e.into_inner());
    for _ in 0..2 {
        exercise_fbo(None);
    }
    println!("Cubism WGL and FBO readback OK (two complete lifetimes, no model)");
}

#[test]
#[ignore = "requires an authorized local model in MEAPET_LIVE2D_MODEL_PATH"]
fn offscreen_fbo_renders_authorized_model() {
    let _guard = GL_TEST.lock().unwrap_or_else(|e| e.into_inner());
    let file = std::env::var_os("MEAPET_LIVE2D_MODEL_PATH")
        .expect("explicitly set MEAPET_LIVE2D_MODEL_PATH for this test");
    let path = Path::new(&file);
    assert!(path.is_file(), "authorized model descriptor unavailable");
    exercise_fbo(Some(path));
}

fn exercise_fbo(model_path: Option<&Path>) {
    const W: u32 = 500;
    const H: u32 = 700;
    let _gl_ctx = OffscreenWglContext::new(W as i32, H as i32);

    let gl_gen_framebuffers: GlGenFramebuffersFn =
        unsafe { std::mem::transmute(load_gl_proc("glGenFramebuffers")) };
    let gl_delete_framebuffers: GlDeleteFramebuffersFn =
        unsafe { std::mem::transmute(load_gl_proc("glDeleteFramebuffers")) };
    let gl_bind_framebuffer: GlBindFramebufferFn =
        unsafe { std::mem::transmute(load_gl_proc("glBindFramebuffer")) };
    let gl_framebuffer_texture_2d: GlFramebufferTexture2dFn =
        unsafe { std::mem::transmute(load_gl_proc("glFramebufferTexture2D")) };
    let gl_check_framebuffer_status: GlCheckFramebufferStatusFn =
        unsafe { std::mem::transmute(load_gl_proc("glCheckFramebufferStatus")) };

    let mut fbo = 0u32;
    let mut color_tex = 0u32;
    unsafe {
        glGenTextures(1, &mut color_tex);
        glBindTexture(GL_TEXTURE_2D, color_tex);
        glTexImage2D(
            GL_TEXTURE_2D,
            0,
            GL_RGBA as i32,
            W as i32,
            H as i32,
            0,
            GL_RGBA,
            GL_UNSIGNED_BYTE,
            ptr::null(),
        );
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);

        gl_gen_framebuffers(1, &mut fbo);
        assert!(
            color_tex != 0 && fbo != 0,
            "failed to allocate offscreen target"
        );
        gl_bind_framebuffer(GL_FRAMEBUFFER, fbo);
        gl_framebuffer_texture_2d(
            GL_FRAMEBUFFER,
            GL_COLOR_ATTACHMENT0,
            GL_TEXTURE_2D,
            color_tex,
            0,
        );
        let status = gl_check_framebuffer_status(GL_FRAMEBUFFER);
        assert_eq!(
            status, GL_FRAMEBUFFER_COMPLETE,
            "FBO incomplete: 0x{status:x}"
        );
    }

    let runtime = Live2dRuntime::init().expect("Live2dRuntime::init");
    runtime.gl_init().expect("Live2dRuntime::gl_init");

    assert!(
        runtime.load_model("").is_err(),
        "an empty path must fail cleanly"
    );
    let mut probe = [0u8; 4];
    unsafe {
        gl_bind_framebuffer(GL_FRAMEBUFFER, fbo);
        glClearColor(0.0, 1.0, 0.0, 1.0);
        glClear(GL_COLOR_BUFFER_BIT);
        glReadPixels(
            0,
            0,
            1,
            1,
            GL_RGBA,
            GL_UNSIGNED_BYTE,
            probe.as_mut_ptr().cast(),
        );
        assert_eq!(glGetError(), 0, "FBO readback failed");
    }
    assert_eq!(probe, [0, 255, 0, 255]);

    if let Some(path) = model_path {
        let mut model = runtime.load_model(path).expect("load authorized model");
        let (cw, ch) = model.canvas_pixels().expect("canvas_pixels");
        let bounds = model.framing().expect("unclipped model bounds");
        assert!(cw.is_finite() && cw > 0.0 && ch.is_finite() && ch > 0.0);
        model.set_auto_blink(true).expect("set_auto_blink");
        model.set_auto_breath(true).expect("set_auto_breath");
        // Change the viewport rather than assuming a particular motion group,
        // face parameter, canvas size, opaque center or active animation.
        let mut draw = |width: u32, height: u32| {
            model.resize(width, height).expect("resize");
            assert_eq!(
                model.framing().unwrap(),
                bounds,
                "resize changed the camera subject"
            );
            let mut frame = vec![0u8; (W * H * 4) as usize];
            unsafe {
                gl_bind_framebuffer(GL_FRAMEBUFFER, fbo);
                glViewport(
                    ((W - width) / 2) as i32,
                    ((H - height) / 2) as i32,
                    width as i32,
                    height as i32,
                );
                glClearColor(0.0, 0.0, 0.0, 0.0);
                glClear(GL_COLOR_BUFFER_BIT | GL_DEPTH_BUFFER_BIT);
            }
            model.update_and_draw(0.016).expect("update_and_draw");
            unsafe {
                glFinish();
                glReadPixels(
                    0,
                    0,
                    W as i32,
                    H as i32,
                    GL_RGBA,
                    GL_UNSIGNED_BYTE,
                    frame.as_mut_ptr().cast(),
                );
                assert_eq!(glGetError(), 0, "OpenGL model readback failed");
            }
            assert!(
                frame.chunks_exact(4).any(|p| p[3] != 0),
                "empty rendered frame"
            );
            assert!(
                frame
                    .chunks_exact(4)
                    .all(|p| p[..3].iter().all(|&c| c <= p[3])),
                "premultiplied-alpha violation"
            );
            frame
        };
        let full = draw(W, H);
        let inset = draw(W / 2, H / 2);
        assert_eq!(inset[3], 0, "inset must leave a transparent border");
        let diff = full
            .chunks_exact(4)
            .zip(inset.chunks_exact(4))
            .filter(|(a, b)| a != b)
            .count();
        assert!(diff > 0, "viewport change had no effect");
        // Opt-in test: read the guard band *outside* each inset viewport too.
        // A cropped frame can't pass merely by having some nontransparent pixels.
        if std::env::var_os("MEAPET_VERIFY_FRAMING").is_some() {
            println!("Unprojected bounds {bounds:.5?}");
            for (w, h) in [(192, 219), (214, 300), (458, 162), (148, 620), (390, 390)] {
                let mut margins = [i32::MAX; 4];
                let mut frames = 0;
                for _ in 0..8 {
                    let frame = draw(w, h);
                    let (x0, y0) = (((W - w) / 2) as i32, ((H - h) / 2) as i32);
                    for (i, _) in frame.chunks_exact(4).enumerate().filter(|(_, p)| p[3] != 0) {
                        let (x, y) = ((i as u32 % W) as i32 - x0, (i as u32 / W) as i32 - y0);
                        let edges = [x, h as i32 - 1 - y, w as i32 - 1 - x, y];
                        for (m, d) in margins.iter_mut().zip(edges) {
                            *m = (*m).min(d);
                        }
                    }
                    frames += 1;
                }
                println!("fit {w}x{h} frames={frames} min_clear_LTRB={margins:?}");
                assert!(
                    margins.iter().all(|&m| m > 0 && m != i32::MAX),
                    "alpha at or past edge"
                );
            }
        }
        println!("Cubism model FBO OK: {cw}x{ch}, viewport_diff_pixels={diff}");
    }

    assert_eq!(unsafe { glGetError() }, 0, "GL error releasing model");
    unsafe {
        gl_bind_framebuffer(GL_FRAMEBUFFER, 0);
        gl_delete_framebuffers(1, &fbo);
        glDeleteTextures(1, &color_tex);
    }
    assert_eq!(unsafe { glGetError() }, 0, "GL error releasing test FBO");
    drop(runtime);
    assert_eq!(unsafe { glGetError() }, 0, "GL error at teardown");
}
