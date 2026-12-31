//! App-owned confirmations. The dialog manager owns modality, tab traversal,
//! accessibility, Alt+F4 and the message pump. No window procedure borrows App.
use super::*;
use windows_sys::Win32::UI::Controls::{EM_GETFIRSTVISIBLELINE, EM_LINESCROLL, ODS_DISABLED};
use windows_sys::Win32::UI::Shell::RemoveWindowSubclass;

const BODY: i32 = 101;
const NOTICE: i32 = 102;
const STYLE: u32 = WS_POPUP | WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN | DS_MODALFRAME as u32;
const EXTRA: u32 = WS_EX_DLGMODALFRAME | WS_EX_CONTROLPARENT;
const MOVE: u32 = SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER;
thread_local! { static OPEN: Cell<bool> = const { Cell::new(false) }; }

// Standard (not extended) resource-free dialog template. Zero menu/class
// selects the system #32770 dialog. Child controls are created in WM_INITDIALOG.
#[repr(C, align(4))]
struct Template {
    header: DLGTEMPLATE,
    menu_class_title: [u16; 3],
}

struct Prompt {
    owner: HWND,
    title: String,
    body: String,
    yes: &'static str,
    paint: Paint,
    card: Cell<RECT>,
    track: Cell<RECT>,
    page: Cell<i32>,
    drag: Cell<Option<i32>>,
    wheel: Cell<i32>,
    hover: Cell<HWND>,
    ready: Cell<bool>,
    decision: Cell<Option<bool>>,
}

fn label(title: &str) -> &'static str {
    match title {
        "卸载插件" => "卸载",
        "确认删除" => "删除",
        "重新读取" => "放弃并重读",
        "在线更新" => "更新",
        "移除模型" | "移除提供商" => "移除",
        t if t.starts_with("允许") => "允许这次",
        _ => "确认",
    }
}

// Preserve the host's exact wording. Only move recognized final lines outside
// the scroller; never synthesize an assurance from a tool's response.
fn split_notice(body: &str) -> (&str, &str) {
    let Some((prefix, last)) = body.rsplit_once('\n') else {
        return (body, "");
    };
    let prefix = prefix.trim_end_matches('\r');
    if last == "本次没有额外 API 费用。" || last.starts_with("不发送任务、聊天或登录资料。")
    {
        return (prefix, last);
    }
    if last.starts_with("允许后会启动一次临时程序") && last.contains("费用") {
        if let Some((first, scope)) = prefix.rsplit_once('\n') {
            if scope.starts_with("只发送固定规则") {
                return (first.trim_end_matches('\r'), &body[first.len() + 1..]);
            }
        }
    }
    (body, "")
}

pub(super) unsafe fn ask(owner: HWND, title: &str, body: &str) -> bool {
    if owner.is_null()
        || IsWindowVisible(owner) == 0
        || IsWindowEnabled(owner) == 0
        || body.trim().is_empty()
        || title.contains('\0')
        || body.contains('\0')
        || OPEN.replace(true)
    {
        return false;
    }
    let dpi = GetDpiForWindow(owner).clamp(96, 768) as i32;
    let dark = PAINT.with(|g| {
        g.try_borrow()
            .is_ok_and(|p| p.p.surface_hex == paint::Palette::new(true).surface_hex)
    });
    let prompt = Prompt {
        owner,
        title: format!("MeaPet · {title}"),
        body: crlf(body),
        yes: label(title),
        paint: Paint::new(dpi, dark),
        card: Cell::new(zeroed()),
        track: Cell::new(zeroed()),
        page: Cell::new(1),
        drag: Cell::new(None),
        wheel: Cell::new(0),
        hover: Cell::new(null_mut()),
        ready: Cell::new(false),
        decision: Cell::new(None),
    };
    let template = Template {
        header: DLGTEMPLATE {
            style: STYLE,
            dwExtendedStyle: EXTRA,
            cdit: 0,
            x: 0,
            y: 0,
            cx: 250,
            cy: 100,
        },
        menu_class_title: [0; 3],
    };
    // DialogBoxIndirectParamW destroys all children before returning. The
    // stack-owned state, brushes and fonts therefore remain valid in callbacks.
    let result = DialogBoxIndirectParamW(
        GetModuleHandleW(null()),
        &template.header,
        owner,
        Some(dialog_proc),
        &prompt as *const Prompt as LPARAM,
    );
    OPEN.set(false);
    result == IDYES as isize && prompt.decision.get() == Some(true)
}

unsafe fn child(win: HWND, id: i32, kind: &str, text: &str, style: u32, font: HFONT) -> HWND {
    let item = CreateWindowExW(
        0,
        w(kind).as_ptr(),
        w(text).as_ptr(),
        WS_VISIBLE | WS_CHILD | style,
        0,
        0,
        1,
        1,
        win,
        id as usize as HMENU,
        GetModuleHandleW(null()),
        null(),
    );
    if !item.is_null() {
        SendMessageW(item, WM_SETFONT, font as WPARAM, 0);
        if id != NOTICE && SetWindowSubclass(item, Some(control_proc), id as usize, 0) == 0 {
            DestroyWindow(item);
            return null_mut();
        }
    }
    item
}

unsafe fn state<'a>(win: HWND) -> Option<&'a Prompt> {
    (GetWindowLongPtrW(win, GWLP_USERDATA) as *const Prompt).as_ref()
}

impl Prompt {
    unsafe fn finish(&self, win: HWND, allow: bool) {
        if self.decision.get().is_some() {
            return;
        }
        let allow = allow
            && self.ready.get()
            && IsWindowVisible(self.owner) != 0
            && IsWindowVisible(win) != 0
            && IsWindowEnabled(win) != 0;
        self.decision.set(Some(allow));
        EndDialog(win, (if allow { IDYES } else { IDNO }) as isize);
    }

    unsafe fn init(&self, win: HWND) -> bool {
        let g = &self.paint;
        let d = |n| scale(n, g.dpi);
        let p = g.p;
        theme_frame(win, p);
        if SetWindowTextW(win, w(&self.title).as_ptr()) == 0 {
            return false;
        }
        let mut owner = zeroed();
        let mut monitor: MONITORINFO = zeroed();
        monitor.cbSize = size_of::<MONITORINFO>() as u32;
        if GetWindowRect(self.owner, &mut owner) == 0
            || GetMonitorInfoW(
                MonitorFromWindow(self.owner, MONITOR_DEFAULTTONEAREST),
                &mut monitor,
            ) == 0
        {
            return false;
        }
        let work = monitor.rcWork;
        let mut frame: RECT = zeroed();
        if AdjustWindowRectExForDpi(&mut frame, STYLE, 0, EXTRA, g.dpi as u32) == 0 {
            return false;
        }
        let fw = frame.right - frame.left;
        let fh = frame.bottom - frame.top;
        let width = d(526).min(work.right - work.left - fw - d(20));
        let height = work.bottom - work.top - fh - d(20);
        if width < d(225) || height < d(152) {
            return false;
        }
        let pad = d(20);
        let inset = d(14);
        let card_w = width - 2 * pad;
        let text_w = card_w - 2 * inset - d(10);
        let no = child(
            win,
            IDNO,
            "BUTTON",
            "取消",
            WS_TABSTOP | BS_OWNERDRAW as u32,
            g.fonts[1],
        );
        let yes = child(
            win,
            IDYES,
            "BUTTON",
            self.yes,
            WS_TABSTOP | BS_OWNERDRAW as u32,
            g.fonts[5],
        );
        let edit = child(
            win,
            BODY,
            "EDIT",
            "",
            WS_TABSTOP | (ES_MULTILINE | ES_AUTOVSCROLL | ES_READONLY | ES_NOHIDESEL) as u32,
            g.fonts[0],
        );
        if no.is_null() || yes.is_null() || edit.is_null() {
            return false;
        }
        let dc = GetDC(win);
        if dc.is_null() {
            return false;
        }
        let mut info: TEXTMETRICW = zeroed();
        let saved = SelectObject(dc, g.fonts[0]);
        let ok = GetTextMetricsW(dc, &mut info);
        SelectObject(dc, saved);
        let (mut text, mut pinned) = split_notice(&self.body);
        let note_width = card_w - d(8);
        let measured = paint::measure(dc, g.fonts[0], note_width, pinned, true);
        ReleaseDC(win, dc);
        if ok == 0 || info.tmHeight <= 0 {
            return false;
        }
        let line = info.tmHeight;
        let button_h = d(36);
        let fixed = 2 * pad + 2 * inset + d(18) + button_h;
        let mut note_h = 0;
        if !pinned.is_empty() {
            let needed = measured.1 + d(5);
            if !text.is_empty()
                && measured.0 <= note_width
                && fixed + needed + d(12) + line * 2 <= height
            {
                note_h = needed + d(12);
            } else {
                // Even a small work area retains the exact, full disclosure.
                pinned = "";
                text = &self.body;
            }
        }
        SendMessageW(edit, EM_LIMITTEXT, 0x7fff_fffe, 0);
        SendMessageW(
            edit,
            EM_SETMARGINS,
            (EC_LEFTMARGIN | EC_RIGHTMARGIN) as WPARAM,
            0,
        );
        if SetWindowPos(edit, null_mut(), 0, 0, text_w, d(100), MOVE) == 0
            || SetWindowTextW(edit, w(text).as_ptr()) == 0
            || GetWindowTextLengthW(edit) as usize != text.encode_utf16().count()
        {
            return false;
        }
        let total = SendMessageW(edit, EM_GETLINECOUNT, 0, 0) as i32;
        let room = (height - fixed - note_h) / line;
        if room < 1 || total < 1 {
            return false;
        }
        let lines = total.max(2).min(room).min(20);
        self.page.set(lines);
        let card = RECT {
            left: pad,
            top: pad,
            right: width - pad,
            bottom: pad + lines * line + 2 * inset,
        };
        self.card.set(card);
        self.track.set(RECT {
            left: card.right - d(13),
            top: card.top + d(8),
            right: card.right - d(3),
            bottom: card.bottom - d(8),
        });
        let buttons_top = card.bottom + note_h + d(18);
        let outer_w = width + fw;
        let outer_h = buttons_top + button_h + pad + fh;
        let x = ((owner.left + owner.right - outer_w) / 2).clamp(work.left, work.right - outer_w);
        let y = ((owner.top + owner.bottom - outer_h) / 2).clamp(work.top, work.bottom - outer_h);
        if SetWindowPos(win, null_mut(), x, y, outer_w, outer_h, MOVE) == 0 {
            return false;
        }
        let yes_w = d(108).min((card_w - d(10)) / 2);
        let no_w = d(86).min(yes_w);
        if SetWindowPos(
            edit,
            null_mut(),
            card.left + inset,
            card.top + inset,
            text_w,
            lines * line,
            MOVE,
        ) == 0
            || SetWindowPos(
                no,
                null_mut(),
                card.right - yes_w - d(10) - no_w,
                buttons_top,
                no_w,
                button_h,
                MOVE,
            ) == 0
            || SetWindowPos(
                yes,
                null_mut(),
                card.right - yes_w,
                buttons_top,
                yes_w,
                button_h,
                MOVE,
            ) == 0
        {
            return false;
        }
        if note_h > 0 {
            const SS_NOPREFIX: u32 = 0x80;
            let notice = child(win, NOTICE, "STATIC", pinned, SS_NOPREFIX, g.fonts[0]);
            if notice.is_null()
                || SetWindowPos(
                    notice,
                    null_mut(),
                    card.left + d(4),
                    card.bottom + d(12),
                    note_width,
                    note_h - d(12),
                    MOVE,
                ) == 0
            {
                return false;
            }
        }
        SendMessageW(win, DM_SETDEFID, IDNO as WPARAM, 0);
        SetFocus(no);
        self.ready.set(true);
        true
    }

    unsafe fn metrics(&self, win: HWND) -> (i32, i32, i32) {
        let edit = GetDlgItem(win, BODY);
        let total = SendMessageW(edit, EM_GETLINECOUNT, 0, 0) as i32;
        let top = SendMessageW(edit, EM_GETFIRSTVISIBLELINE, 0, 0) as i32;
        (total, self.page.get(), top)
    }

    unsafe fn scroll(&self, win: HWND, delta: i32) {
        let (total, page, first) = self.metrics(win);
        if total <= page {
            return;
        }
        let target = first.saturating_add(delta).clamp(0, total - page);
        if first != target {
            SendMessageW(
                GetDlgItem(win, BODY),
                EM_LINESCROLL,
                0,
                (target - first) as LPARAM,
            );
            InvalidateRect(win, &self.track.get(), 0);
        }
    }

    unsafe fn seek(&self, win: HWND, x: i32, y: i32, start: bool) -> bool {
        let r = self.track.get();
        let (total, page, top) = self.metrics(win);
        let h = r.bottom - r.top;
        let min_h = scale(26, self.paint.dpi);
        if total <= page || h <= min_h {
            return false;
        }
        let thumb = ((i64::from(h) * i64::from(page)) / i64::from(total)) as i32;
        let thumb = thumb.clamp(min_h, h - 1);
        let extent = total - page;
        let travel = h - thumb;
        if start {
            if x < r.left || x >= r.right || y < r.top || y >= r.bottom {
                return false;
            }
            let now = r.top + (i64::from(travel) * i64::from(top) / i64::from(extent)) as i32;
            let offset = if (now..now + thumb).contains(&y) {
                y - now
            } else {
                thumb / 2
            };
            self.drag.set(Some(offset));
            SetCapture(win);
        }
        let Some(offset) = self.drag.get() else {
            return false;
        };
        let requested = (y - r.top - offset).clamp(0, travel);
        let pos = ((i64::from(requested) * i64::from(extent) + i64::from(travel / 2))
            / i64::from(travel)) as i32;
        self.scroll(win, pos - top);
        true
    }

    unsafe fn draw_body(&self, win: HWND) {
        let mut ps = zeroed();
        let dc = BeginPaint(win, &mut ps);
        if !dc.is_null() {
            let g = &self.paint;
            let p = g.p;
            FillRect(dc, &ps.rcPaint, g.fill);
            if self.ready.get() {
                let focused = GetFocus() == GetDlgItem(win, BODY);
                let line = if focused { p.rose_hex } else { p.line_hex };
                paint::round_rect_card(
                    dc,
                    self.card.get(),
                    scale(13, g.dpi),
                    argb(255, p.input_hex),
                    Some(argb(255, line)),
                    1.,
                );
                let (total, page, pos) = self.metrics(win);
                let track = self.track.get();
                if track.bottom - track.top >= scale(26, g.dpi) {
                    let color = if self.drag.get().is_some() {
                        p.scroll_hover_hex
                    } else {
                        p.scroll_hex
                    };
                    paint::draw_slim_scrollbar(dc, track, total, page, pos, color, g.dpi);
                }
            }
        }
        EndPaint(win, &ps);
    }

    unsafe fn draw_button(&self, info: &DRAWITEMSTRUCT) -> bool {
        let id = info.CtlID as i32;
        if !matches!(id, IDYES | IDNO) {
            return false;
        }
        let dc = info.hDC;
        let g = &self.paint;
        let p = g.p;
        let d = |n| scale(n, g.dpi);
        let primary = id == IDYES;
        let disabled = info.itemState & ODS_DISABLED != 0;
        let hover = self.hover.get() == info.hwndItem;
        let down = info.itemState & ODS_SELECTED != 0;
        let focused = GetFocus() == info.hwndItem;
        let (background, ink) = if disabled {
            (p.button_hex, p.muted_hex)
        } else if primary {
            (
                if down {
                    p.rose_down_hex
                } else if hover {
                    p.rose_hover_hex
                } else {
                    p.rose_hex
                },
                p.on_rose_hex,
            )
        } else {
            (
                if down {
                    p.button_down_hex
                } else if hover {
                    p.button_hover_hex
                } else {
                    p.button_hex
                },
                p.ink_hex,
            )
        };
        let mut r = info.rcItem;
        FillRect(dc, &r, g.fill);
        let edge = if focused {
            Some(argb(255, p.rose_hex))
        } else if !primary {
            Some(argb(255, p.line_hex))
        } else {
            None
        };
        paint::round_rect_card(
            dc,
            paint::inset(r, d(2), d(2)),
            d(9),
            argb(255, background),
            edge,
            1.,
        );
        if focused {
            paint::stroke_round_rect(dc, paint::inset(r, 1, 1), d(10), 1.4, argb(230, p.rose_hex));
        }
        let saved = SelectObject(dc, g.fonts[if primary { 5 } else { 1 }]);
        SetBkMode(dc, TRANSPARENT as i32);
        SetTextColor(dc, paint::rgb(ink));
        let text = if primary { self.yes } else { "取消" };
        DrawTextW(
            dc,
            w(text).as_ptr(),
            -1,
            &mut r,
            DT_CENTER | DT_SINGLELINE | DT_NOPREFIX | DT_VCENTER,
        );
        SelectObject(dc, saved);
        true
    }
}

unsafe extern "system" fn control_proc(
    control: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    id: usize,
    _: usize,
) -> LRESULT {
    let win = GetParent(control);
    if msg == WM_NCDESTROY {
        RemoveWindowSubclass(control, Some(control_proc), id);
        return DefSubclassProc(control, msg, wp, lp);
    }
    let Some(data) = state(win) else {
        return DefSubclassProc(control, msg, wp, lp);
    };
    let button = matches!(id as i32, IDYES | IDNO);
    match msg {
        // Let Windows keep BS_OWNERDRAW when it updates the default button.
        BM_SETSTYLE if button => return 0,
        WM_GETDLGCODE if wp as u16 == VK_RETURN => {
            return DefSubclassProc(control, msg, wp, lp) | DLGC_WANTMESSAGE as isize;
        }
        WM_KEYDOWN if wp as u16 == VK_RETURN => {
            if button && lp & (1 << 30) == 0 && GetFocus() == control {
                SendMessageW(control, BM_CLICK, 0, 0);
            }
            return 0;
        }
        WM_KEYDOWN if wp as u16 == VK_ESCAPE => {
            data.finish(win, false);
            return 0;
        }
        WM_KEYDOWN if matches!(wp as u16, VK_PRIOR | VK_NEXT) => {
            let delta = (data.page.get() - 1).max(1);
            data.scroll(win, if wp as u16 == VK_PRIOR { -delta } else { delta });
            return 0;
        }
        WM_MOUSEWHEEL => {
            SendMessageW(win, msg, wp, lp);
            return 0;
        }
        WM_MOUSEMOVE if button && data.hover.get() != control => {
            data.hover.set(control);
            let mut track = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: control,
                dwHoverTime: 0,
            };
            TrackMouseEvent(&mut track);
            InvalidateRect(control, null(), 0);
        }
        WM_MOUSELEAVE_MSG if button => {
            if data.hover.get() == control {
                data.hover.set(null_mut());
            }
            InvalidateRect(control, null(), 0);
        }
        WM_SETFOCUS | WM_KILLFOCUS => {
            InvalidateRect(win, &data.card.get(), 0);
        }
        _ => {}
    }
    let res = DefSubclassProc(control, msg, wp, lp);
    if !button
        && matches!(msg, WM_KEYDOWN | WM_VSCROLL | WM_LBUTTONUP | EM_LINESCROLL)
        && IsWindow(win) != 0
    {
        InvalidateRect(win, &data.track.get(), 0);
    }
    res
}

unsafe extern "system" fn dialog_proc(win: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> isize {
    if msg == WM_INITDIALOG {
        SetWindowLongPtrW(win, GWLP_USERDATA, lp);
        if state(win).is_none_or(|data| !data.init(win)) {
            EndDialog(win, IDNO as isize);
        }
        return 0; // Explicit focus on Cancel, never a positive default.
    }
    let Some(data) = state(win) else { return 0 };
    match msg {
        WM_NCDESTROY => {
            SetWindowLongPtrW(win, GWLP_USERDATA, 0);
            return 0;
        }
        WM_CLOSE => data.finish(win, false),
        WM_COMMAND => {
            let id = (wp & 0xffff) as i32;
            if matches!(id, IDNO | IDCANCEL | IDOK) {
                data.finish(win, false);
            } else if id == IDYES {
                let yes = GetDlgItem(win, IDYES);
                if !yes.is_null()
                    && lp == yes as LPARAM
                    && (wp >> 16) as u32 == BN_CLICKED
                    && IsWindowEnabled(yes) != 0
                    && IsWindowVisible(yes) != 0
                {
                    data.finish(win, true);
                }
            } else {
                return 0;
            }
        }
        WM_PAINT => data.draw_body(win),
        WM_ERASEBKGND => return 1,
        WM_CTLCOLORSTATIC | WM_CTLCOLOREDIT => {
            let g = &data.paint;
            let dc = wp as HDC;
            let notice = GetDlgCtrlID(lp as HWND) == NOTICE;
            SetTextColor(dc, g.p.ink);
            SetBkColor(dc, if notice { g.p.surface } else { g.p.input });
            return (if notice { g.fill } else { g.paper }) as isize;
        }
        WM_DRAWITEM if lp != 0 => {
            return data.draw_button(&*(lp as *const DRAWITEMSTRUCT)) as isize
        }
        WM_MOUSEWHEEL => {
            let amount = data.wheel.get() + ((wp >> 16) as i16 as i32);
            data.wheel.set(amount % WHEEL_DELTA as i32);
            data.scroll(win, -3 * (amount / WHEEL_DELTA as i32));
        }
        WM_LBUTTONDOWN | WM_MOUSEMOVE => {
            if !data.seek(
                win,
                lp as i16 as i32,
                (lp >> 16) as i16 as i32,
                msg == WM_LBUTTONDOWN,
            ) {
                return 0;
            }
        }
        WM_LBUTTONUP if data.drag.get().is_some() => {
            data.drag.set(None);
            ReleaseCapture();
            InvalidateRect(win, &data.track.get(), 0);
        }
        WM_CAPTURECHANGED => {
            data.drag.set(None);
            InvalidateRect(win, &data.track.get(), 0);
        }
        _ => return 0,
    }
    1
}
