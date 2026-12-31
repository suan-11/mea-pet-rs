//! Platform-adaptive transparent Ink-Sakura Night speech bubble (`ADR 0001` Decision 3):
//! - **Windows**: Native borderless `WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE`
//!   transparent floating window using premultiplied 32-bit DIB + `UpdateLayeredWindow` + Unicode GDI text.
//! - **Linux Wayland**: Offscreen premultiplied RGBA8 double-ring bubble surface anchored via
//!   `meapet-layer-shell` (`zwlr_layer_shell_v1`) compositor margins.
//! - **Headless / X11 fallback**: Pure state + premultiplied rasterizer with zero UI crash risk.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[cfg(any(target_os = "linux", test))]
mod glyph;
mod style;
use style::BubbleStyle;

/// Mood accent RGB color matching `docs/design-system/REDESIGN.md` §3.1.
pub fn mood_border_rgb(mood: &str) -> (u8, u8, u8) {
    match mood.trim().to_ascii_lowercase().as_str() {
        "happy" | "excited" => (0xFF, 0xC4, 0x8F), // Apricot #FFC48F
        "curious" => (0xB7, 0xA6, 0xFF),           // Wisteria #B7A6FF
        "surprised" => (0xFF, 0xD3, 0x7A),         // Warm Amber #FFD37A
        "annoyed" | "angry" => (0xFF, 0x8F, 0xA0), // Crimson Rose #FF8FA0
        "sad" | "melancholy" | "teary" => (0x8F, 0xA8, 0xDE), // Mist Blue #8FA8DE
        _ => (0xFF, 0x9D, 0xBE),                   // Sakura Pink #FF9DBE
    }
}

/// Anchored pet window geometry in screen pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PetAnchor {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl Default for PetAnchor {
    fn default() -> Self {
        Self {
            x: 100,
            y: 100,
            width: 280,
            height: 480,
        }
    }
}

/// Computes floating bubble screen origin `(x, y)` anchored cleanly above the pet window.
pub fn compute_bubble_origin(anchor: PetAnchor, bubble_w: u32, bubble_h: u32) -> (i32, i32) {
    let center_x = anchor.x + (anchor.width as i32) / 2;
    let x = (center_x - (bubble_w as i32) / 2).max(12);
    let y = (anchor.y - (bubble_h as i32) - 8).max(12);
    (x, y)
}

/// Computes appropriate bubble dimensions for `text` (body-only, no titlebar, per `MASTER.md`).
pub fn measure_bubble_size(text: &str) -> (u32, u32) {
    BubbleStyle::default().measure(text)
}

/// Rasterizes the Ink-Sakura Night double-ring rounded speech bubble background into a
/// premultiplied BGRA (or RGBA when `bgra = false`) pixel buffer (`width * height * 4`).
///
/// Guarantees strict premultiplied invariant (`rgb <= alpha`) for zero black/white fringe.
pub fn rasterize_bubble_chrome(width: u32, height: u32, mood: &str, bgra: bool) -> Vec<u8> {
    rasterize_with_style(width, height, mood, bgra, BubbleStyle::default())
}

fn rasterize_with_style(
    width: u32,
    height: u32,
    mood: &str,
    bgra: bool,
    style: BubbleStyle,
) -> Vec<u8> {
    let mut buf = vec![0u8; (width as usize) * (height as usize) * 4];
    let (start, end) = if style.light {
        ([255u8, 255, 255], [239u8, 239, 242])
    } else {
        ([46u8, 36, 64], [26u8, 20, 38])
    };
    let (mr, mg, mb) = mood_border_rgb(mood);
    let tail_h = 10i32;
    let body_h = (height as i32 - tail_h).max(24);
    let w = width as i32;
    let radius = 18.0f32;
    let outer_ring_w = 2.5f32;
    let mood_ring_w = 2.0f32;
    let pad = 3i32;

    let left = pad as f32;
    let top = pad as f32;
    let right = (w - pad) as f32;
    let bottom = (body_h - pad) as f32;
    let tail_cx = (w as f32) * 0.5;

    for y in 0..(height as i32) {
        let fy = y as f32 + 0.5;
        for x in 0..w {
            let fx = x as f32 + 0.5;

            // Signed distance to rounded rectangle body
            let cx = fx.clamp(left + radius, right - radius);
            let cy = fy.clamp(top + radius, bottom - radius);
            let dx = fx - cx;
            let dy = fy - cy;
            let mut dist = (dx * dx + dy * dy).sqrt() - radius;

            // Union with directional bottom tail triangle
            if fy >= bottom - 2.0 && fy <= (height as f32) - 2.0 {
                let t = (fy - (bottom - 2.0)) / (tail_h as f32);
                let half_w = ((1.0 - t) * 9.0).max(0.0);
                let tail_dist = (fx - tail_cx).abs() - half_w;
                if tail_dist < dist {
                    dist = tail_dist;
                }
            }

            // Outer boundary = outer_ring_w outside rounded box
            let outer_edge = outer_ring_w;
            if dist > outer_edge + 1.0 {
                continue;
            }

            // Anti-aliased outer coverage
            let cov = (outer_edge + 0.5 - dist).clamp(0.0, 1.0);
            if cov <= 0.001 {
                continue;
            }

            let (r, g, b, a_f) = if dist > 0.0 {
                if style.light {
                    (148, 144, 154, 0.86 * cov)
                } else {
                    (11, 7, 19, 0.94 * cov)
                }
            } else if dist > -mood_ring_w {
                // Inner Mood Border (#FF9DBE / mood tint)
                (mr, mg, mb, 0.98 * cov)
            } else {
                let gy = ((fy - top) / (bottom - top).max(1.0)).clamp(0.0, 1.0);
                let channel = |i: usize| {
                    let a = f32::from(start[i]);
                    (a + (f32::from(end[i]) - a) * gy) as u8
                };
                (channel(0), channel(1), channel(2), 0.94 * cov)
            };

            let a = (a_f * 255.0).round().clamp(0.0, 255.0) as u8;
            let pr = ((u16::from(r) * u16::from(a) + 127) / 255) as u8;
            let pg = ((u16::from(g) * u16::from(a) + 127) / 255) as u8;
            let pb = ((u16::from(b) * u16::from(a) + 127) / 255) as u8;

            let idx = ((y as usize) * (width as usize) + (x as usize)) * 4;
            if bgra {
                buf[idx] = pb;
                buf[idx + 1] = pg;
                buf[idx + 2] = pr;
                buf[idx + 3] = a;
            } else {
                buf[idx] = pr;
                buf[idx + 1] = pg;
                buf[idx + 2] = pb;
                buf[idx + 3] = a;
            }
        }
    }
    buf
}

#[derive(Clone, Debug)]
pub struct BubbleState {
    pub visible: bool,
    pub text: String,
    pub mood: String,
    pub anchor: PetAnchor,
    pub hide_at: Option<Instant>,
    pub turn_id: Option<String>,
    pet_visible: bool,
    style: BubbleStyle,
}

impl BubbleState {
    fn dismiss(&mut self) -> Option<String> {
        self.visible = false;
        self.hide_at = None;
        self.turn_id.take()
    }

    fn expire(&mut self, now: Instant) {
        if self.hide_at.is_some_and(|end| end <= now) {
            self.dismiss();
        }
    }
}

type OpenReply = Arc<dyn Fn(String) + Send + Sync>;

/// Platform-adaptive speech bubble controller.
pub struct SpeechBubbleHost {
    state: Arc<Mutex<BubbleState>>,
    #[cfg(target_os = "windows")]
    win32: Option<win32_bubble::Win32BubbleHandle>,
    #[cfg(target_os = "linux")]
    wayland: Option<Mutex<wayland_bubble::WaylandBubbleHandle>>,
}

impl SpeechBubbleHost {
    /// Creates a bubble controller (spawning the native transparent layered window on Windows
    /// or `meapet-layer-shell` Wayland overlay surface on Linux when `gui_enabled = true`).
    pub fn new(gui_enabled: bool) -> Self {
        Self::with_reply_handler(gui_enabled, Arc::new(|_| {}))
    }

    pub fn with_reply_handler(gui_enabled: bool, open: OpenReply) -> Self {
        #[cfg(not(target_os = "windows"))]
        let _ = open;
        let state = Arc::new(Mutex::new(BubbleState {
            visible: false,
            text: String::new(),
            mood: "neutral".to_string(),
            anchor: PetAnchor::default(),
            hide_at: None,
            turn_id: None,
            pet_visible: true,
            style: BubbleStyle::default(),
        }));

        #[cfg(target_os = "windows")]
        let win32 = if gui_enabled {
            win32_bubble::Win32BubbleHandle::spawn(Arc::clone(&state), open).ok()
        } else {
            None
        };
        #[cfg(target_os = "linux")]
        let wayland = if gui_enabled {
            wayland_bubble::WaylandBubbleHandle::init()
                .ok()
                .map(Mutex::new)
        } else {
            None
        };
        #[cfg(not(any(target_os = "windows", target_os = "linux")))]
        let _ = gui_enabled;

        Self {
            state,
            #[cfg(target_os = "windows")]
            win32,
            #[cfg(target_os = "linux")]
            wayland,
        }
    }

    pub fn apply_appearance(&self, cfg: &meapet_config::ConfigV2) {
        let style = BubbleStyle::resolve(&cfg.ui.theme, &cfg.ui.text_color, cfg.display.font_scale);
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if style != state.style {
            state.style = style;
            let visible = state.visible;
            drop(state);
            if visible {
                self.refresh();
            }
        }
    }

    pub fn set_pet_visible(&self, visible: bool) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.pet_visible = visible;
        if !visible {
            state.dismiss();
        }
        drop(state);
        self.refresh();
    }

    pub fn set_anchor(&self, anchor: PetAnchor) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.anchor = anchor;
        let refresh = state.visible;
        drop(state);
        if refresh {
            self.refresh();
        }
    }

    pub fn show(&self, text: impl Into<String>, mood: impl Into<String>, duration_ms: Option<u64>) {
        self.show_reply(None, text.into(), mood.into(), duration_ms);
    }

    pub fn show_reply(
        &self,
        turn_id: Option<&str>,
        text: String,
        mood: String,
        duration_ms: Option<u64>,
    ) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if !state.pet_visible {
            return;
        }
        state.visible = true;
        state.turn_id = turn_id
            .filter(|id| id.starts_with("turn-") || id.starts_with("owner:"))
            .map(String::from);
        state.text = text;
        state.mood = mood;
        state.hide_at = duration_ms
            .filter(|&ms| ms != 0)
            .and_then(|ms| Instant::now().checked_add(Duration::from_millis(ms)));
        drop(state);
        self.refresh();
    }

    pub fn hide_turn(&self, id: &str) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.turn_id.as_deref() != Some(id) {
            return;
        }
        state.dismiss();
        drop(state);
        self.refresh();
    }

    pub fn hide(&self) {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .dismiss();
        self.refresh();
    }

    fn refresh(&self) {
        #[cfg(target_os = "windows")]
        if let Some(w) = &self.win32 {
            w.refresh();
        }
        #[cfg(target_os = "linux")]
        if let Some(wl) = &self.wayland {
            let s = self.snapshot();
            let mut wl = wl.lock().unwrap_or_else(|e| e.into_inner());
            if s.visible {
                wl.show(&s.text, &s.mood, s.anchor, s.style);
            } else {
                wl.hide();
            }
        }
    }

    pub fn snapshot(&self) -> BubbleState {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.expire(Instant::now());
        state.clone()
    }
}

#[cfg(target_os = "windows")]
mod win32_bubble {
    use super::{BubbleState, OpenReply};
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr;
    use std::sync::{mpsc, Arc, Mutex};
    use std::thread::{self, JoinHandle};
    use std::time::Instant;

    use windows_sys::Win32::Foundation::{
        COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM,
    };
    use windows_sys::Win32::Graphics::Gdi::{
        CreateCompatibleDC, CreateDIBSection, CreateFontW, DeleteDC, DeleteObject, DrawTextW,
        MonitorFromPoint, SelectObject, SetBkMode, SetTextColor, AC_SRC_ALPHA, AC_SRC_OVER,
        BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS, DT_CALCRECT, DT_LEFT,
        DT_NOPREFIX, DT_WORDBREAK, FW_NORMAL, MONITOR_DEFAULTTONEAREST, TRANSPARENT,
    };
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW, KillTimer,
        PostMessageW, PostQuitMessage, RegisterClassW, SetTimer, ShowWindow, TranslateMessage,
        UpdateLayeredWindow, CS_HREDRAW, CS_VREDRAW, MSG, SW_HIDE, SW_SHOWNOACTIVATE, ULW_ALPHA,
        WM_DESTROY, WM_LBUTTONDOWN, WM_TIMER, WM_USER, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE,
        WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
    };

    use super::{compute_bubble_origin, rasterize_with_style, BubbleStyle, PetAnchor};

    const WM_BUBBLE_CMD: u32 = WM_USER + 101;
    const HIDE_TIMER_ID: usize = 1;

    const WM_BUBBLE_CLICK: u32 = WM_USER + 102;
    const WM_BUBBLE_QUIT: u32 = WM_USER + 103;

    pub struct Win32BubbleHandle {
        hwnd: isize,
        join: Option<JoinHandle<()>>,
    }

    impl Win32BubbleHandle {
        pub fn spawn(state: Arc<Mutex<BubbleState>>, open: OpenReply) -> Result<Self, String> {
            let (ready_tx, ready_rx) = mpsc::channel::<Result<isize, String>>();

            let join = thread::Builder::new()
                .name("meapet-win32-bubble".to_string())
                .spawn(move || run_bubble_thread(state, open, ready_tx))
                .map_err(|e| format!("spawn bubble thread failed: {e}"))?;

            let hwnd = ready_rx
                .recv()
                .map_err(|_| "bubble thread exited before init".to_string())??;

            Ok(Self {
                hwnd,
                join: Some(join),
            })
        }

        pub fn refresh(&self) {
            unsafe {
                PostMessageW(self.hwnd as HWND, WM_BUBBLE_CMD, 0, 0);
            }
        }
    }

    impl Drop for Win32BubbleHandle {
        fn drop(&mut self) {
            unsafe {
                PostMessageW(self.hwnd as HWND, WM_BUBBLE_QUIT, 0, 0);
            }
            if let Some(jh) = self.join.take() {
                let _ = jh.join();
            }
        }
    }

    fn to_wide(s: &str) -> Vec<u16> {
        OsStr::new(s).encode_wide().chain(Some(0)).collect()
    }

    unsafe extern "system" fn bubble_wndproc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match msg {
            WM_LBUTTONDOWN => {
                PostMessageW(hwnd, WM_BUBBLE_CLICK, 0, 0);
                0
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                0
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }

    fn run_bubble_thread(
        state: Arc<Mutex<BubbleState>>,
        open: OpenReply,
        ready_tx: mpsc::Sender<Result<isize, String>>,
    ) {
        unsafe {
            let hinst: HINSTANCE = GetModuleHandleW(ptr::null());
            let class_name = to_wide("MeaPetSpeechBubbleClass");
            let wc = WNDCLASSW {
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(bubble_wndproc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: hinst,
                hIcon: ptr::null_mut(),
                hCursor: ptr::null_mut(),
                hbrBackground: ptr::null_mut(),
                lpszMenuName: ptr::null(),
                lpszClassName: class_name.as_ptr(),
            };
            RegisterClassW(&wc);

            let hwnd = CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                class_name.as_ptr(),
                to_wide("MeaPet Bubble").as_ptr(),
                WS_POPUP,
                100,
                100,
                260,
                72,
                ptr::null_mut(),
                ptr::null_mut(),
                hinst,
                ptr::null(),
            );
            if hwnd.is_null() {
                let _ = ready_tx.send(Err("CreateWindowExW failed for speech bubble".to_string()));
                return;
            }
            let _ = ready_tx.send(Ok(hwnd as isize));

            let mut msg: MSG = std::mem::zeroed();
            let mut displayed = None;
            while GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {
                if msg.message == WM_BUBBLE_QUIT {
                    DestroyWindow(hwnd);
                    return;
                }
                if msg.message == WM_BUBBLE_CLICK {
                    let mut current = state.lock().unwrap_or_else(|e| e.into_inner());
                    current.expire(Instant::now());
                    if current.visible && current.turn_id == displayed {
                        let target = current.dismiss();
                        drop(current);
                        KillTimer(hwnd, HIDE_TIMER_ID);
                        ShowWindow(hwnd, SW_HIDE);
                        displayed = None;
                        if let Some(id) = target {
                            open(id);
                        }
                    }
                    continue;
                }
                if msg.message == WM_BUBBLE_CMD
                    || (msg.message == WM_TIMER && msg.wParam == HIDE_TIMER_ID)
                {
                    let now = Instant::now();
                    let snapshot = {
                        let mut current = state.lock().unwrap_or_else(|e| e.into_inner());
                        current.expire(now);
                        current.clone()
                    };
                    KillTimer(hwnd, HIDE_TIMER_ID);
                    displayed = snapshot.turn_id;
                    if snapshot.visible {
                        render_layered_bubble(
                            hwnd,
                            &snapshot.text,
                            &snapshot.mood,
                            snapshot.anchor,
                            snapshot.style,
                        );
                        ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                        if let Some(deadline) = snapshot.hide_at {
                            let ms = deadline
                                .saturating_duration_since(now)
                                .as_millis()
                                .clamp(1, u32::MAX as u128);
                            SetTimer(hwnd, HIDE_TIMER_ID, ms as u32, None);
                        }
                    } else {
                        ShowWindow(hwnd, SW_HIDE);
                    }
                    continue;
                }
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }

    unsafe fn monitor_dpi_for_anchor(anchor: PetAnchor) -> u32 {
        let pt = POINT {
            x: anchor.x + (anchor.width / 2) as i32,
            y: anchor.y,
        };
        let mon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        if mon.is_null() {
            return 96;
        }
        let (mut dx, mut dy) = (96u32, 96u32);
        if GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy) == 0 && dx >= 96 {
            dx.clamp(96, 288)
        } else {
            96
        }
    }

    unsafe fn render_layered_bubble(
        hwnd: HWND,
        text: &str,
        mood: &str,
        anchor: PetAnchor,
        style: BubbleStyle,
    ) {
        let dpi = monitor_dpi_for_anchor(anchor);
        let scaled = style.scaled_for_dpi(dpi);
        let mem_dc = CreateCompatibleDC(ptr::null_mut());
        if mem_dc.is_null() {
            return;
        }

        let font_face = to_wide("Microsoft YaHei UI");
        let hfont = CreateFontW(
            -(scaled.font_px as i32),
            0,
            0,
            0,
            FW_NORMAL as i32,
            0,
            0,
            0,
            1,
            0,
            0,
            4,
            0,
            font_face.as_ptr(),
        );
        let old_font = if !hfont.is_null() {
            SelectObject(mem_dc, hfont)
        } else {
            ptr::null_mut()
        };

        let wide_text = to_wide(text);
        let text_len = (wide_text.len().saturating_sub(1)) as i32;
        let max_inner_w = BubbleStyle::max_text_width(dpi) as i32;
        let mut calc_rect = RECT {
            left: 0,
            top: 0,
            right: max_inner_w,
            bottom: 0,
        };
        let (w, h) = if text_len > 0 {
            DrawTextW(
                mem_dc,
                wide_text.as_ptr(),
                text_len,
                &mut calc_rect,
                DT_LEFT | DT_WORDBREAK | DT_NOPREFIX | DT_CALCRECT,
            );
            let measured_w = (calc_rect.right - calc_rect.left).max(1) as u32;
            let measured_h = (calc_rect.bottom - calc_rect.top).max(1) as u32;
            scaled.clamp_box(measured_w, measured_h, dpi)
        } else {
            let (base_w, base_h) = style.measure(text);
            (((base_w * dpi) + 48) / 96, ((base_h * dpi) + 48) / 96)
        };

        let (x, y) = compute_bubble_origin(anchor, w, h);
        let chrome = rasterize_with_style(w, h, mood, true, scaled);

        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w as i32,
                biHeight: -(h as i32), // top-down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                biSizeImage: 0,
                biXPelsPerMeter: 0,
                biYPelsPerMeter: 0,
                biClrUsed: 0,
                biClrImportant: 0,
            },
            bmiColors: [std::mem::zeroed()],
        };
        let mut bits: *mut std::ffi::c_void = ptr::null_mut();
        let hbm = CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut bits, ptr::null_mut(), 0);
        if hbm.is_null() || bits.is_null() {
            if !hbm.is_null() {
                DeleteObject(hbm);
            }
            if !old_font.is_null() {
                SelectObject(mem_dc, old_font);
            }
            if !hfont.is_null() {
                DeleteObject(hfont);
            }
            DeleteDC(mem_dc);
            return;
        }

        let dst = std::slice::from_raw_parts_mut(bits as *mut u8, (w as usize) * (h as usize) * 4);
        dst.copy_from_slice(&chrome);

        let old_bm = SelectObject(mem_dc, hbm);

        SetBkMode(mem_dc, TRANSPARENT as i32);
        let [r, g, b] = scaled.foreground;
        SetTextColor(mem_dc, COLORREF::from_le_bytes([r, g, b, 0]));

        let pad_x = ((16 * dpi + 48) / 96) as i32;
        let pad_top = ((11 * dpi + 48) / 96) as i32;
        let pad_bottom = ((20 * dpi + 48) / 96) as i32;
        let mut text_rect = RECT {
            left: pad_x,
            top: pad_top,
            right: (w as i32) - pad_x,
            bottom: (h as i32) - pad_bottom,
        };
        DrawTextW(
            mem_dc,
            wide_text.as_ptr(),
            text_len,
            &mut text_rect,
            DT_LEFT | DT_WORDBREAK | DT_NOPREFIX,
        );

        // GDI may zero alpha even for black glyphs. Compare against the
        // original buffer instead of guessing coverage from RGB brightness.
        for (px, before) in dst.chunks_exact_mut(4).zip(chrome.chunks_exact(4)) {
            if before[3] > 0 && px != before {
                px[3] = 255;
            }
        }

        let pt_dst = POINT { x, y };
        let sz = SIZE {
            cx: w as i32,
            cy: h as i32,
        };
        let pt_src = POINT { x: 0, y: 0 };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };

        UpdateLayeredWindow(
            hwnd,
            ptr::null_mut(),
            &pt_dst,
            &sz,
            mem_dc,
            &pt_src,
            0,
            &blend,
            ULW_ALPHA,
        );

        if !old_font.is_null() {
            SelectObject(mem_dc, old_font);
        }
        if !hfont.is_null() {
            DeleteObject(hfont);
        }
        SelectObject(mem_dc, old_bm);
        DeleteObject(hbm);
        DeleteDC(mem_dc);
    }
}

#[cfg(target_os = "linux")]
mod wayland_bubble {
    use meapet_layer_shell::{LayerShell, LayerSurfaceHandle};

    use super::{compute_bubble_origin, rasterize_with_style, BubbleStyle, PetAnchor};

    pub struct WaylandBubbleHandle {
        surface: Option<LayerSurfaceHandle>,
        font: ab_glyph::FontVec,
    }

    impl WaylandBubbleHandle {
        pub fn init() -> Result<Self, String> {
            if std::env::var_os("WAYLAND_DISPLAY").is_none() {
                return Err("WAYLAND_DISPLAY not set".to_string());
            }
            LayerShell::init().map_err(|e| e.to_string())?;
            let font = super::glyph::system_font().ok_or("未找到可用的气泡字体")?;
            Ok(Self {
                surface: None,
                font,
            })
        }

        pub(super) fn show(
            &mut self,
            text: &str,
            mood: &str,
            anchor: PetAnchor,
            style: BubbleStyle,
        ) {
            let (w, h) = style.measure(text);
            let (x, y) = compute_bubble_origin(anchor, w, h);
            let mut rgba = rasterize_with_style(w, h, mood, false, style);
            super::glyph::paint(&mut rgba, w, text, style, &self.font);
            if let Some(old) = self.surface.take() {
                let _ = LayerShell::destroy_surface(old);
            }
            if let Ok(handle) = LayerShell::create_surface(w, h, x, y) {
                let _ = LayerShell::set_click_through(handle, true);
                let _ = LayerShell::update_pixels(handle, &rgba, w, h);
                self.surface = Some(handle);
            }
        }

        pub fn hide(&mut self) {
            if let Some(old) = self.surface.take() {
                let _ = LayerShell::destroy_surface(old);
            }
        }
    }

    impl Drop for WaylandBubbleHandle {
        fn drop(&mut self) {
            self.hide();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partial_owner_reply_updates_one_bubble_and_late_stop_is_scoped() {
        let host = SpeechBubbleHost::new(false);
        for prefix in ["请", "请告诉我", "请告诉我号码。"] {
            host.show_reply(Some("owner:qa:1"), prefix.into(), "neutral".into(), None);
            assert_eq!(host.snapshot().text, prefix);
            assert!(host.snapshot().visible);
        }
        host.hide_turn("owner:qa:0");
        assert!(host.snapshot().visible);
        host.hide_turn("owner:qa:1");
        assert!(!host.snapshot().visible);
    }

    #[test]
    fn hidden_expired_and_non_chat_bubbles_never_reopen_a_previous_turn() {
        let host = SpeechBubbleHost::new(false);
        host.show_reply(Some("turn-42"), "第一段".into(), "happy".into(), None);
        assert_eq!(host.snapshot().turn_id.as_deref(), Some("turn-42"));
        host.show_reply(Some("care-rest"), "休息".into(), "neutral".into(), None);
        assert!(host.snapshot().turn_id.is_none());
        host.set_pet_visible(false);
        host.show_reply(Some("turn-43"), "隐藏时".into(), "happy".into(), None);
        host.set_pet_visible(true);
        assert!(!host.snapshot().visible);
        host.show_reply(Some("turn-44"), "回复".into(), "happy".into(), Some(500));
        let mut state = host.snapshot();
        state.expire(Instant::now() + Duration::from_secs(1));
        assert!(!state.visible);
        assert!(state.dismiss().is_none());
    }

    #[test]
    fn bubble_rasterizer_preserves_premultiplied_alpha_invariant_with_zero_fringe() {
        let (w, h) = measure_bubble_size("你好呀，主人！今天也要开心哦～");
        let buf = rasterize_bubble_chrome(w, h, "happy", true);
        assert_eq!(buf.len(), (w as usize) * (h as usize) * 4);
        let mut opaque_pixels = 0usize;
        for px in buf.chunks_exact(4) {
            let (b, g, r, a) = (px[0], px[1], px[2], px[3]);
            assert!(
                r <= a && g <= a && b <= a,
                "premul violation: ({r},{g},{b},{a})"
            );
            if a > 200 {
                opaque_pixels += 1;
            }
        }
        assert!(opaque_pixels > 1000);
    }

    #[test]
    fn bubble_anchor_positions_cleanly_above_pet_window() {
        let anchor = PetAnchor {
            x: 800,
            y: 400,
            width: 240,
            height: 480,
        };
        let (x, y) = compute_bubble_origin(anchor, 300, 80);
        assert_eq!(x, 770);
        assert_eq!(y, 312);
    }
}
