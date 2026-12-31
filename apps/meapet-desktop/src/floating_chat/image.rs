//! Only an explicitly selected file is read. No screen, clipboard, recent
//! file entry, path in the chat request or temporary image copy.
use meapet_protocol::ChatAttachment;
use std::ffi::OsString;
use std::io::Read;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::Path;
use windows_sys::core::w;
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::Controls::Dialogs::*;

const MAX_BYTES: usize = 2 * 1024 * 1024; // Same total raw-byte limit as the panel.

pub(super) fn select(owner: HWND) -> Result<Option<ChatAttachment>, &'static str> {
    let mut file = vec![0u16; 32_768];
    let initial: Vec<u16> = std::env::current_dir()
        .unwrap_or_default()
        .as_os_str()
        .encode_wide()
        .chain([0])
        .collect();
    let mut dialog = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: owner,
        lpstrFilter: w!(
            "图片 (*.png;*.jpg;*.jpeg;*.webp;*.gif)\0*.png;*.jpg;*.jpeg;*.webp;*.gif\0"
        ),
        lpstrFile: file.as_mut_ptr(),
        nMaxFile: file.len() as u32,
        lpstrInitialDir: initial.as_ptr(),
        lpstrTitle: w!("选择要发给 Mea 的图片"),
        Flags: OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_DONTADDTORECENT | OFN_NOCHANGEDIR,
        ..unsafe { std::mem::zeroed() }
    };
    if unsafe { GetOpenFileNameW(&mut dialog) } == 0 {
        return if unsafe { CommDlgExtendedError() } == 0 {
            Ok(None)
        } else {
            Err("打不开图片选择窗口，请重试。")
        };
    }
    let len = file.iter().position(|&c| c == 0).unwrap_or(file.len());
    let path = OsString::from_wide(&file[..len]);
    read_image(Path::new(&path)).map(Some)
}

fn read_image(path: &Path) -> Result<ChatAttachment, &'static str> {
    const UNREADABLE: &str = "无法读取图片，请重新选择。";
    let name = path
        .file_name()
        .and_then(|v| v.to_str())
        .ok_or(UNREADABLE)?;
    let file = std::fs::File::open(path).map_err(|_| UNREADABLE)?;
    if !file.metadata().is_ok_and(|m| m.is_file()) {
        return Err(UNREADABLE);
    }
    let mut bytes = Vec::new();
    file.take(MAX_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| UNREADABLE)?;
    attachment(name, &bytes)
}

fn attachment(name: &str, bytes: &[u8]) -> Result<ChatAttachment, &'static str> {
    if bytes.len() > MAX_BYTES {
        return Err("图片太大，请选择不超过 2 MiB 的图片。");
    }
    let mime = if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        "image/png"
    } else if bytes.starts_with(b"\xff\xd8\xff") {
        "image/jpeg"
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        "image/gif"
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        "image/webp"
    } else {
        return Err("请选择 PNG、JPEG、WebP 或 GIF 图片。");
    };
    Ok(meapet_core::encode_chat_image(
        name.to_owned(),
        mime.into(),
        bytes,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_image_headers_not_arbitrary_renamed_data() {
        let png = attachment("灰色.png", b"\x89PNG\r\n\x1a\n").unwrap();
        assert_eq!(png.file_name, "灰色.png");
        assert_eq!(png.media_type, "image/png");
        assert_eq!(png.base64_data, "iVBORw0KGgo=");
        assert!(attachment("renamed.png", b"some text").is_err());
        let mut large = vec![0; MAX_BYTES + 1];
        large[..3].copy_from_slice(b"\xff\xd8\xff");
        assert!(attachment("large.jpg", &large).is_err());
    }
}
