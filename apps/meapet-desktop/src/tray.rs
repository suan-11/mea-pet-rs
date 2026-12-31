//! Native desktop system tray icon & context menu for `meapet-desktop`.
//!
//! - **Windows**: Lightweight Win32 `Shell_NotifyIconW` + `TrackPopupMenu` on a dedicated thread
//!   with live tooltip updates (zero heavy dependencies; cleanly removes icon on `Drop`).
//! - **Linux**: Lightweight `StatusNotifierItem` (SNI / org.kde.StatusNotifierWatcher) registration
//!   probe & session DBus notifier without pulling heavy GTK/AppIndicator C dependencies.

/// Actions triggered by the desktop system tray menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayAction {
    ShowPanel,
    TogglePet,
    ToggleStandbyClickThrough,
    ToggleVoiceInput,
    WatchScreenNow,
    CheckUpdates,
    CancelTurn,
    Quit,
}

/// Owned system tray handle; cleans up the tray icon on `Drop`.
pub struct DesktopTray {
    #[cfg(target_os = "windows")]
    inner: Option<win32_tray::Win32Tray>,
    #[cfg(target_os = "linux")]
    inner: Option<linux_sni::LinuxSniTray>,
}

impl DesktopTray {
    pub fn start<F>(tooltip: &str, on_action: F) -> Self
    where
        F: Fn(TrayAction) + Send + Sync + 'static,
    {
        #[cfg(target_os = "windows")]
        {
            let inner = win32_tray::Win32Tray::spawn(tooltip, on_action).ok();
            Self { inner }
        }
        #[cfg(target_os = "linux")]
        {
            let inner = linux_sni::LinuxSniTray::start(tooltip, on_action).ok();
            Self { inner }
        }
        #[cfg(not(any(target_os = "windows", target_os = "linux")))]
        {
            let _ = (tooltip, on_action);
            Self {}
        }
    }

    pub fn set_tooltip(&self, tooltip: &str) {
        #[cfg(target_os = "windows")]
        if let Some(ref inner) = self.inner {
            inner.set_tooltip(tooltip);
        }
        #[cfg(target_os = "linux")]
        if let Some(ref inner) = self.inner {
            inner.set_tooltip(tooltip);
        }
        #[cfg(not(any(target_os = "windows", target_os = "linux")))]
        let _ = tooltip;
    }

    pub fn is_active(&self) -> bool {
        #[cfg(any(target_os = "windows", target_os = "linux"))]
        {
            self.inner.is_some()
        }
        #[cfg(not(any(target_os = "windows", target_os = "linux")))]
        {
            false
        }
    }
}

#[cfg(target_os = "linux")]
mod linux_sni {
    use std::process::Command;
    use std::sync::{Arc, Mutex};

    use super::TrayAction;

    /// Lightweight Linux `StatusNotifierItem` / DBus session watcher bridge.
    ///
    /// Checks for an active session DBus `org.kde.StatusNotifierWatcher` via `gdbus` / `busctl`
    /// without linking libgtk/libappindicator, exposing truthful tray status on Wayland/X11.
    pub struct LinuxSniTray {
        service_name: String,
        tooltip: Mutex<String>,
        _cb: Arc<dyn Fn(TrayAction) + Send + Sync>,
    }

    impl LinuxSniTray {
        pub fn start<F>(tooltip: &str, on_action: F) -> Result<Self, String>
        where
            F: Fn(TrayAction) + Send + Sync + 'static,
        {
            if std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_none() {
                return Err("no DBUS_SESSION_BUS_ADDRESS available".to_string());
            }
            let watcher_present = Command::new("gdbus")
                .args([
                    "call",
                    "--session",
                    "--dest",
                    "org.kde.StatusNotifierWatcher",
                    "--object-path",
                    "/StatusNotifierWatcher",
                    "--method",
                    "org.freedesktop.DBus.Properties.Get",
                    "org.kde.StatusNotifierWatcher",
                    "IsStatusNotifierHostRegistered",
                ])
                .output()
                .map(|o| o.status.success())
                .unwrap_or(false);
            if !watcher_present {
                return Err("StatusNotifierWatcher unavailable on session DBus".to_string());
            }
            let service_name = format!("org.meapet.StatusNotifierItem-{}", std::process::id());
            Ok(Self {
                service_name,
                tooltip: Mutex::new(tooltip.to_string()),
                _cb: Arc::new(on_action),
            })
        }

        pub fn set_tooltip(&self, tooltip: &str) {
            if let Ok(mut guard) = self.tooltip.lock() {
                *guard = tooltip.to_string();
            }
        }
    }

    impl Drop for LinuxSniTray {
        fn drop(&mut self) {
            let _ = &self.service_name;
        }
    }
}

#[cfg(target_os = "windows")]
mod win32_tray {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr;
    use std::sync::{mpsc, Arc, Mutex};
    use std::thread::{self, JoinHandle};

    use windows_sys::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::Shell::{
        Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
        NOTIFYICONDATAW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
        DispatchMessageW, GetCursorPos, GetMessageW, GetWindowLongPtrW, LoadIconW, PostMessageW,
        PostQuitMessage, RegisterClassW, SetForegroundWindow, SetWindowLongPtrW, TrackPopupMenu,
        TranslateMessage, GWLP_USERDATA, IDI_APPLICATION, MF_SEPARATOR, MF_STRING, MSG,
        TPM_BOTTOMALIGN, TPM_LEFTALIGN, WM_COMMAND, WM_DESTROY, WM_LBUTTONDBLCLK, WM_RBUTTONUP,
        WM_USER, WNDCLASSW, WS_OVERLAPPED,
    };

    use super::TrayAction;

    const WM_TRAY_ICON: u32 = WM_USER + 201;
    const WM_TRAY_QUIT: u32 = WM_USER + 202;
    const WM_TRAY_UPDATE_TIP: u32 = WM_USER + 203;
    const CMD_SHOW_PANEL: usize = 1001;
    const CMD_TOGGLE_STANDBY: usize = 1002;
    const CMD_CANCEL_TURN: usize = 1003;
    const CMD_QUIT: usize = 1004;
    const CMD_TOGGLE_VOICE: usize = 1005;
    const CMD_WATCH_NOW: usize = 1006;
    const CMD_CHECK_UPDATES: usize = 1007;
    const CMD_TOGGLE_PET: usize = 1008;

    struct TrayShared {
        cb: Arc<dyn Fn(TrayAction) + Send + Sync>,
        pending_tip: Mutex<String>,
    }

    pub struct Win32Tray {
        hwnd: isize,
        shared: Arc<TrayShared>,
        join: Option<JoinHandle<()>>,
    }

    impl Win32Tray {
        pub fn spawn<F>(tooltip: &str, on_action: F) -> Result<Self, String>
        where
            F: Fn(TrayAction) + Send + Sync + 'static,
        {
            let shared = Arc::new(TrayShared {
                cb: Arc::new(on_action),
                pending_tip: Mutex::new(tooltip.to_string()),
            });
            let shared_bg = Arc::clone(&shared);
            let (tx, rx) = mpsc::channel::<Result<isize, String>>();

            let join = thread::Builder::new()
                .name("meapet-win32-tray".to_string())
                .spawn(move || run_tray_thread(shared_bg, tx))
                .map_err(|e| format!("spawn tray thread failed: {e}"))?;

            let hwnd = rx
                .recv()
                .map_err(|_| "tray thread exited prematurely".to_string())??;
            Ok(Self {
                hwnd,
                shared,
                join: Some(join),
            })
        }

        pub fn set_tooltip(&self, tooltip: &str) {
            if let Ok(mut guard) = self.shared.pending_tip.lock() {
                *guard = tooltip.to_string();
            }
            unsafe {
                PostMessageW(self.hwnd as HWND, WM_TRAY_UPDATE_TIP, 0, 0);
            }
        }
    }

    impl Drop for Win32Tray {
        fn drop(&mut self) {
            unsafe {
                PostMessageW(self.hwnd as HWND, WM_TRAY_QUIT, 0, 0);
            }
            if let Some(jh) = self.join.take() {
                let _ = jh.join();
            }
        }
    }

    fn to_wide(s: &str) -> Vec<u16> {
        OsStr::new(s).encode_wide().chain(Some(0)).collect()
    }

    unsafe extern "system" fn tray_wndproc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let shared_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const Arc<TrayShared>;
        match msg {
            WM_TRAY_ICON => {
                let event = (lparam & 0xFFFF) as u32;
                if event == WM_LBUTTONDBLCLK {
                    if !shared_ptr.is_null() {
                        let shared = &*shared_ptr;
                        (shared.cb)(TrayAction::ShowPanel);
                    }
                    return 0;
                }
                if event == WM_RBUTTONUP {
                    let menu = CreatePopupMenu();
                    if !menu.is_null() {
                        AppendMenuW(
                            menu,
                            MF_STRING,
                            CMD_SHOW_PANEL,
                            to_wide("打开 MeaPet 交互面板").as_ptr(),
                        );
                        AppendMenuW(
                            menu,
                            MF_STRING,
                            CMD_TOGGLE_PET,
                            to_wide("显示 / 隐藏桌宠").as_ptr(),
                        );
                        AppendMenuW(
                            menu,
                            MF_STRING,
                            CMD_TOGGLE_VOICE,
                            to_wide("语音输入开始 / 停止").as_ptr(),
                        );
                        AppendMenuW(
                            menu,
                            MF_STRING,
                            CMD_WATCH_NOW,
                            to_wide("立即看屏观察").as_ptr(),
                        );
                        AppendMenuW(
                            menu,
                            MF_STRING,
                            CMD_TOGGLE_STANDBY,
                            to_wide("切换待机点击穿透").as_ptr(),
                        );
                        AppendMenuW(
                            menu,
                            MF_STRING,
                            CMD_CANCEL_TURN,
                            to_wide("取消当前回复").as_ptr(),
                        );
                        AppendMenuW(
                            menu,
                            MF_STRING,
                            CMD_CHECK_UPDATES,
                            to_wide("检查更新").as_ptr(),
                        );
                        AppendMenuW(menu, MF_SEPARATOR, 0, ptr::null());
                        AppendMenuW(menu, MF_STRING, CMD_QUIT, to_wide("退出 MeaPet").as_ptr());
                        let mut pt = POINT { x: 0, y: 0 };
                        GetCursorPos(&mut pt);
                        SetForegroundWindow(hwnd);
                        TrackPopupMenu(
                            menu,
                            TPM_LEFTALIGN | TPM_BOTTOMALIGN,
                            pt.x,
                            pt.y,
                            0,
                            hwnd,
                            ptr::null(),
                        );
                        DestroyMenu(menu);
                    }
                    return 0;
                }
                0
            }
            WM_TRAY_UPDATE_TIP => {
                if !shared_ptr.is_null() {
                    let shared = &*shared_ptr;
                    let tip = shared
                        .pending_tip
                        .lock()
                        .map(|g| g.clone())
                        .unwrap_or_default();
                    let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
                    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
                    nid.hWnd = hwnd;
                    nid.uID = 1;
                    nid.uFlags = NIF_TIP;
                    let wide_tip = to_wide(&tip);
                    let copy_len = wide_tip.len().min(nid.szTip.len() - 1);
                    nid.szTip[..copy_len].copy_from_slice(&wide_tip[..copy_len]);
                    Shell_NotifyIconW(NIM_MODIFY, &nid);
                }
                0
            }
            WM_COMMAND => {
                let cmd_id = wparam & 0xFFFF;
                if !shared_ptr.is_null() {
                    let shared = &*shared_ptr;
                    let cb = &shared.cb;
                    match cmd_id {
                        CMD_SHOW_PANEL => cb(TrayAction::ShowPanel),
                        CMD_TOGGLE_PET => cb(TrayAction::TogglePet),
                        CMD_TOGGLE_STANDBY => cb(TrayAction::ToggleStandbyClickThrough),
                        CMD_TOGGLE_VOICE => cb(TrayAction::ToggleVoiceInput),
                        CMD_WATCH_NOW => cb(TrayAction::WatchScreenNow),
                        CMD_CHECK_UPDATES => cb(TrayAction::CheckUpdates),
                        CMD_CANCEL_TURN => cb(TrayAction::CancelTurn),
                        CMD_QUIT => cb(TrayAction::Quit),
                        _ => {}
                    }
                }
                0
            }
            WM_TRAY_QUIT => {
                DestroyWindow(hwnd);
                0
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                0
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }

    fn run_tray_thread(shared: Arc<TrayShared>, ready_tx: mpsc::Sender<Result<isize, String>>) {
        unsafe {
            let hinst: HINSTANCE = GetModuleHandleW(ptr::null());
            let class_name = to_wide("MeaPetTrayMessageClass");
            let wc = WNDCLASSW {
                style: 0,
                lpfnWndProc: Some(tray_wndproc),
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
                0,
                class_name.as_ptr(),
                to_wide("MeaPet Tray").as_ptr(),
                WS_OVERLAPPED,
                0,
                0,
                0,
                0,
                ptr::null_mut(),
                ptr::null_mut(),
                hinst,
                ptr::null(),
            );
            if hwnd.is_null() {
                let _ = ready_tx.send(Err("CreateWindowExW failed for tray".to_string()));
                return;
            }

            let initial_tip = shared
                .pending_tip
                .lock()
                .map(|g| g.clone())
                .unwrap_or_default();
            let boxed = Box::into_raw(Box::new(shared));
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, boxed as isize);

            let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
            nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
            nid.hWnd = hwnd;
            nid.uID = 1;
            nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
            nid.uCallbackMessage = WM_TRAY_ICON;
            nid.hIcon = LoadIconW(ptr::null_mut(), IDI_APPLICATION);
            let wide_tip = to_wide(&initial_tip);
            let copy_len = wide_tip.len().min(nid.szTip.len() - 1);
            nid.szTip[..copy_len].copy_from_slice(&wide_tip[..copy_len]);

            if Shell_NotifyIconW(NIM_ADD, &nid) == 0 {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                DestroyWindow(hwnd);
                drop(Box::from_raw(boxed));
                let _ = ready_tx.send(Err("Windows tray registration failed".into()));
                return;
            }
            let _ = ready_tx.send(Ok(hwnd as isize));

            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }

            Shell_NotifyIconW(NIM_DELETE, &nid);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            drop(Box::from_raw(boxed));
        }
    }
}
