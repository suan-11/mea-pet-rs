//! Dynamic `sherpa-onnx-c-api` library loader shared by Silero VAD & KWS wake word.

use std::ffi::c_void;
use std::path::{Path, PathBuf};

#[cfg(target_os = "windows")]
mod imp {
    use std::ffi::{c_void, CString};
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use std::ptr;

    use windows_sys::Win32::Foundation::{FreeLibrary, HMODULE};
    use windows_sys::Win32::System::LibraryLoader::{
        GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_DEFAULT_DIRS,
        LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR,
    };

    pub struct NativeLibrary {
        module: HMODULE,
    }

    unsafe impl Send for NativeLibrary {}
    unsafe impl Sync for NativeLibrary {}

    impl NativeLibrary {
        pub fn open(path: &Path) -> Result<Self, String> {
            let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
            // Never pass flags = 0 (which searches CWD and enables CWE-427 DLL hijacking).
            let flags = if path.is_absolute() {
                LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS
            } else {
                LOAD_LIBRARY_SEARCH_DEFAULT_DIRS
            };
            let module = unsafe { LoadLibraryExW(wide.as_ptr(), ptr::null_mut(), flags) };
            if module.is_null() {
                return Err(format!(
                    "LoadLibraryExW('{}') failed: {}",
                    path.display(),
                    std::io::Error::last_os_error()
                ));
            }
            Ok(Self { module })
        }

        pub fn symbol(&self, name: &str) -> Option<*const c_void> {
            let cname = CString::new(name).ok()?;
            let sym = unsafe { GetProcAddress(self.module, cname.as_ptr().cast()) }?;
            Some(sym as *const c_void)
        }
    }

    impl Drop for NativeLibrary {
        fn drop(&mut self) {
            if !self.module.is_null() {
                unsafe {
                    FreeLibrary(self.module);
                }
            }
        }
    }
}

#[cfg(unix)]
mod imp {
    use std::ffi::{c_void, CStr, CString};
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;

    pub struct NativeLibrary {
        handle: *mut c_void,
    }

    unsafe impl Send for NativeLibrary {}
    unsafe impl Sync for NativeLibrary {}

    impl NativeLibrary {
        pub fn open(path: &Path) -> Result<Self, String> {
            let cpath = CString::new(path.as_os_str().as_bytes())
                .map_err(|_| "library path contains NUL".to_string())?;
            let handle = unsafe { libc::dlopen(cpath.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
            if handle.is_null() {
                let err_ptr = unsafe { libc::dlerror() };
                let err = if err_ptr.is_null() {
                    "unknown dlopen error".to_string()
                } else {
                    unsafe { CStr::from_ptr(err_ptr) }
                        .to_string_lossy()
                        .into_owned()
                };
                return Err(format!("dlopen('{}') failed: {err}", path.display()));
            }
            Ok(Self { handle })
        }

        pub fn symbol(&self, name: &str) -> Option<*const c_void> {
            let cname = CString::new(name).ok()?;
            let p = unsafe { libc::dlsym(self.handle, cname.as_ptr()) };
            if p.is_null() {
                None
            } else {
                Some(p.cast_const())
            }
        }
    }

    impl Drop for NativeLibrary {
        fn drop(&mut self) {
            if !self.handle.is_null() {
                unsafe {
                    libc::dlclose(self.handle);
                }
            }
        }
    }
}

pub use imp::NativeLibrary;

pub fn default_sherpa_candidates(explicit: Option<&Path>) -> Vec<PathBuf> {
    if let Some(p) = explicit.filter(|p| !p.as_os_str().is_empty()) {
        return vec![p.to_path_buf()];
    }
    let mut out = Vec::new();
    if let Some(env_path) = std::env::var_os("SHERPA_ONNX_LIB").filter(|v| !v.is_empty()) {
        out.push(PathBuf::from(env_path));
    }
    #[cfg(target_os = "windows")]
    {
        if let Ok(exe) = std::env::current_exe() {
            if let Some(exe_dir) = exe.parent() {
                out.push(exe_dir.join("sherpa-onnx-c-api.dll"));
                out.push(exe_dir.join("sherpa-onnx").join("sherpa-onnx-c-api.dll"));
            }
        }
        out.push(PathBuf::from("sherpa-onnx-c-api.dll"));
    }
    #[cfg(target_os = "linux")]
    out.push(PathBuf::from("libsherpa-onnx-c-api.so"));
    #[cfg(target_os = "macos")]
    out.push(PathBuf::from("libsherpa-onnx-c-api.dylib"));
    out
}

fn resolve_candidate_open_path(candidate: &Path) -> Option<(PathBuf, bool)> {
    let has_dir = candidate.components().count() > 1;
    if has_dir {
        if !candidate.is_file() {
            return None;
        }
        let canonical = candidate
            .canonicalize()
            .unwrap_or_else(|_| candidate.to_path_buf());
        Some((canonical, true))
    } else {
        // NEVER canonicalize a bare filename against CWD (prevents Windows CWE-427 DLL hijacking).
        Some((candidate.to_path_buf(), false))
    }
}

pub fn probe_sherpa_library(
    explicit: Option<&Path>,
) -> Result<(NativeLibrary, PathBuf), (Vec<String>, Option<String>)> {
    let candidates = default_sherpa_candidates(explicit);
    let mut searched = Vec::new();
    for c in &candidates {
        searched.push(c.display().to_string());
        let Some((path, explicit_file_exists)) = resolve_candidate_open_path(c) else {
            continue;
        };
        match NativeLibrary::open(&path) {
            Ok(lib) => return Ok((lib, c.clone())),
            Err(reason) if explicit_file_exists => return Err((searched, Some(reason))),
            Err(_) => continue,
        }
    }
    Err((searched, None))
}

#[allow(dead_code)]
pub fn has_symbol(lib: &NativeLibrary, name: &str) -> bool {
    lib.symbol(name).is_some()
}

#[allow(dead_code)]
pub fn raw_symbol(lib: &NativeLibrary, name: &str) -> Option<*const c_void> {
    lib.symbol(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bare_sherpa_name_is_never_canonicalized_against_cwd() {
        let bare = Path::new("Cargo.toml");
        let (resolved, explicit_file_exists) =
            resolve_candidate_open_path(bare).expect("bare name stays bare");
        assert_eq!(resolved, PathBuf::from("Cargo.toml"));
        assert!(!resolved.is_absolute());
        assert!(!explicit_file_exists);
    }
}
