//! Scroll the standard multiline EDIT, including the composer. The native
//! control still owns all text, selection, caret, keyboard and IME behavior.
//! Install after editor_proc, without WS_VSCROLL. Call layout after positioning
//! and refresh after palette changes. No additional child windows or timers.
use super::*;
use windows_sys::Win32::UI::{
    Controls::{
        EM_GETFIRSTVISIBLELINE, EM_GETRECT, EM_LINESCROLL, EM_REPLACESEL, EM_SCROLL,
        EM_SCROLLCARET, EM_SETRECTNP, EM_UNDO,
    },
    Shell::RemoveWindowSubclass,
};

const SUBCLASS: usize = 0x4d45_5342;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Frame {
    width: i32,
    height: i32,
    dpi: i32,
    page: i32,
    lines: i32,
    first: i32,
    background: u32,
    color: u32,
}

impl Frame {
    fn limit(self) -> i32 {
        (self.lines - self.page).max(0)
    }
    fn gutter(self) -> RECT {
        RECT {
            left: (self.width - scale(12, self.dpi)).max(1),
            right: self.width,
            top: 0,
            bottom: self.height,
        }
    }
    fn hit(self, x: i32, y: i32) -> bool {
        self.limit() > 0
            && x >= self.gutter().left
            && x < self.width
            && (0..self.height).contains(&y)
    }
    fn thumb(self) -> (RECT, i32) {
        // Use the same geometry for drawing, page clicks and capture. Leave
        // travel even on a one-line composer below the usual minimum height.
        let pad = scale(2, self.dpi);
        let span = (self.height - 2 * pad).max(2);
        let min_len = scale(26, self.dpi).min((span * 2 / 3).max(1));
        let len = (i64::from(span) * i64::from(self.page) / i64::from(self.lines.max(1)))
            .clamp(i64::from(min_len), i64::from(span - 1)) as i32;
        let travel = span - len;
        let top = pad
            + (i64::from(travel) * i64::from(self.first.clamp(0, self.limit()))
                / i64::from(self.limit().max(1))) as i32;
        let right = self.width - pad;
        (
            RECT {
                left: right - scale(6, self.dpi),
                right,
                top,
                bottom: top + len,
            },
            travel,
        )
    }

    fn drag_target(self, first: i32, dy: i32) -> i32 {
        let max = i64::from(self.limit());
        let travel = i64::from(self.thumb().1);
        let start = i64::from(first).clamp(0, max);
        let pixel = start * travel / max.max(1) + i64::from(dy);
        if dy == 0 {
            start as i32
        } else if pixel <= 0 {
            0
        } else if pixel >= travel {
            self.limit()
        } else {
            ((start * travel + i64::from(dy) * max + travel / 2) / travel).clamp(0, max) as i32
        }
    }
}

#[derive(Clone, Copy)]
enum Press {
    Page,
    Thumb { y: i32, first: i32 },
}

#[derive(Clone, Copy, Default)]
struct Field {
    frame: Frame,
    font: usize,
    hover: bool,
    press: Option<Press>,
    wheel: i32,
}

// A Win32 call can synchronously re-enter this subclass. Never keep a borrow
// alive across SendMessage, capture, native drawing or DefSubclassProc.
thread_local! {
    static FIELDS: RefCell<HashMap<usize, Field>> = RefCell::new(HashMap::new());
}
fn get(edit: HWND) -> Option<Field> {
    FIELDS.with(|m| m.borrow().get(&(edit as usize)).copied())
}
fn update(edit: HWND, set: impl FnOnce(&mut Field)) {
    FIELDS.with(|m| {
        if let Some(field) = m.borrow_mut().get_mut(&(edit as usize)) {
            set(field);
        }
    });
}

pub(super) unsafe fn attach(edit: HWND) {
    if edit.is_null() || GetWindowLongW(edit, GWL_STYLE) & ES_MULTILINE == 0 {
        return;
    }
    if get(edit).is_none() {
        if SetWindowSubclass(edit, Some(proc), SUBCLASS, 0) == 0 {
            return;
        }
        FIELDS.with(|m| m.borrow_mut().insert(edit as usize, Field::default()));
    }
    layout(edit);
}

unsafe fn line_height(edit: HWND, font: usize, dpi: i32) -> i32 {
    let dc = GetDC(edit);
    if dc.is_null() {
        return scale(21, dpi);
    }
    let old = if font != 0 {
        SelectObject(dc, font as HGDIOBJ)
    } else {
        null_mut()
    };
    let mut tm: TEXTMETRICW = zeroed();
    GetTextMetricsW(dc, &mut tm);
    if !old.is_null() {
        SelectObject(dc, old);
    }
    ReleaseDC(edit, dc);
    if tm.tmHeight > 0 {
        tm.tmHeight
    } else {
        scale(21, dpi)
    }
}

pub(super) unsafe fn layout(edit: HWND) {
    let Some(old) = get(edit) else { return };
    let mut bounds: RECT = zeroed();
    if GetClientRect(edit, &mut bounds) == 0 {
        return;
    }
    let dpi = PAINT.with(|g| g.borrow().dpi).max(96);
    let (width, height) = (bounds.right, bounds.bottom);
    if width < scale(18, dpi) || height < scale(6, dpi) {
        return;
    }
    let font = SendMessageW(edit, WM_GETFONT, 0, 0) as usize;
    if (width, height, dpi, font) == (old.frame.width, old.frame.height, old.frame.dpi, old.font) {
        return;
    }
    let mut frame = Frame {
        width,
        height,
        dpi,
        ..Frame::default()
    };
    let mut rect = paint::inset(bounds, scale(2, dpi), scale(2, dpi));
    rect.right = frame.gutter().left;
    // Reserve the same width even for empty fields. Reformatting only on
    // geometry/font changes avoids a caret jump on every character.
    SendMessageW(edit, EM_SETRECTNP, 0, (&rect as *const RECT) as LPARAM);
    SendMessageW(edit, EM_GETRECT, 0, (&mut rect as *mut RECT) as LPARAM);
    frame.page = ((rect.bottom - rect.top) / line_height(edit, font, dpi)).max(1);
    update(edit, |f| {
        f.frame = frame;
        f.font = font;
    });
    // A line break scrolls the caret before the parent grows the field.
    // Reclaim the just-created space without moving the caret or selection.
    if COMPOSER_HWND.get() == edit as usize {
        if let Some((_, now)) = sample(edit) {
            if now.first > now.limit() {
                scroll(edit, now, now.limit());
            }
        }
    }
    refresh(edit);
    InvalidateRect(edit, null(), 0);
}

// EDIT without WS_VSCROLL does not have reliable GetScrollInfo data. Use
// display lines (including soft wraps), not newline counts or text lengths.
unsafe fn sample(edit: HWND) -> Option<(Frame, Frame)> {
    let field = get(edit)?;
    let mut now = field.frame;
    if now.page == 0 {
        return None;
    }
    now.lines = (SendMessageW(edit, EM_GETLINECOUNT, 0, 0) as i32).max(1);
    now.first = (SendMessageW(edit, EM_GETFIRSTVISIBLELINE, 0, 0) as i32).max(0);
    let palette = PAINT.with(|g| g.borrow().p);
    now.background = palette.input;
    now.color = if field.hover || field.press.is_some() {
        palette.scroll_hover_hex
    } else {
        palette.scroll_hex
    };
    if now != field.frame {
        update(edit, |f| f.frame = now);
    }
    Some((field.frame, now))
}

pub(super) unsafe fn refresh(edit: HWND) {
    if let Some((old, now)) = sample(edit) {
        if old != now && (old.limit() > 0 || now.limit() > 0) {
            InvalidateRect(edit, &now.gutter(), 0);
        }
    }
}

unsafe fn draw(edit: HWND, supplied: HDC, touches_gutter: bool) {
    let Some((old, now)) = sample(edit) else {
        return;
    };
    let hint =
        COMPOSER_HWND.get() == edit as usize && !IME.get() && GetWindowTextLengthW(edit) == 0;
    if !touches_gutter && old == now && !hint {
        return;
    }
    let dc = if supplied.is_null() {
        GetDC(edit)
    } else {
        supplied
    };
    if dc.is_null() {
        return;
    }
    let saved = SaveDC(dc);
    let gutter = now.gutter();
    if saved != 0 {
        IntersectClipRect(dc, gutter.left, gutter.top, gutter.right, gutter.bottom);
    }
    paint::solid(dc, gutter, now.background);
    if now.limit() > 0 {
        let (thumb, _) = now.thumb();
        paint::fill_round_rect(
            dc,
            thumb,
            (thumb.right - thumb.left) / 2,
            argb(235, now.color),
        );
    }
    if saved != 0 {
        RestoreDC(dc, saved);
    }
    if hint {
        let mut bounds: RECT = zeroed();
        SendMessageW(edit, EM_GETRECT, 0, (&mut bounds as *mut RECT) as isize);
        bounds.left += scale(3, now.dpi);
        let saved = SaveDC(dc);
        if saved != 0 {
            PAINT.with(|g| {
                let g = g.borrow();
                SelectObject(dc, g.fonts[0]);
                SetBkMode(dc, TRANSPARENT as i32);
                SetTextColor(dc, g.p.second);
                DrawTextW(
                    dc,
                    w("和 Mea 聊聊…").as_ptr(),
                    -1,
                    &mut bounds,
                    DT_NOPREFIX | DT_SINGLELINE | DT_END_ELLIPSIS,
                );
            });
            RestoreDC(dc, saved);
        }
    }
    if supplied.is_null() {
        ReleaseDC(edit, dc);
    }
}

unsafe fn scroll(edit: HWND, frame: Frame, target: i32) {
    let delta = target.clamp(0, frame.limit()) - frame.first;
    if delta != 0 {
        SendMessageW(edit, EM_LINESCROLL, 0, delta as LPARAM);
    }
}

unsafe fn wheel(edit: HWND, wp: WPARAM, lp: LPARAM, field: Field) -> LRESULT {
    let delta = (wp >> 16) as i16 as i32;
    let f = field.frame;
    let mut point = POINT {
        x: lp as i16 as i32,
        y: (lp >> 16) as i16 as i32,
    };
    let outside = lp != 0
        && ScreenToClient(edit, &mut point) != 0
        && (!(0..f.width).contains(&point.x) || !(0..f.height).contains(&point.y));
    if outside
        || f.limit() == 0
        || (delta > 0 && f.first == 0)
        || (delta < 0 && f.first >= f.limit())
    {
        update(edit, |s| s.wheel = 0);
        let parent = GetParent(edit);
        return if parent.is_null() {
            0
        } else {
            SendMessageW(parent, WM_MOUSEWHEEL, wp, lp)
        };
    }
    let mut count = 3u32;
    SystemParametersInfoW(
        SPI_GETWHEELSCROLLLINES,
        0,
        (&mut count as *mut u32).cast(),
        0,
    );
    let step = count.min(f.page as u32) as i32; // also handles WHEEL_PAGESCROLL
    let carry = if field.wheel.signum() == delta.signum() {
        field.wheel
    } else {
        0
    };
    let units = carry + delta * step;
    update(edit, |s| s.wheel = units % WHEEL_DELTA as i32);
    scroll(edit, f, f.first - units / WHEEL_DELTA as i32);
    0
}

unsafe fn hover(edit: HWND, active: bool) {
    if get(edit).is_none_or(|f| f.hover == active) {
        return;
    }
    update(edit, |s| s.hover = active);
    if active {
        let mut track: TRACKMOUSEEVENT = zeroed();
        track.cbSize = size_of::<TRACKMOUSEEVENT>() as u32;
        track.dwFlags = TME_LEAVE;
        track.hwndTrack = edit;
        TrackMouseEvent(&mut track);
    }
    refresh(edit);
}

unsafe extern "system" fn proc(
    edit: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    _: usize,
    _: usize,
) -> LRESULT {
    let Some(field) = get(edit) else {
        return DefSubclassProc(edit, msg, wp, lp);
    };
    let f = field.frame;
    let x = lp as i16 as i32;
    let y = (lp >> 16) as i16 as i32;
    match msg {
        WM_NCDESTROY => {
            FIELDS.with(|m| m.borrow_mut().remove(&(edit as usize)));
            RemoveWindowSubclass(edit, Some(proc), SUBCLASS);
        }
        WM_PAINT | WM_PRINTCLIENT => {
            let mut dirty: RECT = zeroed();
            let touches = msg == WM_PRINTCLIENT
                || wp != 0
                || (GetUpdateRect(edit, &mut dirty, 0) != 0 && dirty.right > f.gutter().left);
            let result = DefSubclassProc(edit, msg, wp, lp);
            if msg == WM_PAINT || wp != 0 {
                draw(edit, wp as HDC, touches);
            }
            return result;
        }
        WM_MOUSEWHEEL => return wheel(edit, wp, lp, field),
        WM_SETCURSOR if (lp as u16 as u32) == HTCLIENT => {
            let mut p: POINT = zeroed();
            if field.press.is_some()
                || (GetCapture() != edit
                    && GetCursorPos(&mut p) != 0
                    && ScreenToClient(edit, &mut p) != 0
                    && f.hit(p.x, p.y))
            {
                SetCursor(LoadCursorW(null_mut(), IDC_ARROW));
                return 1;
            }
        }
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK if f.hit(x, y) && GetCapture() != edit => {
            let (thumb, _) = f.thumb();
            let press = if (thumb.top..thumb.bottom).contains(&y) {
                Press::Thumb { y, first: f.first }
            } else {
                Press::Page
            };
            SetCapture(edit);
            if GetCapture() == edit {
                update(edit, |s| s.press = Some(press));
                hover(edit, true);
                if matches!(press, Press::Page) {
                    scroll(
                        edit,
                        f,
                        f.first + if y < thumb.top { -f.page } else { f.page },
                    );
                }
            }
            return 0;
        }
        WM_MOUSEMOVE if field.press.is_some() => {
            if let Some(Press::Thumb { y: start, first }) = field.press {
                scroll(edit, f, f.drag_target(first, y - start));
            }
            return 0;
        }
        WM_LBUTTONUP if field.press.is_some() => {
            update(edit, |s| s.press = None);
            if GetCapture() == edit {
                ReleaseCapture();
            }
            hover(edit, f.hit(x, y));
            refresh(edit);
            return 0;
        }
        WM_CAPTURECHANGED | WM_CANCELMODE if field.press.is_some() => {
            update(edit, |s| s.press = None);
            if msg == WM_CANCELMODE && GetCapture() == edit {
                ReleaseCapture();
            }
            hover(edit, false);
            refresh(edit);
        }
        // If a selection began in the text, let EDIT continue selecting and
        // autoscrolling even while the pointer passes over the reserved strip.
        WM_MOUSEMOVE if GetCapture() != edit && wp & 1 == 0 => hover(edit, f.hit(x, y)),
        WM_MOUSELEAVE_MSG => hover(edit, false),
        _ => {}
    }
    let result = DefSubclassProc(edit, msg, wp, lp);
    match msg {
        WM_SIZE | WM_SETFONT | WM_DPICHANGED_AFTERPARENT => layout(edit),
        EM_LINESCROLL
        | EM_SCROLL
        | EM_SCROLLCARET
        | EM_SETSEL
        | EM_REPLACESEL
        | EM_UNDO
        | WM_SETTEXT
        | WM_VSCROLL
        | WM_KEYDOWN
        | WM_CHAR
        | WM_PASTE
        | WM_CUT
        | WM_CLEAR
        | WM_UNDO
        | WM_IME_COMPOSITION
        | WM_IME_ENDCOMPOSITION
        | WM_LBUTTONUP
        | WM_SETFOCUS => {
            refresh(edit);
        }
        WM_MOUSEMOVE | WM_TIMER if GetCapture() == edit => refresh(edit),
        _ => {}
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrapping_does_not_move_the_text_edge_or_overlap_the_thumb() {
        for dpi in [96, 120, 144, 192, 240] {
            let mut f = Frame {
                width: scale(260, dpi),
                height: scale(48, dpi),
                dpi,
                page: 2,
                lines: 2,
                ..Frame::default()
            };
            let edge = f.gutter().left;
            assert!(!f.hit(edge, 5));
            f.lines += 1;
            assert_eq!(f.gutter().left, edge);
            assert!(f.hit(edge, 5) && !f.hit(edge - 1, 5));
            let (thumb, travel) = f.thumb();
            assert!(thumb.left >= edge && thumb.right <= f.width && travel >= 1);
            f.first = f.limit();
            assert_eq!(f.thumb().0.top, thumb.top + travel);
        }
    }

    #[test]
    fn thumb_stays_anchored_and_clamps_at_both_ends_of_a_long_document() {
        let f = Frame {
            width: 200,
            height: 30,
            dpi: 96,
            page: 1,
            lines: 131072,
            first: 73451,
            ..Frame::default()
        };
        assert_eq!(f.drag_target(f.first, 0), f.first);
        assert_eq!(f.drag_target(f.first, -65535), 0);
        assert_eq!(f.drag_target(f.first, 65535), f.limit());
        for dy in -30..30 {
            assert!(f.drag_target(f.first, dy) <= f.drag_target(f.first, dy + 1));
        }
    }
}
