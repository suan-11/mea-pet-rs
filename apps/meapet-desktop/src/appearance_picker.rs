//! Native, user-initiated local appearance selection. Opening a dialog never
//! reads a model, changes the renderer or writes a path to the profile.
use std::path::PathBuf;

#[cfg(not(windows))]
pub fn pick(_live2d: bool) -> Result<Option<PathBuf>, String> {
    Err("此平台暂不支持从桌宠右键选择本机形象。".into())
}

#[cfg(windows)]
pub fn pick(live2d: bool) -> Result<Option<PathBuf>, String> {
    // The caller is the pet menu's worker, not its rendering/event loop.
    // Keep a separate native dialog thread and one guard across both formats.
    let _guard = native::Picking::acquire()?;
    std::thread::Builder::new()
        .name("meapet-appearance-picker".into())
        .spawn(move || native::select(live2d))
        .map_err(|_| "无法启动形象文件选择窗口，请稍后重试。".to_string())?
        .join()
        .map_err(|_| "形象文件选择窗口已意外关闭。".to_string())?
}

#[cfg(windows)]
mod native {
    use super::PathBuf;
    use std::ffi::OsString;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::path::{Component, Path, Prefix};
    use std::sync::atomic::{AtomicBool, Ordering};
    use windows_sys::core::w;
    use windows_sys::Win32::UI::Controls::Dialogs::*;

    static OPEN: AtomicBool = AtomicBool::new(false);
    pub(super) struct Picking;

    impl Picking {
        pub(super) fn acquire() -> Result<Self, String> {
            OPEN.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .map(|_| Self)
                .map_err(|_| "已有形象选择窗口，请先选好文件或取消。".into())
        }
    }

    impl Drop for Picking {
        fn drop(&mut self) {
            OPEN.store(false, Ordering::Release);
        }
    }

    pub(super) fn select(live2d: bool) -> Result<Option<PathBuf>, String> {
        let (title, filter) = if live2d {
            (
                w!("选择 Live2D 模型"),
                w!("Live2D 模型 (*.model3.json)\0*.model3.json\0"),
            )
        } else {
            (w!("选择立绘"), w!("立绘 (*.png;*.webp)\0*.png;*.webp\0"))
        };
        let mut name = vec![0u16; 32_768];
        let initial: Vec<u16> = std::env::current_dir()
            .unwrap_or_default()
            .as_os_str()
            .encode_wide()
            .chain([0])
            .collect();
        let mut dialog = OPENFILENAMEW {
            lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
            lpstrFilter: filter,
            nFilterIndex: 1,
            lpstrTitle: title,
            lpstrInitialDir: initial.as_ptr(),
            lpstrFile: name.as_mut_ptr(),
            nMaxFile: name.len() as u32,
            Flags: OFN_EXPLORER
                | OFN_FILEMUSTEXIST
                | OFN_PATHMUSTEXIST
                | OFN_HIDEREADONLY
                | OFN_NONETWORKBUTTON
                | OFN_NOCHANGEDIR
                | OFN_DONTADDTORECENT,
            ..unsafe { std::mem::zeroed() }
        };
        if unsafe { GetOpenFileNameW(&mut dialog) } == 0 {
            return if unsafe { CommDlgExtendedError() } == 0 {
                Ok(None)
            } else {
                Err("无法打开形象文件选择窗口，请重试。".into())
            };
        }
        let end = name
            .iter()
            .position(|&c| c == 0)
            .ok_or("形象文件路径过长。")?;
        let path = PathBuf::from(OsString::from_wide(&name[..end]));
        validate(&path, live2d)?;
        Ok(Some(path))
    }

    // A typed name can bypass the dialog filter. This is a type check only.
    // The actual loader remains responsible for validating the selected bytes.
    fn validate(path: &Path, live2d: bool) -> Result<(), String> {
        if !path.is_absolute()
            || !matches!(path.components().next(),
            Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
        {
            return Err("请选择这台电脑上的形象文件。".into());
        }
        let name = path
            .file_name()
            .ok_or("请选择形象文件。")?
            .as_encoded_bytes();
        let ends_with = |ext: &[u8]| {
            name.len() > ext.len() && name[name.len() - ext.len()..].eq_ignore_ascii_case(ext)
        };
        if live2d && !ends_with(b".model3.json") {
            return Err("请选择文件名以 .model3.json 结尾的 Live2D 模型。".into());
        }
        if !live2d && !ends_with(b".png") && !ends_with(b".webp") {
            return Err("请选择 PNG 或 WebP 立绘。".into());
        }
        Ok(())
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn local_unicode_files_require_the_selected_appearance_type() {
            for path in [r"C:\合成图\小方块.PNG", r"D:\测试\灰色.WeBp"] {
                assert!(validate(Path::new(path), false).is_ok());
                assert!(validate(Path::new(path), true).is_err());
            }
            let model = Path::new(r"D:\仅路径测试\示例.MODEL3.JSON");
            assert!(validate(model, true).is_ok());
            assert!(validate(model, false).is_err());
            for path in [
                r"D:\示例.json",
                r"D:\示例.model3.json.bak",
                r"D:\示例.png.exe",
                r"\\server\share\example.png",
                r"relative\example.model3.json",
            ] {
                assert!(validate(Path::new(path), true).is_err());
                assert!(validate(Path::new(path), false).is_err());
            }
        }

        #[test]
        fn only_one_dialog_at_a_time_and_cancel_releases_the_guard() {
            let guard = Picking::acquire().unwrap();
            assert!(Picking::acquire().is_err());
            drop(guard);
            assert!(Picking::acquire().is_ok());
        }
    }
}
