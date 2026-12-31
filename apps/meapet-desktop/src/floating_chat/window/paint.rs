//! Keep the real EDIT, BUTTON and STATIC windows. Owner drawing changes only
//! the surfaces around the editor, never the IME, caret or text selection.
use super::*;
use windows_sys::Win32::UI::Controls::{ODS_DISABLED, ODS_FOCUS, ODS_SELECTED};

#[derive(Clone, Copy)]
pub(super) struct Skin {
    surface: u32,
    ink: u32,
    muted: u32,
    edge: u32,
    accent: u32,
    tint: u32,
    button: u32,
    input: u32,
    on_accent: u32,
}

impl Skin {
    // Same color tokens as meapet-native-panel, which is a separate process.
    pub(super) fn new(light: bool) -> Self {
        let colors: [u32; 9] = if light {
            [
                0xfdfcfd, 0x242230, 0x5f5b6a, 0xe6e1e7, 0xaa2458, 0xfbe6ee, 0xf2eef3, 0xffffff,
                0xffffff,
            ]
        } else {
            [
                0x1e1e24, 0xf7f5fa, 0xbcbac8, 0x383640, 0xffa7c4, 0x492c3b, 0x332f3a, 0x292830,
                0x2c1020,
            ]
        };
        let [surface, ink, muted, edge, accent, tint, button, input, on_accent] =
            colors.map(|rgb| (rgb & 0xff00) | ((rgb & 0xff) << 16) | (rgb >> 16));
        Self {
            surface,
            ink,
            muted,
            edge,
            accent,
            tint,
            button,
            input,
            on_accent,
        }
    }
}

#[derive(Clone, Copy, Default)]
pub(super) struct Scroll {
    pub(super) view: i32,
    content: i32,
    offset: i32,
}

impl Scroll {
    fn max(self) -> i32 {
        (self.content - self.view).max(0)
    }

    fn thumb(self, min: i32) -> (i32, i32) {
        if self.max() == 0 {
            return (0, self.view);
        }
        let len = (self.view * self.view / self.content)
            .max(min)
            .min(self.view);
        let start = (self.offset as i64 * (self.view - len) as i64 / self.max() as i64) as i32;
        (start, len)
    }

    fn seek(&mut self, top: i32, min: i32) {
        let (current, len) = self.thumb(min);
        if top == current {
            return;
        }
        let travel = self.view - len;
        if travel > 0 {
            self.offset = (top.clamp(0, travel) as i64 * self.max() as i64 / travel as i64) as i32;
        }
    }

    fn grab(self, y: i32, min: i32) -> i32 {
        let (top, len) = self.thumb(min);
        if (top..top + len).contains(&y) {
            y - top
        } else {
            len / 2
        }
    }
}

fn point(lp: LPARAM) -> (i32, i32) {
    (lp as i16 as i32, (lp >> 16) as i16 as i32)
}

fn inset(r: RECT, n: i32) -> RECT {
    RECT {
        left: r.left + n,
        top: r.top + n,
        right: r.right - n,
        bottom: r.bottom - n,
    }
}

unsafe fn round(dc: HDC, r: RECT, color: u32, diameter: i32) {
    SetDCBrushColor(dc, color);
    RoundRect(
        dc,
        r.left,
        r.top,
        r.right + 1,
        r.bottom + 1,
        diameter,
        diameter,
    );
}

// Each surface is fully repainted into one offscreen buffer. No intermediate
// brush, control background or old font is exposed while resizing.
unsafe fn buffered(dst: HDC, rect: RECT, bg: u32, draw: impl FnOnce(HDC)) {
    let (w, h) = (rect.right, rect.bottom);
    if dst.is_null() || w <= 0 || h <= 0 {
        return;
    }
    let mem = CreateCompatibleDC(dst);
    let bmp = if mem.is_null() {
        null_mut()
    } else {
        CreateCompatibleBitmap(dst, w, h)
    };
    let dc = if bmp.is_null() { dst } else { mem };
    let saved = SaveDC(dc);
    if !bmp.is_null() {
        SelectObject(dc, bmp);
    }
    SelectObject(dc, GetStockObject(NULL_PEN));
    let brush = GetStockObject(DC_BRUSH);
    SelectObject(dc, brush);
    SetDCBrushColor(dc, bg);
    FillRect(dc, &rect, brush);
    SetBkMode(dc, TRANSPARENT as i32);
    draw(dc);
    if !bmp.is_null() {
        BitBlt(dst, 0, 0, w, h, dc, 0, 0, SRCCOPY);
    }
    RestoreDC(dc, saved);
    if !mem.is_null() {
        DeleteDC(mem);
    }
    if !bmp.is_null() {
        DeleteObject(bmp);
    }
}

const WRAP: u32 = DT_WORDBREAK | DT_EDITCONTROL | DT_NOPREFIX;

impl Editor {
    fn px(&self, n: i32) -> i32 {
        (n * self.dpi.get() + 48) / 96
    }

    fn frame(&self) -> RECT {
        RECT {
            left: self.px(12),
            top: self.px(10),
            right: self.px(334),
            bottom: self.px(46),
        }
    }

    pub(super) fn in_edit_frame(&self, lp: LPARAM) -> bool {
        let (x, y) = point(lp);
        let r = self.frame();
        (r.left..r.right).contains(&x) && (r.top..r.bottom).contains(&y)
    }

    pub(super) unsafe fn measure(&self, label: &[u16], width: i32) -> (i32, Scroll) {
        let dc = GetDC(self.hwnd);
        let old = SelectObject(dc, self.font.get());
        let mut tm: TEXTMETRICW = std::mem::zeroed();
        GetTextMetricsW(dc, &mut tm);
        let line = tm.tmHeight.max(self.px(18)).max(1);
        let measure = |w| {
            let mut r = RECT {
                right: w,
                ..std::mem::zeroed()
            };
            DrawTextW(dc, label.as_ptr(), -1, &mut r, WRAP | DT_CALCRECT);
            r.bottom.max(line)
        };
        let mut content = measure(width);
        let view = content.min(line * 6);
        if content > view {
            content = measure(width - self.px(16));
        }
        SelectObject(dc, old);
        ReleaseDC(self.hwnd, dc);
        (
            line + self.px(2),
            Scroll {
                view,
                content,
                offset: 0,
            },
        )
    }

    pub(super) unsafe fn control_color(&self, dc: HDC, hwnd: HWND) -> LRESULT {
        let p = self.skin.get();
        let edit = hwnd == self.child(EDIT);
        let bg = if edit { p.input } else { p.surface };
        SetBkColor(dc, bg);
        SetTextColor(
            dc,
            if edit && !self.pending.get() {
                p.ink
            } else {
                p.muted
            },
        );
        SetDCBrushColor(dc, bg);
        GetStockObject(DC_BRUSH) as LRESULT
    }

    pub(super) unsafe fn paint_frame(&self) {
        let mut ps: PAINTSTRUCT = std::mem::zeroed();
        let dc = BeginPaint(self.hwnd, &mut ps);
        let mut r: RECT = std::mem::zeroed();
        GetClientRect(self.hwnd, &mut r);
        let p = self.skin.get();
        buffered(dc, r, p.edge, |dc| {
            round(dc, inset(r, self.px(1)), p.surface, self.px(24));
            let focus = GetFocus() == self.child(EDIT) && !self.pending.get();
            let color = if focus {
                p.accent
            } else if self.hot.get() == EDIT {
                p.muted
            } else {
                p.edge
            };
            round(dc, self.frame(), color, self.px(19));
            let width = self.px(if focus { 2 } else { 1 }).max(1);
            round(
                dc,
                inset(self.frame(), width),
                p.input,
                self.px(19) - 2 * width,
            );
        });
        EndPaint(self.hwnd, &ps);
    }

    pub(super) unsafe fn paint_child(&self, item: &DRAWITEMSTRUCT) {
        let id = item.CtlID as usize;
        let mut label = vec![0u16; GetWindowTextLengthW(item.hwndItem) as usize + 1];
        GetWindowTextW(item.hwndItem, label.as_mut_ptr(), label.len() as i32);
        let p = self.skin.get();
        let mut r = item.rcItem;
        buffered(item.hDC, r, p.surface, |dc| {
            SelectObject(dc, self.font.get());
            if id == STATUS {
                let s = self.scroll.get();
                if s.max() > 0 {
                    let (top, length) = s.thumb(self.px(20));
                    let rail = RECT {
                        left: r.right - self.px(9),
                        right: r.right - self.px(4),
                        ..r
                    };
                    let color = if self.drag.get().is_some() || self.hot.get() == STATUS {
                        p.accent
                    } else {
                        p.muted
                    };
                    round(dc, rail, p.edge, self.px(5));
                    round(
                        dc,
                        RECT {
                            top,
                            bottom: top + length,
                            ..rail
                        },
                        color,
                        self.px(5),
                    );
                    r.right -= self.px(16);
                    r.top -= s.offset;
                    r.bottom = r.top + s.content;
                }
                SetTextColor(dc, p.muted);
                DrawTextW(dc, label.as_ptr(), -1, &mut r, WRAP);
                return;
            }
            let pressed = item.itemState & ODS_SELECTED != 0;
            let disabled = item.itemState & ODS_DISABLED != 0;
            let focus = item.itemState & ODS_FOCUS != 0;
            let hot = self.hot.get() == id;
            let (fill, ink) = if disabled {
                (p.button, p.muted)
            } else if pressed {
                (p.tint, p.accent)
            } else if id == SEND {
                (p.accent, p.on_accent)
            } else if hot {
                (p.tint, p.accent)
            } else {
                (p.button, p.ink)
            };
            let edge = if disabled {
                p.edge
            } else if focus || (hot && id == SEND) {
                p.ink
            } else if hot || pressed {
                p.accent
            } else {
                fill
            };
            let width = self.px(if focus { 2 } else { 1 }).max(1);
            round(dc, r, edge, self.px(17));
            round(dc, inset(r, width), fill, self.px(17) - 2 * width);
            if pressed {
                r.top += self.px(2);
            }
            SetTextColor(dc, ink);
            DrawTextW(
                dc,
                label.as_ptr(),
                -1,
                &mut r,
                DT_CENTER | DT_SINGLELINE | DT_NOPREFIX | DT_VCENTER,
            );
        });
    }

    pub(super) unsafe fn refresh_control(&self, id: usize) {
        if id == EDIT {
            InvalidateRect(self.hwnd, &self.frame(), 0);
        } else if id != 0 {
            let control = self.child(id);
            if !control.is_null() {
                InvalidateRect(control, null(), 0);
            }
        }
    }

    pub(super) unsafe fn hover(&self, hwnd: HWND, id: usize) {
        if self.tracking.replace(hwnd) != hwnd {
            let mut track = TRACKMOUSEEVENT {
                cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: hwnd,
                dwHoverTime: 0,
            };
            TrackMouseEvent(&mut track);
        }
        let prev = self.hot.replace(id);
        if prev != id {
            self.refresh_control(prev);
            self.refresh_control(id);
        }
    }

    pub(super) unsafe fn leave(&self, hwnd: HWND) {
        if self.tracking.get() == hwnd {
            self.tracking.set(null_mut());
            self.refresh_control(self.hot.replace(0));
        }
    }

    pub(super) unsafe fn end_drag(&self) {
        if self.drag.take().is_some() && GetCapture() == self.child(STATUS) {
            ReleaseCapture();
        }
    }

    pub(super) unsafe fn scroll_pointer(&self, hwnd: HWND, msg: u32, lp: LPARAM) -> bool {
        let mut s = self.scroll.get();
        if s.max() == 0 {
            return false;
        }
        let min = self.px(20);
        let (x, y) = point(lp);
        match msg {
            WM_LBUTTONDOWN if x >= self.px(392 - 16) => {
                self.drag.set(Some(s.grab(y, min)));
                SetCapture(hwnd);
            }
            WM_MOUSEMOVE | WM_LBUTTONUP if self.drag.get().is_some() => {}
            WM_CAPTURECHANGED | WM_CANCELMODE if self.drag.get().is_some() => {
                self.end_drag();
                self.refresh_control(STATUS);
                return true;
            }
            _ => return false,
        }
        if let Some(grab) = self.drag.get() {
            s.seek(y - grab, min);
            self.scroll.set(s);
            if msg == WM_LBUTTONUP {
                self.end_drag();
            }
            self.refresh_control(STATUS);
        }
        true
    }

    pub(super) unsafe fn scroll_wheel(&self, wp: WPARAM, lp: LPARAM) -> bool {
        let mut s = self.scroll.get();
        if s.max() == 0 || self.composing.get() {
            return false;
        }
        let mut r: RECT = std::mem::zeroed();
        GetWindowRect(self.child(STATUS), &mut r);
        let (x, y) = point(lp);
        if !(r.left..r.right).contains(&x) || !(r.top..r.bottom).contains(&y) {
            return false;
        }
        let delta = (wp >> 16) as i16 as i32;
        s.offset = (s.offset - delta * self.px(40) / WHEEL_DELTA as i32).clamp(0, s.max());
        self.scroll.set(s);
        self.refresh_control(STATUS);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_track_for_fitting_messages_or_single_line_hints() {
        for content in [0, 20, 100, 120] {
            let s = Scroll {
                view: 120,
                content,
                offset: 0,
            };
            assert_eq!(s.max(), 0);
            assert_eq!(s.thumb(20), (0, 120));
        }
    }

    #[test]
    fn status_click_drag_and_outside_release_clamp_to_visible_bounds() {
        let mut s = Scroll {
            view: 120,
            content: 1320,
            offset: 333,
        };
        let (start, length) = s.thumb(20);
        assert_eq!(length, 20);
        let pointer = start + 3;
        let grab = s.grab(pointer, 20);
        s.seek(pointer - grab, 20);
        assert_eq!(s.offset, 333, "grabbing the thumb must not jump");
        let center = s.grab(60, 20);
        s.seek(60 - center, 20);
        assert_eq!(s.offset, 600);
        s.seek(999, 20);
        assert_eq!(s.offset, 1200);
        assert_eq!(s.thumb(20), (100, 20));
        s.seek(-250, 20);
        assert_eq!(s.offset, 0);
        assert_eq!(point(0xfffe_fffdu32 as isize), (-3, -2));
    }

    #[test]
    fn both_palettes_keep_text_readable_on_all_surfaces() {
        fn luminance(bgr: u32) -> f64 {
            let [r, g, b] = [0, 8, 16].map(|shift| {
                let v = ((bgr >> shift) & 255) as f64 / 255.0;
                if v <= 0.04045 {
                    v / 12.92
                } else {
                    ((v + 0.055) / 1.055).powf(2.4)
                }
            });
            0.2126 * r + 0.7152 * g + 0.0722 * b
        }
        for light in [true, false] {
            let p = Skin::new(light);
            for (text, bg) in [
                (p.ink, p.input),
                (p.ink, p.button),
                (p.muted, p.surface),
                (p.muted, p.button),
                (p.on_accent, p.accent),
                (p.accent, p.tint),
            ] {
                let (a, b) = (luminance(text), luminance(bg));
                assert!((a.max(b) + 0.05) / (a.min(b) + 0.05) >= 4.5);
            }
        }
    }
}
