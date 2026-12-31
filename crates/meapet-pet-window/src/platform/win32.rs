//! Windows native transparent pet window backend.
//!
//! Architecture:
//! - Sets `WS_EX_LAYERED | WS_EX_TOPMOST` (and optionally `WS_EX_TOOLWINDOW`) on the `winit` HWND.
//! - Presents premultiplied BGRA pixels via `UpdateLayeredWindow` with `ULW_ALPHA` + `AC_SRC_ALPHA`:
//!   * Hardware-composited per-pixel alpha with ZERO black/white fringe.
//!   * Pixels with `alpha == 0` pass mouse clicks natively to windows underneath in ANY process
//!     with 0% CPU polling overhead.
//! - Installs a ComCtl32 `SetWindowSubclass` hook handling `WM_NCHITTEST`:
//!   * Transparent pixels (`!mask.is_opaque(cx, cy)`) return `HTTRANSPARENT` (`-1`).
//!   * Opaque pixels (`mask.is_opaque(cx, cy)`) return `HTCLIENT` (`1`) — intentionally NOT
//!     `HTCAPTION`, so right-clicks (`WM_RBUTTONDOWN`/`WM_RBUTTONUP`) are never swallowed by
//!     Windows' default titlebar menu and left-click vs drag is cleanly distinguished.

#![cfg(target_os = "windows")]

use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, RwLock};

use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    ClientToScreen, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject,
    EnumDisplayMonitors, GetDC, GetMonitorInfoW, ReleaseDC, ScreenToClient, SelectObject,
    AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS,
    HBITMAP, HDC, HGDIOBJ, HMONITOR, MONITORINFO,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, GetWindowRect, SendMessageW, SetWindowPos, ShowWindow, UpdateLayeredWindow,
    GWL_EXSTYLE, HTCLIENT, HTTRANSPARENT, HWND_TOPMOST, STYLESTRUCT, SWP_FRAMECHANGED,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SW_HIDE, SW_SHOWNOACTIVATE, ULW_ALPHA,
    WM_ERASEBKGND, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP,
    WM_MOUSEMOVE, WM_NCDESTROY, WM_NCHITTEST, WM_RBUTTONDBLCLK, WM_RBUTTONDOWN, WM_RBUTTONUP,
    WM_STYLECHANGING, WS_EX_APPWINDOW, WS_EX_LAYERED, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_EX_WINDOWEDGE,
};
use winit::window::Window;

use crate::hit_mask::AlphaHitMask;
use crate::image_surface::PremultipliedFrame;
use crate::interaction::{ClientPoint, ScreenPoint};
use crate::platform::BackendAttachOptions;
use crate::renderer::{
    HitTestProbeReport, NativeWindowInfo, PetRenderer, RenderBackendKind, WindowError,
};

const SUBCLASS_ID: usize = 0x4D45_4150; // "MEAP"

struct Win32SubclassState {
    mask: RwLock<AlphaHitMask>,
    standby_click_through: AtomicBool,
    skip_taskbar: bool,
    has_mouse_client: AtomicBool,
    mouse_client_x: AtomicI32,
    mouse_client_y: AtomicI32,
}

#[inline]
fn enforce_layered_ex_style(raw: u32, skip_taskbar: bool, standby_click_through: bool) -> u32 {
    let mut style = (raw | WS_EX_LAYERED | WS_EX_TOPMOST) & !WS_EX_WINDOWEDGE;
    if skip_taskbar {
        style = (style | WS_EX_TOOLWINDOW) & !WS_EX_APPWINDOW;
    } else {
        style &= !WS_EX_TOOLWINDOW;
    }
    if standby_click_through {
        style |= WS_EX_TRANSPARENT;
    } else {
        style &= !WS_EX_TRANSPARENT;
    }
    style
}

struct CachedLayeredDib {
    mem_dc: HDC,
    dib: HBITMAP,
    prev_obj: HGDIOBJ,
    bits_ptr: *mut u8,
    width: u32,
    height: u32,
}

impl Drop for CachedLayeredDib {
    fn drop(&mut self) {
        unsafe {
            if !self.mem_dc.is_null() {
                if !self.prev_obj.is_null() {
                    SelectObject(self.mem_dc, self.prev_obj);
                }
                if !self.dib.is_null() {
                    DeleteObject(self.dib as HGDIOBJ);
                }
                DeleteDC(self.mem_dc);
            }
        }
    }
}

/// Windows `WS_EX_LAYERED` + `UpdateLayeredWindow` transparent presenter.
pub struct Win32LayeredBackend {
    hwnd: HWND,
    state: Arc<Win32SubclassState>,
    raw_ref_data: *const Win32SubclassState,
    skip_taskbar: bool,
    clip_visual_alpha: bool,
    shown: bool,
    cached_dib: Option<CachedLayeredDib>,
    last_position: (i32, i32),
    last_size: (u32, u32),
}

impl Win32LayeredBackend {
    pub fn attach(
        window: &Window,
        initial_mask: AlphaHitMask,
        options: BackendAttachOptions,
    ) -> Result<Self, WindowError> {
        let hwnd = hwnd_from_winit(window)?;
        let last_size = (initial_mask.width(), initial_mask.height());

        // Apply WS_EX_LAYERED | WS_EX_TOPMOST (plus WS_EX_TOOLWINDOW if skipping taskbar).
        let current_ex = get_window_ex_style(hwnd) as u32;
        let desired_ex = enforce_layered_ex_style(current_ex, options.skip_taskbar, false) as isize;
        set_window_ex_style(hwnd, desired_ex);

        unsafe {
            SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                options.initial_position.0,
                options.initial_position.1,
                last_size.0 as i32,
                last_size.1 as i32,
                SWP_FRAMECHANGED | SWP_NOACTIVATE,
            );
        }

        let state = Arc::new(Win32SubclassState {
            mask: RwLock::new(initial_mask),
            standby_click_through: AtomicBool::new(false),
            skip_taskbar: options.skip_taskbar,
            has_mouse_client: AtomicBool::new(false),
            mouse_client_x: AtomicI32::new(0),
            mouse_client_y: AtomicI32::new(0),
        });
        let raw_ref_data = Arc::into_raw(Arc::clone(&state));
        let ok = unsafe {
            SetWindowSubclass(
                hwnd,
                Some(pet_subclass_proc),
                SUBCLASS_ID,
                raw_ref_data as usize,
            )
        };
        if ok == 0 {
            // Reclaim the cloned Arc since the subclass was not installed.
            unsafe {
                drop(Arc::from_raw(raw_ref_data));
            }
            return Err(WindowError::Platform(
                "SetWindowSubclass failed for pet window".to_string(),
            ));
        }

        Ok(Self {
            hwnd,
            state,
            raw_ref_data,
            skip_taskbar: options.skip_taskbar,
            clip_visual_alpha: options.clip_visual_alpha,
            shown: false,
            cached_dib: None,
            last_position: options.initial_position,
            last_size,
        })
    }

    fn ensure_dib(
        &mut self,
        screen_dc: HDC,
        width: u32,
        height: u32,
    ) -> Result<&mut CachedLayeredDib, WindowError> {
        let needs_recreate = self
            .cached_dib
            .as_ref()
            .is_none_or(|d| d.width != width || d.height != height);
        if needs_recreate {
            self.cached_dib = None;
            unsafe {
                let mem_dc = CreateCompatibleDC(screen_dc);
                if mem_dc.is_null() {
                    return Err(WindowError::Platform(
                        "CreateCompatibleDC failed".to_string(),
                    ));
                }
                let bmi = BITMAPINFO {
                    bmiHeader: BITMAPINFOHEADER {
                        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                        biWidth: width as i32,
                        // Negative height selects a top-down DIB matching image row order.
                        biHeight: -(height as i32),
                        biPlanes: 1,
                        biBitCount: 32,
                        biCompression: BI_RGB,
                        biSizeImage: 0,
                        biXPelsPerMeter: 0,
                        biYPelsPerMeter: 0,
                        biClrUsed: 0,
                        biClrImportant: 0,
                    },
                    bmiColors: [std::mem::zeroed(); 1],
                };
                let mut bits_ptr: *mut core::ffi::c_void = ptr::null_mut();
                let dib = CreateDIBSection(
                    mem_dc,
                    &bmi,
                    DIB_RGB_COLORS,
                    &mut bits_ptr,
                    ptr::null_mut(),
                    0,
                );
                if dib.is_null() || bits_ptr.is_null() {
                    DeleteDC(mem_dc);
                    return Err(WindowError::Platform("CreateDIBSection failed".to_string()));
                }
                let prev_obj = SelectObject(mem_dc, dib as HGDIOBJ);
                self.cached_dib = Some(CachedLayeredDib {
                    mem_dc,
                    dib,
                    prev_obj,
                    bits_ptr: bits_ptr.cast::<u8>(),
                    width,
                    height,
                });
            }
        }
        Ok(self.cached_dib.as_mut().expect("cached_dib initialized"))
    }

    fn apply_ex_style(&self, standby_click_through: bool) {
        let current_ex = get_window_ex_style(self.hwnd) as u32;
        let next_ex =
            enforce_layered_ex_style(current_ex, self.skip_taskbar, standby_click_through) as isize;
        set_window_ex_style(self.hwnd, next_ex);
        unsafe {
            SetWindowPos(
                self.hwnd,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
            );
        }
    }
}

impl PetRenderer for Win32LayeredBackend {
    fn set_visibility(&mut self, visible: bool) -> bool {
        // Keep `shown` true after the initial present: a blink/reload while
        // hidden must not reveal the window or undo the layered window style.
        unsafe { ShowWindow(self.hwnd, if visible { SW_SHOWNOACTIVATE } else { SW_HIDE }) };
        true
    }

    fn backend_kind(&self) -> RenderBackendKind {
        RenderBackendKind::Win32Layered
    }

    fn present(
        &mut self,
        frame: &PremultipliedFrame,
        position: (i32, i32),
    ) -> Result<(), WindowError> {
        let width = frame.width as i32;
        let height = frame.height as i32;
        if width <= 0 || height <= 0 {
            return Err(WindowError::Platform(format!(
                "invalid frame size {}x{}",
                frame.width, frame.height
            )));
        }

        if !self.shown {
            let standby = self.state.standby_click_through.load(Ordering::Relaxed);
            self.apply_ex_style(standby);
        }

        let threshold = self
            .state
            .mask
            .read()
            .map(|m| m.threshold())
            .unwrap_or(crate::hit_mask::DEFAULT_ALPHA_THRESHOLD);
        let clip_visual = self.clip_visual_alpha;
        let hwnd = self.hwnd;
        let already_shown = self.shown;

        let screen_dc = unsafe { GetDC(ptr::null_mut()) };
        if screen_dc.is_null() {
            return Err(WindowError::Platform(
                "GetDC(NULL) returned null".to_string(),
            ));
        }

        let present_result = (|| -> Result<(), WindowError> {
            let cached = self.ensure_dib(screen_dc, frame.width, frame.height)?;
            let byte_len = frame.premul_bgra.len();
            unsafe {
                if clip_visual {
                    let dst = std::slice::from_raw_parts_mut(cached.bits_ptr, byte_len);
                    for (src_px, dst_px) in frame
                        .premul_bgra
                        .chunks_exact(4)
                        .zip(dst.chunks_exact_mut(4))
                    {
                        if src_px[3] <= threshold {
                            dst_px.copy_from_slice(&[0, 0, 0, 0]);
                        } else {
                            dst_px.copy_from_slice(src_px);
                        }
                    }
                } else {
                    ptr::copy_nonoverlapping(frame.premul_bgra.as_ptr(), cached.bits_ptr, byte_len);
                }

                let dst_pt = POINT {
                    x: position.0,
                    y: position.1,
                };
                let size = SIZE {
                    cx: width,
                    cy: height,
                };
                let src_pt = POINT { x: 0, y: 0 };
                let blend = BLENDFUNCTION {
                    BlendOp: AC_SRC_OVER as u8,
                    BlendFlags: 0,
                    SourceConstantAlpha: 255,
                    AlphaFormat: AC_SRC_ALPHA as u8,
                };

                let ok = UpdateLayeredWindow(
                    hwnd,
                    screen_dc,
                    &dst_pt,
                    &size,
                    cached.mem_dc,
                    &src_pt,
                    0,
                    &blend,
                    ULW_ALPHA,
                );
                if ok == 0 {
                    return Err(WindowError::Platform(
                        "UpdateLayeredWindow failed".to_string(),
                    ));
                }
                if !already_shown {
                    // Reveal window cleanly via Win32 ShowWindow without triggering winit's style reset.
                    ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                }
            }
            Ok(())
        })();

        unsafe {
            ReleaseDC(ptr::null_mut(), screen_dc);
        }
        present_result?;

        self.shown = true;
        self.last_position = position;
        self.last_size = (frame.width, frame.height);
        Ok(())
    }

    fn latest_pointer_client_pos(&self) -> Option<ClientPoint> {
        if self.state.has_mouse_client.load(Ordering::Acquire) {
            Some(ClientPoint {
                x: self.state.mouse_client_x.load(Ordering::Relaxed),
                y: self.state.mouse_client_y.load(Ordering::Relaxed),
            })
        } else {
            None
        }
    }

    fn set_position(&mut self, x: i32, y: i32) -> Result<(), WindowError> {
        let ok = unsafe {
            SetWindowPos(
                self.hwnd,
                HWND_TOPMOST,
                x,
                y,
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            )
        };
        if ok == 0 {
            return Err(WindowError::Platform("SetWindowPos failed".to_string()));
        }
        self.last_position = (x, y);
        Ok(())
    }

    fn update_hit_mask(&mut self, mask: AlphaHitMask) -> Result<(), WindowError> {
        if let Ok(mut guard) = self.state.mask.write() {
            *guard = mask;
        }
        Ok(())
    }

    fn set_standby_click_through(&mut self, enabled: bool) -> Result<(), WindowError> {
        self.state
            .standby_click_through
            .store(enabled, Ordering::Relaxed);
        self.apply_ex_style(enabled);
        Ok(())
    }

    fn inspect_native_state(&self) -> NativeWindowInfo {
        let ex_style = get_window_ex_style(self.hwnd) as u32;
        let mut rect = RECT {
            left: self.last_position.0,
            top: self.last_position.1,
            right: self.last_position.0 + self.last_size.0 as i32,
            bottom: self.last_position.1 + self.last_size.1 as i32,
        };
        unsafe {
            let _ = GetWindowRect(self.hwnd, &mut rect);
        }
        NativeWindowInfo {
            backend: "win32_layered".to_string(),
            native_handle: self.hwnd as usize as u64,
            ex_style_hex: Some(format!("0x{ex_style:08X}")),
            ws_ex_layered: Some((ex_style & WS_EX_LAYERED) != 0),
            ws_ex_topmost: Some((ex_style & WS_EX_TOPMOST) != 0),
            ws_ex_transparent: Some((ex_style & WS_EX_TRANSPARENT) != 0),
            ws_ex_toolwindow: Some((ex_style & WS_EX_TOOLWINDOW) != 0),
            x: rect.left,
            y: rect.top,
            width: (rect.right - rect.left).max(0) as u32,
            height: (rect.bottom - rect.top).max(0) as u32,
        }
    }

    fn probe_live_hit_test(&self, mask: &AlphaHitMask) -> Option<HitTestProbeReport> {
        let samples = mask.sample_points();

        let transparent_code = samples
            .transparent
            .map(|(x, y)| probe_wm_nchittest(self.hwnd, x, y));
        let opaque_code = samples
            .opaque
            .map(|(x, y)| probe_wm_nchittest(self.hwnd, x, y));

        Some(HitTestProbeReport {
            transparent_point: samples.transparent,
            transparent_result_code: transparent_code,
            transparent_passed: transparent_code == Some(HTTRANSPARENT),
            opaque_point: samples.opaque,
            opaque_result_code: opaque_code,
            opaque_passed: opaque_code == Some(HTCLIENT as i32),
        })
    }
}

impl Drop for Win32LayeredBackend {
    fn drop(&mut self) {
        let removed =
            unsafe { RemoveWindowSubclass(self.hwnd, Some(pet_subclass_proc), SUBCLASS_ID) };
        if removed != 0 {
            unsafe {
                drop(Arc::from_raw(self.raw_ref_data));
            }
        }
    }
}

unsafe extern "system" fn pet_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    uid_subclass: usize,
    dw_ref_data: usize,
) -> LRESULT {
    if msg == WM_NCDESTROY {
        let removed = RemoveWindowSubclass(hwnd, Some(pet_subclass_proc), uid_subclass);
        if removed != 0 && dw_ref_data != 0 {
            drop(Arc::from_raw(dw_ref_data as *const Win32SubclassState));
        }
        return DefSubclassProc(hwnd, msg, wparam, lparam);
    }

    if msg == WM_ERASEBKGND {
        return 1;
    }

    // Track exact client pointer coordinates on every mouse message (including clicks
    // delivered without a preceding WM_MOUSEMOVE) so opaque hit-testing never sees stale (0, 0).
    if dw_ref_data != 0
        && matches!(
            msg,
            WM_MOUSEMOVE
                | WM_LBUTTONDOWN
                | WM_LBUTTONUP
                | WM_LBUTTONDBLCLK
                | WM_RBUTTONDOWN
                | WM_RBUTTONUP
                | WM_RBUTTONDBLCLK
                | WM_MBUTTONDOWN
                | WM_MBUTTONUP
        )
    {
        let state = &*(dw_ref_data as *const Win32SubclassState);
        let cx = (lparam & 0xFFFF) as i16 as i32;
        let cy = ((lparam >> 16) & 0xFFFF) as i16 as i32;
        state.mouse_client_x.store(cx, Ordering::Relaxed);
        state.mouse_client_y.store(cy, Ordering::Relaxed);
        state.has_mouse_client.store(true, Ordering::Release);
    }

    // winit registers its Win32 class without CS_DBLCLKS (real OS double-clicks arrive as two
    // WM_LBUTTONDOWN/UP pairs); normalize synthetic WM_LBUTTONDBLCLK into WM_LBUTTONDOWN so
    // winit always delivers the second press to InteractionStateMachine.
    if msg == WM_LBUTTONDBLCLK {
        return DefSubclassProc(hwnd, WM_LBUTTONDOWN, wparam, lparam);
    }

    // Prevent winit or Windows from stripping WS_EX_LAYERED / WS_EX_TOPMOST on style updates.
    if msg == WM_STYLECHANGING
        && wparam == (GWL_EXSTYLE as usize)
        && lparam != 0
        && dw_ref_data != 0
    {
        let state = &*(dw_ref_data as *const Win32SubclassState);
        let style_struct = &mut *(lparam as *mut STYLESTRUCT);
        let standby = state.standby_click_through.load(Ordering::Relaxed);
        style_struct.styleNew =
            enforce_layered_ex_style(style_struct.styleNew, state.skip_taskbar, standby);
        return 0;
    }

    if msg == WM_NCHITTEST && dw_ref_data != 0 {
        let state = &*(dw_ref_data as *const Win32SubclassState);
        if state.standby_click_through.load(Ordering::Relaxed) {
            return HTTRANSPARENT as LRESULT;
        }
        // Sign-extend 16-bit screen coordinates properly for negative multi-monitor coords.
        let screen_x = (lparam & 0xFFFF) as i16 as i32;
        let screen_y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
        let mut pt = POINT {
            x: screen_x,
            y: screen_y,
        };
        if ScreenToClient(hwnd, &mut pt) != 0 {
            let is_opaque = state
                .mask
                .read()
                .map(|mask| mask.is_opaque(pt.x, pt.y))
                .unwrap_or(false);
            return if is_opaque {
                HTCLIENT as LRESULT
            } else {
                HTTRANSPARENT as LRESULT
            };
        }
    }

    DefSubclassProc(hwnd, msg, wparam, lparam)
}

fn probe_wm_nchittest(hwnd: HWND, client_x: i32, client_y: i32) -> i32 {
    let mut pt = POINT {
        x: client_x,
        y: client_y,
    };
    unsafe {
        if ClientToScreen(hwnd, &mut pt) == 0 {
            return 0;
        }
        let lparam = make_lparam(pt.x, pt.y);
        SendMessageW(hwnd, WM_NCHITTEST, 0, lparam) as i32
    }
}

#[inline]
fn make_lparam(x: i32, y: i32) -> LPARAM {
    let lo = (x as i16 as u16) as usize;
    let hi = (y as i16 as u16) as usize;
    ((hi << 16) | lo) as LPARAM
}

fn hwnd_from_winit(window: &Window) -> Result<HWND, WindowError> {
    let handle = window
        .window_handle()
        .map_err(|e| WindowError::Platform(format!("failed to get window handle: {e}")))?;
    match handle.as_raw() {
        RawWindowHandle::Win32(h) => Ok(h.hwnd.get() as HWND),
        other => Err(WindowError::Platform(format!(
            "expected Win32 window handle, got {other:?}"
        ))),
    }
}

pub fn cursor_screen_pos() -> Option<ScreenPoint> {
    let mut pt = POINT { x: 0, y: 0 };
    let ok = unsafe { GetCursorPos(&mut pt) };
    if ok != 0 {
        Some(ScreenPoint { x: pt.x, y: pt.y })
    } else {
        None
    }
}

pub fn window_origin_from_winit(window: &Window) -> Option<ScreenPoint> {
    let hwnd = hwnd_from_winit(window).ok()?;
    let mut rect = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    let ok = unsafe { GetWindowRect(hwnd, &mut rect) };
    if ok != 0 {
        Some(ScreenPoint {
            x: rect.left,
            y: rect.top,
        })
    } else {
        None
    }
}

pub fn set_mouse_capture_for_winit(window: &Window, capture: bool) {
    if capture {
        if let Ok(hwnd) = hwnd_from_winit(window) {
            unsafe {
                SetCapture(hwnd);
            }
        }
    } else {
        unsafe {
            ReleaseCapture();
        }
    }
}

/// Enumerates visible monitor work areas `(x, y, width, height)` excluding taskbars.
pub fn monitor_work_areas() -> Vec<(i32, i32, u32, u32)> {
    unsafe extern "system" fn enum_proc(
        hmon: HMONITOR,
        _hdc: HDC,
        _rect: *mut RECT,
        lparam: LPARAM,
    ) -> i32 {
        let list = &mut *(lparam as *mut Vec<(i32, i32, u32, u32)>);
        let mut info: MONITORINFO = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(hmon, &mut info) != 0 {
            let r = info.rcWork;
            let w = (r.right - r.left).max(0) as u32;
            let h = (r.bottom - r.top).max(0) as u32;
            if w > 0 && h > 0 {
                list.push((r.left, r.top, w, h));
            }
        }
        1
    }

    let mut areas: Vec<(i32, i32, u32, u32)> = Vec::new();
    unsafe {
        EnumDisplayMonitors(
            ptr::null_mut(),
            ptr::null(),
            Some(enum_proc),
            (&mut areas as *mut Vec<(i32, i32, u32, u32)>) as LPARAM,
        );
    }
    areas
}

#[cfg(target_pointer_width = "64")]
fn get_window_ex_style(hwnd: HWND) -> isize {
    unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetWindowLongPtrW(hwnd, GWL_EXSTYLE) }
}

#[cfg(target_pointer_width = "64")]
fn set_window_ex_style(hwnd: HWND, style: isize) {
    unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::SetWindowLongPtrW(hwnd, GWL_EXSTYLE, style);
    }
}

#[cfg(target_pointer_width = "32")]
fn get_window_ex_style(hwnd: HWND) -> isize {
    unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::GetWindowLongW(hwnd, GWL_EXSTYLE) as isize
    }
}

#[cfg(target_pointer_width = "32")]
fn set_window_ex_style(hwnd: HWND, style: isize) {
    unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::SetWindowLongW(
            hwnd,
            GWL_EXSTYLE,
            style as i32,
        );
    }
}
