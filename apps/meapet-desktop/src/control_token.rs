//! The panel can ask for an action, but never receives the saved token.
//! Only a local user can confirm disclosure or replacement at the desktop.
use meapet_core::AppRuntime;
use std::sync::Arc;
use tokio::runtime::Handle;

#[cfg(not(target_os = "windows"))]
pub fn request(_: &Arc<AppRuntime>, _: &Handle, _: &str) -> Result<(), String> {
    Err("当前桌面尚不支持本机令牌对话框。".into())
}

#[cfg(target_os = "windows")]
pub use win::request;

#[cfg(target_os = "windows")]
mod win {
    use super::*;
    use std::ptr;
    use std::sync::atomic::{AtomicBool, Ordering};
    use windows_sys::Win32::{
        Foundation::GlobalFree,
        System::{
            DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData},
            Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE},
            Ole::CF_UNICODETEXT,
        },
        UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, MessageBoxW, HWND_MESSAGE, IDYES, MB_DEFBUTTON2,
            MB_ICONINFORMATION, MB_ICONQUESTION, MB_OK, MB_TOPMOST, MB_YESNO,
        },
    };

    static BUSY: AtomicBool = AtomicBool::new(false);

    #[derive(Clone, Copy)]
    enum Action {
        Reveal,
        Copy,
        Rotate,
    }

    pub fn request(rt: &Arc<AppRuntime>, handle: &Handle, name: &str) -> Result<(), String> {
        let action = match name {
            "reveal" => Action::Reveal,
            "copy" => Action::Copy,
            "rotate" => Action::Rotate,
            _ => return Err("未知的控制令牌操作。".into()),
        };
        let cfg = rt.config_snapshot();
        if !cfg.control_listener_enabled() {
            return Err("请先启用 Companion MCP 并保存设置。".into());
        }
        if BUSY.swap(true, Ordering::AcqRel) {
            return Err("请先处理已打开的本机确认窗口。".into());
        }
        let rt = Arc::clone(rt);
        let handle = handle.clone();
        std::thread::Builder::new()
            .name("meapet-control-dialog".into())
            .spawn(move || {
                show(action, &rt, &handle);
                BUSY.store(false, Ordering::Release);
            })
            .map_err(|_| {
                BUSY.store(false, Ordering::Release);
                "无法打开本机确认窗口。".to_owned()
            })?;
        Ok(())
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }

    fn dialog(text: &str, style: u32) -> i32 {
        let title = wide("MeaPet · Agent 控制令牌");
        let body = wide(text);
        // The prompt has no default approval and does not rely on the WebView.
        unsafe {
            MessageBoxW(
                ptr::null_mut(),
                body.as_ptr(),
                title.as_ptr(),
                MB_TOPMOST | style,
            )
        }
    }

    fn show(action: Action, rt: &AppRuntime, handle: &Handle) {
        let question = match action {
            Action::Reveal => "要在本机显示当前控制令牌吗？请留意屏幕共享和录屏。",
            Action::Copy => {
                "要将当前控制令牌复制到系统剪贴板吗？其他程序或剪贴板历史记录可能读取它。"
            }
            Action::Rotate => "要重新生成控制令牌吗？旧令牌将立即失效，需要在 Agent 端更新。",
        };
        if dialog(question, MB_YESNO | MB_ICONQUESTION | MB_DEFBUTTON2) != IDYES {
            return;
        }
        let message = match action {
            Action::Rotate => handle
                .block_on(rt.rotate_control_token())
                .map(|()| "已保存新令牌，旧令牌已失效。".to_owned())
                .unwrap_or_else(|e| e),
            Action::Reveal | Action::Copy => {
                let cfg = rt.config_snapshot();
                let token = cfg.agent_control.resolved_auth_token();
                if !cfg.control_listener_enabled() || token.is_empty() {
                    "当前没有可用的控制令牌。".to_owned()
                } else if matches!(action, Action::Reveal) {
                    token
                } else if copy(&token) {
                    "已复制到系统剪贴板。".to_owned()
                } else {
                    "剪贴板不可用，请稍后再试。".to_owned()
                }
            }
        };
        dialog(&message, MB_OK | MB_ICONINFORMATION);
    }

    fn copy(token: &str) -> bool {
        if token.contains('\0') {
            return false;
        }
        let data = wide(token);
        let class = wide("STATIC");
        // EmptyClipboard needs a real owner. A private message-only window
        // lives on this thread and owns the transfer until CloseClipboard.
        unsafe {
            let hwnd = CreateWindowExW(
                0,
                class.as_ptr(),
                ptr::null(),
                0,
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null(),
            );
            if hwnd.is_null() {
                return false;
            }
            let memory = GlobalAlloc(GMEM_MOVEABLE, std::mem::size_of_val(data.as_slice()));
            let mut transferred = false;
            if !memory.is_null() {
                let out = GlobalLock(memory).cast::<u16>();
                if !out.is_null() {
                    ptr::copy_nonoverlapping(data.as_ptr(), out, data.len());
                    GlobalUnlock(memory);
                    if OpenClipboard(hwnd) != 0 {
                        transferred = EmptyClipboard() != 0
                            && !SetClipboardData(u32::from(CF_UNICODETEXT), memory).is_null();
                        CloseClipboard();
                    }
                }
                // Windows owns the allocation after a successful transfer.
                if !transferred {
                    GlobalFree(memory);
                }
            }
            DestroyWindow(hwnd);
            transferred
        }
    }
}
