//! A single native editor on its own message queue. This keeps even a modal
//! file picker off winit's render thread. All HWND and UI state stay here.
mod paint;
use super::{image, Host, PetAnchor};
use meapet_protocol::ChatAttachment;
use std::cell::{Cell, OnceCell, RefCell};
use std::ptr::{null, null_mut};
use std::sync::{mpsc, Arc};
use windows_sys::core::w;
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
    Graphics::Gdi::*,
    System::LibraryLoader::GetModuleHandleW,
    UI::{
        Controls::{DRAWITEMSTRUCT, EM_LIMITTEXT, EM_SETCUEBANNER, EM_SETREADONLY, WM_MOUSELEAVE},
        HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI},
        Input::{Ime::*, KeyboardAndMouse::*},
        Shell::{DefSubclassProc, SetWindowSubclass},
        WindowsAndMessaging::*,
    },
};

const EDIT: usize = 1001;
const IMAGE: usize = 1002;
const SEND: usize = 1003;
const PANEL: usize = 1004;
const STATUS: usize = 1005;
const REMOVE: usize = 1006;
const HIDE: usize = 1007;
const WAKE: u32 = WM_APP + 42;
// Keep the accessible STATIC and native text, with owner drawing and hit
// testing enabled for an overflowing message. No visible system scrollbar.
const STATUS_STYLE: i32 = 0x000D | 0x0100; // SS_OWNERDRAW | SS_NOTIFY

enum Update {
    Show,
    Accepted,
    Finished(Result<(), String>),
    Shutdown,
}

// A WM_APP wakeup carries no pointers, text or authority. Only the internal
// channel can supply a real update to the UI thread.
#[derive(Clone)]
pub(super) struct Notifier {
    hwnd: isize,
    tx: mpsc::Sender<Update>,
}
impl Notifier {
    fn post(&self, event: Update) -> bool {
        self.tx.send(event).is_ok() && unsafe { PostMessageW(self.hwnd as HWND, WAKE, 0, 0) != 0 }
    }

    pub(super) fn accepted(&self) {
        self.post(Update::Accepted);
    }

    pub(super) fn finish(&self, result: Result<(), String>) {
        self.post(Update::Finished(result));
    }
}

pub(super) struct Client(Notifier);

impl Client {
    pub(super) fn start(host: Arc<Host>) -> Option<Self> {
        let (ready, wait) = mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("pet-chat-input".into())
            .spawn(move || unsafe {
                let Some(editor) = Editor::create(host) else {
                    return;
                };
                let sender = editor.sender.clone();
                let hwnd = editor.hwnd;
                EDITOR.with(|cell| {
                    let _ = cell.set(editor);
                });
                if ready.send(sender).is_ok() {
                    let mut msg = std::mem::zeroed();
                    while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                        TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }
                DestroyWindow(hwnd);
            })
            .ok()?;
        wait.recv_timeout(std::time::Duration::from_secs(1))
            .ok()
            .map(Self)
    }

    pub(super) fn show(&self) -> bool {
        self.0.post(Update::Show)
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.0.post(Update::Shutdown);
    }
}

thread_local! {
    // Native controls can re-enter the window procedure. Shared references
    // plus cells avoid mutable pointer aliasing across SendMessageW calls.
    static EDITOR: OnceCell<Editor> = const { OnceCell::new() };
}

struct Editor {
    host: Arc<Host>,
    hwnd: HWND,
    sender: Notifier,
    inbox: mpsc::Receiver<Update>,
    font: Cell<HFONT>,
    skin: Cell<paint::Skin>,
    dpi: Cell<i32>,
    shape: Cell<(i32, i32)>,
    hot: Cell<usize>,
    tracking: Cell<HWND>,
    scroll: Cell<paint::Scroll>,
    drag: Cell<Option<i32>>,
    composing: Cell<bool>,
    pending: Cell<bool>,
    dismissed: Cell<bool>,
    handoff: Cell<bool>,
    image: RefCell<Option<ChatAttachment>>,
    message: RefCell<String>,
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    EDITOR.with(|cell| {
        if let Some(editor) = cell.get() {
            match msg {
                WM_ERASEBKGND => return 1,
                WM_PAINT => {
                    editor.paint_frame();
                    return 0;
                }
                WM_DRAWITEM if lp != 0 => {
                    editor.paint_child(&*(lp as *const DRAWITEMSTRUCT));
                    return 1;
                }
                WM_CTLCOLOREDIT | WM_CTLCOLORSTATIC | WM_CTLCOLORBTN => {
                    return editor.control_color(wp as HDC, lp as HWND);
                }
                WM_MOUSEWHEEL if editor.scroll_wheel(wp, lp) => return 0,
                WM_LBUTTONDOWN if editor.in_edit_frame(lp) => {
                    SetFocus(editor.child(EDIT));
                    return 0;
                }
                WM_MOUSEMOVE => editor.hover(hwnd, if editor.in_edit_frame(lp) { EDIT } else { 0 }),
                WM_MOUSELEAVE => editor.leave(hwnd),
                WAKE => {
                    while let Ok(update) = editor.inbox.try_recv() {
                        editor.update(update);
                    }
                    return 0;
                }
                WM_COMMAND => {
                    let id = wp & 0xffff;
                    if id == EDIT && wp >> 16 == EN_CHANGE as usize {
                        // Editing a proposal invalidates the previous handoff.
                        editor.handoff.set(false);
                        if !editor.pending.get() && !editor.message.borrow().is_empty() {
                            editor.status("");
                        }
                    } else if wp >> 16 == BN_CLICKED as usize
                        && IsWindowVisible(hwnd) != 0
                        && IsWindowEnabled(hwnd) != 0
                    {
                        editor.command(id);
                    }
                    return 0;
                }
                WM_CLOSE => {
                    editor.dismiss();
                    return 0;
                }
                WM_SETFOCUS => {
                    SetFocus(editor.child(EDIT));
                    return 0;
                }
                _ => {}
            }
        }
        DefWindowProcW(hwnd, msg, wp, lp)
    })
}

unsafe extern "system" fn control_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    id: usize,
    _: usize,
) -> LRESULT {
    EDITOR.with(|cell| {
        if let Some(editor) = cell.get() {
            match msg {
                WM_ERASEBKGND if id != EDIT => return 1,
                WM_MOUSEMOVE => {
                    editor.hover(hwnd, id);
                    if id == STATUS && editor.scroll_pointer(hwnd, msg, lp) {
                        return 0;
                    }
                }
                WM_MOUSELEAVE => editor.leave(hwnd),
                WM_LBUTTONDOWN | WM_LBUTTONUP | WM_CAPTURECHANGED | WM_CANCELMODE
                    if id == STATUS && editor.scroll_pointer(hwnd, msg, lp) =>
                {
                    return 0
                }
                WM_MOUSEWHEEL if editor.scroll_wheel(wp, lp) => return 0,
                WM_SETFOCUS | WM_KILLFOCUS => {
                    if id == EDIT && msg == WM_KILLFOCUS {
                        editor.composing.set(false);
                    }
                    editor.refresh_control(id);
                }
                WM_IME_STARTCOMPOSITION if id == EDIT => editor.composing.set(true),
                WM_IME_ENDCOMPOSITION if id == EDIT => editor.composing.set(false),
                WM_KEYDOWN if matches!(wp as u16, VK_RETURN | VK_ESCAPE | VK_TAB) => {
                    if id == EDIT && (editor.composing.get() || ime_has_text(hwnd)) {
                        return DefSubclassProc(hwnd, msg, wp, lp);
                    }
                    // Do not send a second time on autorepeat or from a hidden editor.
                    if lp & (1 << 30) == 0 && IsWindowVisible(editor.hwnd) != 0 {
                        match wp as u16 {
                            VK_ESCAPE => editor.dismiss(),
                            VK_TAB => {
                                let prev = (GetKeyState(VK_SHIFT as i32) < 0) as i32;
                                SetFocus(GetNextDlgTabItem(editor.hwnd, hwnd, prev));
                            }
                            _ => editor.command(if id == EDIT { SEND } else { id }),
                        }
                    }
                    return 0;
                }
                // TranslateMessage may also queue CR for the same physical key.
                WM_CHAR if matches!(wp as u16, VK_RETURN | VK_ESCAPE | VK_TAB) => return 0,
                _ => {}
            }
        }
        DefSubclassProc(hwnd, msg, wp, lp)
    })
}

unsafe fn ime_has_text(edit: HWND) -> bool {
    let context = ImmGetContext(edit);
    if context.is_null() {
        return false;
    }
    let composing = ImmGetCompositionStringW(context, GCS_COMPSTR, null_mut(), 0) > 0;
    ImmReleaseContext(edit, context);
    composing
}

impl Editor {
    unsafe fn create(host: Arc<Host>) -> Option<Self> {
        let module = GetModuleHandleW(null());
        let class = WNDCLASSW {
            style: CS_DROPSHADOW,
            lpfnWndProc: Some(wnd_proc),
            hInstance: module,
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hbrBackground: null_mut(),
            lpszClassName: w!("MeaPetFloatingChat"),
            ..std::mem::zeroed()
        };
        RegisterClassW(&class);
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            class.lpszClassName,
            w!("MeaPet · 快捷聊天"),
            WS_POPUP | WS_CLIPCHILDREN,
            0,
            0,
            1,
            1,
            null_mut(),
            null_mut(),
            module,
            null(),
        );
        if hwnd.is_null() {
            return None;
        }
        let (tx, inbox) = mpsc::channel();
        let editor = Self {
            host,
            hwnd,
            sender: Notifier {
                hwnd: hwnd as isize,
                tx,
            },
            inbox,
            font: Cell::default(),
            skin: Cell::new(paint::Skin::new(false)),
            dpi: Cell::new(0),
            shape: Cell::default(),
            hot: Cell::default(),
            tracking: Cell::default(),
            scroll: Cell::default(),
            drag: Cell::default(),
            composing: Cell::default(),
            pending: Cell::default(),
            dismissed: Cell::default(),
            handoff: Cell::default(),
            image: RefCell::default(),
            message: RefCell::default(),
        };
        for (id, class, title, style) in [
            (EDIT, w!("EDIT"), w!(""), ES_AUTOHSCROLL),
            (SEND, w!("BUTTON"), w!("发送"), BS_OWNERDRAW),
            (IMAGE, w!("BUTTON"), w!("附图"), BS_OWNERDRAW),
            (REMOVE, w!("BUTTON"), w!("移除图片"), BS_OWNERDRAW),
            (PANEL, w!("BUTTON"), w!("打开面板"), BS_OWNERDRAW),
            (HIDE, w!("BUTTON"), w!("收起"), BS_OWNERDRAW),
            (STATUS, w!("STATIC"), w!(""), STATUS_STYLE),
        ] {
            let control = CreateWindowExW(
                0,
                class,
                title,
                WS_CHILD | WS_VISIBLE | style as u32 | if id == STATUS { 0 } else { WS_TABSTOP },
                0,
                0,
                1,
                1,
                hwnd,
                id as _,
                module,
                null(),
            );
            if control.is_null() || SetWindowSubclass(control, Some(control_proc), id, 0) == 0 {
                DestroyWindow(hwnd);
                return None;
            }
        }
        let edit = editor.child(EDIT);
        SendMessageW(edit, EM_LIMITTEXT, 32_767, 0);
        SendMessageW(edit, EM_SETCUEBANNER, 1, w!("想和 Mea 说什么？") as isize);
        Some(editor)
    }

    unsafe fn child(&self, id: usize) -> HWND {
        GetDlgItem(self.hwnd, id as i32)
    }

    unsafe fn text(&self) -> String {
        let handle = self.child(EDIT);
        let mut text = vec![0; GetWindowTextLengthW(handle) as usize + 1];
        let n = GetWindowTextW(handle, text.as_mut_ptr(), text.len() as i32);
        String::from_utf16_lossy(&text[..n as usize])
    }

    unsafe fn dismiss(&self) {
        self.dismissed.set(true);
        self.end_drag();
        ShowWindow(self.hwnd, SW_HIDE);
    }

    unsafe fn command(&self, id: usize) {
        match id {
            HIDE => self.dismiss(),
            PANEL => {
                let draft = (self.handoff.get() && self.image.borrow().is_none())
                    .then(|| self.text())
                    .filter(|s| !s.trim().is_empty());
                if self.host.open_panel(draft) {
                    self.handoff.set(false);
                    self.dismiss();
                } else {
                    self.status("面板还没准备好，请稍后再试。");
                }
            }
            _ if self.pending.get() || self.composing.get() => {}
            IMAGE | REMOVE => {
                let result = if id == REMOVE {
                    Ok(None)
                } else {
                    image::select(self.hwnd)
                };
                match result {
                    Ok(None) if id == IMAGE => {}
                    Ok(image) => {
                        self.image.replace(image);
                        self.handoff.set(false);
                        self.status("");
                    }
                    Err(reason) => self.status(reason),
                }
                SetFocus(self.child(EDIT));
            }
            SEND => {
                let text = self.text();
                if text.trim().is_empty() && self.image.borrow().is_none() {
                    SetFocus(self.child(EDIT));
                    return;
                }
                self.handoff.set(false);
                self.lock_input(true);
                self.status("正在发送…");
                self.host
                    .submit(text, self.image.borrow().clone(), self.sender.clone());
            }
            _ => {}
        }
    }

    unsafe fn lock_input(&self, busy: bool) {
        self.pending.set(busy);
        SendMessageW(self.child(EDIT), EM_SETREADONLY, busy as usize, 0);
        for id in [SEND, IMAGE, REMOVE] {
            EnableWindow(self.child(id), (!busy) as i32);
        }
    }

    unsafe fn update(&self, update: Update) {
        match update {
            Update::Show => {
                self.dismissed.set(false);
                self.hot.set(0);
                self.layout();
                ShowWindow(self.hwnd, SW_SHOW);
                SetForegroundWindow(self.hwnd);
                SetFocus(self.child(EDIT));
            }
            Update::Accepted => {
                ShowWindow(self.hwnd, SW_HIDE);
                self.status("已发送，正在等待 Mea 回复…");
            }
            Update::Finished(result) => {
                self.lock_input(false);
                match result {
                    Ok(()) => {
                        self.image.replace(None);
                        SetWindowTextW(self.child(EDIT), w!(""));
                        self.status("");
                    }
                    Err(message) => {
                        self.handoff.set(message.starts_with("panel:"));
                        self.status(message.strip_prefix("panel:").unwrap_or(&message));
                        if !self.dismissed.get() && IsWindowVisible(self.hwnd) == 0 {
                            // A late network failure should not steal focus from another app.
                            ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
                        }
                    }
                }
            }
            Update::Shutdown => PostQuitMessage(0),
        }
    }

    unsafe fn status(&self, message: &str) {
        self.message.replace(message.to_string());
        self.layout();
    }

    unsafe fn layout(&self) {
        self.end_drag();
        let light = self
            .host
            .runtime
            .config_snapshot()
            .ui
            .theme
            .trim()
            .eq_ignore_ascii_case("light");
        self.skin.set(paint::Skin::new(light));
        let pet = self.host.anchor();
        let monitor = MonitorFromRect(
            &RECT {
                left: pet.x,
                top: pet.y,
                right: pet.x.saturating_add_unsigned(pet.width),
                bottom: pet.y.saturating_add_unsigned(pet.height),
            },
            MONITOR_DEFAULTTONEAREST,
        );
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..std::mem::zeroed()
        };
        if GetMonitorInfoW(monitor, &mut info) == 0 {
            return;
        }
        let work = info.rcWork;
        let (mut dpi, mut dpi_y) = (96, 96);
        GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut dpi_y);
        let dpi = (dpi as i32)
            .clamp(72, 384)
            .min((work.right - work.left) * 96 / 420)
            .max(1);
        let px = |n| (n * dpi + 48) / 96;
        let width = px(420);
        let file = self
            .image
            .borrow()
            .as_ref()
            .map(|img| img.file_name.clone());
        let mut status = self.message.borrow().clone();
        if let Some(file) = &file {
            if !status.is_empty() {
                status.push('\n');
            }
            status.push_str(&format!("已附图  {file}"));
        } else if status.is_empty() {
            status = "Enter 发送   ·   Esc 收起".into();
        }
        // A status update should not erase and rebuild every control. Reuse
        // the font and region, move without painting, then invalidate once.
        if self.dpi.replace(dpi) != dpi || self.font.get().is_null() {
            let font = CreateFontW(
                -px(15),
                0,
                0,
                0,
                400,
                0,
                0,
                0,
                DEFAULT_CHARSET as u32,
                0,
                0,
                CLEARTYPE_QUALITY as u32,
                0,
                w!("Microsoft YaHei UI"),
            );
            if !font.is_null() {
                for id in [EDIT, SEND, IMAGE, REMOVE, PANEL, HIDE, STATUS] {
                    SendMessageW(self.child(id), WM_SETFONT, font as usize, 0);
                }
                let old = self.font.replace(font);
                if !old.is_null() {
                    DeleteObject(old);
                }
            }
        }
        let label: Vec<u16> = status.encode_utf16().chain([0]).collect();
        let (edit_height, scroll) = self.measure(&label, px(392));
        self.scroll.set(scroll);
        let height = px(102) + scroll.view;
        let (x, y) = placement(pet, work, width, height, px(10));
        SetWindowPos(
            self.hwnd,
            HWND_TOPMOST,
            x,
            y,
            width,
            height,
            SWP_NOACTIVATE | SWP_NOREDRAW,
        );
        if self.shape.get() != (width, height) {
            let round = CreateRoundRectRgn(0, 0, width + 1, height + 1, px(26), px(26));
            if !round.is_null() {
                if SetWindowRgn(self.hwnd, round, 0) != 0 {
                    self.shape.set((width, height));
                } else {
                    DeleteObject(round);
                }
            }
        }
        let place = |id, x, y, w, h| {
            MoveWindow(self.child(id), px(x), y, px(w), h, 0);
        };
        place(EDIT, 22, px(28) - edit_height / 2, 302, edit_height);
        place(SEND, 342, px(10), 66, px(36));
        place(STATUS, 14, px(52), 392, scroll.view);
        let row = height - px(42);
        place(IMAGE, 12, row, 58, px(31));
        place(REMOVE, 76, row, 84, px(31));
        place(PANEL, 252, row, 88, px(31));
        place(HIDE, 346, row, 62, px(31));
        SetWindowPos(
            self.child(REMOVE),
            null_mut(),
            0,
            0,
            0,
            0,
            SWP_NOMOVE
                | SWP_NOSIZE
                | SWP_NOZORDER
                | SWP_NOACTIVATE
                | SWP_NOREDRAW
                | if file.is_some() {
                    SWP_SHOWWINDOW
                } else {
                    SWP_HIDEWINDOW
                },
        );
        SetWindowTextW(self.child(STATUS), label.as_ptr());
        RedrawWindow(
            self.hwnd,
            null(),
            null_mut(),
            RDW_INVALIDATE | RDW_ALLCHILDREN | RDW_NOERASE,
        );
    }
}

impl Drop for Editor {
    fn drop(&mut self) {
        let font = self.font.get();
        if !font.is_null() {
            unsafe {
                DeleteObject(font);
            }
        }
    }
}

// Follow the classic composer: above the pet if possible, then below or beside
// it. Coordinates are virtual screen pixels (negative on secondary monitors).
fn placement(pet: PetAnchor, area: RECT, width: i32, height: i32, gap: i32) -> (i32, i32) {
    let right = pet.x.saturating_add_unsigned(pet.width);
    let bottom = pet.y.saturating_add_unsigned(pet.height);
    let middle = (
        pet.x + (right - pet.x - width) / 2,
        pet.y + (bottom - pet.y - height) / 2,
    );
    let above = pet.y - height - gap;
    let (x, y) = if above >= area.top {
        (middle.0, above)
    } else if bottom + gap + height <= area.bottom {
        (middle.0, bottom + gap)
    } else if right + width + gap <= area.right {
        (right + gap, middle.1)
    } else {
        (pet.x - width - gap, middle.1)
    };
    (
        x.clamp(area.left, (area.right - width).max(area.left)),
        y.clamp(area.top, (area.bottom - height).max(area.top)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stays_in_work_area_including_secondary_screen_and_taskbar() {
        let area = RECT {
            left: -1920,
            top: -40,
            right: 0,
            bottom: 1000,
        };
        let mut pet = PetAnchor {
            x: -1000,
            y: 500,
            width: 128,
            height: 128,
        };
        assert_eq!(placement(pet, area, 420, 110, 10), (-1146, 380));
        pet.x = -1920;
        pet.y = -40;
        assert_eq!(placement(pet, area, 420, 110, 10), (-1920, 98));
        pet.x = -128;
        pet.y = 872;
        assert_eq!(placement(pet, area, 420, 110, 10), (-420, 752));
        pet.y = -40;
        pet.height = 1040;
        assert_eq!(placement(pet, area, 420, 110, 10), (-558, 425));
    }
}
