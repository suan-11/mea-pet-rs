//! CLI & GUI entrypoint for `meapet-panel` (Tauri v2 interactive panel).
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::process::ExitCode;

use meapet_panel_lib::{parse_cli_args, print_usage, run_gui, run_smoke_test};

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
    use std::ffi::{c_void, OsStr};
    use std::os::windows::ffi::OsStrExt;
    use std::ptr;

    const MB_OK: u32 = 0x0000_0000;
    const MB_ICONERROR: u32 = 0x0000_0010;

    #[link(name = "user32")]
    extern "system" {
        fn MessageBoxW(hwnd: *mut c_void, text: *const u16, caption: *const u16, u_type: u32)
            -> i32;
    }

    let title: Vec<u16> = OsStr::new("MeaPet 面板启动失败")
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

fn main() -> ExitCode {
    let has_console = attach_parent_console_if_needed();
    let env_endpoint = std::env::var("MEAPET_IPC_ENDPOINT").ok();
    let cfg = match parse_cli_args(std::env::args().skip(1), env_endpoint) {
        Ok(None) => {
            print_usage();
            return ExitCode::SUCCESS;
        }
        Ok(Some(c)) => c,
        Err(msg) => {
            eprintln!("[meapet-panel] {msg}");
            print_usage();
            if !has_console {
                show_error_dialog(&msg);
            }
            return ExitCode::from(2);
        }
    };

    if cfg.smoke_test {
        match run_smoke_test(&cfg) {
            Ok(report) => {
                match serde_json::to_string_pretty(&report) {
                    Ok(json) => println!("{json}"),
                    Err(e) => {
                        eprintln!("[meapet-panel] JSON serialize error: {e}");
                        return ExitCode::FAILURE;
                    }
                }
                return if report.ok {
                    ExitCode::SUCCESS
                } else {
                    ExitCode::FAILURE
                };
            }
            Err(err) => {
                let err_json = serde_json::json!({
                    "ok": false,
                    "endpoint": cfg.ipc_endpoint,
                    "error": err,
                });
                println!("{err_json}");
                return ExitCode::FAILURE;
            }
        }
    }

    match run_gui(cfg) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("[meapet-panel] {err}");
            if !has_console {
                show_error_dialog(&err);
            }
            ExitCode::FAILURE
        }
    }
}
