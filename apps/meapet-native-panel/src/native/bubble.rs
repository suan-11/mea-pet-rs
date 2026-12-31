//! Timeline messages are owner-drawn. Only the selected one owns a native,
//! read-only EDIT for accessibility, keyboard selection and clipboard commands.
//! The edit is never part of the form, IPC or tab order.
use super::*;
use std::rc::Rc;
use windows_sys::Win32::UI::{Controls::EM_GETSEL, Shell::RemoveWindowSubclass};

const RESET: usize = 0x6734;
thread_local! {
    static ACTIVE:Cell<HWND>=const{Cell::new(null_mut())};
    static DRAG:Cell<Option<usize>>=const{Cell::new(None)};
    static COPY_HOT:Cell<HWND>=const{Cell::new(null_mut())};
    static PRESS:Cell<HWND>=const{Cell::new(null_mut())};
    static RESULT:Cell<Option<(HWND,bool)>>=const{Cell::new(None)};
}

pub(super) fn selectable(i: &Item) -> bool {
    matches!(i.skin, paint::Skin::Bubble(_))
}
pub(super) unsafe fn attach(win: HWND) {
    SetWindowSubclass(win, Some(bubble_proc), 7, 0);
}
pub(super) fn active(win: HWND) -> bool {
    !win.is_null() && ACTIVE.get() == win
}
pub(super) unsafe fn close() {
    let edit = ACTIVE.replace(null_mut());
    if !edit.is_null() {
        DRAG.set(None);
        if GetCapture() == edit {
            ReleaseCapture();
        }
        DestroyWindow(edit);
    }
}
pub(super) fn copy_state(h: HWND) -> (bool, bool, Option<bool>) {
    (
        COPY_HOT.get() == h,
        PRESS.get() == h,
        RESULT.get().filter(|v| v.0 == h).map(|v| v.1),
    )
}
fn shape(h: HWND) -> Option<Rc<transcript::Message>> {
    PAINT.with(|p| {
        let g = p.try_borrow().ok()?;
        match &g.styles.get(&(h as usize))?.kind {
            paint::Skin::Bubble(m) => Some(m.clone()),
            _ => None,
        }
    })
}
fn point(lp: LPARAM) -> POINT {
    POINT {
        x: lp as i16 as i32,
        y: (lp >> 16) as i16 as i32,
    }
}
unsafe fn in_copy(h: HWND, pt: POINT) -> bool {
    shape(h).is_some_and(|m| PtInRect(&m.copy_area(), pt) != 0)
}

unsafe fn hover(h: HWND, inside: bool, icon: bool) {
    let key = h as usize;
    let changed = PAINT.with(|state| {
        let mut g = state.borrow_mut();
        if inside == (g.hovered == Some(key)) {
            return false;
        }
        g.hovered = inside.then_some(key);
        true
    });
    let over_changed = if icon {
        COPY_HOT.replace(h) != h
    } else if COPY_HOT.get() == h {
        COPY_HOT.set(null_mut());
        true
    } else {
        false
    };
    if changed && inside {
        let mut t = TRACKMOUSEEVENT {
            cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
            dwFlags: TME_LEAVE,
            hwndTrack: h,
            dwHoverTime: 0,
        };
        TrackMouseEvent(&mut t);
    }
    if changed || over_changed {
        if let Some(m) = shape(h) {
            InvalidateRect(h, &m.copy_area(), 0);
        }
    }
}

unsafe fn clear_feedback(h: HWND) {
    if copy_state(h).2.is_some() {
        KillTimer(h, RESET);
        RESULT.set(None);
        if let Some(m) = shape(h) {
            InvalidateRect(h, &m.copy_area(), 0);
        }
    }
}
unsafe fn begin(win: HWND, msg: u32, wp: WPARAM, lp: LPARAM) {
    if BUSY.get() {
        return;
    }
    let Some(layout) = shape(win) else { return };
    let r = layout.content();
    let (width, height) = (r.right - r.left, r.bottom - r.top);
    if width < 1 || height < 1 {
        return;
    }
    close();
    let text = crlf(&value(win));
    if text.is_empty() {
        return;
    }
    let style = if text.contains(['\r', '\n']) || height >= scale(40, GetDpiForWindow(win) as i32) {
        ES_MULTILINE | ES_AUTOVSCROLL
    } else {
        ES_AUTOHSCROLL
    };
    let edit = CreateWindowExW(
        0,
        w("EDIT").as_ptr(),
        w(&text).as_ptr(),
        WS_CHILD | (ES_READONLY | style) as u32,
        r.left,
        r.top,
        width,
        height,
        win,
        null_mut(),
        GetModuleHandleW(null()),
        null(),
    );
    if edit.is_null() {
        return;
    }
    if SetWindowSubclass(edit, Some(selection_proc), 8, 0) == 0 {
        DestroyWindow(edit);
        return;
    }
    ACTIVE.set(edit);
    let font = PAINT.with(|s| s.borrow().fonts[0]);
    SendMessageW(edit, WM_SETFONT, font as usize, 0);
    SendMessageW(edit, EM_SETMARGINS, 3, 0);
    ShowWindow(edit, SW_SHOWNOACTIVATE);
    SetFocus(edit);
    HideCaret(edit);
    if msg == WM_CONTEXTMENU || msg == WM_LBUTTONDBLCLK {
        SendMessageW(edit, EM_SETSEL, 0, -1);
        if msg == WM_CONTEXTMENU {
            SendMessageW(edit, WM_CONTEXTMENU, edit as usize, lp);
        }
    } else {
        let pt = point(lp);
        let x = (pt.x - r.left).clamp(0, width - 1);
        let y = (pt.y - r.top).clamp(0, height - 1);
        SendMessageW(edit, WM_LBUTTONDOWN, wp, (x & 0xffff | y << 16) as isize);
    }
}

unsafe extern "system" fn bubble_proc(
    win: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    _: usize,
    _: usize,
) -> LRESULT {
    let edit = ACTIVE.get();
    let owns = !edit.is_null() && GetParent(edit) == win;
    match msg {
        WM_NCHITTEST => return HTCLIENT as isize,
        WM_SETCURSOR => {
            let mut pt = zeroed();
            let icon =
                GetCursorPos(&mut pt) != 0 && ScreenToClient(win, &mut pt) != 0 && in_copy(win, pt);
            SetCursor(LoadCursorW(
                null_mut(),
                if icon { IDC_HAND } else { IDC_IBEAM },
            ));
            return 1;
        }
        WM_MOUSEMOVE => hover(win, true, in_copy(win, point(lp))),
        WM_MOUSELEAVE_MSG => hover(win, false, false),
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK if in_copy(win, point(lp)) => {
            // A tap in an empty gutter may reveal an action, but may never
            // overwrite the clipboard before the action has been shown.
            if COPY_HOT.get() != win && !PAINT.with(|g| g.borrow().hovered == Some(win as usize)) {
                hover(win, true, true);
                return 0;
            }
            SetCapture(win);
            if GetCapture() == win {
                PRESS.set(win);
                hover(win, true, true);
                InvalidateRect(win, null(), 0);
            }
            return 0;
        }
        WM_LBUTTONUP if PRESS.get() == win => {
            PRESS.set(null_mut());
            let confirmed = GetCapture() == win && in_copy(win, point(lp));
            if GetCapture() == win {
                ReleaseCapture();
            }
            if confirmed {
                if let Some((h, _)) = RESULT.get() {
                    clear_feedback(h);
                }
                let copied = copy_text(win, &crlf(&value(win)));
                RESULT.set(Some((win, copied)));
                SetTimer(win, RESET, 1250, None);
            }
            InvalidateRect(win, null(), 0);
            return 0;
        }
        WM_CANCELMODE | WM_CAPTURECHANGED if PRESS.get() == win => {
            PRESS.set(null_mut());
            if GetCapture() == win {
                ReleaseCapture();
            }
            InvalidateRect(win, null(), 0);
        }
        WM_TIMER if wp == RESET => {
            clear_feedback(win);
            return 0;
        }
        WM_CONTEXTMENU if wp as HWND != win => return 0,
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK | WM_CONTEXTMENU => {
            if msg == WM_CONTEXTMENU
                || shape(win).is_some_and(|m| PtInRect(&m.body(), point(lp)) != 0)
            {
                begin(win, msg, wp, lp);
            } else {
                close();
            }
            return 0;
        }
        WM_CTLCOLORSTATIC | WM_CTLCOLOREDIT if owns && lp as HWND == edit => {
            let user = shape(win).is_some_and(|m| m.user);
            return PAINT.with(|p| {
                let g = p.borrow();
                let color = if user {
                    paint::rgb(g.p.tint_hex)
                } else {
                    g.p.card
                };
                SetBkColor(wp as HDC, color);
                SetTextColor(wp as HDC, g.p.ink);
                SetDCBrushColor(wp as HDC, color);
                GetStockObject(DC_BRUSH) as isize
            });
        }
        WM_SIZE | WM_SETTEXT => {
            if owns {
                close();
            }
            if PRESS.get() == win {
                PRESS.set(null_mut());
                if GetCapture() == win {
                    ReleaseCapture();
                }
            }
            clear_feedback(win);
        }
        WM_NCDESTROY => {
            clear_feedback(win);
            if COPY_HOT.get() == win {
                COPY_HOT.set(null_mut());
            }
            if PRESS.get() == win {
                PRESS.set(null_mut());
            }
            RemoveWindowSubclass(win, Some(bubble_proc), 7);
        }
        _ => {}
    }
    DefSubclassProc(win, msg, wp, lp)
}

unsafe fn hit(edit: HWND, lp: LPARAM) -> usize {
    let parent = GetParent(edit);
    let Some(layout) = shape(parent) else {
        return 0;
    };
    let dc = GetDC(edit);
    if dc.is_null() {
        return 0;
    }
    let pt = point(lp);
    let fonts = PAINT.with(|p| p.borrow().fonts);
    let pos = layout.hit(dc, &fonts, &value(parent), pt.x, pt.y);
    ReleaseDC(edit, dc);
    pos
}

unsafe fn draw(edit: HWND, dc: HDC) {
    let parent = GetParent(edit);
    let Some(layout) = shape(parent) else { return };
    let mut rect = zeroed();
    if dc.is_null() || GetClientRect(edit, &mut rect) == 0 {
        return;
    }
    let mut first = 0u32;
    let mut last = 0u32;
    SendMessageW(
        edit,
        EM_GETSEL,
        (&mut first as *mut u32) as usize,
        (&mut last as *mut u32) as isize,
    );
    let text = value(parent);
    PAINT.with(|g| {
        let g = g.borrow();
        paint::solid(
            dc,
            rect,
            if layout.user {
                paint::rgb(g.p.tint_hex)
            } else {
                g.p.card
            },
        );
        layout.draw_text(dc, &g, rect, &text, Some(first as usize..last as usize));
    });
}

unsafe extern "system" fn selection_proc(
    win: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    _: usize,
    _: usize,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => return 1,
        WM_PAINT => {
            if wp != 0 {
                draw(win, wp as HDC);
            } else {
                let mut ps = zeroed();
                let dc = BeginPaint(win, &mut ps);
                draw(win, dc);
                EndPaint(win, &ps);
            }
            return 0;
        }
        WM_PRINTCLIENT => {
            draw(win, wp as HDC);
            return 0;
        }
        WM_LBUTTONDOWN => {
            let pos = hit(win, lp);
            SetCapture(win);
            if GetCapture() == win {
                DRAG.set(Some(pos));
            }
            SendMessageW(win, EM_SETSEL, pos, pos as isize);
            return 0;
        }
        WM_MOUSEMOVE | WM_LBUTTONUP if DRAG.get().is_some() && GetCapture() == win => {
            let pos = hit(win, lp);
            if let Some(a) = DRAG.get() {
                let (a, pos) =
                    shape(GetParent(win)).map_or((a, pos), |layout| layout.selection(a, pos));
                SendMessageW(win, EM_SETSEL, a, pos as isize);
            }
            if msg == WM_LBUTTONUP {
                DRAG.set(None);
                ReleaseCapture();
            }
            return 0;
        }
        WM_CANCELMODE | WM_CAPTURECHANGED => {
            DRAG.set(None);
        }
        WM_KEYDOWN if wp as u16 == b'A' as u16 && GetKeyState(VK_CONTROL as i32) < 0 => {
            SendMessageW(win, EM_SETSEL, 0, -1);
            return 0;
        }
        WM_LBUTTONDBLCLK => {
            SendMessageW(win, EM_SETSEL, 0, -1);
            return 0;
        }
        WM_MOUSEWHEEL => return SendMessageW(GetParent(GetParent(win)), msg, wp, lp),
        WM_KILLFOCUS if active(win) => {
            PostMessageW(win, WM_CLOSE, 0, 0);
        }
        WM_CLOSE => {
            if active(win) && GetFocus() != win {
                close();
            }
            return 0;
        }
        WM_NCDESTROY => {
            if active(win) {
                ACTIVE.set(null_mut());
                DRAG.set(None);
            }
            RemoveWindowSubclass(win, Some(selection_proc), 8);
        }
        _ => {}
    }
    let result = DefSubclassProc(win, msg, wp, lp);
    if matches!(msg, EM_SETSEL | WM_KEYDOWN | WM_CONTEXTMENU | WM_SETFOCUS) && active(win) {
        InvalidateRect(win, null(), 0);
    }
    result
}
