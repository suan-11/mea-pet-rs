//! Fullscreen semi-transparent mouse drag-to-select region overlay for `CaptureScope::Region`
//! (Phase 3B, `docs/design-system/pages/wizard.md`).
//!
//! Strictly in-memory: only returns screen pixel coordinates `CaptureRegion { x, y, width, height }`
//! and never writes images to disk. Pressing `Esc` or right-clicking cancels cleanly.

use meapet_vision::CaptureRegion;

/// Opens a fullscreen semi-transparent drag overlay and returns the selected screen rectangle,
/// or `None` if cancelled or unsupported on the current platform.
pub fn select_screen_region_interactive() -> Option<CaptureRegion> {
    #[cfg(target_os = "windows")]
    {
        win32_region::select_region_blocking()
    }
    #[cfg(not(target_os = "windows"))]
    {
        None
    }
}

/// Normalizes two drag endpoints `(x0, y0)` and `(x1, y1)` into a valid `CaptureRegion`,
/// rejecting tiny accidental clicks (`< 8x8` px).
pub fn normalize_drag_region(x0: i32, y0: i32, x1: i32, y1: i32) -> Option<CaptureRegion> {
    let left = x0.min(x1);
    let top = y0.min(y1);
    let right = x0.max(x1);
    let bottom = y0.max(y1);
    let width = (right - left) as u32;
    let height = (bottom - top) as u32;
    if width < 8 || height < 8 {
        return None;
    }
    Some(CaptureRegion {
        x: left,
        y: top,
        width,
        height,
    })
}

#[cfg(target_os = "windows")]
mod win32_region {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr;

    use meapet_vision::CaptureRegion;
    use windows_sys::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
    use windows_sys::Win32::Graphics::Gdi::{
        BeginPaint, CreatePen, CreateSolidBrush, DeleteObject, EndPaint, FillRect, FrameRect,
        InvalidateRect, SelectObject, SetBkMode, SetTextColor, TextOutW, PAINTSTRUCT, PS_SOLID,
        TRANSPARENT,
    };
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture, VK_ESCAPE};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
        GetSystemMetrics, GetWindowLongPtrW, LoadCursorW, PostQuitMessage, RegisterClassW,
        SetForegroundWindow, SetLayeredWindowAttributes, SetWindowLongPtrW, ShowWindow,
        TranslateMessage, GWLP_USERDATA, IDC_CROSS, LWA_ALPHA, MSG, SM_CXVIRTUALSCREEN,
        SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SW_SHOW, WM_DESTROY, WM_KEYDOWN,
        WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_PAINT, WM_RBUTTONUP, WNDCLASSW,
        WS_EX_LAYERED, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
    };

    use super::normalize_drag_region;

    struct SelectorState {
        origin_x: i32,
        origin_y: i32,
        dragging: bool,
        start_x: i32,
        start_y: i32,
        curr_x: i32,
        curr_y: i32,
        result: Option<CaptureRegion>,
    }

    fn to_wide(s: &str) -> Vec<u16> {
        OsStr::new(s).encode_wide().chain(Some(0)).collect()
    }

    fn loword_i16(v: isize) -> i32 {
        ((v & 0xFFFF) as u16 as i16) as i32
    }

    fn hiword_i16(v: isize) -> i32 {
        (((v >> 16) & 0xFFFF) as u16 as i16) as i32
    }

    unsafe extern "system" fn selector_wndproc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let state_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut SelectorState;
        match msg {
            WM_LBUTTONDOWN => {
                if !state_ptr.is_null() {
                    let st = &mut *state_ptr;
                    st.dragging = true;
                    st.start_x = loword_i16(lparam);
                    st.start_y = hiword_i16(lparam);
                    st.curr_x = st.start_x;
                    st.curr_y = st.start_y;
                    SetCapture(hwnd);
                    InvalidateRect(hwnd, ptr::null(), 1);
                }
                0
            }
            WM_MOUSEMOVE => {
                if !state_ptr.is_null() {
                    let st = &mut *state_ptr;
                    if st.dragging {
                        st.curr_x = loword_i16(lparam);
                        st.curr_y = hiword_i16(lparam);
                        InvalidateRect(hwnd, ptr::null(), 1);
                    }
                }
                0
            }
            WM_LBUTTONUP => {
                if !state_ptr.is_null() {
                    let st = &mut *state_ptr;
                    if st.dragging {
                        st.dragging = false;
                        ReleaseCapture();
                        st.curr_x = loword_i16(lparam);
                        st.curr_y = hiword_i16(lparam);
                        st.result = normalize_drag_region(
                            st.origin_x + st.start_x,
                            st.origin_y + st.start_y,
                            st.origin_x + st.curr_x,
                            st.origin_y + st.curr_y,
                        );
                        DestroyWindow(hwnd);
                    }
                }
                0
            }
            WM_RBUTTONUP => {
                if !state_ptr.is_null() {
                    (*state_ptr).result = None;
                }
                ReleaseCapture();
                DestroyWindow(hwnd);
                0
            }
            WM_KEYDOWN => {
                if (wparam as u16) == VK_ESCAPE {
                    if !state_ptr.is_null() {
                        (*state_ptr).result = None;
                    }
                    ReleaseCapture();
                    DestroyWindow(hwnd);
                }
                0
            }
            WM_PAINT => {
                let mut ps: PAINTSTRUCT = std::mem::zeroed();
                let hdc = BeginPaint(hwnd, &mut ps);
                let bg = CreateSolidBrush(0x001E1618); // Ink-Sakura dark veil (BGR)
                FillRect(hdc, &ps.rcPaint, bg);
                DeleteObject(bg);

                SetBkMode(hdc, TRANSPARENT as i32);
                SetTextColor(hdc, 0x00FBF6FA);
                let hint = to_wide("拖动鼠标框选截图区域 · 松开确认 · 按 Esc 或右键取消");
                TextOutW(hdc, 28, 24, hint.as_ptr(), (hint.len() - 1) as i32);

                if !state_ptr.is_null() {
                    let st = &*state_ptr;
                    if st.dragging {
                        let r = RECT {
                            left: st.start_x.min(st.curr_x),
                            top: st.start_y.min(st.curr_y),
                            right: st.start_x.max(st.curr_x),
                            bottom: st.start_y.max(st.curr_y),
                        };
                        let fill = CreateSolidBrush(0x003A2932);
                        FillRect(hdc, &r, fill);
                        DeleteObject(fill);

                        let border = CreateSolidBrush(0x00B88CE8); // Sakura accent (BGR)
                        FrameRect(hdc, &r, border);
                        DeleteObject(border);

                        let pen = CreatePen(PS_SOLID, 2, 0x00B88CE8);
                        let old = SelectObject(hdc, pen);
                        SelectObject(hdc, old);
                        DeleteObject(pen);

                        let w = (r.right - r.left).max(0);
                        let h = (r.bottom - r.top).max(0);
                        let dim = to_wide(&format!("{w} × {h} px"));
                        TextOutW(
                            hdc,
                            r.left + 6,
                            (r.top - 22).max(4),
                            dim.as_ptr(),
                            (dim.len() - 1) as i32,
                        );
                    }
                }
                EndPaint(hwnd, &ps);
                0
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                0
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }

    pub fn select_region_blocking() -> Option<CaptureRegion> {
        unsafe {
            let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
            let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
            let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN);
            let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN);
            if vw <= 0 || vh <= 0 {
                return None;
            }

            let hinst: HINSTANCE = GetModuleHandleW(ptr::null());
            let cls = to_wide("MeaPetRegionSelectorClass");
            let wc = WNDCLASSW {
                style: 0,
                lpfnWndProc: Some(selector_wndproc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: hinst,
                hIcon: ptr::null_mut(),
                hCursor: LoadCursorW(ptr::null_mut(), IDC_CROSS),
                hbrBackground: ptr::null_mut(),
                lpszMenuName: ptr::null(),
                lpszClassName: cls.as_ptr(),
            };
            RegisterClassW(&wc);

            let hwnd = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_LAYERED | WS_EX_TOOLWINDOW,
                cls.as_ptr(),
                to_wide("MeaPet 区域截图选框").as_ptr(),
                WS_POPUP,
                vx,
                vy,
                vw,
                vh,
                ptr::null_mut(),
                ptr::null_mut(),
                hinst,
                ptr::null(),
            );
            if hwnd.is_null() {
                return None;
            }

            let state = Box::new(SelectorState {
                origin_x: vx,
                origin_y: vy,
                dragging: false,
                start_x: 0,
                start_y: 0,
                curr_x: 0,
                curr_y: 0,
                result: None,
            });
            let state_raw = Box::into_raw(state);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_raw as isize);
            SetLayeredWindowAttributes(hwnd, 0, 115, LWA_ALPHA);
            ShowWindow(hwnd, SW_SHOW);
            SetForegroundWindow(hwnd);

            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }

            let finished = Box::from_raw(state_raw);
            finished.result
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_drag_region_handles_reverse_drag_and_rejects_tiny_clicks() {
        assert_eq!(normalize_drag_region(100, 100, 104, 103), None);
        assert_eq!(
            normalize_drag_region(300, 400, 120, 150),
            Some(CaptureRegion {
                x: 120,
                y: 150,
                width: 180,
                height: 250,
            })
        );
    }
}
