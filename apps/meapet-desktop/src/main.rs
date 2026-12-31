//! MeaPet desktop host executable (`meapet-desktop`).
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::process::ExitCode;

use meapet_desktop::{parse_cli_args, print_usage, run_desktop};

#[cfg(target_os = "windows")]
fn attach_parent_console_if_needed() -> bool {
    use std::ffi::c_void;

    const ATTACH_PARENT_PROCESS: u32 = u32::MAX;
    const STD_OUTPUT_HANDLE: u32 = (-11i32) as u32;
    const STD_ERROR_HANDLE: u32 = (-12i32) as u32;
    const INVALID_HANDLE_VALUE: *mut c_void = (-1isize) as *mut c_void;

    extern "system" {
        fn AttachConsole(dw_process_id: u32) -> i32;
        fn GetStdHandle(n_std_handle: u32) -> *mut c_void;
    }

    // Preserve redirected stdout/stderr pipes intact; only attach when neither handle exists.
    let stdout = unsafe { GetStdHandle(STD_OUTPUT_HANDLE) };
    let stderr = unsafe { GetStdHandle(STD_ERROR_HANDLE) };
    let has_stdout = !stdout.is_null() && stdout != INVALID_HANDLE_VALUE;
    let has_stderr = !stderr.is_null() && stderr != INVALID_HANDLE_VALUE;
    if has_stdout || has_stderr {
        return true;
    }
    unsafe { AttachConsole(ATTACH_PARENT_PROCESS) != 0 }
}

#[cfg(not(target_os = "windows"))]
fn attach_parent_console_if_needed() -> bool {
    true
}

#[cfg(target_os = "windows")]
fn show_error_dialog(message: &str) {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr;
    use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};

    let title: Vec<u16> = OsStr::new("MeaPet 启动失败")
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let body: Vec<u16> = OsStr::new(message)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        MessageBoxW(
            ptr::null_mut(),
            body.as_ptr(),
            title.as_ptr(),
            MB_OK | MB_ICONERROR,
        );
    }
}

#[cfg(not(target_os = "windows"))]
fn show_error_dialog(_message: &str) {}

#[cfg(target_os = "windows")]
fn enable_per_monitor_dpi_v2() {
    use windows_sys::Win32::UI::HiDpi::{
        SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
    };

    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

#[cfg(not(target_os = "windows"))]
fn enable_per_monitor_dpi_v2() {}

fn main() -> ExitCode {
    enable_per_monitor_dpi_v2();
    let has_console = attach_parent_console_if_needed();
    match parse_cli_args(std::env::args().skip(1)) {
        Ok(None) => {
            print_usage();
            ExitCode::SUCCESS
        }
        Ok(Some(cfg)) => match run_desktop(cfg) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("[meapet-desktop] error: {err}");
                if !has_console {
                    show_error_dialog(&err);
                }
                ExitCode::FAILURE
            }
        },
        Err(msg) => {
            eprintln!("[meapet-desktop] {msg}");
            print_usage();
            if !has_console {
                show_error_dialog(&msg);
            }
            ExitCode::from(2)
        }
    }
}
