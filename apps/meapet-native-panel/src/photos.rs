//! A picked file is validated and decoded from one bounded in-memory snapshot.
//! The original bytes are never written by the panel. Only a small opaque BGRA
//! thumbnail is retained for rendering once the host has accepted a send.
use crate::ui::Thumbnail;
use base64::{engine::general_purpose::STANDARD, Engine as _};
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits};
use meapet_protocol::ChatAttachment;
use std::{
    fs::File,
    io::{Cursor, Read},
    path::Path,
    sync::Arc,
};

const MAX_BYTES: u64 = 2 * 1024 * 1024;
const MAX_SIDE: u32 = 16_384;
const MAX_PIXELS: u64 = 16 * 1024 * 1024;
const PREVIEW: u32 = 220;
const BAD_IMAGE: &str = "无法读取这张图片。请检查文件是否完整，或另存为 PNG、JPEG、GIF 或 WebP。";
const HUGE: &str = "图片分辨率太高，请先缩小图片。";
const PICK_LOCAL: &str = "请从本机选择一个普通文件。";
const TOO_BIG: &str = "附件总大小不能超过 2 MiB。";
type Loaded = (ChatAttachment, Option<Arc<Thumbnail>>);

pub fn load(path: &str) -> Result<Loaded, String> {
    let path = Path::new(path);
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or(PICK_LOCAL)?;
    if name.trim().is_empty()
        || name.chars().count() > 128
        || name.contains(['/', '\\', '<', '>', ':'])
        || name.chars().any(char::is_control)
    {
        return Err("附件名称无效，请使用 128 字以内的文件名。".into());
    }
    let file = open_local(path)?;
    let meta = file.metadata().map_err(|_| PICK_LOCAL)?;
    if !meta.is_file() {
        return Err(PICK_LOCAL.into());
    }
    if meta.len() > MAX_BYTES {
        return Err(TOO_BIG.into());
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    file.take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "读不到文件，请检查它是否可用。")?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(TOO_BIG.into());
    }
    from_bytes(name, &bytes)
}

#[cfg(windows)]
fn open_local(path: &Path) -> Result<File, &'static str> {
    use std::{
        os::windows::{
            fs::{MetadataExt, OpenOptionsExt},
            io::AsRawHandle,
        },
        path::{Component, Prefix},
    };
    use windows_sys::Win32::Storage::FileSystem::{
        GetDriveTypeW, GetFileType, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_TYPE_DISK,
    };
    let Some(Component::Prefix(prefix)) = path.components().next() else {
        return Err(PICK_LOCAL);
    };
    let Prefix::Disk(letter) = prefix.kind() else {
        return Err(PICK_LOCAL);
    };
    if !path.is_absolute() {
        return Err(PICK_LOCAL);
    }
    let drive = [letter as u16, b':' as u16, b'\\' as u16, 0];
    // Local removable, fixed, optical or RAM drives only. No UNC, mapped
    // network drives, device namespaces, named pipes, or cloud placeholders.
    if !matches!(unsafe { GetDriveTypeW(drive.as_ptr()) }, 2 | 3 | 5 | 6) {
        return Err(PICK_LOCAL);
    }
    let mut current = std::path::PathBuf::new();
    for part in path.components() {
        if let Component::Normal(name) = part {
            if name.to_string_lossy().contains(':') {
                return Err(PICK_LOCAL);
            }
        } else if matches!(part, Component::ParentDir) {
            return Err(PICK_LOCAL);
        }
        current.push(part.as_os_str());
        if matches!(part, Component::Normal(_)) {
            let meta = current.symlink_metadata().map_err(|_| PICK_LOCAL)?;
            if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                return Err(PICK_LOCAL);
            }
        }
    }
    let file = File::options()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .map_err(|_| PICK_LOCAL)?;
    if unsafe { GetFileType(file.as_raw_handle()) } != FILE_TYPE_DISK
        || file.metadata().map_err(|_| PICK_LOCAL)?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT
            != 0
    {
        return Err(PICK_LOCAL);
    }
    Ok(file)
}
#[cfg(not(windows))]
fn open_local(path: &Path) -> Result<File, &'static str> {
    if !path.symlink_metadata().is_ok_and(|m| m.is_file()) {
        return Err(PICK_LOCAL);
    }
    File::open(path).map_err(|_| PICK_LOCAL)
}

fn from_bytes(name: &str, bytes: &[u8]) -> Result<Loaded, String> {
    if bytes.is_empty() {
        return Err("附件为空，请选择有内容的文件。".into());
    }
    let ext = name
        .rsplit_once('.')
        .map_or(String::new(), |(_, s)| s.to_ascii_lowercase());
    let (mime, thumb) = match image::guess_format(bytes) {
        Ok(ImageFormat::Png) => ("image/png", Some(still(bytes, ImageFormat::Png)?)),
        Ok(ImageFormat::WebP) => ("image/webp", Some(still(bytes, ImageFormat::WebP)?)),
        Ok(ImageFormat::Jpeg) => (
            "image/jpeg",
            Some(native(bytes, jpeg_size(bytes).ok_or(BAD_IMAGE)?)?),
        ),
        Ok(ImageFormat::Gif) => (
            "image/gif",
            Some(native(bytes, gif_size(bytes).ok_or(BAD_IMAGE)?)?),
        ),
        _ if matches!(ext.as_str(), "png" | "gif" | "jpg" | "jpeg" | "webp") => {
            return Err(BAD_IMAGE.into())
        }
        _ if matches!(
            ext.as_str(),
            "txt"
                | "md"
                | "csv"
                | "json"
                | "log"
                | "yaml"
                | "yml"
                | "xml"
                | "ini"
                | "cfg"
                | "env"
                | "rs"
                | "py"
                | "js"
                | "ts"
                | "toml"
        ) =>
        {
            // The common host decoder handles UTF-8, UTF-16 BOM and GBK. Do not
            // transcode files or alter the bytes used for their transmitted digest.
            if bytes.contains(&0)
                && !bytes.starts_with(&[0xff, 0xfe])
                && !bytes.starts_with(&[0xfe, 0xff])
            {
                return Err("文本附件中包含二进制内容，请选择纯文本文件。".into());
            }
            ("text/plain", None)
        }
        _ => return Err("请选择图片、代码或纯文本文件。".into()),
    };
    let att = ChatAttachment {
        file_name: name.to_string(),
        media_type: mime.into(),
        base64_data: STANDARD.encode(bytes),
        sha256: None,
    };
    Ok((att, thumb.map(Arc::new)))
}

fn dimensions((w, h): (u32, u32)) -> Result<(u32, u32), &'static str> {
    let long = w.max(h);
    if w == 0 || h == 0 {
        return Err(BAD_IMAGE);
    }
    if long > MAX_SIDE || w as u64 * h as u64 > MAX_PIXELS {
        return Err(HUGE);
    }
    if long <= PREVIEW {
        return Ok((w, h));
    }
    let scale = |n: u32| ((n * PREVIEW + long / 2) / long).max(1);
    Ok((scale(w), scale(h)))
}
fn still(bytes: &[u8], format: ImageFormat) -> Result<Thumbnail, &'static str> {
    let mut limits = Limits::default();
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_PIXELS * 8);
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    reader.limits(limits);
    let decoder = reader.into_decoder().map_err(|_| BAD_IMAGE)?;
    let (w, h) = dimensions(decoder.dimensions())?;
    if decoder.total_bytes() > MAX_PIXELS * 8 {
        return Err(HUGE);
    }
    let src = DynamicImage::from_decoder(decoder).map_err(|_| BAD_IMAGE)?;
    let mut bgra = src.thumbnail_exact(w, h).into_rgba8().into_raw();
    for pixel in bgra.chunks_exact_mut(4) {
        let alpha = pixel[3] as u32;
        pixel.swap(0, 2);
        for channel in &mut pixel[..3] {
            *channel = ((*channel as u32 * alpha + 255 * (255 - alpha) + 127) / 255) as u8;
        }
        pixel[3] = 255;
    }
    Ok(Thumbnail {
        width: w as i32,
        height: h as i32,
        bgra,
    })
}

fn jpeg_size(bytes: &[u8]) -> Option<(u32, u32)> {
    let mut data = bytes.strip_prefix(&[0xff, 0xd8])?;
    while data.first() == Some(&0xff) {
        while data.first() == Some(&0xff) {
            data = &data[1..];
        }
        let marker = *data.first()?;
        let n = u16::from_be_bytes(data.get(1..3)?.try_into().ok()?) as usize;
        if n < 2 {
            return None;
        }
        let segment = data.get(3..1 + n)?;
        data = &data[1 + n..];
        match marker {
            0xc0..=0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf => {
                let h = u16::from_be_bytes(segment.get(1..3)?.try_into().ok()?);
                let w = u16::from_be_bytes(segment.get(3..5)?.try_into().ok()?);
                return data
                    .windows(2)
                    .any(|x| x == [0xff, 0xd9])
                    .then_some((w.into(), h.into()));
            }
            0xda | 0xd9 => return None,
            _ => {}
        }
    }
    None
}

// Preflight the logical canvas and every declared frame before the Win32
// decoder can allocate memory. Only the first frame is rendered in chat.
fn gif_size(bytes: &[u8]) -> Option<(u32, u32)> {
    let le = |pair: &[u8]| u16::from_le_bytes([pair[0], pair[1]]) as u32;
    let table = |packed: u8| {
        if packed & 128 == 0 {
            0usize
        } else {
            6usize << (packed & 7)
        }
    };
    let header = bytes.get(..13)?;
    if !matches!(&header[..6], b"GIF87a" | b"GIF89a") {
        return None;
    }
    let (w, h) = (le(&header[6..8]), le(&header[8..10]));
    let mut data = bytes.get(13 + table(header[10])..)?;
    let mut pixels = 0u64;
    while let Some(&kind) = data.first() {
        match kind {
            0x3b => return (pixels > 0).then_some((w, h)),
            0x21 => data = data.get(2..)?,
            0x2c => {
                let rect = data.get(1..10)?;
                let fw = le(&rect[4..6]);
                let fh = le(&rect[6..8]);
                if fw == 0 || fh == 0 || le(&rect[0..2]) + fw > w || le(&rect[2..4]) + fh > h {
                    return None;
                }
                pixels += fw as u64 * fh as u64;
                if pixels > MAX_PIXELS * 4 {
                    return None;
                }
                data = data.get(11 + table(rect[8])..)?;
            }
            _ => return None,
        }
        loop {
            let n = *data.first()? as usize;
            data = data.get(1 + n..)?;
            if n == 0 {
                break;
            }
        }
    }
    None
}

#[cfg(not(windows))]
fn native(_bytes: &[u8], _size: (u32, u32)) -> Result<Thumbnail, &'static str> {
    Err(BAD_IMAGE)
}

#[cfg(windows)]
fn native(bytes: &[u8], size: (u32, u32)) -> Result<Thumbnail, &'static str> {
    use std::{ffi::c_void, ptr::null_mut};
    use windows_sys::Win32::{Graphics::GdiPlus as g, UI::Shell::SHCreateMemStream};
    // IStream begins with the three standard IUnknown methods. windows-sys
    // exposes SHCreateMemStream as a raw pointer instead of a COM smart pointer.
    #[repr(C)]
    struct Unknown {
        query_interface: usize,
        add_ref: usize,
        release: unsafe extern "system" fn(*mut c_void) -> u32,
    }
    struct Resources {
        startup: usize,
        stream: *mut c_void,
        source: *mut g::GpImage,
        dest: *mut g::GpBitmap,
        graphics: *mut g::GpGraphics,
    }
    impl Drop for Resources {
        fn drop(&mut self) {
            // Keep the source stream alive until the image is gone, and the output
            // buffer alive until both its Graphics context and Bitmap are gone.
            unsafe {
                if !self.graphics.is_null() {
                    g::GdipDeleteGraphics(self.graphics);
                }
                if !self.dest.is_null() {
                    g::GdipDisposeImage(self.dest.cast());
                }
                if !self.source.is_null() {
                    g::GdipDisposeImage(self.source);
                }
                if !self.stream.is_null() {
                    let table = *self.stream.cast::<*const Unknown>();
                    ((*table).release)(self.stream);
                }
                if self.startup != 0 {
                    g::GdiplusShutdown(self.startup);
                }
            }
        }
    }
    let (w, h) = dimensions(size)?;
    let (width, height) = (w as i32, h as i32);
    let mut bgra = vec![255u8; (w * h * 4) as usize];
    let mut r = Resources {
        startup: 0,
        stream: null_mut(),
        source: null_mut(),
        dest: null_mut(),
        graphics: null_mut(),
    };
    let init = g::GdiplusStartupInput {
        GdiplusVersion: 1,
        DebugEventCallback: 0,
        SuppressBackgroundThread: 0,
        SuppressExternalCodecs: 1,
    };
    let format =
        (10 | (32 << 8) | g::PixelFormatAlpha | g::PixelFormatGDI | g::PixelFormatCanonical) as i32;
    let (mut source_w, mut source_h) = (0, 0);
    // Decode only the supplied snapshot, with built-in OS codecs. All handles
    // are released on error, and no file path or network URL reaches GDI+.
    unsafe {
        if g::GdiplusStartup(&mut r.startup, &init, null_mut()) != 0 {
            return Err(BAD_IMAGE);
        }
        r.stream = SHCreateMemStream(bytes.as_ptr(), bytes.len() as u32);
        if r.stream.is_null()
            || g::GdipLoadImageFromStream(r.stream, &mut r.source) != 0
            || r.source.is_null()
            || g::GdipGetImageWidth(r.source, &mut source_w) != 0
            || g::GdipGetImageHeight(r.source, &mut source_h) != 0
            || (source_w, source_h) != size
            || g::GdipCreateBitmapFromScan0(
                width,
                height,
                width * 4,
                format,
                bgra.as_mut_ptr(),
                &mut r.dest,
            ) != 0
            || r.dest.is_null()
            || g::GdipGetImageGraphicsContext(r.dest.cast(), &mut r.graphics) != 0
            || r.graphics.is_null()
            || g::GdipGraphicsClear(r.graphics, 0xffffffff) != 0
            || g::GdipSetInterpolationMode(r.graphics, g::InterpolationModeHighQualityBilinear) != 0
            || g::GdipDrawImageRectI(r.graphics, r.source, 0, 0, width, height) != 0
        {
            return Err(BAD_IMAGE);
        }
    }
    drop(r);
    for pixel in bgra.chunks_exact_mut(4) {
        pixel[3] = 255;
    }
    Ok(Thumbnail {
        width,
        height,
        bgra,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn png_and_webp_are_in_memory_and_opaque() {
        let red = image::Rgba([255u8, 0, 0, 255]);
        let image = DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(440, 40, red));
        for (kind, mime) in [
            (ImageFormat::Png, "image/png"),
            (ImageFormat::WebP, "image/webp"),
        ] {
            let mut bytes = Cursor::new(Vec::new());
            image.write_to(&mut bytes, kind).unwrap();
            let bytes = bytes.into_inner();
            let (att, preview) = from_bytes("合成.tmp", &bytes).unwrap();
            assert_eq!(att.media_type, mime);
            assert_eq!(STANDARD.decode(att.base64_data).unwrap(), bytes);
            let t = preview.unwrap();
            assert_eq!((t.width, t.height), (220, 20));
            assert_eq!(t.bgra.len(), 220 * 20 * 4);
            assert_eq!(&t.bgra[..4], &[0, 0, 255, 255]);
        }
    }

    #[test]
    fn preserve_text_bytes_and_reject_invalid_images_and_binary() {
        let (att, t) = from_bytes("test.rs", b"fn main() {}").unwrap();
        assert!(t.is_none());
        assert_eq!(att.media_type, "text/plain");
        assert!(from_bytes("test.ini", &[0xff, 0xfe, 0x41, 0]).is_ok());
        assert!(from_bytes("test.txt", b"abc\x00").is_err());
        assert!(from_bytes("test.exe", b"abc").is_err());
        assert!(from_bytes("test.jpg", b"not a jpeg").is_err());
        assert!(from_bytes("test.png", b"\x89PNG\r\n\x1a\n").is_err());
        assert!(dimensions((u32::MAX, u32::MAX)).is_err());
        assert!(dimensions((6000, 6000)).is_err());
        assert_eq!(dimensions((1, 4000)), Ok((1, 220)));
    }

    // A single grayscale block with all-zero DC and AC coefficients.
    fn tiny_jpeg() -> Vec<u8> {
        let mut v = vec![0xff, 0xd8, 0xff, 0xdb, 0, 67, 0];
        v.extend_from_slice(&[1; 64]);
        v.extend_from_slice(&[0xff, 0xc0, 0, 11, 8, 0, 1, 0, 1, 1, 1, 0x11, 0]);
        for table in [0, 0x10] {
            v.extend_from_slice(&[0xff, 0xc4, 0, 20, table, 1]);
            v.extend_from_slice(&[0; 16]);
        }
        v.extend_from_slice(&[0xff, 0xda, 0, 8, 1, 1, 0, 0, 63, 0, 0x3f, 0xff, 0xd9]);
        v
    }
    const GIF: &[u8] =
        b"GIF89a\x01\0\x01\0\x80\0\0\0\0\0\xff\xff\xff,\0\0\0\0\x01\0\x01\0\0\x02\x02D\x01\0;";

    #[test]
    fn preflight_frames_and_decode_native_snapshots() {
        let jpeg = tiny_jpeg();
        assert_eq!(jpeg_size(&jpeg), Some((1, 1)));
        assert_eq!(gif_size(GIF), Some((1, 1)));
        let mut malformed = GIF.to_vec();
        malformed[24] = 0xff;
        assert!(gif_size(&malformed).is_none());
        for len in 0..jpeg.len() {
            assert!(jpeg_size(&jpeg[..len]).is_none());
        }
        for len in 0..GIF.len() {
            assert!(gif_size(&GIF[..len]).is_none());
        }
        #[cfg(windows)]
        for (bytes, mime) in [(GIF, "image/gif"), (jpeg.as_slice(), "image/jpeg")] {
            let (att, t) = from_bytes("fixture.tmp", bytes).unwrap();
            assert_eq!(att.media_type, mime);
            let t = t.unwrap();
            assert_eq!((t.width, t.height, t.bgra.len(), t.bgra[3]), (1, 1, 4, 255));
        }
    }
}
