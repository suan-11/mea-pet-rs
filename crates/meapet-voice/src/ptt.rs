//! Global Push-to-Talk (PTT) hotkey parser, safety gate, and Windows `RegisterHotKey`
//! + `GetAsyncKeyState` (40 ms release poll) implementation (`docs/voice-duplex.zh-CN.md` §3.3 & §5).
//!
//! Deliberately avoids low-level keyboard hooks (`WH_KEYBOARD_LL`) to prevent AV keylogger flags.
//! Non-Windows platforms honestly report `GlobalPushToTalk::available() == false`.

use serde::{Deserialize, Serialize};

pub const MOD_ALT: u32 = 0x0001;
pub const MOD_CONTROL: u32 = 0x0002;
pub const MOD_SHIFT: u32 = 0x0004;
pub const MOD_WIN: u32 = 0x0008;
pub const MOD_NOREPEAT: u32 = 0x4000;
pub const PTT_RELEASE_POLL_MS: u64 = 40;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParsedHotkey {
    pub modifiers: u32,
    pub virtual_key: u32,
}

fn named_key_vk(name: &str) -> Option<u32> {
    if name.len() == 1 {
        let ch = name.as_bytes()[0];
        if ch.is_ascii_lowercase() {
            return Some(u32::from(ch.to_ascii_uppercase()));
        }
        if ch.is_ascii_digit() {
            return Some(u32::from(ch));
        }
        return None;
    }
    if let Some(rest) = name.strip_prefix('f') {
        if let Ok(n) = rest.parse::<u32>() {
            if (1..=24).contains(&n) {
                return Some(0x70 + n - 1);
            }
        }
    }
    match name {
        "space" => Some(0x20),
        "enter" | "return" => Some(0x0D),
        "tab" => Some(0x09),
        "esc" | "escape" => Some(0x1B),
        "backspace" => Some(0x08),
        "delete" => Some(0x2E),
        "home" => Some(0x24),
        "end" => Some(0x23),
        "pageup" => Some(0x21),
        "pagedown" => Some(0x22),
        "up" => Some(0x26),
        "down" => Some(0x28),
        "left" => Some(0x25),
        "right" => Some(0x27),
        "insert" => Some(0x2D),
        "capslock" => Some(0x14),
        _ => None,
    }
}

/// Parses a hotkey string such as `"Ctrl+Shift+Space"` or `"Ctrl+Alt+F9"`.
pub fn parse_hotkey(raw: &str) -> Result<ParsedHotkey, String> {
    let mut modifiers = 0u32;
    let mut primary: Option<String> = None;

    for part in raw.split('+').map(|p| p.trim().to_ascii_lowercase()) {
        if part.is_empty() {
            continue;
        }
        match part.as_str() {
            "ctrl" | "control" => modifiers |= MOD_CONTROL,
            "shift" => modifiers |= MOD_SHIFT,
            "alt" => modifiers |= MOD_ALT,
            "win" | "meta" => modifiers |= MOD_WIN,
            _ => {
                if primary.is_some() {
                    return Err(format!("热键 '{raw}' 里有多个主键：{part}"));
                }
                primary = Some(part);
            }
        }
    }

    let key = primary.ok_or_else(|| format!("热键 '{raw}' 缺主键"))?;
    let vk = named_key_vk(&key).ok_or_else(|| format!("热键 '{raw}' 的主键不认得：{key}"))?;
    Ok(ParsedHotkey {
        modifiers,
        virtual_key: vk,
    })
}

/// Rejects bare keys without any modifier (pressing `A` globally would hijack typing).
pub fn hotkey_is_safe(raw: &str) -> bool {
    parse_hotkey(raw).map(|p| p.modifiers != 0).unwrap_or(false)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PttEvent {
    Pressed,
    Released,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum PttDoctorStatus {
    Unconfigured,
    UnsupportedPlatform,
    UnsafeHotkey {
        hotkey: String,
    },
    Ready {
        hotkey: String,
        modifiers: u32,
        vk: u32,
    },
}

pub fn probe_ptt_status(hotkey: &str) -> PttDoctorStatus {
    let trimmed = hotkey.trim();
    if trimmed.is_empty() {
        return PttDoctorStatus::Unconfigured;
    }
    if !GlobalPushToTalk::available() {
        return PttDoctorStatus::UnsupportedPlatform;
    }
    match parse_hotkey(trimmed) {
        Ok(parsed) if parsed.modifiers != 0 => PttDoctorStatus::Ready {
            hotkey: trimmed.to_string(),
            modifiers: parsed.modifiers,
            vk: parsed.virtual_key,
        },
        _ => PttDoctorStatus::UnsafeHotkey {
            hotkey: trimmed.to_string(),
        },
    }
}

/// Owned global push-to-talk registration. Unregisters cleanly on `Drop`.
pub struct GlobalPushToTalk {
    #[cfg(target_os = "windows")]
    inner: Option<win32_ptt::Win32PttThread>,
}

impl GlobalPushToTalk {
    pub const fn available() -> bool {
        cfg!(target_os = "windows")
    }

    pub fn start<F>(hotkey: &str, on_event: F) -> Result<Self, String>
    where
        F: Fn(PttEvent) + Send + Sync + 'static,
    {
        if !Self::available() {
            return Err("非 Windows 平台不支持全局 PTT 热键。".to_string());
        }
        let parsed = parse_hotkey(hotkey)?;
        if parsed.modifiers == 0 {
            return Err(format!("热键 '{hotkey}' 缺少修饰键，拒绝注册全局 PTT。"));
        }
        #[cfg(target_os = "windows")]
        {
            let inner = win32_ptt::Win32PttThread::spawn(parsed, on_event)?;
            Ok(Self { inner: Some(inner) })
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = on_event;
            Err("非 Windows 平台不支持全局 PTT 热键。".to_string())
        }
    }

    pub fn is_armed(&self) -> bool {
        #[cfg(target_os = "windows")]
        {
            self.inner.is_some()
        }
        #[cfg(not(target_os = "windows"))]
        {
            false
        }
    }
}

#[cfg(target_os = "windows")]
mod win32_ptt {
    use std::ptr;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{mpsc, Arc};
    use std::thread::{self, JoinHandle};
    use std::time::Duration;

    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, RegisterHotKey, UnregisterHotKey,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{PeekMessageW, MSG, PM_REMOVE, WM_HOTKEY};

    use super::{ParsedHotkey, PttEvent, MOD_NOREPEAT, PTT_RELEASE_POLL_MS};

    const HOTKEY_ID: i32 = 0x4D50; // "MP"

    pub struct Win32PttThread {
        stop: Arc<AtomicBool>,
        join: Option<JoinHandle<()>>,
    }

    impl Win32PttThread {
        pub fn spawn<F>(parsed: ParsedHotkey, on_event: F) -> Result<Self, String>
        where
            F: Fn(PttEvent) + Send + Sync + 'static,
        {
            let stop = Arc::new(AtomicBool::new(false));
            let stop_bg = Arc::clone(&stop);
            let (tx, rx) = mpsc::channel::<Result<(), String>>();

            let join = thread::Builder::new()
                .name("meapet-ptt-hotkey".to_string())
                .spawn(move || {
                    let ok = unsafe {
                        RegisterHotKey(
                            ptr::null_mut(),
                            HOTKEY_ID,
                            parsed.modifiers | MOD_NOREPEAT,
                            parsed.virtual_key,
                        )
                    };
                    if ok == 0 {
                        let _ = tx.send(Err(
                            "RegisterHotKey 失败（热键可能已被其他程序占用）。".to_string()
                        ));
                        return;
                    }
                    let _ = tx.send(Ok(()));

                    let mut pressed = false;
                    let mut msg: MSG = unsafe { std::mem::zeroed() };
                    while !stop_bg.load(Ordering::Acquire) {
                        unsafe {
                            while PeekMessageW(&mut msg, ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                                if msg.message == WM_HOTKEY
                                    && msg.wParam == HOTKEY_ID as usize
                                    && !pressed
                                {
                                    pressed = true;
                                    on_event(PttEvent::Pressed);
                                }
                            }
                            if pressed {
                                let state = GetAsyncKeyState(parsed.virtual_key as i32);
                                if (state as u16 & 0x8000) == 0 {
                                    pressed = false;
                                    on_event(PttEvent::Released);
                                }
                            }
                        }
                        thread::sleep(Duration::from_millis(PTT_RELEASE_POLL_MS));
                    }

                    unsafe {
                        UnregisterHotKey(ptr::null_mut(), HOTKEY_ID);
                    }
                })
                .map_err(|e| format!("spawn PTT thread failed: {e}"))?;

            match rx.recv() {
                Ok(Ok(())) => Ok(Self {
                    stop,
                    join: Some(join),
                }),
                Ok(Err(e)) => {
                    let _ = join.join();
                    Err(e)
                }
                Err(_) => {
                    let _ = join.join();
                    Err("PTT 热键线程提前退出。".to_string())
                }
            }
        }
    }

    impl Drop for Win32PttThread {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Release);
            if let Some(jh) = self.join.take() {
                let _ = jh.join();
            }
        }
    }
}
