//! Linux X11 transparent presentation & input-region backend.
//!
//! Uses runtime `dlopen` (`libX11.so.6` + `libXext.so.6`) so Linux builds do not require
//! `libx11-dev` / `libxext-dev` headers at compile time while supporting:
//! - Per-pixel 32-bit ARGB premultiplied pixel blitting via `XCreateGC` + `XCreateImage` + `XPutImage`.
//! - Per-pixel click-through via `XShapeCombineRectangles(ShapeInput, YXBanded)` from
//!   [`AlphaHitMask::to_rects`].
//! - Smooth window dragging via `XMoveWindow`.

#![cfg(target_os = "linux")]

use std::ffi::CString;
use std::os::raw::{c_char, c_int, c_long, c_short, c_uint, c_ulong, c_ushort, c_void};
use std::ptr;

use raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};
use winit::dpi::PhysicalPosition;
use winit::window::Window;

use crate::hit_mask::{AlphaHitMask, HitRect};
use crate::image_surface::PremultipliedFrame;
use crate::platform::BackendAttachOptions;
use crate::renderer::{
    HitTestProbeReport, NativeWindowInfo, PetRenderer, RenderBackendKind, WindowError,
};

const SHAPE_SET: c_int = 0;
const SHAPE_INPUT: c_int = 2;
const YX_BANDED: c_int = 3;
const Z_PIXMAP: c_int = 2;

#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct XRectangle {
    x: c_short,
    y: c_short,
    width: c_ushort,
    height: c_ushort,
}

/// Subset of Xlib `XWindowAttributes` matching the C ABI layout on Linux (`<X11/Xlib.h>`).
#[repr(C)]
struct XWindowAttributes {
    x: c_int,
    y: c_int,
    width: c_int,
    height: c_int,
    border_width: c_int,
    depth: c_int,
    visual: *mut c_void,
    root: c_ulong,
    class: c_int,
    bit_gravity: c_int,
    win_gravity: c_int,
    backing_store: c_int,
    backing_planes: c_ulong,
    backing_pixel: c_ulong,
    save_under: c_int,
    colormap: c_ulong,
    map_installed: c_int,
    map_state: c_int,
    all_event_masks: c_long,
    your_event_mask: c_long,
    do_not_propagate_mask: c_long,
    override_redirect: c_int,
    screen: *mut c_void,
}

type XShapeCombineRectanglesFn = unsafe extern "C" fn(
    display: *mut c_void,
    dest: c_ulong,
    dest_kind: c_int,
    x_off: c_int,
    y_off: c_int,
    rectangles: *const XRectangle,
    n_rects: c_int,
    op: c_int,
    ordering: c_int,
);
type XFlushFn = unsafe extern "C" fn(display: *mut c_void) -> c_int;
type XMoveWindowFn =
    unsafe extern "C" fn(display: *mut c_void, w: c_ulong, x: c_int, y: c_int) -> c_int;
type XGetWindowAttributesFn =
    unsafe extern "C" fn(display: *mut c_void, w: c_ulong, attrs: *mut XWindowAttributes) -> c_int;
type XCreateGcFn = unsafe extern "C" fn(
    display: *mut c_void,
    drawable: c_ulong,
    valuemask: c_ulong,
    values: *mut c_void,
) -> *mut c_void;
type XFreeGcFn = unsafe extern "C" fn(display: *mut c_void, gc: *mut c_void) -> c_int;
type XCreateImageFn = unsafe extern "C" fn(
    display: *mut c_void,
    visual: *mut c_void,
    depth: c_uint,
    format: c_int,
    offset: c_int,
    data: *mut c_char,
    width: c_uint,
    height: c_uint,
    bitmap_pad: c_int,
    bytes_per_line: c_int,
) -> *mut c_void;
type XPutImageFn = unsafe extern "C" fn(
    display: *mut c_void,
    drawable: c_ulong,
    gc: *mut c_void,
    image: *mut c_void,
    src_x: c_int,
    src_y: c_int,
    dest_x: c_int,
    dest_y: c_int,
    width: c_uint,
    height: c_uint,
) -> c_int;
type XFreeFn = unsafe extern "C" fn(data: *mut c_void) -> c_int;

struct X11ShapeApi {
    lib_x11: *mut c_void,
    lib_xext: *mut c_void,
    combine_rectangles: XShapeCombineRectanglesFn,
    flush: XFlushFn,
    move_window: XMoveWindowFn,
    get_window_attributes: XGetWindowAttributesFn,
    create_gc: XCreateGcFn,
    free_gc: XFreeGcFn,
    create_image: XCreateImageFn,
    put_image: XPutImageFn,
    xfree: XFreeFn,
}

unsafe fn load_sym(handle: *mut c_void, name: &str) -> Result<*mut c_void, WindowError> {
    let cname = CString::new(name)
        .map_err(|_| WindowError::Platform(format!("invalid symbol name '{name}'")))?;
    let sym = libc::dlsym(handle, cname.as_ptr());
    if sym.is_null() {
        return Err(WindowError::Platform(format!(
            "required X11 symbol '{name}' missing"
        )));
    }
    Ok(sym)
}

impl X11ShapeApi {
    fn load() -> Result<Self, WindowError> {
        unsafe {
            let x11_name = CString::new("libX11.so.6").unwrap();
            let xext_name = CString::new("libXext.so.6").unwrap();
            let lib_x11 = libc::dlopen(x11_name.as_ptr(), libc::RTLD_LAZY | libc::RTLD_LOCAL);
            if lib_x11.is_null() {
                return Err(WindowError::Platform(
                    "failed to dlopen libX11.so.6".to_string(),
                ));
            }
            let lib_xext = libc::dlopen(xext_name.as_ptr(), libc::RTLD_LAZY | libc::RTLD_LOCAL);
            if lib_xext.is_null() {
                libc::dlclose(lib_x11);
                return Err(WindowError::Platform(
                    "failed to dlopen libXext.so.6".to_string(),
                ));
            }

            let load_all = (|| -> Result<Self, WindowError> {
                Ok(Self {
                    lib_x11,
                    lib_xext,
                    combine_rectangles: std::mem::transmute::<*mut c_void, XShapeCombineRectanglesFn>(
                        load_sym(lib_xext, "XShapeCombineRectangles")?,
                    ),
                    flush: std::mem::transmute::<*mut c_void, XFlushFn>(load_sym(
                        lib_x11, "XFlush",
                    )?),
                    move_window: std::mem::transmute::<*mut c_void, XMoveWindowFn>(load_sym(
                        lib_x11,
                        "XMoveWindow",
                    )?),
                    get_window_attributes: std::mem::transmute::<*mut c_void, XGetWindowAttributesFn>(
                        load_sym(lib_x11, "XGetWindowAttributes")?,
                    ),
                    create_gc: std::mem::transmute::<*mut c_void, XCreateGcFn>(load_sym(
                        lib_x11,
                        "XCreateGC",
                    )?),
                    free_gc: std::mem::transmute::<*mut c_void, XFreeGcFn>(load_sym(
                        lib_x11, "XFreeGC",
                    )?),
                    create_image: std::mem::transmute::<*mut c_void, XCreateImageFn>(load_sym(
                        lib_x11,
                        "XCreateImage",
                    )?),
                    put_image: std::mem::transmute::<*mut c_void, XPutImageFn>(load_sym(
                        lib_x11,
                        "XPutImage",
                    )?),
                    xfree: std::mem::transmute::<*mut c_void, XFreeFn>(load_sym(lib_x11, "XFree")?),
                })
            })();

            if load_all.is_err() {
                libc::dlclose(lib_xext);
                libc::dlclose(lib_x11);
            }
            load_all
        }
    }
}

impl Drop for X11ShapeApi {
    fn drop(&mut self) {
        unsafe {
            if !self.lib_xext.is_null() {
                libc::dlclose(self.lib_xext);
            }
            if !self.lib_x11.is_null() {
                libc::dlclose(self.lib_x11);
            }
        }
    }
}

/// X11 transparent pixel-blitting and click-through backend driven by Xlib + XShape.
pub struct X11ShapeBackend {
    display: *mut c_void,
    xwindow: c_ulong,
    visual: *mut c_void,
    depth: c_uint,
    gc: *mut c_void,
    api: X11ShapeApi,
    mask: AlphaHitMask,
    cached_bgra: Vec<u8>,
    standby_click_through: bool,
    position: (i32, i32),
    size: (u32, u32),
}

impl X11ShapeBackend {
    pub fn attach(
        window: &Window,
        initial_mask: AlphaHitMask,
        options: BackendAttachOptions,
    ) -> Result<Self, WindowError> {
        let display_handle = window
            .display_handle()
            .map_err(|e| WindowError::Platform(format!("failed to get X11 display handle: {e}")))?;
        let window_handle = window
            .window_handle()
            .map_err(|e| WindowError::Platform(format!("failed to get X11 window handle: {e}")))?;

        let display = match display_handle.as_raw() {
            RawDisplayHandle::Xlib(h) => h.display.map(|p| p.as_ptr()).unwrap_or(ptr::null_mut()),
            other => {
                return Err(WindowError::Platform(format!(
                    "X11ShapeBackend requires Xlib display handle, got {other:?}"
                )))
            }
        };
        let xwindow = match window_handle.as_raw() {
            RawWindowHandle::Xlib(h) => h.window,
            RawWindowHandle::Xcb(h) => c_ulong::from(h.window.get()),
            other => {
                return Err(WindowError::Platform(format!(
                    "X11ShapeBackend requires X11 window handle, got {other:?}"
                )))
            }
        };
        if display.is_null() || xwindow == 0 {
            return Err(WindowError::Platform(
                "null X11 display or zero window id".to_string(),
            ));
        }

        window.set_outer_position(PhysicalPosition::new(
            options.initial_position.0,
            options.initial_position.1,
        ));

        let api = X11ShapeApi::load()?;
        let mut attrs: XWindowAttributes = unsafe { std::mem::zeroed() };
        let attrs_ok = unsafe { (api.get_window_attributes)(display, xwindow, &mut attrs) };
        if attrs_ok == 0 || attrs.visual.is_null() || attrs.depth <= 0 {
            return Err(WindowError::Platform(
                "XGetWindowAttributes failed for X11 pet window".to_string(),
            ));
        }

        let gc = unsafe { (api.create_gc)(display, xwindow, 0, ptr::null_mut()) };
        if gc.is_null() {
            return Err(WindowError::Platform(
                "XCreateGC failed for X11 pet window".to_string(),
            ));
        }

        let size = (initial_mask.width(), initial_mask.height());
        let backend = Self {
            display,
            xwindow,
            visual: attrs.visual,
            depth: attrs.depth as c_uint,
            gc,
            api,
            mask: initial_mask,
            cached_bgra: Vec::new(),
            standby_click_through: false,
            position: options.initial_position,
            size,
        };
        backend.apply_input_shape();
        Ok(backend)
    }

    fn blit_cached_frame(&mut self) -> Result<(), WindowError> {
        let (width, height) = self.size;
        let expected = (width as usize) * (height as usize) * 4;
        if width == 0 || height == 0 || self.cached_bgra.len() != expected {
            return Ok(());
        }

        unsafe {
            // `XCreateImage` wraps our premultiplied BGRA slice without taking ownership of
            // `cached_bgra`; freeing the XImage wrapper via `XFree` leaves `cached_bgra` intact.
            let ximage = (self.api.create_image)(
                self.display,
                self.visual,
                self.depth,
                Z_PIXMAP,
                0,
                self.cached_bgra.as_mut_ptr().cast::<c_char>(),
                width,
                height,
                32,
                (width * 4) as c_int,
            );
            if ximage.is_null() {
                return Err(WindowError::Platform(
                    "XCreateImage returned null for X11 frame blit".to_string(),
                ));
            }
            (self.api.put_image)(
                self.display,
                self.xwindow,
                self.gc,
                ximage,
                0,
                0,
                0,
                0,
                width,
                height,
            );
            (self.api.xfree)(ximage);
            (self.api.flush)(self.display);
        }
        Ok(())
    }

    fn apply_input_shape(&self) {
        if self.standby_click_through {
            unsafe {
                (self.api.combine_rectangles)(
                    self.display,
                    self.xwindow,
                    SHAPE_INPUT,
                    0,
                    0,
                    ptr::null(),
                    0,
                    SHAPE_SET,
                    YX_BANDED,
                );
                (self.api.flush)(self.display);
            }
            return;
        }

        let xrects: Vec<XRectangle> = self
            .mask
            .to_rects()
            .into_iter()
            .map(to_xrectangle)
            .collect();
        unsafe {
            (self.api.combine_rectangles)(
                self.display,
                self.xwindow,
                SHAPE_INPUT,
                0,
                0,
                if xrects.is_empty() {
                    ptr::null()
                } else {
                    xrects.as_ptr()
                },
                xrects.len() as c_int,
                SHAPE_SET,
                YX_BANDED,
            );
            (self.api.flush)(self.display);
        }
    }
}

impl Drop for X11ShapeBackend {
    fn drop(&mut self) {
        if !self.gc.is_null() {
            unsafe {
                (self.api.free_gc)(self.display, self.gc);
            }
            self.gc = ptr::null_mut();
        }
    }
}

fn to_xrectangle(r: HitRect) -> XRectangle {
    XRectangle {
        x: r.x.clamp(i16::MIN as i32, i16::MAX as i32) as c_short,
        y: r.y.clamp(i16::MIN as i32, i16::MAX as i32) as c_short,
        width: r.width.min(u16::MAX as u32) as c_ushort,
        height: r.height.min(u16::MAX as u32) as c_ushort,
    }
}

impl PetRenderer for X11ShapeBackend {
    fn backend_kind(&self) -> RenderBackendKind {
        RenderBackendKind::LinuxX11Shape
    }

    fn present(
        &mut self,
        frame: &PremultipliedFrame,
        position: (i32, i32),
    ) -> Result<(), WindowError> {
        if position != self.position {
            self.set_position(position.0, position.1)?;
        }
        self.size = (frame.width, frame.height);
        self.cached_bgra.clone_from(&frame.premul_bgra);
        self.blit_cached_frame()
    }

    fn redraw(&mut self) -> Result<(), WindowError> {
        self.blit_cached_frame()
    }

    fn set_position(&mut self, x: i32, y: i32) -> Result<(), WindowError> {
        unsafe {
            (self.api.move_window)(self.display, self.xwindow, x, y);
            (self.api.flush)(self.display);
        }
        self.position = (x, y);
        Ok(())
    }

    fn update_hit_mask(&mut self, mask: AlphaHitMask) -> Result<(), WindowError> {
        self.mask = mask;
        self.apply_input_shape();
        Ok(())
    }

    fn set_standby_click_through(&mut self, enabled: bool) -> Result<(), WindowError> {
        self.standby_click_through = enabled;
        self.apply_input_shape();
        Ok(())
    }

    fn inspect_native_state(&self) -> NativeWindowInfo {
        NativeWindowInfo {
            backend: "linux_x11_shape".to_string(),
            native_handle: u64::from(self.xwindow),
            x: self.position.0,
            y: self.position.1,
            width: self.size.0,
            height: self.size.1,
            ..NativeWindowInfo::default()
        }
    }

    fn probe_live_hit_test(&self, _mask: &AlphaHitMask) -> Option<HitTestProbeReport> {
        None
    }
}
