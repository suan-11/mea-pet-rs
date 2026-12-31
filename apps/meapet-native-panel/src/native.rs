//! Windows owner panel. The desktop and panel communicate over authenticated
//! local IPC. There is no browser runtime, web server or embedded document.
mod bubble;
mod combos;
mod dialog;
mod edit_scroll;
mod layout;
mod paint;
mod reading;
mod reconcile;
mod transcript;
use crate::{
    app::{App, Shell},
    ui::Event,
};
use layout::{Item, Kind, Plan};
use paint::{argb, Art, Paint};
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, VecDeque},
    mem::{size_of, zeroed},
    ptr::{null, null_mut},
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::{Dwm::DwmSetWindowAttribute, Gdi::*},
    System::LibraryLoader::GetModuleHandleW,
    UI::{
        Controls::{
            Dialogs::*, SetWindowTheme, BST_CHECKED, DRAWITEMSTRUCT, EM_GETLINECOUNT, EM_LIMITTEXT,
            EM_SETMARGINS, EM_SETSEL, ODS_FOCUS, ODS_NOFOCUSRECT, ODS_SELECTED,
        },
        HiDpi::*,
        Input::{Ime::*, KeyboardAndMouse::*},
        Shell::{DefSubclassProc, SetWindowSubclass},
        WindowsAndMessaging::*,
    },
};

const WM_MOUSELEAVE_MSG: u32 = 0x02A3;

// Leave the system caption, resizing and accessibility intact. Windows may
// ignore unsupported DWM appearance attributes (e.g. prior to Windows 11).
unsafe fn theme_frame(win: HWND, p: paint::Palette) {
    let dark = u32::from(p.surface_hex == paint::Palette::new(true).surface_hex);
    for (attr, color) in [
        (20u32, dark),
        (33, 2),
        (34, p.line),
        (35, p.surface),
        (36, p.ink),
    ] {
        DwmSetWindowAttribute(
            win,
            attr,
            (&color as *const u32).cast(),
            size_of::<u32>() as u32,
        );
    }
}

fn w(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}
fn scale(n: i32, dpi: i32) -> i32 {
    (n * dpi + 48) / 96
}
fn crlf(s: &str) -> String {
    s.replace("\r\n", "\n").replace('\n', "\r\n")
}
unsafe fn value(win: HWND) -> String {
    let mut v = vec![0u16; (GetWindowTextLengthW(win).clamp(0, 1024 * 1024) + 1) as usize];
    let size = GetWindowTextW(win, v.as_mut_ptr(), v.len() as i32);
    String::from_utf16_lossy(&v[..size.max(0) as usize]).replace("\r\n", "\n")
}
unsafe fn copy_text(h: HWND, s: &str) -> bool {
    use windows_sys::Win32::System::{
        DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData},
        Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE},
        Ole::CF_UNICODETEXT,
    };
    let text = w(s);
    if text.len() < 2 {
        return false;
    }
    let block = GlobalAlloc(GMEM_MOVEABLE, text.len() * size_of::<u16>());
    if block.is_null() {
        return false;
    }
    let addr = GlobalLock(block);
    if !addr.is_null() {
        std::ptr::copy_nonoverlapping(text.as_ptr(), addr.cast(), text.len());
        GlobalUnlock(block);
        if OpenClipboard(h) != 0 {
            let sent =
                EmptyClipboard() != 0 && !SetClipboardData(CF_UNICODETEXT as u32, block).is_null();
            CloseClipboard();
            if sent {
                return true;
            }
        }
    }
    GlobalFree(block);
    false
}

fn property(name: &str) -> Vec<u16> {
    w(&format!("MeaPet.Key.{name}"))
}

enum Signal {
    Close,
    Resize,
    Control(HWND, u32),
    Wheel(i32),
    WheelTick,
    AreaDown(i32, i32),
    AreaMove(i32, i32),
    AreaUp,
    AreaLeave,
    NativeDpi,
    FieldBorder(HWND),
}

thread_local! {
    static SIGNALS: RefCell<VecDeque<Signal>> = const { RefCell::new(VecDeque::new()) };
    static BUSY: Cell<bool> = const { Cell::new(false) };
    static PAINT: RefCell<Paint> = RefCell::new(Paint::new(96, false));
    static IME: Cell<bool> = const { Cell::new(false) };
    static COMPOSER_HWND: Cell<usize> = const { Cell::new(0) };
    static ROOT_HWND: Cell<usize> = const { Cell::new(0) };
    // Windows runs a nested modal loop during a real border drag. The outer
    // message pump cannot handle layout again until that loop has returned.
    static SHELL: RefCell<Option<Window>> = const { RefCell::new(None) };
    static SIZING: Cell<bool> = const { Cell::new(false) };
    static SIZE_PENDING: Cell<bool> = const { Cell::new(false) };
    static SCROLL_INFO_STATE: Cell<(i32, i32, i32)> = const { Cell::new((0, 1, 0)) }; // (total, page, pos)
}

fn push(s: Signal) {
    SIGNALS.with(|queue| {
        let mut q = queue.borrow_mut();
        // A cross-thread SendMessage can run our window procedure inside
        // GetMessage without returning a queued message to the pump.
        if q.is_empty() && ROOT_HWND.get() != 0 && unsafe { InSendMessage() != 0 } {
            unsafe { PostMessageW(ROOT_HWND.get() as HWND, WM_NULL, 0, 0) };
        }
        if matches!(
            (&s, q.back()),
            (Signal::Resize, Some(Signal::Resize))
                | (Signal::AreaMove(..), Some(Signal::AreaMove(..)))
        ) {
            q.pop_back();
        }
        q.push_back(s);
    });
}

const RESIZE_TIMER: usize = 0x6d70;
const STATUS_TIMER: usize = 1;
unsafe fn size_frame(win: HWND) {
    if !SIZE_PENDING.get() {
        return;
    }
    SHELL.with(|slot| {
        // Never re-enter presentation from SetWindowPos or from a dialog.
        if let Ok(mut shell) = slot.try_borrow_mut() {
            if let Some(s) = shell.as_mut().filter(|s| s.root == win) {
                SIZE_PENDING.set(false);
                s.redraw();
            }
        }
    });
}

unsafe fn paint_root_bg(win: HWND, dc: HDC) {
    let mut r = zeroed();
    GetClientRect(win, &mut r);
    let mem = CreateCompatibleDC(dc);
    let bmp = CreateCompatibleBitmap(dc, r.right.max(1), r.bottom.max(1));
    let old = if !mem.is_null() && !bmp.is_null() {
        SelectObject(mem, bmp)
    } else {
        null_mut()
    };
    let target = if !mem.is_null() && !bmp.is_null() {
        mem
    } else {
        dc
    };

    PAINT.with(|v| {
        let g = v.borrow();
        let d = |n| scale(n, g.dpi);
        let p = g.p;
        FillRect(target, &r, g.fill);

        // Sidebar / top chrome background
        if g.rail_width > 0 {
            let side = RECT {
                left: 0,
                top: 0,
                right: g.rail_width,
                bottom: r.bottom,
            };
            FillRect(target, &side, g.rail);
            let div = RECT {
                left: g.rail_width - 1,
                top: 0,
                right: g.rail_width,
                bottom: r.bottom,
            };
            paint::solid(target, div, p.line);
        } else if g.top_chrome > 0 {
            let top = RECT {
                left: 0,
                top: 0,
                right: r.right,
                bottom: g.top_chrome,
            };
            FillRect(target, &top, g.rail);
        }

        // Non-composer rounded EDIT field frames on root
        for (fr, in_scroll, hwnd_key) in &g.field_boxes {
            if *in_scroll {
                continue;
            }
            let is_focused = g.focused_edit == Some(*hwnd_key);
            if is_focused || g.hover_edit == Some(*hwnd_key) {
                paint::round_rect_card(
                    target,
                    *fr,
                    d(9),
                    argb(255, p.input_hex),
                    Some(argb(235, p.rose_hex)),
                    1.5,
                );
            } else {
                paint::round_rect_card(
                    target,
                    *fr,
                    d(9),
                    argb(255, p.input_hex),
                    Some(argb(255, p.line_hex)),
                    1.0,
                );
            }
        }

        // Unified rounded composer card
        if let Some(cb) = g.composer_box {
            let (border, bw) = if g.composer_focused || g.hover_edit == Some(COMPOSER_HWND.get()) {
                (argb(235, p.rose_hex), 1.5)
            } else {
                (argb(255, p.line_hex), 1.0)
            };
            paint::round_rect_card(target, cb, d(16), argb(255, p.input_hex), Some(border), bw);
        }
    });

    if !mem.is_null() && !bmp.is_null() {
        BitBlt(dc, 0, 0, r.right, r.bottom, mem, 0, 0, SRCCOPY);
        SelectObject(mem, old);
        DeleteObject(bmp);
        DeleteDC(mem);
    }
}

unsafe fn paint_area_bg(win: HWND, dc: HDC) {
    let mut r = zeroed();
    GetClientRect(win, &mut r);
    let mem = CreateCompatibleDC(dc);
    let bmp = CreateCompatibleBitmap(dc, r.right.max(1), r.bottom.max(1));
    let old = if !mem.is_null() && !bmp.is_null() {
        SelectObject(mem, bmp)
    } else {
        null_mut()
    };
    let target = if !mem.is_null() && !bmp.is_null() {
        mem
    } else {
        dc
    };

    let (total, page, pos) = SCROLL_INFO_STATE.get();
    PAINT.with(|v| {
        let g = v.borrow();
        let d = |n| scale(n, g.dpi);
        let p = g.p;
        FillRect(target, &r, g.fill);

        // Auxiliary card backgrounds inside scrollable area
        for cb in &g.card_boxes {
            let shifted = RECT {
                left: cb.left,
                top: cb.top - pos,
                right: cb.right,
                bottom: cb.bottom - pos,
            };
            if shifted.bottom < 0 || shifted.top > r.bottom {
                continue;
            }
            paint::round_rect_card(
                target,
                shifted,
                d(13),
                argb(255, p.card_hex),
                Some(argb(255, p.line_soft_hex)),
                1.0,
            );
        }

        // Rounded EDIT frames inside scrollable area
        for (fr, in_scroll, hwnd_key) in &g.field_boxes {
            if !*in_scroll {
                continue;
            }
            let shifted = RECT {
                left: fr.left,
                top: fr.top - pos,
                right: fr.right,
                bottom: fr.bottom - pos,
            };
            if shifted.bottom < 0 || shifted.top > r.bottom {
                continue;
            }
            let is_focused = g.focused_edit == Some(*hwnd_key);
            let (bc, bw) = if is_focused || g.hover_edit == Some(*hwnd_key) {
                (argb(235, p.rose_hex), 1.5)
            } else {
                (argb(255, p.line_hex), 1.0)
            };
            paint::round_rect_card(target, shifted, d(9), argb(255, p.input_hex), Some(bc), bw);
        }

        // Custom slim scrollbar on the right edge of area
        if total > page {
            let track = RECT {
                left: r.right - d(10),
                right: r.right - d(2),
                top: d(6),
                bottom: (r.bottom - d(6)).max(d(8)),
            };
            let col = if g.scroll_hover {
                p.scroll_hover_hex
            } else {
                p.scroll_hex
            };
            paint::draw_slim_scrollbar(target, track, total, page, pos, col, g.dpi);
        }
    });

    if !mem.is_null() && !bmp.is_null() {
        BitBlt(dc, 0, 0, r.right, r.bottom, mem, 0, 0, SRCCOPY);
        SelectObject(mem, old);
        DeleteObject(bmp);
        DeleteDC(mem);
    }
}

unsafe extern "system" fn editor_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    _: usize,
    _: usize,
) -> LRESULT {
    let is_composer = COMPOSER_HWND.get() == hwnd as usize;
    match msg {
        WM_CHAR if is_composer && IME.get() && matches!(wp as u16, VK_RETURN | VK_TAB) => return 0,
        WM_MOUSEMOVE | WM_MOUSELEAVE_MSG => {
            let over = msg == WM_MOUSEMOVE;
            let changed = PAINT.with(|state| {
                let mut g = state.borrow_mut();
                if over == (g.hover_edit == Some(hwnd as usize)) {
                    return false;
                }
                g.hover_edit = over.then_some(hwnd as usize);
                true
            });
            if changed {
                if over {
                    let mut t = TRACKMOUSEEVENT {
                        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    TrackMouseEvent(&mut t);
                }
                push(Signal::FieldBorder(hwnd));
            }
        }
        WM_IME_STARTCOMPOSITION | WM_IME_ENDCOMPOSITION => {
            IME.set(msg == WM_IME_STARTCOMPOSITION);
            if is_composer && GetWindowTextLengthW(hwnd) == 0 {
                InvalidateRect(hwnd, null(), 0);
            }
        }
        WM_SETFOCUS => {
            PAINT.with(|g| {
                let mut p = g.borrow_mut();
                p.focused_edit = Some(hwnd as usize);
                if is_composer {
                    p.composer_focused = true;
                }
            });
            push(Signal::FieldBorder(hwnd));
        }
        WM_KILLFOCUS => {
            IME.set(false);
            PAINT.with(|g| {
                let mut p = g.borrow_mut();
                if p.focused_edit == Some(hwnd as usize) {
                    p.focused_edit = None;
                }
                if is_composer {
                    p.composer_focused = false;
                }
            });
            push(Signal::FieldBorder(hwnd));
        }
        WM_KEYDOWN if wp as u16 == b'A' as u16 && GetKeyState(VK_CONTROL as i32) < 0 => {
            SendMessageW(hwnd, EM_SETSEL, 0, -1);
            return 0;
        }
        _ => {}
    }
    DefSubclassProc(hwnd, msg, wp, lp)
}

// Leave actual auto-checkbox state, tab stops, accessibility and Space to USER32.
// Only the face is drawn here. Check state remains readable through BM_GETCHECK.
unsafe extern "system" fn check_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    _: usize,
    _: usize,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => return 1,
        WM_PAINT | WM_PRINTCLIENT => {
            let mut ps = zeroed();
            let mut info: DRAWITEMSTRUCT = zeroed();
            info.hDC = if msg == WM_PAINT {
                BeginPaint(hwnd, &mut ps)
            } else {
                wp as HDC
            };
            info.hwndItem = hwnd;
            if GetFocus() == hwnd {
                info.itemState |= ODS_FOCUS;
            }
            if IsWindowEnabled(hwnd) == 0 {
                info.itemState |= 4;
            }
            GetClientRect(hwnd, &mut info.rcItem);
            paint::draw(&info);
            if msg == WM_PAINT {
                EndPaint(hwnd, &ps);
            }
            return 0;
        }
        _ => {}
    }
    let result = DefSubclassProc(hwnd, msg, wp, lp);
    if matches!(
        msg,
        BM_SETCHECK | WM_SETFOCUS | WM_KILLFOCUS | WM_ENABLE | WM_LBUTTONUP | WM_KEYUP
    ) {
        InvalidateRect(hwnd, null(), 0);
    }
    result
}

unsafe extern "system" fn button_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    _: usize,
    _: usize,
) -> LRESULT {
    match msg {
        WM_MOUSEMOVE => {
            let changed = PAINT.with(|g| {
                let mut p = g.borrow_mut();
                if p.hovered != Some(hwnd as usize) {
                    p.hovered = Some(hwnd as usize);
                    true
                } else {
                    false
                }
            });
            if changed {
                let mut tme: TRACKMOUSEEVENT = zeroed();
                tme.cbSize = size_of::<TRACKMOUSEEVENT>() as u32;
                tme.dwFlags = TME_LEAVE;
                tme.hwndTrack = hwnd;
                TrackMouseEvent(&mut tme);
                InvalidateRect(hwnd, null(), 0);
            }
        }
        WM_MOUSELEAVE_MSG => {
            let changed = PAINT.with(|g| {
                let mut p = g.borrow_mut();
                if p.hovered == Some(hwnd as usize) {
                    p.hovered = None;
                    true
                } else {
                    false
                }
            });
            if changed {
                InvalidateRect(hwnd, null(), 0);
            }
        }
        _ => {}
    }
    DefSubclassProc(hwnd, msg, wp, lp)
}

unsafe extern "system" fn procedure(win: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let is_child = GetWindowLongW(win, GWL_STYLE) as u32 & WS_CHILD != 0;
    match msg {
        WM_ACTIVATEAPP if wp == 0 => {
            combos::close();
            DefWindowProcW(win, msg, wp, lp)
        }
        WM_MOVE if !is_child => {
            combos::close();
            0
        }
        WM_CLOSE => {
            combos::close();
            push(Signal::Close);
            0
        }
        WM_DESTROY => {
            if !is_child {
                combos::close();
                PostQuitMessage(0);
            }
            0
        }
        WM_GETMINMAXINFO => {
            if !is_child {
                let dpi = GetDpiForWindow(win).max(96) as i32;
                (*(lp as *mut MINMAXINFO)).ptMinTrackSize = POINT {
                    x: scale(360, dpi),
                    y: scale(490, dpi),
                };
            }
            0
        }
        WM_DPICHANGED => {
            let r = &*(lp as *const RECT);
            SetWindowPos(
                win,
                null_mut(),
                r.left,
                r.top,
                r.right - r.left,
                r.bottom - r.top,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            push(Signal::NativeDpi);
            0
        }
        WM_ENTERSIZEMOVE if !is_child => {
            SIZING.set(SetTimer(win, RESIZE_TIMER, 16, None) != 0);
            0
        }
        WM_TIMER if !is_child && wp == RESIZE_TIMER => {
            size_frame(win);
            0
        }
        WM_TIMER if !is_child && wp == reading::TICK => {
            push(Signal::WheelTick);
            0
        }
        WM_EXITSIZEMOVE if !is_child => {
            KillTimer(win, RESIZE_TIMER);
            SIZING.set(false);
            size_frame(win);
            if SIZE_PENDING.replace(false) {
                push(Signal::Resize);
            }
            0
        }
        WM_SIZE => {
            if wp != SIZE_MINIMIZED as usize && !is_child {
                combos::close();
                SIZE_PENDING.set(true);
                if !SIZING.get() {
                    // Maximize, restore and keyboard snapping have no drag
                    // loop. Lay out children before Windows paints the new
                    // non-client frame. Defer only while already presenting.
                    size_frame(win);
                    if SIZE_PENDING.replace(false) {
                        push(Signal::Resize);
                    }
                }
            }
            0
        }
        WM_ERASEBKGND => 1,
        WM_PRINTCLIENT => {
            if is_child {
                paint_area_bg(win, wp as HDC);
            } else {
                paint_root_bg(win, wp as HDC);
            }
            0
        }
        WM_PAINT => {
            let mut ps = zeroed();
            let dc = BeginPaint(win, &mut ps);
            if is_child {
                paint_area_bg(win, dc);
            } else {
                paint_root_bg(win, dc);
            }
            EndPaint(win, &ps);
            0
        }
        WM_COMMAND if lp != 0 => {
            if !BUSY.get() {
                push(Signal::Control(lp as HWND, (wp >> 16) as u32));
            }
            0
        }
        WM_DRAWITEM if lp != 0 => paint::draw(&*(lp as *const DRAWITEMSTRUCT)),
        WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX | WM_CTLCOLORSTATIC | WM_CTLCOLORBTN => {
            PAINT.with(|a| {
                let g = a.borrow();
                SetTextColor(wp as HDC, g.p.ink);
                if msg == WM_CTLCOLOREDIT || msg == WM_CTLCOLORLISTBOX {
                    SetBkColor(wp as HDC, g.p.input);
                    g.paper as isize
                } else {
                    SetBkColor(wp as HDC, g.p.surface);
                    g.fill as isize
                }
            })
        }
        WM_MOUSEWHEEL => {
            let dy = (wp >> 16) as i16 as i32;
            if !combos::wheel(dy) {
                push(Signal::Wheel(dy));
            }
            0
        }
        WM_LBUTTONDOWN if !is_child => {
            // Whitespace in the rounded composer is part of the editor's
            // click target. Buttons and the native edit get their own events.
            let pt = POINT {
                x: lp as i16 as i32,
                y: (lp >> 16) as i16 as i32,
            };
            let inside = PAINT.with(|a| {
                a.borrow()
                    .composer_box
                    .is_some_and(|r| PtInRect(&r, pt) != 0)
            });
            let edit = COMPOSER_HWND.get() as HWND;
            if inside && !edit.is_null() && IsWindowVisible(edit) != 0 && GetParent(edit) == win {
                SetFocus(edit);
            }
            0
        }
        WM_LBUTTONDOWN if is_child => {
            let x = (lp & 0xffff) as i16 as i32;
            let y = ((lp >> 16) & 0xffff) as i16 as i32;
            push(Signal::AreaDown(x, y));
            0
        }
        WM_MOUSEMOVE if is_child => {
            let x = (lp & 0xffff) as i16 as i32;
            let y = ((lp >> 16) & 0xffff) as i16 as i32;
            let mut tme: TRACKMOUSEEVENT = zeroed();
            tme.cbSize = size_of::<TRACKMOUSEEVENT>() as u32;
            tme.dwFlags = TME_LEAVE;
            tme.hwndTrack = win;
            TrackMouseEvent(&mut tme);
            push(Signal::AreaMove(x, y));
            0
        }
        WM_LBUTTONUP | WM_CAPTURECHANGED | WM_CANCELMODE if is_child => {
            push(Signal::AreaUp);
            0
        }
        WM_MOUSELEAVE_MSG if is_child => {
            push(Signal::AreaLeave);
            0
        }
        _ => DefWindowProcW(win, msg, wp, lp),
    }
}

unsafe fn choose_file(root: HWND, key: &str) -> String {
    let mut name = vec![0u16; 32768];
    let filter = if key == "attach" {
        w("图片和文档\0*.png;*.jpg;*.jpeg;*.gif;*.webp;*.txt;*.md;*.csv;*.json;*.toml\0所有文件\0*.*\0")
    } else {
        w("插件与技能\0*.json;*.zip\0所有文件\0*.*\0")
    };
    let mut picker: OPENFILENAMEW = zeroed();
    let start = std::env::var_os("USERPROFILE")
        .map(std::path::PathBuf::from)
        .filter(|p| p.to_str().is_some_and(|s| !s.starts_with("\\\\")))
        .map(|p| {
            p.join(if key == "attach" {
                "Pictures"
            } else {
                "Documents"
            })
        })
        .filter(|p| p.is_dir())
        .or_else(|| std::env::current_dir().ok())
        .map(|p| w(&p.to_string_lossy()));
    if let Some(path) = &start {
        picker.lpstrInitialDir = path.as_ptr();
    }
    picker.lStructSize = size_of::<OPENFILENAMEW>() as u32;
    picker.hwndOwner = root;
    picker.lpstrFile = name.as_mut_ptr();
    picker.nMaxFile = name.len() as u32;
    picker.lpstrFilter = filter.as_ptr();
    picker.nFilterIndex = 1;
    picker.Flags = OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR | OFN_DONTADDTORECENT;
    if GetOpenFileNameW(&mut picker) == 0 {
        return String::new();
    }
    String::from_utf16_lossy(&name[..name.iter().position(|n| *n == 0).unwrap_or(0)])
}

struct Control {
    win: HWND,
    item: Item,
}
impl Control {
    unsafe fn remove(self) {
        RemovePropW(self.win, property(&self.item.name).as_ptr());
        if COMPOSER_HWND.get() == self.win as usize {
            COMPOSER_HWND.set(0);
        }
        PAINT.with(|g| {
            let mut p = g.borrow_mut();
            p.styles.remove(&(self.win as usize));
            if p.hovered == Some(self.win as usize) {
                p.hovered = None;
            }
            if p.hover_edit == Some(self.win as usize) {
                p.hover_edit = None;
            }
            if p.focused_edit == Some(self.win as usize) {
                p.focused_edit = None;
            }
        });
        DestroyWindow(self.win);
    }

    unsafe fn create(owner: HWND, kind: &Kind, item: &Item, width: i32) -> HWND {
        // ZERO WS_EX_CLIENTEDGE and ZERO WS_VSCROLL on EDIT:
        // clean rounded frames and theme-matched slim scrollbars are drawn in paint.rs.
        let (class, style, extended) = match kind {
            Kind::Label if bubble::selectable(item) => ("STATIC", 13 | WS_CLIPCHILDREN, 0),
            Kind::Label => ("STATIC", 13, 0), // SS_OWNERDRAW
            Kind::Button => ("BUTTON", WS_TABSTOP | BS_OWNERDRAW as u32, 0),
            Kind::Check => (
                "BUTTON",
                WS_TABSTOP | (BS_AUTOCHECKBOX | BS_MULTILINE) as u32,
                0,
            ),
            Kind::Edit(multiline, password) => {
                let edit = if *multiline {
                    (ES_MULTILINE | ES_WANTRETURN | ES_AUTOVSCROLL) as u32
                } else {
                    ES_AUTOHSCROLL as u32
                };
                (
                    "EDIT",
                    WS_TABSTOP | edit | if *password { ES_PASSWORD as u32 } else { 0 },
                    0,
                )
            }
            Kind::Select(_, true) => (
                "COMBOBOX",
                WS_TABSTOP
                    | WS_CLIPCHILDREN
                    | (CBS_DROPDOWN | CBS_AUTOHSCROLL | CBS_HASSTRINGS) as u32,
                0,
            ),
            Kind::Select(_, false) => (
                "COMBOBOX",
                WS_TABSTOP | (CBS_DROPDOWNLIST | CBS_HASSTRINGS) as u32,
                0,
            ),
        };
        let win = CreateWindowExW(
            extended,
            w(class).as_ptr(),
            w("").as_ptr(),
            WS_CHILD | style,
            0,
            0,
            width,
            32,
            owner,
            null_mut(),
            GetModuleHandleW(null()),
            null(),
        );
        if win.is_null() {
            return win;
        }
        SetPropW(win, property(&item.name).as_ptr(), 1usize as HANDLE);
        match kind {
            Kind::Label if bubble::selectable(item) => bubble::attach(win),
            Kind::Edit(multi, _) => {
                SendMessageW(win, EM_LIMITTEXT, if *multi { 131072 } else { 8192 }, 0);
                SetWindowSubclass(win, Some(editor_proc), 1, 0);
                if item.name == "composer" {
                    COMPOSER_HWND.set(win as usize);
                }
            }
            Kind::Button => {
                SetWindowSubclass(win, Some(button_proc), 2, 0);
            }
            Kind::Select(..) => {
                SetWindowTheme(win, w("").as_ptr(), w("").as_ptr());
                combos::install(win);
            }
            Kind::Check => {
                SetWindowTheme(win, w("").as_ptr(), w("").as_ptr());
                SetWindowSubclass(win, Some(button_proc), 2, 0);
                SetWindowSubclass(win, Some(check_proc), 5, 0);
            }
            _ => {}
        }
        win
    }
}

struct Window {
    root: HWND,
    area: HWND,
    app: App,
    widgets: HashMap<String, Control>,
    sequence: Vec<HWND>,
    saved: HashMap<String, reconcile::Reading>,
    resume_reading: Option<reconcile::Reading>,
    reading_line: Option<(String, usize, i32)>,
    photo_preview: Option<(String, std::sync::Arc<crate::ui::Thumbnail>)>,
    cache: VecDeque<(String, HashMap<String, Control>)>,
    folded: HashMap<(String, String), Control>,
    panel_rect: RECT,
    screen: String,
    dpi: i32,
    dark: bool,
    offset: i32,
    extent: i32,
    view: i32,
    follow: bool,
    unread: bool,
    dragging_scroll: bool,
    drag_anchor_y: i32,
    drag_start_offset: i32,
    cached_composer_lines: i32,
    wheel: reading::Wheel,
}

impl Window {
    unsafe fn new(app: App) -> Result<Self, String> {
        paint::ensure_gdiplus();
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let instance = GetModuleHandleW(null());
        let class = w("MeaPetNativePanel");
        let view = w("MeaPetNativeFlow");
        for name in [&class, &view] {
            let mut wc: WNDCLASSW = zeroed();
            wc.hInstance = instance;
            wc.lpszClassName = name.as_ptr();
            wc.lpfnWndProc = Some(procedure);
            wc.hCursor = LoadCursorW(null_mut(), IDC_ARROW);
            if RegisterClassW(&wc) == 0 {
                return Err("原生窗口初始化失败。".into());
            }
        }
        let dpi = GetDpiForSystem().max(96) as i32;
        let mut work = zeroed::<RECT>();
        SystemParametersInfoW(SPI_GETWORKAREA, 0, (&mut work as *mut RECT).cast(), 0);
        let sw = work.right - work.left;
        let sh = work.bottom - work.top;
        // Target 1000×696 logical client area (accounting for decorated window frame).
        let mut frame = RECT {
            left: 0,
            top: 0,
            right: scale(1000, dpi),
            bottom: scale(696, dpi),
        };
        AdjustWindowRectExForDpi(
            &mut frame,
            WS_OVERLAPPEDWINDOW,
            0,
            WS_EX_APPWINDOW,
            dpi as u32,
        );
        let width = (frame.right - frame.left).min(sw - 24).max(scale(360, dpi));
        let height = (frame.bottom - frame.top).min(sh - 24).max(scale(490, dpi));
        let root = CreateWindowExW(
            WS_EX_APPWINDOW | WS_EX_COMPOSITED,
            class.as_ptr(),
            w("MeaPet").as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            work.left + (sw - width) / 2,
            work.top + (sh - height) / 2,
            width,
            height,
            null_mut(),
            null_mut(),
            instance,
            null(),
        );
        if root.is_null() {
            return Err("未能创建原生交互面板。".into());
        }
        ROOT_HWND.set(root as usize);
        let area = CreateWindowExW(
            WS_EX_CONTROLPARENT,
            view.as_ptr(),
            w("").as_ptr(),
            WS_CHILD | WS_CLIPCHILDREN | WS_VISIBLE,
            0,
            0,
            1,
            1,
            root,
            null_mut(),
            instance,
            null(),
        );
        if area.is_null() {
            DestroyWindow(root);
            return Err("未能创建页面。".into());
        }
        // Keep only the existing half-second status tick. Model deltas, job
        // replies and a tray summon wake GetMessage as soon as they arrive.
        let target = root as usize;
        app.on_ready(move || PostMessageW(target as HWND, WM_NULL, 0, 0) != 0);
        SetTimer(root, STATUS_TIMER, 500, None);
        Ok(Self {
            root,
            area,
            app,
            widgets: HashMap::new(),
            sequence: vec![],
            cache: VecDeque::new(),
            folded: HashMap::new(),
            saved: HashMap::new(),
            resume_reading: None,
            reading_line: None,
            photo_preview: None,
            panel_rect: zeroed(),
            screen: String::new(),
            dpi: 0,
            dark: false,
            offset: 0,
            extent: 0,
            view: 0,
            follow: false,
            unread: false,
            dragging_scroll: false,
            drag_anchor_y: 0,
            drag_start_offset: 0,
            cached_composer_lines: 1,
            wheel: reading::Wheel::default(),
        })
    }

    unsafe fn focus(&mut self, win: HWND) {
        if let Some(control) = self
            .widgets
            .values()
            .find(|c| c.win == win && c.item.scroll)
        {
            let item = &control.item;
            if item.y < self.offset {
                self.scroll(item.y - 10);
            } else if item.y + item.h > self.offset + self.view {
                self.scroll(item.y + item.h + 10 - self.view);
            }
        }
        SetFocus(win);
    }

    unsafe fn handle_area_down(&mut self, x: i32, y: i32) {
        self.stop_wheel();
        bubble::close();
        if self.extent <= 0 {
            return;
        }
        let mut r = zeroed();
        GetClientRect(self.area, &mut r);
        if x >= r.right - scale(16, self.dpi) {
            let top = scale(6, self.dpi);
            let track = (r.bottom - 2 * top).max(1);
            let thumb = ((track as i64 * self.view as i64) / (self.extent + self.view) as i64)
                .clamp(scale(26, self.dpi).min(track) as i64, track as i64)
                as i32;
            let start =
                top + (((track - thumb) as i64 * self.offset as i64) / self.extent as i64) as i32;
            if y < start || y >= start + thumb {
                let step = (self.view - scale(32, self.dpi)).max(1);
                self.scroll(if y < start {
                    self.offset - step
                } else {
                    self.offset + step
                });
                return;
            }
            self.dragging_scroll = true;
            self.drag_anchor_y = y;
            self.drag_start_offset = self.offset;
            SetCapture(self.area);
        }
    }

    unsafe fn handle_area_move(&mut self, x: i32, y: i32) {
        let mut r = zeroed();
        GetClientRect(self.area, &mut r);
        let over_track = self.extent > 0 && x >= r.right - scale(16, self.dpi);
        let changed = PAINT.with(|g| {
            let mut p = g.borrow_mut();
            let want = over_track || self.dragging_scroll;
            if p.scroll_hover != want {
                p.scroll_hover = want;
                true
            } else {
                false
            }
        });
        if changed {
            r.left = r.right - scale(16, self.dpi);
            InvalidateRect(self.area, &r, 0);
        }
        if self.dragging_scroll && self.extent > 0 {
            let th = (r.bottom - 2 * scale(6, self.dpi)).max(1);
            let total = self.view + self.extent;
            let thumb_h = ((th as i64 * self.view as i64) / total.max(1) as i64)
                .clamp(scale(26, self.dpi).min(th) as i64, th as i64)
                as i32;
            let travel = (th - thumb_h).max(1);
            let delta = (y - self.drag_anchor_y) as i64 * self.extent as i64 / travel as i64;
            self.scroll(
                (self.drag_start_offset as i64 + delta).clamp(0, self.extent as i64) as i32,
            );
        }
    }

    fn close_photo(&mut self, return_to_draft: bool) {
        if self.photo_preview.take().is_some() {
            self.app.dirty = true;
            if return_to_draft {
                self.app.pending.push_back(Shell::Focus("composer".into()));
            }
        }
    }
    unsafe fn signal(&mut self, s: Signal) {
        match s {
            Signal::Resize | Signal::NativeDpi => self.app.dirty = true,
            Signal::Close => {
                self.stop_wheel();
                self.close_photo(false);
                ShowWindow(self.root, SW_HIDE);
            }
            Signal::FieldBorder(hwnd) => self.border(hwnd),
            Signal::Wheel(_) if self.photo_preview.is_some() => {}
            Signal::Wheel(delta) => self.wheel_input(delta),
            Signal::WheelTick => self.advance_wheel(),
            Signal::AreaDown(x, y) => self.handle_area_down(x, y),
            Signal::AreaMove(x, y) => self.handle_area_move(x, y),
            Signal::AreaUp => {
                if self.dragging_scroll {
                    self.dragging_scroll = false;
                    if GetCapture() == self.area {
                        ReleaseCapture();
                    }
                }
            }
            Signal::AreaLeave => {
                if !self.dragging_scroll {
                    let changed = PAINT.with(|g| {
                        let mut p = g.borrow_mut();
                        if p.scroll_hover {
                            p.scroll_hover = false;
                            true
                        } else {
                            false
                        }
                    });
                    if changed {
                        InvalidateRect(self.area, null(), 0);
                    }
                }
            }
            Signal::Control(win, code) => {
                let Some((key, ctrl)) = self.widgets.iter().find(|(_, c)| c.win == win) else {
                    return;
                };
                let k = key.clone();
                match (&ctrl.item.kind, code) {
                    (Kind::Button, BN_CLICKED) => {
                        if let paint::Skin::AttachChip { preview: Some(img) }
                        | paint::Skin::Image(img) = &ctrl.item.skin
                        {
                            let img = img.clone();
                            if self
                                .photo_preview
                                .as_ref()
                                .is_some_and(|(_, p)| std::sync::Arc::ptr_eq(p, &img))
                            {
                                self.close_photo(true);
                            } else {
                                self.stop_wheel();
                                bubble::close();
                                self.photo_preview = Some((k, img));
                                self.app.dirty = true;
                                self.app
                                    .pending
                                    .push_back(Shell::Focus("chat.preview.close".into()));
                            }
                            return;
                        }
                        if k == "chat.preview.close" {
                            self.close_photo(true);
                            return;
                        }
                        self.close_photo(false);
                        if k == "nav.jump_latest" {
                            self.follow = true;
                            self.unread = false;
                            self.scroll(self.extent);
                            if let Some(editor) = self.widgets.get("composer") {
                                SetFocus(editor.win);
                            }
                            self.app.dirty = true;
                        } else {
                            if k.starts_with("group_") && self.app.current == "settings" {
                                self.scroll(0);
                            }
                            self.app.action(&k);
                        }
                    }
                    (Kind::Check, BN_CLICKED) => {
                        let on = SendMessageW(win, BM_GETCHECK, 0, 0) == BST_CHECKED as isize;
                        self.app.form().insert(k.clone(), on.to_string());
                        self.app.active(Event::Action(k));
                    }
                    (Kind::Select(list, _), CBN_SELCHANGE) => {
                        let idx = SendMessageW(win, CB_GETCURSEL, 0, 0) as usize;
                        if let Some((id, _)) = list.get(idx) {
                            let selected = id.clone();
                            if let Some(c) = self.widgets.get_mut(&k) {
                                c.item.text.clone_from(&selected);
                            }
                            self.app.form().insert(k.clone(), selected);
                            self.app.active(Event::Action(k));
                        }
                    }
                    (Kind::Select(_, true), CBN_EDITCHANGE) | (Kind::Edit(..), EN_CHANGE) => {
                        let new = value(win);
                        if k == "composer" && (new.is_empty() != ctrl.item.text.is_empty()) {
                            InvalidateRect(win, null(), 0);
                        }
                        if let Some(c) = self.widgets.get_mut(&k) {
                            c.item.text.clone_from(&new);
                        }
                        self.app.form().insert(k.clone(), new);
                        self.app.active(Event::Edited(k.clone()));
                        if k == "composer" {
                            let lines = SendMessageW(win, EM_GETLINECOUNT, 0, 0) as i32;
                            let clamped = lines.clamp(1, 6);
                            if clamped != self.cached_composer_lines {
                                self.cached_composer_lines = clamped;
                                self.app.dirty = true;
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    unsafe fn key(&mut self, msg: &MSG) -> bool {
        if combos::pretranslate(msg) {
            return true;
        }
        if matches!(msg.message, WM_KEYDOWN | WM_SYSKEYDOWN)
            && matches!(
                msg.wParam as u16,
                VK_F4 | VK_UP | VK_DOWN | VK_PRIOR | VK_NEXT
            )
            && !IME.get()
        {
            if let Some(combo) = self.widgets.values().find(|c| {
                matches!(c.item.kind, Kind::Select(_, true)) && IsChild(c.win, msg.hwnd) != 0
            }) {
                return combos::key(combo.win, msg.wParam as u16, msg.lParam & (1 << 30) != 0);
            }
        }
        if msg.message != WM_KEYDOWN {
            return false;
        }
        let vk = msg.wParam as u16;
        let shift = GetKeyState(VK_SHIFT as i32) < 0;
        if IME.get() && COMPOSER_HWND.get() == msg.hwnd as usize && matches!(vk, VK_TAB | VK_RETURN)
        {
            // Let the active IME/EDIT handle the key. Translating it again
            // queues a second character after the composition has ended.
            DispatchMessageW(msg);
            return true;
        }
        if self.photo_preview.is_some() && !IME.get() && matches!(vk, VK_ESCAPE | VK_TAB) {
            self.close_photo(true);
            return true;
        }
        if self.photo_preview.is_some()
            && self
                .widgets
                .get("chat.preview.close")
                .is_some_and(|c| c.win == msg.hwnd)
        {
            if matches!(vk, VK_RETURN | VK_SPACE) {
                self.close_photo(true);
            }
            return true;
        }
        if self.screen == "chat"
            && self
                .widgets
                .get("composer")
                .is_some_and(|c| c.win == msg.hwnd)
            && matches!(vk, VK_PRIOR | VK_NEXT)
            && !shift
            && !IME.get()
            && GetKeyState(VK_CONTROL as i32) >= 0
            && GetKeyState(VK_MENU as i32) >= 0
            && SendMessageW(msg.hwnd, EM_GETLINECOUNT, 0, 0) <= 1
        {
            let page = (self.view - scale(36, self.dpi)).max(1);
            self.scroll(self.offset + if vk == VK_PRIOR { -page } else { page });
            return true;
        }
        if bubble::active(msg.hwnd) {
            if matches!(vk, VK_ESCAPE | VK_TAB) {
                if let Some(input) = self.widgets.get("composer") {
                    SetFocus(input.win);
                } else {
                    bubble::close();
                }
                return true;
            }
            return false;
        }
        if !self.widgets.values().any(|c| {
            (c.win == msg.hwnd && matches!(c.item.kind, Kind::Edit(..) | Kind::Select(..)))
                || (matches!(c.item.kind, Kind::Select(_, true)) && IsChild(c.win, msg.hwnd) != 0)
        }) {
            let turn = (self.view - scale(42, self.dpi)).max(1);
            let pos = match vk {
                VK_HOME => Some(0),
                VK_END => Some(self.extent),
                VK_PRIOR => Some(self.offset - turn),
                VK_NEXT => Some(self.offset + turn),
                VK_UP => Some(self.offset - scale(40, self.dpi)),
                VK_DOWN => Some(self.offset + scale(40, self.dpi)),
                _ => None,
            };
            if let Some(y) = pos {
                self.scroll(y);
                return true;
            }
        }
        if vk == VK_TAB {
            let n = self.sequence.len();
            if n == 0 {
                return true;
            }
            let at = self
                .sequence
                .iter()
                .position(|&h| h == msg.hwnd || IsChild(h, msg.hwnd) != 0);
            let next = at.map_or(0, |i| (i + if shift { n - 1 } else { 1 }) % n);
            self.focus(self.sequence[next]);
            return true;
        }
        if vk == VK_ESCAPE {
            if IME.get()
                || self.widgets.values().any(|c| {
                    matches!(c.item.kind, Kind::Select(..))
                        && SendMessageW(c.win, CB_GETDROPPEDSTATE, 0, 0) != 0
                })
            {
                return false;
            }
            if self.app.current == "chat" && self.widgets.contains_key("chat.models.close") {
                self.app.action("chat.models.close");
                if let Some(c) = self.widgets.get("composer") {
                    SetFocus(c.win);
                }
            } else if crate::app::parent(&self.app.current) != self.app.current {
                self.app.back();
            } else {
                ShowWindow(self.root, SW_HIDE);
            }
            return true;
        }
        if vk == VK_RETURN && !shift {
            if self
                .widgets
                .get("composer")
                .is_some_and(|c| c.win == msg.hwnd)
            {
                let context = ImmGetContext(msg.hwnd);
                let composing = !context.is_null()
                    && ImmGetCompositionStringW(context, GCS_COMPSTR, null_mut(), 0) > 0;
                if !context.is_null() {
                    ImmReleaseContext(msg.hwnd, context);
                }
                if composing {
                    DispatchMessageW(msg);
                    return true;
                }
                self.close_photo(false);
                if msg.lParam & (1 << 30) == 0 {
                    self.app.action("send");
                }
                return true;
            }
            if self
                .widgets
                .values()
                .any(|c| c.win == msg.hwnd && c.item.kind == Kind::Button)
            {
                SendMessageW(msg.hwnd, BM_CLICK, 0, 0);
                return true;
            }
        }
        false
    }

    unsafe fn pump(&mut self, tick: bool) {
        loop {
            let next = SIGNALS.with(|items| items.borrow_mut().pop_front());
            let Some(s) = next else { break };
            self.signal(s);
        }
        self.app.update(tick);
        if self.app.dirty {
            self.redraw();
        }
        while let Some(cmd) = self.app.pending.pop_front() {
            match cmd {
                Shell::Ask(page, k, title, body) => {
                    let yes = crate::app::prompt_here(&self.app.current, &page, &k)
                        && IsWindowVisible(self.root) != 0
                        && dialog::ask(self.root, &title, &body);
                    self.app.dispatch(&page, Event::Confirm(k, yes));
                }
                Shell::File(page, k) => {
                    let name = if self.app.current == page && IsWindowVisible(self.root) != 0 {
                        choose_file(self.root, &k)
                    } else {
                        String::new()
                    };
                    self.app.dispatch(&page, Event::File(k, name));
                }
                Shell::Copy(text) => {
                    copy_text(self.root, &text);
                }
                Shell::Show => {
                    ShowWindow(
                        self.root,
                        if IsIconic(self.root) != 0 {
                            SW_RESTORE
                        } else {
                            SW_SHOW
                        },
                    );
                    SetForegroundWindow(self.root);
                    if let Some(c) = self.widgets.get("composer") {
                        SetFocus(c.win);
                    }
                }
                Shell::Focus(key) => {
                    if let Some(c) = self.widgets.get(&key) {
                        self.focus(c.win);
                    }
                }
                Shell::Bottom => {
                    self.follow = true;
                    self.unread = false;
                    self.scroll(self.extent);
                }
                Shell::Follow => {
                    if self.follow {
                        self.scroll(self.extent);
                    } else if self.extent > 0 && !self.unread {
                        self.unread = true;
                        self.app.dirty = true;
                    }
                }
                Shell::Quit => {
                    DestroyWindow(self.root);
                    return;
                }
            }
            if self.app.dirty {
                self.redraw();
            }
        }
    }
}

pub fn fatal(message: &str) {
    unsafe {
        MessageBoxW(
            null_mut(),
            w(message).as_ptr(),
            w("MeaPet").as_ptr(),
            MB_OK | MB_ICONWARNING,
        );
    }
}

pub fn run() -> Result<(), String> {
    let app = App::new()?;
    unsafe {
        SHELL.set(Some(Window::new(app)?));
        SHELL.with(|s| s.borrow_mut().as_mut().unwrap().pump(false));
        let mut msg: MSG = zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            if !SHELL.with(|s| s.borrow_mut().as_mut().unwrap().key(&msg)) {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            SHELL.with(|s| {
                let mut state = s.borrow_mut();
                let shell = state.as_mut().unwrap();
                let status_tick =
                    msg.message == WM_TIMER && msg.hwnd == shell.root && msg.wParam == STATUS_TIMER;
                shell.pump(status_tick);
            });
        }
        SHELL.set(None);
    }
    Ok(())
}
