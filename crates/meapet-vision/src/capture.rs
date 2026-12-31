//! Strictly in-memory cross-platform screen capture (ZERO disk writes, ZERO pixel logging).

use std::fmt;

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use image::codecs::png::PngEncoder;
use image::{ExtendedColorType, ImageEncoder};
use serde::{Deserialize, Serialize};

#[cfg(target_os = "windows")]
use crate::consent::CaptureRegion;
use crate::consent::CaptureScope;

/// Metadata of a visible top-level desktop window for `CaptureScope::Application` selection.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VisibleWindowInfo {
    pub title: String,
    pub width: u32,
    pub height: u32,
}

/// Lists visible, non-empty-title top-level desktop windows (Windows native; empty on Wayland).
pub fn enumerate_visible_windows() -> Vec<VisibleWindowInfo> {
    #[cfg(target_os = "windows")]
    {
        win32_capture::list_visible_windows()
    }
    #[cfg(not(target_os = "windows"))]
    {
        Vec::new()
    }
}

/// In-memory PNG screenshot. `Debug` intentionally redacts pixel bytes to satisfy privacy rules.
#[derive(Clone, PartialEq, Eq)]
pub struct CapturedImage {
    pub media_type: String,
    pub width: u32,
    pub height: u32,
    pub png_bytes: Vec<u8>,
}

impl fmt::Debug for CapturedImage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CapturedImage")
            .field("media_type", &self.media_type)
            .field("width", &self.width)
            .field("height", &self.height)
            .field("byte_len", &self.png_bytes.len())
            .finish()
    }
}

impl CapturedImage {
    pub fn from_rgba8(width: u32, height: u32, rgba: &[u8]) -> Result<Self, CaptureError> {
        let expected = (width as usize)
            .checked_mul(height as usize)
            .and_then(|n| n.checked_mul(4))
            .ok_or_else(|| CaptureError::Failed("截图尺寸溢出。".to_string()))?;
        if width == 0 || height == 0 || rgba.len() != expected {
            return Err(CaptureError::Failed(
                "截图像素缓冲区尺寸不合法。".to_string(),
            ));
        }
        let mut png_bytes = Vec::new();
        let encoder = PngEncoder::new(&mut png_bytes);
        encoder
            .write_image(rgba, width, height, ExtendedColorType::Rgba8)
            .map_err(|e| CaptureError::Failed(format!("内存 PNG 编码失败: {e}")))?;
        Ok(Self {
            media_type: "image/png".to_string(),
            width,
            height,
            png_bytes,
        })
    }

    /// Encodes `png_bytes` to standard base64 in memory (never log the returned string!).
    pub fn to_base64(&self) -> String {
        STANDARD.encode(&self.png_bytes)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CaptureError {
    Unavailable(String),
    WindowNotFound(String),
    Failed(String),
}

impl fmt::Display for CaptureError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CaptureError::Unavailable(m)
            | CaptureError::WindowNotFound(m)
            | CaptureError::Failed(m) => write!(f, "{m}"),
        }
    }
}

impl std::error::Error for CaptureError {}

/// Pluggable in-memory screen capturer (real native OS implementation or deterministic test mock).
pub trait ScreenCapturer: Send + Sync {
    fn capture(&self, scope: &CaptureScope) -> Result<CapturedImage, CaptureError>;
}

/// Native OS strictly-in-memory screen capturer.
pub struct NativeScreenCapturer;

impl ScreenCapturer for NativeScreenCapturer {
    fn capture(&self, scope: &CaptureScope) -> Result<CapturedImage, CaptureError> {
        scope
            .validate()
            .map_err(|e| CaptureError::Failed(e.to_string()))?;
        #[cfg(target_os = "windows")]
        {
            win32_capture::capture_in_memory(scope)
        }
        #[cfg(target_os = "linux")]
        {
            linux_capture::capture_in_memory(scope)
        }
        #[cfg(not(any(target_os = "windows", target_os = "linux")))]
        {
            let _ = scope;
            Err(CaptureError::Unavailable(
                "当前平台暂不支持内存截屏。".to_string(),
            ))
        }
    }
}

#[cfg(target_os = "windows")]
mod win32_capture {
    use std::ptr;

    use windows_sys::Win32::Foundation::{BOOL, HWND, LPARAM, RECT};
    use windows_sys::Win32::Graphics::Gdi::{
        BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC,
        GetDIBits, ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
        SRCCOPY,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetSystemMetrics, GetWindowRect, GetWindowTextLengthW, GetWindowTextW,
        IsIconic, IsWindowVisible, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
        SM_YVIRTUALSCREEN,
    };

    use super::{CaptureError, CaptureRegion, CaptureScope, CapturedImage};

    const PW_RENDERFULLCONTENT: u32 = 0x0000_0002;

    #[link(name = "user32")]
    extern "system" {
        fn PrintWindow(
            hwnd: HWND,
            hdc_blt: windows_sys::Win32::Graphics::Gdi::HDC,
            n_flags: u32,
        ) -> BOOL;
    }

    pub fn capture_in_memory(scope: &CaptureScope) -> Result<CapturedImage, CaptureError> {
        match scope {
            CaptureScope::FullScreen => {
                let region = unsafe {
                    let x = GetSystemMetrics(SM_XVIRTUALSCREEN);
                    let y = GetSystemMetrics(SM_YVIRTUALSCREEN);
                    let w = GetSystemMetrics(SM_CXVIRTUALSCREEN);
                    let h = GetSystemMetrics(SM_CYVIRTUALSCREEN);
                    if w <= 0 || h <= 0 {
                        return Err(CaptureError::Unavailable(
                            "无法读取桌面虚拟屏幕尺寸。".to_string(),
                        ));
                    }
                    CaptureRegion {
                        x,
                        y,
                        width: w as u32,
                        height: h as u32,
                    }
                };
                capture_region_gdi(region)
            }
            CaptureScope::Region { region } => capture_region_gdi(*region),
            CaptureScope::Application { application } => {
                let (hwnd, region) = find_window_target(application)?;
                capture_window_gdi(hwnd, region.width, region.height)
            }
        }
    }

    struct EnumState {
        needle_lower: String,
        found: Option<(HWND, CaptureRegion)>,
        matched_minimized: bool,
    }

    unsafe extern "system" fn enum_windows_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let state = &mut *(lparam as *mut EnumState);
        if IsWindowVisible(hwnd) == 0 {
            return 1;
        }
        let len = GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return 1;
        }
        let mut buf = vec![0u16; (len as usize) + 1];
        let copied = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
        if copied <= 0 {
            return 1;
        }
        let title = String::from_utf16_lossy(&buf[..copied as usize]).to_ascii_lowercase();
        if title.contains(&state.needle_lower) {
            if IsIconic(hwnd) != 0 {
                state.matched_minimized = true;
                return 1;
            }
            let mut rect: RECT = std::mem::zeroed();
            if GetWindowRect(hwnd, &mut rect) != 0 {
                let w = rect.right - rect.left;
                let h = rect.bottom - rect.top;
                if w > 0 && h > 0 {
                    state.found = Some((
                        hwnd,
                        CaptureRegion {
                            x: rect.left,
                            y: rect.top,
                            width: w as u32,
                            height: h as u32,
                        },
                    ));
                    return 0; // stop enumeration
                }
            }
        }
        1
    }

    fn find_window_target(application: &str) -> Result<(HWND, CaptureRegion), CaptureError> {
        let needle = application.trim().to_ascii_lowercase();
        if needle.is_empty() {
            return Err(CaptureError::Failed(
                "按应用截图时必须提供非空的窗口/应用名称。".to_string(),
            ));
        }
        let mut state = EnumState {
            needle_lower: needle,
            found: None,
            matched_minimized: false,
        };
        unsafe {
            EnumWindows(
                Some(enum_windows_cb),
                (&mut state as *mut EnumState) as LPARAM,
            );
        }
        if let Some(target) = state.found {
            Ok(target)
        } else if state.matched_minimized {
            Err(CaptureError::WindowNotFound(format!(
                "匹配应用「{application}」的窗口当前处于最小化状态，请先还原窗口后再截取。"
            )))
        } else {
            Err(CaptureError::WindowNotFound(format!(
                "未找到匹配应用「{application}」的可见窗口。"
            )))
        }
    }

    /// Captures strictly the target HWND via `PrintWindow` so overlaying private windows
    /// (password managers, chat windows, etc.) are NEVER captured from the composite desktop.
    fn capture_window_gdi(
        hwnd: HWND,
        width: u32,
        height: u32,
    ) -> Result<CapturedImage, CaptureError> {
        let w = width.min(8192);
        let h = height.min(8192);
        if w == 0 || h == 0 {
            return Err(CaptureError::Failed("窗口尺寸必须大于 0。".to_string()));
        }

        unsafe {
            let screen_dc = GetDC(ptr::null_mut());
            if screen_dc.is_null() {
                return Err(CaptureError::Unavailable(
                    "无法获取桌面设备上下文。".to_string(),
                ));
            }
            let mem_dc = CreateCompatibleDC(screen_dc);
            if mem_dc.is_null() {
                ReleaseDC(ptr::null_mut(), screen_dc);
                return Err(CaptureError::Failed(
                    "CreateCompatibleDC 失败。".to_string(),
                ));
            }
            let bmp = CreateCompatibleBitmap(screen_dc, w as i32, h as i32);
            if bmp.is_null() {
                DeleteDC(mem_dc);
                ReleaseDC(ptr::null_mut(), screen_dc);
                return Err(CaptureError::Failed(
                    "CreateCompatibleBitmap 失败。".to_string(),
                ));
            }
            let old = SelectObject(mem_dc, bmp);
            let mut printed = PrintWindow(hwnd, mem_dc, PW_RENDERFULLCONTENT);
            if printed == 0 {
                printed = PrintWindow(hwnd, mem_dc, 0);
            }
            if printed == 0 {
                SelectObject(mem_dc, old);
                DeleteObject(bmp);
                DeleteDC(mem_dc);
                ReleaseDC(ptr::null_mut(), screen_dc);
                return Err(CaptureError::Failed(
                    "PrintWindow 单窗口截取失败（已拒绝回退桌面截屏以防泄露上层隐私窗口）。"
                        .to_string(),
                ));
            }

            let res = read_bitmap_to_rgba(mem_dc, bmp, w, h);
            SelectObject(mem_dc, old);
            DeleteObject(bmp);
            DeleteDC(mem_dc);
            ReleaseDC(ptr::null_mut(), screen_dc);
            res
        }
    }

    unsafe fn read_bitmap_to_rgba(
        mem_dc: windows_sys::Win32::Graphics::Gdi::HDC,
        bmp: windows_sys::Win32::Graphics::Gdi::HBITMAP,
        w: u32,
        h: u32,
    ) -> Result<CapturedImage, CaptureError> {
        let mut bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w as i32,
                biHeight: -(h as i32), // top-down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                biSizeImage: 0,
                biXPelsPerMeter: 0,
                biYPelsPerMeter: 0,
                biClrUsed: 0,
                biClrImportant: 0,
            },
            bmiColors: [std::mem::zeroed()],
        };
        let mut bgra = vec![0u8; (w as usize) * (h as usize) * 4];
        let scanlines = GetDIBits(
            mem_dc,
            bmp,
            0,
            h,
            bgra.as_mut_ptr().cast(),
            &mut bmi,
            DIB_RGB_COLORS,
        );
        if scanlines == 0 {
            return Err(CaptureError::Failed("GetDIBits 读取像素失败。".to_string()));
        }
        for px in bgra.chunks_exact_mut(4) {
            px.swap(0, 2);
            px[3] = 255;
        }
        CapturedImage::from_rgba8(w, h, &bgra)
    }

    fn capture_region_gdi(region: CaptureRegion) -> Result<CapturedImage, CaptureError> {
        let w = region.width.min(8192);
        let h = region.height.min(8192);
        if w == 0 || h == 0 {
            return Err(CaptureError::Failed("截图区域宽高必须大于 0。".to_string()));
        }

        unsafe {
            let screen_dc = GetDC(ptr::null_mut());
            if screen_dc.is_null() {
                return Err(CaptureError::Unavailable(
                    "无法获取桌面设备上下文。".to_string(),
                ));
            }
            let mem_dc = CreateCompatibleDC(screen_dc);
            if mem_dc.is_null() {
                ReleaseDC(ptr::null_mut(), screen_dc);
                return Err(CaptureError::Failed(
                    "CreateCompatibleDC 失败。".to_string(),
                ));
            }
            let bmp = CreateCompatibleBitmap(screen_dc, w as i32, h as i32);
            if bmp.is_null() {
                DeleteDC(mem_dc);
                ReleaseDC(ptr::null_mut(), screen_dc);
                return Err(CaptureError::Failed(
                    "CreateCompatibleBitmap 失败。".to_string(),
                ));
            }
            let old = SelectObject(mem_dc, bmp);
            let blt_ok = BitBlt(
                mem_dc, 0, 0, w as i32, h as i32, screen_dc, region.x, region.y, SRCCOPY,
            );
            if blt_ok == 0 {
                SelectObject(mem_dc, old);
                DeleteObject(bmp);
                DeleteDC(mem_dc);
                ReleaseDC(ptr::null_mut(), screen_dc);
                return Err(CaptureError::Failed("BitBlt 内存截屏失败。".to_string()));
            }

            let res = read_bitmap_to_rgba(mem_dc, bmp, w, h);
            SelectObject(mem_dc, old);
            DeleteObject(bmp);
            DeleteDC(mem_dc);
            ReleaseDC(ptr::null_mut(), screen_dc);
            res
        }
    }

    pub fn list_visible_windows() -> Vec<super::VisibleWindowInfo> {
        unsafe extern "system" fn cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
            let list = &mut *(lparam as *mut Vec<super::VisibleWindowInfo>);
            if IsWindowVisible(hwnd) == 0 {
                return 1;
            }
            let len = GetWindowTextLengthW(hwnd);
            if len <= 0 {
                return 1;
            }
            let mut buf = vec![0u16; (len as usize) + 1];
            let copied = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
            if copied <= 0 {
                return 1;
            }
            let title = String::from_utf16_lossy(&buf[..copied as usize])
                .trim()
                .to_string();
            if title.is_empty() {
                return 1;
            }
            let mut rect: RECT = std::mem::zeroed();
            if GetWindowRect(hwnd, &mut rect) != 0 {
                let w = (rect.right - rect.left).max(0) as u32;
                let h = (rect.bottom - rect.top).max(0) as u32;
                if w >= 64 && h >= 64 && !list.iter().any(|w| w.title == title) {
                    list.push(super::VisibleWindowInfo {
                        title,
                        width: w,
                        height: h,
                    });
                }
            }
            1
        }
        let mut out = Vec::new();
        unsafe {
            EnumWindows(
                Some(cb),
                (&mut out as *mut Vec<super::VisibleWindowInfo>) as LPARAM,
            );
        }
        out.truncate(64);
        out
    }
}

#[cfg(target_os = "linux")]
mod linux_capture {
    use std::process::Command;

    use super::{CaptureError, CaptureScope, CapturedImage};

    /// On Linux Wayland, pipes `grim -t png -` directly from stdout into memory (zero disk writes).
    pub fn capture_in_memory(scope: &CaptureScope) -> Result<CapturedImage, CaptureError> {
        if std::env::var_os("WAYLAND_DISPLAY").is_none() {
            return Err(CaptureError::Unavailable(
                "当前 Linux 会话未检测到 Wayland 合成器截屏通道。".to_string(),
            ));
        }
        let mut cmd = Command::new("grim");
        cmd.arg("-t").arg("png");
        match scope {
            CaptureScope::FullScreen => {}
            CaptureScope::Region { region } => {
                cmd.arg("-g").arg(format!(
                    "{},{} {}x{}",
                    region.x, region.y, region.width, region.height
                ));
            }
            CaptureScope::Application { .. } => {
                return Err(CaptureError::Unavailable(
                    "Wayland 内存截屏暂不支持按应用标题自动定位窗口，请选择全屏或区域。"
                        .to_string(),
                ));
            }
        }
        cmd.arg("-"); // stdout, never writes a file
        let out = cmd
            .output()
            .map_err(|_| CaptureError::Unavailable("未找到 grim Wayland 截屏工具。".to_string()))?;
        if !out.status.success() || out.stdout.is_empty() {
            return Err(CaptureError::Failed(
                "grim Wayland 内存截屏失败。".to_string(),
            ));
        }
        let img = image::load_from_memory(&out.stdout)
            .map_err(|e| CaptureError::Failed(format!("解码内存 PNG 失败: {e}")))?;
        Ok(CapturedImage {
            media_type: "image/png".to_string(),
            width: img.width(),
            height: img.height(),
            png_bytes: out.stdout,
        })
    }
}
