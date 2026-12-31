//! Same-thread COMBOBOX with a native string LISTBOX in a borderless pop-up.
//! The combo retains focus, its data, control key, selection and notification
//! protocol. Tentative choices are local to the drop-down until committed.
use super::*;
use windows_sys::Win32::UI::{Controls::COMBOBOXINFO, Shell::RemoveWindowSubclass};

const SUB: usize = 0x4d43;
const LEAVE: u32 = 0x02A3;

// Existing user32 import, no runtime dependency or external accessibility client.
#[link(name = "user32")]
extern "system" {
    #[link_name = "NotifyWinEvent"]
    fn notify_accessibility(event: u32, window: HWND, object: i32, child: i32);
}

#[derive(Clone, Copy, PartialEq)]
enum Down {
    None,
    Opening,
    Row,
    Thumb(i32),
    Track,
}
#[derive(Clone, Copy)]
struct DropList {
    host: HWND,
    list: HWND,
    anchor: RECT,
    bounds: RECT,
    dpi: i32,
    pad: i32,
    row: i32,
    page: i32,
    count: i32,
    top: i32,
    selected: i32,
    cursor: i32,
    hot: i32,
    track_hot: bool,
    down: Down,
    delta: i32,
}
thread_local! {
    static DROP:Cell<Option<DropList>>=const {Cell::new(None)};
    static HOVER:Cell<HWND>=const {Cell::new(null_mut())};
    static SEARCH:RefCell<Option<(HWND,Instant,Vec<u16>)>>=const{RefCell::new(None)};
}
fn active() -> Option<DropList> {
    DROP.with(Cell::get)
}
fn opened(h: HWND) -> Option<DropList> {
    active().filter(|s| s.host == h)
}
fn x(lp: LPARAM) -> i32 {
    lp as i16 as i32
}
fn y(lp: LPARAM) -> i32 {
    (lp >> 16) as i16 as i32
}
fn inside(r: RECT, px: i32, py: i32) -> bool {
    px >= r.left && px < r.right && py >= r.top && py < r.bottom
}
fn row_range(items: i32, visible: i32, first: i32, index: i32) -> i32 {
    first
        .min(index)
        .max(index - visible + 1)
        .clamp(0, (items - visible).max(0))
}
fn width(r: RECT) -> i32 {
    r.right - r.left
}
fn height(r: RECT) -> i32 {
    r.bottom - r.top
}

impl DropList {
    fn max_top(self) -> i32 {
        self.count - self.page
    }
    fn box_at(self, i: i32) -> RECT {
        let top = self.pad + (i - self.top) * self.row;
        RECT {
            left: self.pad,
            top,
            right: self.track().left,
            bottom: top + self.row,
        }
    }
    fn track(self) -> RECT {
        let right = width(self.bounds) - self.pad;
        let track_w = if self.max_top() > 0 {
            scale(17, self.dpi)
        } else {
            0
        };
        RECT {
            left: right - track_w,
            top: self.pad,
            right,
            bottom: self.pad + self.row * self.page,
        }
    }
    fn thumb(self) -> RECT {
        let track = self.track();
        let h = height(track);
        let len = ((h as i64 * self.page as i64) / self.count as i64) as i32;
        let len = len.clamp(scale(26, self.dpi).min(h), h);
        let travel = h - len;
        let top =
            track.top + ((travel as i64 * self.top as i64) / self.max_top().max(1) as i64) as i32;
        RECT {
            top,
            bottom: top + len,
            ..track
        }
    }
    fn at(self, px: i32, py: i32) -> i32 {
        if py < self.pad || py >= self.track().bottom || px < self.pad || px >= self.track().left {
            return -1;
        }
        self.top + (py - self.pad) / self.row
    }
    fn drag_to(self, py: i32, offset: i32) -> i32 {
        let track = self.track();
        let travel = height(track) - height(self.thumb());
        if travel <= 0 {
            return self.top;
        }
        let pos = (py - offset - track.top).clamp(0, travel) as i64;
        ((pos * self.max_top() as i64 + travel as i64 / 2) / travel as i64) as i32
    }
    unsafe fn update(self) {
        let Some(was) = active().filter(|s| s.list == self.list) else {
            return;
        };
        DROP.with(|a| a.set(Some(self)));
        if self.top != was.top
            || self.cursor != was.cursor
            || self.hot != was.hot
            || self.track_hot != was.track_hot
            || self.down != was.down
        {
            InvalidateRect(self.list, null(), 0);
        }
        if self.cursor != was.cursor && self.cursor >= 0 {
            notify_accessibility(EVENT_OBJECT_FOCUS, self.list, OBJID_CLIENT, self.cursor + 1);
        }
    }
    unsafe fn move_to(mut self, i: i32) {
        self.cursor = i.clamp(0, self.count - 1);
        self.top = row_range(self.count, self.page, self.top, self.cursor);
        self.hot = -1;
        self.track_hot = false;
        self.update();
    }
}

unsafe fn read_item(h: HWND, i: i32) -> String {
    if i < 0 {
        return String::new();
    }
    let len = SendMessageW(h, CB_GETLBTEXTLEN, i as usize, 0);
    if !(1..=1_048_576).contains(&len) {
        return String::new();
    }
    let mut buf = vec![0u16; len as usize + 1];
    let got = SendMessageW(h, CB_GETLBTEXT, i as usize, buf.as_mut_ptr() as isize);
    String::from_utf16_lossy(&buf[..got.clamp(0, len) as usize])
}

unsafe fn copy_selected(h: HWND) {
    let index = opened(h)
        .map(|s| s.cursor)
        .unwrap_or_else(|| SendMessageW(h, CB_GETCURSEL, 0, 0) as i32);
    copy_text(h, &read_item(h, index));
}

unsafe fn notify(h: HWND, what: u32) {
    if IsWindow(h) == 0 {
        return;
    }
    let id = GetDlgCtrlID(h) as u16 as usize;
    SendMessageW(
        GetParent(h),
        WM_COMMAND,
        id | ((what as usize) << 16),
        h as isize,
    );
}
unsafe fn choose(h: HWND, index: i32) {
    let before = SendMessageW(h, CB_GETCURSEL, 0, 0) as i32;
    if index >= 0
        && (before != index || (editable(h) && value(h) != read_item(h, index)))
        && SendMessageW(h, CB_SETCURSEL, index as usize, 0) == index as isize
    {
        notify(h, CBN_SELCHANGE);
        if IsWindow(h) != 0 {
            notify_accessibility(EVENT_OBJECT_VALUECHANGE, h, OBJID_CLIENT, 0);
        }
    }
}

unsafe fn finish(commit: Option<i32>, report: bool) {
    // Clear first: DestroyWindow and ReleaseCapture both send synchronous messages.
    let Some(s) = DROP.with(|d| d.take()) else {
        return;
    };
    SEARCH.with(|q| q.borrow_mut().take());
    if GetCapture() == s.list {
        ReleaseCapture();
    }
    if IsWindow(s.list) != 0 {
        DestroyWindow(s.list);
    }
    if IsWindow(s.host) == 0 {
        return;
    }
    if let Some(index) = commit {
        choose(s.host, index);
    }
    if report {
        notify(
            s.host,
            if commit.is_some() {
                CBN_SELENDOK
            } else {
                CBN_SELENDCANCEL
            },
        );
        notify(s.host, CBN_CLOSEUP);
        if IsWindow(s.host) != 0 {
            notify_accessibility(EVENT_OBJECT_STATECHANGE, s.host, OBJID_CLIENT, 0);
        }
    }
    if IsWindow(s.host) != 0 {
        InvalidateRect(s.host, null(), 0);
    }
}
pub(super) unsafe fn close() {
    finish(None, true);
}

fn work_bounds(
    anchor: RECT,
    work: RECT,
    dpi: i32,
    count: i32,
    desired: i32,
) -> (RECT, i32, i32, i32) {
    let d = |n| scale(n, dpi);
    let gap = d(4);
    let pad = d(5);
    let row = d(33).max(1);
    let list_w = desired
        .max(width(anchor))
        .max(d(112))
        .min(width(work).max(1));
    let left = anchor
        .left
        .clamp(work.left, (work.right - list_w).max(work.left));
    let below = work.bottom - anchor.bottom - gap;
    let above = anchor.top - work.top - gap;
    let prefer_below = below >= row * count.min(8) + pad * 2 || below >= above;
    let room = if prefer_below { below } else { above };
    let page = ((room - 2 * pad) / row).max(1).min(count).min(8);
    let list_h = page * row + pad * 2;
    let top = if prefer_below {
        anchor.bottom + gap
    } else {
        anchor.top - list_h - gap
    };
    let top = top.clamp(work.top, (work.bottom - list_h).max(work.top));
    (
        RECT {
            left,
            top,
            right: left + list_w,
            bottom: top + list_h,
        },
        row,
        page,
        pad,
    )
}

unsafe fn open(h: HWND, mouse: bool) {
    if opened(h).is_some() || IsWindowEnabled(h) == 0 || IsWindowVisible(h) == 0 {
        return;
    }
    close();
    let count = SendMessageW(h, CB_GETCOUNT, 0, 0) as i32;
    if count <= 0 {
        return;
    }
    let mut anchor: RECT = zeroed();
    let mut monitor: MONITORINFO = zeroed();
    monitor.cbSize = size_of::<MONITORINFO>() as u32;
    if GetWindowRect(h, &mut anchor) == 0
        || GetMonitorInfoW(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST), &mut monitor) == 0
    {
        return;
    }
    let (dpi, font) = PAINT.with(|p| {
        let p = p.borrow();
        (p.dpi.max(48), p.fonts[0])
    });
    let root = GetAncestor(h, GA_ROOT);
    let list = CreateWindowExW(
        WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_NOPARENTNOTIFY,
        w("LISTBOX").as_ptr(),
        null(),
        WS_POPUP | (LBS_NOINTEGRALHEIGHT | LBS_HASSTRINGS) as u32,
        0,
        0,
        1,
        1,
        root,
        null_mut(),
        GetModuleHandleW(null()),
        null(),
    );
    if list.is_null() {
        return;
    }
    SetWindowTheme(list, w("").as_ptr(), w("").as_ptr());
    if SetWindowSubclass(list, Some(list_proc), SUB, 0) == 0 {
        DestroyWindow(list);
        return;
    }
    SendMessageW(list, WM_SETFONT, font as usize, 0);
    let dc = GetDC(h);
    let old = if !dc.is_null() {
        SelectObject(dc, font)
    } else {
        null_mut()
    };
    let mut desired = 0;
    // The actual list also owns the strings for native accessibility clients.
    for i in 0..count {
        let text = w(&read_item(h, i));
        if SendMessageW(list, LB_ADDSTRING, 0, text.as_ptr() as isize) != i as isize {
            break;
        }
        let mut size: SIZE = zeroed();
        if !dc.is_null()
            && GetTextExtentPoint32W(dc, text.as_ptr(), (text.len() - 1) as i32, &mut size) != 0
        {
            desired = desired.max(size.cx + scale(68, dpi));
        }
    }
    if !dc.is_null() {
        SelectObject(dc, old);
        ReleaseDC(h, dc);
    }
    if SendMessageW(list, LB_GETCOUNT, 0, 0) != count as isize {
        DestroyWindow(list);
        return;
    }
    let (bounds, row, page, pad) = work_bounds(
        anchor,
        monitor.rcWork,
        dpi,
        count,
        desired.min(scale(540, dpi)),
    );
    let selected = SendMessageW(h, CB_GETCURSEL, 0, 0) as i32;
    let cursor = selected.clamp(0, count - 1);
    let top = (cursor - page / 2).clamp(0, count - page);
    let radius = scale(20, dpi);
    let region = CreateRoundRectRgn(0, 0, width(bounds) + 1, height(bounds) + 1, radius, radius);
    if !region.is_null() && SetWindowRgn(list, region, 0) == 0 {
        DeleteObject(region);
    }
    SetWindowPos(
        list,
        HWND_TOP,
        bounds.left,
        bounds.top,
        width(bounds),
        height(bounds),
        SWP_NOACTIVATE | SWP_NOOWNERZORDER,
    );
    SendMessageW(list, LB_SETITEMHEIGHT, 0, row as isize);
    if selected >= 0 {
        SendMessageW(list, LB_SETCURSEL, selected as usize, 0);
    }
    SendMessageW(list, LB_SETTOPINDEX, top as usize, 0);
    let down = if mouse && GetKeyState(VK_LBUTTON as i32) < 0 {
        Down::Opening
    } else {
        Down::None
    };
    let s = DropList {
        host: h,
        list,
        anchor,
        bounds,
        dpi,
        pad,
        row,
        page,
        count,
        top,
        selected,
        cursor,
        hot: -1,
        track_hot: false,
        down,
        delta: 0,
    };
    DROP.with(|d| d.set(Some(s)));
    notify(h, CBN_DROPDOWN);
    if opened(h).is_none() {
        return;
    }
    ShowWindow(list, SW_SHOWNOACTIVATE);
    if down == Down::Opening {
        SetCapture(list);
    }
    InvalidateRect(list, null(), 0);
    InvalidateRect(h, null(), 0);
    notify_accessibility(EVENT_OBJECT_STATECHANGE, h, OBJID_CLIENT, 0);
    notify_accessibility(EVENT_OBJECT_FOCUS, list, OBJID_CLIENT, cursor + 1);
}

unsafe fn editable(h: HWND) -> bool {
    GetWindowLongW(h, GWL_STYLE) & 3 == CBS_DROPDOWN
}

unsafe fn face(h: HWND, dc: HDC) {
    if dc.is_null() {
        return;
    }
    let index = SendMessageW(h, CB_GETCURSEL, 0, 0) as i32;
    let label = if editable(h) {
        String::new()
    } else {
        read_item(h, index)
    };
    let hover = HOVER.with(Cell::get) == h;
    paint::draw_combo(
        h,
        dc,
        &label,
        hover && !editable(h),
        GetFocus() == h || IsChild(h, GetFocus()) != 0 || opened(h).is_some(),
        IsWindowEnabled(h) != 0,
    );
}

unsafe fn draw(s: DropList, out: HDC) {
    if out.is_null() {
        return;
    }
    let (p, fonts) = PAINT.with(|data| {
        let g = data.borrow();
        (g.p, g.fonts)
    });
    let d = |n| scale(n, s.dpi);
    let (wid, ht) = (width(s.bounds), height(s.bounds));
    let mem = CreateCompatibleDC(out);
    let bmp = CreateCompatibleBitmap(out, wid, ht);
    let buffered = !mem.is_null() && !bmp.is_null();
    let old = if buffered {
        SelectObject(mem, bmp)
    } else {
        null_mut()
    };
    let dc = if buffered { mem } else { out };
    let saved = SaveDC(dc);
    let box_rect = RECT {
        left: 0,
        top: 0,
        right: wid,
        bottom: ht,
    };
    paint::solid(dc, box_rect, p.card);
    paint::round_rect_card(
        dc,
        box_rect,
        d(10),
        argb(255, p.card_hex),
        Some(argb(255, p.line_hex)),
        1.0,
    );
    SetBkMode(dc, TRANSPARENT as i32);
    for i in s.top..s.top + s.page {
        let row = paint::inset(s.box_at(i), 0, d(1));
        let chosen = i == s.selected;
        let focused = if s.hot >= 0 {
            i == s.hot
        } else {
            i == s.cursor && !s.track_hot
        };
        if chosen || focused {
            let fill = if chosen {
                p.tint_hex
            } else {
                p.button_hover_hex
            };
            let stroke = focused.then_some(argb(210, p.tint_border_hex));
            paint::round_rect_card(dc, row, d(7), argb(255, fill), stroke, 1.0);
        }
        let mut label = paint::inset(row, d(9), 0);
        label.right -= d(19);
        SelectObject(dc, fonts[0]);
        SetTextColor(dc, p.ink);
        if label.right > label.left {
            let chars = w(&read_item(s.host, i));
            DrawTextW(
                dc,
                chars.as_ptr(),
                -1,
                &mut label,
                DT_NOPREFIX | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS,
            );
        }
        if chosen {
            SelectObject(dc, fonts[4]);
            SetTextColor(dc, paint::rgb(p.rose_hex));
            let mut mark = RECT {
                left: row.right - d(27),
                right: row.right - d(6),
                ..row
            };
            DrawTextW(
                dc,
                w("\u{e73e}").as_ptr(),
                -1,
                &mut mark,
                DT_CENTER | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
            );
        }
    }
    if s.max_top() > 0 {
        let track = s.track();
        let hot = s.track_hot || matches!(s.down, Down::Thumb(_) | Down::Track);
        let tint = if hot {
            p.scroll_hover_hex
        } else {
            p.scroll_hex
        };
        // The interactive lane is deliberately wider than its visual thumb.
        let slim = RECT {
            left: track.right - d(6),
            ..track
        };
        paint::draw_slim_scrollbar(dc, slim, s.count, s.page, s.top, tint, s.dpi);
    }
    RestoreDC(dc, saved);
    if buffered {
        BitBlt(out, 0, 0, wid, ht, mem, 0, 0, SRCCOPY);
        SelectObject(mem, old);
    }
    if !bmp.is_null() {
        DeleteObject(bmp);
    }
    if !mem.is_null() {
        DeleteDC(mem);
    }
}

unsafe fn watch_leave(h: HWND) {
    let mut m: TRACKMOUSEEVENT = zeroed();
    m.cbSize = size_of::<TRACKMOUSEEVENT>() as u32;
    m.dwFlags = TME_LEAVE;
    m.hwndTrack = h;
    TrackMouseEvent(&mut m);
}

pub(super) unsafe fn wheel(delta: i32) -> bool {
    let Some(mut s) = active() else { return false };
    if matches!(s.down, Down::Thumb(_)) {
        return true;
    }
    s.delta = s.delta.saturating_add(delta);
    let detents = s.delta / 120;
    s.delta %= 120;
    let rows = 3.min(s.page);
    s.top = s
        .top
        .saturating_sub(detents.saturating_mul(rows))
        .clamp(0, s.max_top());
    s.hot = -1;
    s.update();
    true
}

unsafe fn list_mouse(mut s: DropList, msg: u32, lp: LPARAM) {
    let (px, py) = (x(lp), y(lp));
    let hit = s.at(px, py);
    let track = s.track();
    let lane = s.max_top() > 0
        && px >= track.left
        && px < width(s.bounds)
        && py >= track.top
        && py < track.bottom;
    match msg {
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
            if lane {
                let thumb = s.thumb();
                if py >= thumb.top && py < thumb.bottom {
                    s.down = Down::Thumb(py - thumb.top);
                } else {
                    let step = if py < thumb.top { -s.page } else { s.page };
                    s.top = (s.top + step).clamp(0, s.max_top());
                    s.down = Down::Track;
                }
            } else if hit >= 0 {
                s.down = Down::Row;
            } else {
                return;
            }
            s.track_hot = lane;
            s.hot = hit;
            s.update();
            SetCapture(s.list);
        }
        WM_MOUSEMOVE => {
            if !s.track_hot && s.hot < 0 {
                watch_leave(s.list);
            }
            if let Down::Thumb(offset) = s.down {
                s.top = s.drag_to(py, offset);
                s.track_hot = true;
                s.hot = -1;
            } else {
                s.track_hot = lane;
                s.hot = hit;
            }
            s.update();
        }
        WM_LBUTTONUP => {
            let down = s.down;
            s.down = Down::None;
            s.hot = hit;
            s.track_hot = lane;
            s.update();
            if GetCapture() == s.list {
                ReleaseCapture();
            }
            if matches!(down, Down::Row | Down::Opening) {
                if hit >= 0 {
                    finish(Some(hit), true);
                } else if !inside(s.anchor, s.bounds.left + px, s.bounds.top + py)
                    && !inside(s.bounds, s.bounds.left + px, s.bounds.top + py)
                {
                    close();
                }
            }
        }
        _ => {}
    }
}

unsafe extern "system" fn list_proc(
    h: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    _: usize,
    _: usize,
) -> LRESULT {
    if msg == WM_NCDESTROY {
        if let Some(s) = active().filter(|s| s.list == h) {
            DROP.with(|d| d.set(None));
            if IsWindow(s.host) != 0 {
                InvalidateRect(s.host, null(), 0);
            }
        }
        RemoveWindowSubclass(h, Some(list_proc), SUB);
        return DefSubclassProc(h, msg, wp, lp);
    }
    if msg == WM_ERASEBKGND {
        return 1;
    }
    if msg == WM_NCPAINT {
        return 0;
    }
    if msg == WM_MOUSEACTIVATE {
        return MA_NOACTIVATE as isize;
    }
    let Some(mut s) = active().filter(|s| s.list == h) else {
        return DefSubclassProc(h, msg, wp, lp);
    };
    match msg {
        WM_PAINT => {
            let mut ps = zeroed();
            let dc = BeginPaint(h, &mut ps);
            draw(s, dc);
            EndPaint(h, &ps);
            0
        }
        WM_PRINTCLIENT | WM_PRINT => {
            draw(s, wp as HDC);
            0
        }
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK | WM_LBUTTONUP | WM_MOUSEMOVE => {
            list_mouse(s, msg, lp);
            0
        }
        LEAVE => {
            s.hot = -1;
            s.track_hot = false;
            s.update();
            0
        }
        WM_MOUSEWHEEL => {
            wheel((wp >> 16) as i16 as i32);
            0
        }
        WM_CAPTURECHANGED => {
            s.down = Down::None;
            s.update();
            0
        }
        WM_RBUTTONDOWN | WM_CANCELMODE | WM_CLOSE => {
            close();
            0
        }
        WM_GETDLGCODE => (DLGC_WANTARROWS | DLGC_WANTCHARS) as isize,
        WM_KEYDOWN | WM_SYSKEYDOWN | WM_CHAR | WM_COPY => SendMessageW(s.host, msg, wp, lp),
        // Supply geometry and tentative state to native list clients even
        // when the custom viewport differs from the default list layout.
        LB_GETCURSEL | LB_GETCARETINDEX => s.cursor as isize,
        LB_GETSEL => (wp as i32 == s.cursor) as isize,
        LB_GETTOPINDEX => s.top as isize,
        LB_GETITEMHEIGHT => s.row as isize,
        LB_GETITEMRECT if lp != 0 && wp < s.count as usize => {
            *(lp as *mut RECT) = s.box_at(wp as i32);
            1
        }
        LB_ITEMFROMPOINT => {
            let index = s.at(x(lp), y(lp));
            if index >= 0 {
                index as isize
            } else {
                (1 << 16) | s.top as isize
            }
        }
        LB_SETTOPINDEX if wp < s.count as usize => {
            s.top = (wp as i32).min(s.max_top());
            s.update();
            0
        }
        LB_SETCURSEL | LB_SETCARETINDEX if wp < s.count as usize => {
            s.move_to(wp as i32);
            if msg == LB_SETCURSEL {
                wp as isize
            } else {
                0
            }
        }
        _ => DefSubclassProc(h, msg, wp, lp),
    }
}

unsafe fn typeahead(h: HWND, c: u16) {
    if c < 33 || c == 127 || GetKeyState(VK_CONTROL as i32) < 0 {
        return;
    }
    let now = Instant::now();
    let mut text = SEARCH.with(|store| {
        let mut state = store.borrow_mut();
        let mut text = match state.take() {
            Some((win, at, prefix))
                if win == h
                    && now.duration_since(at) < Duration::from_millis(950)
                    && prefix.len() < 96 =>
            {
                prefix
            }
            _ => Vec::new(),
        };
        text.push(c);
        *state = Some((h, now, text.clone()));
        text
    });
    if (0xd800..=0xdbff).contains(&c) {
        return;
    }
    let current = opened(h)
        .map(|s| s.cursor)
        .unwrap_or_else(|| SendMessageW(h, CB_GETCURSEL, 0, 0) as i32);
    let start = if text.len() == 1 {
        current
    } else {
        (current - 1).max(-1)
    };
    text.push(0);
    let mut found = SendMessageW(h, CB_FINDSTRING, start as usize, text.as_ptr() as isize) as i32;
    if found < 0 && text.len() > 2 && !(0xdc00..=0xdfff).contains(&c) {
        SEARCH.with(|s| s.replace(Some((h, now, vec![c]))));
        found = SendMessageW(h, CB_FINDSTRING, current as usize, [c, 0].as_ptr() as isize) as i32;
    }
    if found >= 0 {
        if let Some(s) = opened(h) {
            s.move_to(found);
        } else {
            choose(h, found);
        }
    }
}

pub(super) unsafe fn key(h: HWND, vk: u16, repeating: bool) -> bool {
    if IsWindowEnabled(h) == 0 {
        return false;
    }
    let alt = GetKeyState(VK_MENU as i32) < 0;
    let ctrl = GetKeyState(VK_CONTROL as i32) < 0;
    let open_list = opened(h);
    if ctrl && (vk == b'C' as u16 || vk == VK_INSERT) {
        if !repeating {
            copy_selected(h);
        }
        return true;
    }
    if (vk == VK_F4 && !alt) || (alt && matches!(vk, VK_DOWN | VK_UP)) || vk == VK_SPACE {
        if !repeating {
            if let Some(s) = open_list {
                finish(Some(s.cursor), true);
            } else {
                open(h, false);
            }
        }
        return true;
    }
    if alt {
        return false;
    }
    if vk == VK_ESCAPE {
        if open_list.is_some() {
            close();
            return true;
        }
        return false;
    }
    if vk == VK_RETURN {
        if let Some(s) = open_list {
            finish(Some(s.cursor), true);
        }
        return true;
    }
    if !matches!(
        vk,
        VK_UP | VK_DOWN | VK_LEFT | VK_RIGHT | VK_PRIOR | VK_NEXT | VK_HOME | VK_END
    ) {
        return false;
    }
    let count = SendMessageW(h, CB_GETCOUNT, 0, 0) as i32;
    if count <= 0 {
        return true;
    }
    let current = open_list
        .map(|s| s.cursor)
        .unwrap_or_else(|| SendMessageW(h, CB_GETCURSEL, 0, 0) as i32);
    let page = open_list.map_or(8, |s| s.page);
    let next = match vk {
        VK_HOME => 0,
        VK_END => count - 1,
        VK_PRIOR => current - page,
        VK_NEXT => current + page,
        VK_UP | VK_LEFT => current - 1,
        _ => current + 1,
    }
    .clamp(0, count - 1);
    if let Some(s) = open_list {
        s.move_to(next);
    } else {
        choose(h, next);
    }
    true
}

/// Run before the shell's Escape, Enter and Tab handling. Closing on an
/// outside press does not eat the command or need to synthesize another click.
pub(super) unsafe fn pretranslate(msg: &MSG) -> bool {
    let target = msg.hwnd;
    let Some(s) = active() else { return false };
    match msg.message {
        WM_MOUSEWHEEL => return wheel((msg.wParam >> 16) as i16 as i32),
        WM_NCLBUTTONDOWN | WM_NCRBUTTONDOWN | WM_NCMBUTTONDOWN => close(),
        WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN
            if target != s.host && target != s.list =>
        {
            close()
        }
        WM_KEYDOWN | WM_SYSKEYDOWN
            if target == s.host || target == s.list || IsChild(s.host, target) != 0 =>
        {
            let vk = msg.wParam as u16;
            if vk == VK_TAB {
                finish(Some(s.cursor), true);
                return false;
            }
            return key(s.host, vk, msg.lParam & (1 << 30) != 0);
        }
        _ => {}
    }
    false
}

// The panel and the closed field may have different backgrounds. Clip to
// the actual field instead of painting four simulated square corners. Keep
// the dimensions in subclass data to avoid recursive WINDOWPOS messages.
unsafe fn clip_face(h: HWND, previous: usize) {
    let mut r: RECT = zeroed();
    if GetWindowRect(h, &mut r) == 0 || width(r) < 1 || height(r) < 1 {
        return;
    }
    let size = (width(r) as usize) << 16 | height(r) as usize;
    if previous == size {
        return;
    }
    let dpi = PAINT.with(|g| g.borrow().dpi);
    let diameter = scale(18, dpi).min(height(r)).min(width(r));
    let region = CreateRoundRectRgn(0, 0, width(r) + 1, height(r) + 1, diameter, diameter);
    if region.is_null() {
        return;
    }
    if SetWindowSubclass(h, Some(face_proc), SUB, size) == 0 || SetWindowRgn(h, region, 0) == 0 {
        DeleteObject(region);
    }
}

unsafe extern "system" fn face_proc(
    h: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    _: usize,
    previous_size: usize,
) -> LRESULT {
    let opened_here = opened(h);
    match msg {
        WM_ERASEBKGND => return 1,
        WM_NCPAINT => return 0,
        WM_PAINT => {
            let mut ps = zeroed();
            let dc = BeginPaint(h, &mut ps);
            face(h, dc);
            EndPaint(h, &ps);
            return 0;
        }
        WM_PRINTCLIENT | WM_PRINT => {
            face(h, wp as HDC);
            return 0;
        }
        WM_MOUSEMOVE => {
            if HOVER.with(|a| a.replace(h)) != h {
                watch_leave(h);
                InvalidateRect(h, null(), 0);
            }
            return 0;
        }
        LEAVE => {
            if HOVER.with(Cell::get) == h {
                HOVER.with(|a| a.set(null_mut()));
                InvalidateRect(h, null(), 0);
            }
            return 0;
        }
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
            if IsWindowEnabled(h) != 0 {
                SetFocus(h);
                if opened_here.is_some() {
                    close();
                } else {
                    open(h, true);
                }
            }
            return 0;
        }
        WM_LBUTTONUP => {
            if let Some(mut s) = opened_here.filter(|s| s.down == Down::Opening) {
                // Some pointer drivers deliver button-up to the original
                // control even after the drop-down acquired capture.
                s.down = Down::None;
                s.update();
                if GetCapture() == s.list {
                    ReleaseCapture();
                }
            }
            return 0;
        }
        WM_MOUSEWHEEL => {
            if !wheel((wp >> 16) as i16 as i32) {
                let parent = GetParent(h);
                if !parent.is_null() {
                    SendMessageW(parent, msg, wp, lp);
                }
            }
            return 0;
        }
        WM_KEYDOWN | WM_SYSKEYDOWN if key(h, wp as u16, lp & (1 << 30) != 0) => return 0,
        WM_CHAR if !editable(h) => {
            typeahead(h, wp as u16);
            return 0;
        }
        WM_COPY if !editable(h) => {
            copy_selected(h);
            return 0;
        }
        CB_SHOWDROPDOWN => {
            if wp != 0 {
                open(h, false);
            } else if opened_here.is_some() {
                close();
            }
            return 1;
        }
        CB_GETDROPPEDSTATE => return opened_here.is_some() as isize,
        CB_GETDROPPEDCONTROLRECT if lp != 0 => {
            if let Some(s) = opened_here {
                let r = &mut *(lp as *mut RECT);
                r.left = s.anchor.left.min(s.bounds.left);
                r.top = s.anchor.top.min(s.bounds.top);
                r.right = s.anchor.right.max(s.bounds.right);
                r.bottom = s.anchor.bottom.max(s.bounds.bottom);
                return 1;
            }
        }
        CB_GETCOMBOBOXINFO if lp != 0 && opened_here.is_some() => {
            let result = DefSubclassProc(h, msg, wp, lp);
            if result != 0 {
                let data = &mut *(lp as *mut COMBOBOXINFO);
                if let Some(s) = opened(h) {
                    data.hwndList = s.list;
                }
            }
            return result;
        }
        CB_GETTOPINDEX => {
            if let Some(s) = opened_here {
                return s.top as isize;
            }
        }
        CB_SETTOPINDEX => {
            if let Some(mut s) = opened_here {
                if wp >= s.count as usize {
                    return CB_ERR as isize;
                }
                s.top = (wp as i32).min(s.max_top());
                s.update();
                return 0;
            }
        }
        WM_KILLFOCUS | WM_CANCELMODE | CB_RESETCONTENT | CB_DELETESTRING | CB_INSERTSTRING
        | CB_ADDSTRING => {
            if opened_here.is_some() {
                close();
            }
        }
        WM_ENABLE | WM_SHOWWINDOW if wp == 0 => {
            if opened_here.is_some() {
                close();
            }
        }
        WM_WINDOWPOSCHANGED => {
            if let Some(s) = opened_here {
                let mut now = zeroed();
                if IsWindowVisible(h) == 0
                    || GetWindowRect(h, &mut now) == 0
                    || (now.left, now.top, now.right, now.bottom)
                        != (s.anchor.left, s.anchor.top, s.anchor.right, s.anchor.bottom)
                {
                    close();
                }
            }
        }
        WM_DESTROY | WM_NCDESTROY => {
            if opened_here.is_some() {
                finish(None, false);
            }
            if HOVER.with(Cell::get) == h {
                HOVER.with(|a| a.set(null_mut()));
            }
            SEARCH.with(|a| {
                let mut data = a.borrow_mut();
                if data.as_ref().is_some_and(|entry| entry.0 == h) {
                    *data = None;
                }
            });
            if msg == WM_NCDESTROY {
                RemoveWindowSubclass(h, Some(face_proc), SUB);
            }
        }
        _ => {}
    }
    let result = DefSubclassProc(h, msg, wp, lp);
    if msg == WM_SETFONT {
        let dpi = PAINT.with(|g| g.borrow().dpi);
        SendMessageW(h, CB_SETITEMHEIGHT, usize::MAX, scale(28, dpi) as isize);
    }
    if matches!(msg, WM_SIZE | WM_SETFONT) && IsWindow(h) != 0 {
        clip_face(h, previous_size);
        // Match the edit child's inset to the other fields and reserve the
        // whole painted chevron as a hit target at every display scale.
        if editable(h) {
            let mut info: COMBOBOXINFO = zeroed();
            info.cbSize = size_of::<COMBOBOXINFO>() as u32;
            let mut client: RECT = zeroed();
            if SendMessageW(h, CB_GETCOMBOBOXINFO, 0, &mut info as *mut _ as isize) != 0
                && !info.hwndItem.is_null()
                && GetClientRect(h, &mut client) != 0
            {
                let dpi = PAINT.with(|p| p.borrow().dpi);
                let left = scale(11, dpi);
                let edit_width = width(client) - left - scale(30, dpi);
                if edit_width > 0 {
                    SetWindowPos(
                        info.hwndItem,
                        null_mut(),
                        left,
                        info.rcItem.top,
                        edit_width,
                        height(info.rcItem),
                        SWP_NOACTIVATE | SWP_NOZORDER,
                    );
                }
            }
        }
    }
    if msg == CB_SETCURSEL {
        if let Some(mut s) = opened(h) {
            s.selected = result as i32;
            s.move_to(result as i32);
        }
    }
    if matches!(
        msg,
        CB_SETCURSEL
            | WM_ENABLE
            | WM_SETFONT
            | WM_SETTEXT
            | WM_SETFOCUS
            | WM_KILLFOCUS
            | WM_THEMECHANGED
            | WM_SYSCOLORCHANGE
    ) {
        InvalidateRect(h, null(), 0);
        if let Some(s) = opened(h) {
            InvalidateRect(s.list, null(), 0);
        }
    }
    result
}

pub(super) unsafe fn install(h: HWND) {
    SetWindowSubclass(h, Some(face_proc), SUB, 0);
}
