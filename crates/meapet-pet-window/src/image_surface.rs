//! Sprite image loading (PNG & WebP), fringe-free scaling, and premultiplied alpha conversion.
//!
//! Why premultiplied resize matters:
//! Standard straight-alpha resizing interpolates transparent pixels (usually RGB=0,0,0, A=0)
//! with neighboring opaque pixels, producing a dark halo ("black fringe") around sprite silhouettes.
//! Here we premultiply RGB by alpha BEFORE scaling with a non-ringing triangle filter, then
//! produce both premultiplied BGRA (for Win32 `UpdateLayeredWindow` `AC_SRC_ALPHA`),
//! premultiplied RGBA (for OpenGL/compositors), and clean unpremultiplied straight RGBA
//! (for `meapet-layer-shell` on wlroots/niri).

use std::fmt;
use std::io::Cursor;
use std::path::Path;

use image::imageops::FilterType;
use image::{DynamicImage, ImageReader, RgbaImage};
use serde::Serialize;

/// Errors that can occur when loading or converting a sprite surface.
#[derive(Debug)]
pub enum SurfaceError {
    Io {
        path: String,
        source: std::io::Error,
    },
    Decode {
        path: String,
        message: String,
    },
    InvalidDimensions {
        width: u32,
        height: u32,
    },
    InvalidScale(f32),
    InvalidBufferLength {
        expected: usize,
        actual: usize,
    },
}

impl fmt::Display for SurfaceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SurfaceError::Io { path, source } => {
                write!(f, "failed to open sprite '{path}': {source}")
            }
            SurfaceError::Decode { path, message } => {
                write!(f, "failed to decode sprite '{path}': {message}")
            }
            SurfaceError::InvalidDimensions { width, height } => {
                write!(f, "invalid sprite dimensions: {width}x{height}")
            }
            SurfaceError::InvalidScale(scale) => {
                write!(
                    f,
                    "invalid sprite scale factor: {scale} (must be finite and > 0)"
                )
            }
            SurfaceError::InvalidBufferLength { expected, actual } => {
                write!(
                    f,
                    "invalid RGBA buffer length: expected {expected} bytes, got {actual}"
                )
            }
        }
    }
}

impl std::error::Error for SurfaceError {}

/// Diagnostic summary of an image's alpha channel distribution.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct AlphaStats {
    pub width: u32,
    pub height: u32,
    pub total_pixels: usize,
    pub fully_transparent: usize,
    pub semi_transparent: usize,
    pub fully_opaque: usize,
    pub above_threshold: usize,
}

/// Decoded and resized sprite frame containing straight RGBA, premultiplied RGBA,
/// and premultiplied BGRA buffers.
#[derive(Clone, Debug)]
pub struct PremultipliedFrame {
    pub width: u32,
    pub height: u32,
    /// Straight (unpremultiplied) `[R, G, B, A]` pixels.
    pub straight_rgba: Vec<u8>,
    /// Premultiplied `[R*A, G*A, B*A, A]` pixels.
    pub premul_rgba: Vec<u8>,
    /// Premultiplied `[B*A, G*A, R*A, A]` pixels for Win32 `UpdateLayeredWindow` (`ULW_ALPHA`).
    pub premul_bgra: Vec<u8>,
}

impl PremultipliedFrame {
    /// Loads a PNG or WebP sprite from disk with optional scaling or explicit width/height.
    pub fn load_from_path(
        path: &Path,
        scale: f32,
        target_size: Option<(u32, u32)>,
    ) -> Result<Self, SurfaceError> {
        let (w, h) = match target_size {
            Some((w, h)) => (Some(w), Some(h)),
            None => (None, None),
        };
        Self::load_from_path_with_dims(path, scale, w, h)
    }

    /// Loads a PNG or WebP sprite from disk, preserving aspect ratio when only one of
    /// `explicit_width` or `explicit_height` is provided.
    pub fn load_from_path_with_dims(
        path: &Path,
        scale: f32,
        explicit_width: Option<u32>,
        explicit_height: Option<u32>,
    ) -> Result<Self, SurfaceError> {
        if !scale.is_finite() || scale <= 0.0 {
            return Err(SurfaceError::InvalidScale(scale));
        }

        let reader = ImageReader::open(path).map_err(|source| SurfaceError::Io {
            path: path.display().to_string(),
            source,
        })?;
        let mut reader = reader
            .with_guessed_format()
            .map_err(|source| SurfaceError::Io {
                path: path.display().to_string(),
                source,
            })?;
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(8192);
        limits.max_image_height = Some(8192);
        limits.max_alloc = Some(128 * 1024 * 1024);
        reader.limits(limits);
        let dynamic = reader.decode().map_err(|err| SurfaceError::Decode {
            path: path.display().to_string(),
            message: err.to_string(),
        })?;

        Self::from_dynamic_image(dynamic, scale, explicit_width, explicit_height)
    }

    /// Loads a PNG or WebP sprite from in-memory bytes, preserving aspect ratio when only one of
    /// `explicit_width` or `explicit_height` is provided.
    pub fn load_from_bytes_with_dims(
        bytes: &[u8],
        label: &str,
        scale: f32,
        explicit_width: Option<u32>,
        explicit_height: Option<u32>,
    ) -> Result<Self, SurfaceError> {
        if !scale.is_finite() || scale <= 0.0 {
            return Err(SurfaceError::InvalidScale(scale));
        }

        let reader = ImageReader::new(Cursor::new(bytes))
            .with_guessed_format()
            .map_err(|source| SurfaceError::Io {
                path: label.to_string(),
                source,
            })?;
        let dynamic = reader.decode().map_err(|err| SurfaceError::Decode {
            path: label.to_string(),
            message: err.to_string(),
        })?;

        Self::from_dynamic_image(dynamic, scale, explicit_width, explicit_height)
    }

    fn from_dynamic_image(
        dynamic: DynamicImage,
        scale: f32,
        explicit_width: Option<u32>,
        explicit_height: Option<u32>,
    ) -> Result<Self, SurfaceError> {
        let rgba = dynamic.to_rgba8();
        let (src_w, src_h) = rgba.dimensions();
        if src_w == 0 || src_h == 0 {
            return Err(SurfaceError::InvalidDimensions {
                width: src_w,
                height: src_h,
            });
        }

        let (dst_w, dst_h) = match (explicit_width, explicit_height) {
            (Some(w), Some(h)) => {
                if w == 0 || h == 0 {
                    return Err(SurfaceError::InvalidDimensions {
                        width: w,
                        height: h,
                    });
                }
                (w, h)
            }
            (Some(w), None) => {
                if w == 0 {
                    return Err(SurfaceError::InvalidDimensions {
                        width: 0,
                        height: src_h,
                    });
                }
                let h = ((w as f32) * (src_h as f32 / src_w as f32))
                    .round()
                    .max(1.0) as u32;
                (w, h)
            }
            (None, Some(h)) => {
                if h == 0 {
                    return Err(SurfaceError::InvalidDimensions {
                        width: src_w,
                        height: 0,
                    });
                }
                let w = ((h as f32) * (src_w as f32 / src_h as f32))
                    .round()
                    .max(1.0) as u32;
                (w, h)
            }
            (None, None) if (scale - 1.0).abs() > f32::EPSILON => (
                ((src_w as f32) * scale).round().max(1.0) as u32,
                ((src_h as f32) * scale).round().max(1.0) as u32,
            ),
            (None, None) => (src_w, src_h),
        };

        // Bound the target before allocating the three presentation buffers.
        if dst_w > 8192 || dst_h > 8192 || u64::from(dst_w) * u64::from(dst_h) > 16 * 1024 * 1024 {
            return Err(SurfaceError::InvalidDimensions {
                width: dst_w,
                height: dst_h,
            });
        }
        if dst_w == src_w && dst_h == src_h {
            Self::from_straight_rgba(rgba.into_raw(), src_w, src_h)
        } else {
            // Premultiply before filtering to prevent black fringe at alpha edges.
            let premul_src = straight_rgba_to_premul_rgba(rgba.as_raw());
            let premul_img = RgbaImage::from_raw(src_w, src_h, premul_src).ok_or(
                SurfaceError::InvalidDimensions {
                    width: src_w,
                    height: src_h,
                },
            )?;
            let resized = image::imageops::resize(&premul_img, dst_w, dst_h, FilterType::Triangle);
            let mut premul_rgba = resized.into_raw();
            clamp_premultiplied_rgba(&mut premul_rgba);
            let straight_rgba = premul_rgba_to_straight_rgba(&premul_rgba);
            let premul_bgra = premul_rgba_to_premul_bgra(&premul_rgba);
            Ok(Self {
                width: dst_w,
                height: dst_h,
                straight_rgba,
                premul_rgba,
                premul_bgra,
            })
        }
    }

    /// Constructs a [`PremultipliedFrame`] from an in-memory straight RGBA8888 buffer.
    pub fn from_straight_rgba(
        mut straight_rgba: Vec<u8>,
        width: u32,
        height: u32,
    ) -> Result<Self, SurfaceError> {
        if width == 0 || height == 0 {
            return Err(SurfaceError::InvalidDimensions { width, height });
        }
        let expected = (width as usize)
            .checked_mul(height as usize)
            .and_then(|px| px.checked_mul(4))
            .ok_or(SurfaceError::InvalidDimensions { width, height })?;
        if straight_rgba.len() != expected {
            return Err(SurfaceError::InvalidBufferLength {
                expected,
                actual: straight_rgba.len(),
            });
        }

        // Normalize fully transparent pixels to zero RGB so no stray colors remain.
        for px in straight_rgba.chunks_exact_mut(4) {
            if px[3] == 0 {
                px[0] = 0;
                px[1] = 0;
                px[2] = 0;
            }
        }

        let premul_rgba = straight_rgba_to_premul_rgba(&straight_rgba);
        let premul_bgra = premul_rgba_to_premul_bgra(&premul_rgba);
        Ok(Self {
            width,
            height,
            straight_rgba,
            premul_rgba,
            premul_bgra,
        })
    }

    /// Frees pixel buffer allocations once uploaded to the native compositor surface.
    pub fn release_buffers(&mut self) {
        self.straight_rgba = Vec::new();
        self.premul_rgba = Vec::new();
        self.premul_bgra = Vec::new();
    }

    /// Returns alpha channel distribution statistics for diagnostics.
    pub fn alpha_stats(&self, threshold: u8) -> AlphaStats {
        let mut fully_transparent = 0usize;
        let mut semi_transparent = 0usize;
        let mut fully_opaque = 0usize;
        let mut above_threshold = 0usize;

        for px in self.straight_rgba.chunks_exact(4) {
            let a = px[3];
            match a {
                0 => fully_transparent += 1,
                255 => fully_opaque += 1,
                _ => semi_transparent += 1,
            }
            if a > threshold {
                above_threshold += 1;
            }
        }

        AlphaStats {
            width: self.width,
            height: self.height,
            total_pixels: (self.width as usize) * (self.height as usize),
            fully_transparent,
            semi_transparent,
            fully_opaque,
            above_threshold,
        }
    }
}

/// Rounded premultiplication of a single 8-bit color channel by an 8-bit alpha value.
#[inline]
pub fn premultiply_channel(channel: u8, alpha: u8) -> u8 {
    if alpha == 0 {
        return 0;
    }
    if alpha == 255 {
        return channel;
    }
    ((u16::from(channel) * u16::from(alpha) + 127) / 255) as u8
}

/// Converts straight `[R, G, B, A]` pixels to premultiplied `[R*A, G*A, B*A, A]`.
pub fn straight_rgba_to_premul_rgba(straight: &[u8]) -> Vec<u8> {
    assert_eq!(
        straight.len() % 4,
        0,
        "straight RGBA buffer length must be a multiple of 4"
    );
    let mut out = vec![0u8; straight.len()];
    for (src, dst) in straight.chunks_exact(4).zip(out.chunks_exact_mut(4)) {
        let a = src[3];
        if a == 0 {
            dst.copy_from_slice(&[0, 0, 0, 0]);
        } else {
            dst[0] = premultiply_channel(src[0], a);
            dst[1] = premultiply_channel(src[1], a);
            dst[2] = premultiply_channel(src[2], a);
            dst[3] = a;
        }
    }
    out
}

/// Converts straight `[R, G, B, A]` pixels directly to premultiplied `[B*A, G*A, R*A, A]`
/// as required by Win32 `UpdateLayeredWindow` with `AC_SRC_ALPHA`.
pub fn straight_rgba_to_premul_bgra(straight: &[u8]) -> Vec<u8> {
    assert_eq!(
        straight.len() % 4,
        0,
        "straight RGBA buffer length must be a multiple of 4"
    );
    let mut out = vec![0u8; straight.len()];
    for (src, dst) in straight.chunks_exact(4).zip(out.chunks_exact_mut(4)) {
        let a = src[3];
        if a == 0 {
            dst.copy_from_slice(&[0, 0, 0, 0]);
        } else {
            dst[0] = premultiply_channel(src[2], a); // B
            dst[1] = premultiply_channel(src[1], a); // G
            dst[2] = premultiply_channel(src[0], a); // R
            dst[3] = a;
        }
    }
    out
}

/// Swizzles premultiplied `[R, G, B, A]` into premultiplied `[B, G, R, A]`.
pub fn premul_rgba_to_premul_bgra(premul_rgba: &[u8]) -> Vec<u8> {
    assert_eq!(
        premul_rgba.len() % 4,
        0,
        "premultiplied RGBA buffer length must be a multiple of 4"
    );
    let mut out = vec![0u8; premul_rgba.len()];
    for (src, dst) in premul_rgba.chunks_exact(4).zip(out.chunks_exact_mut(4)) {
        dst[0] = src[2];
        dst[1] = src[1];
        dst[2] = src[0];
        dst[3] = src[3];
    }
    out
}

/// Ensures every premultiplied RGB channel satisfies `c <= a` (invariant required by DWM `AC_SRC_ALPHA`).
pub fn clamp_premultiplied_rgba(premul_rgba: &mut [u8]) {
    for px in premul_rgba.chunks_exact_mut(4) {
        let a = px[3];
        if a == 0 {
            px[0] = 0;
            px[1] = 0;
            px[2] = 0;
        } else {
            px[0] = px[0].min(a);
            px[1] = px[1].min(a);
            px[2] = px[2].min(a);
        }
    }
}

/// Reconstructs straight `[R, G, B, A]` from premultiplied `[R*A, G*A, B*A, A]`.
pub fn premul_rgba_to_straight_rgba(premul: &[u8]) -> Vec<u8> {
    assert_eq!(
        premul.len() % 4,
        0,
        "premultiplied RGBA buffer length must be a multiple of 4"
    );
    let mut out = vec![0u8; premul.len()];
    for (src, dst) in premul.chunks_exact(4).zip(out.chunks_exact_mut(4)) {
        let a = src[3];
        if a == 0 {
            dst.copy_from_slice(&[0, 0, 0, 0]);
        } else if a == 255 {
            dst.copy_from_slice(src);
        } else {
            let a16 = u16::from(a);
            let half = a16 / 2;
            dst[0] = ((u16::from(src[0]) * 255 + half) / a16).min(255) as u8;
            dst[1] = ((u16::from(src[1]) * 255 + half) / a16).min(255) as u8;
            dst[2] = ((u16::from(src[2]) * 255 + half) / a16).min(255) as u8;
            dst[3] = a;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn premultiply_channel_handles_boundary_and_midpoint_values() {
        assert_eq!(premultiply_channel(255, 0), 0);
        assert_eq!(premultiply_channel(200, 255), 200);
        assert_eq!(premultiply_channel(255, 128), 128);
        assert_eq!(premultiply_channel(200, 128), 100);
        assert_eq!(premultiply_channel(100, 0), 0);
    }

    #[test]
    fn straight_to_premul_bgra_swizzles_and_zeroes_transparent_rgb() {
        // Pixel 0: transparent with dirty RGB (should zero out completely -> no fringe!)
        // Pixel 1: semi-transparent red-ish (R=200, G=100, B=50, A=128)
        // Pixel 2: opaque blue-ish (R=10, G=20, B=240, A=255)
        let straight = [
            255, 128, 64, 0, // dirty transparent pixel
            200, 100, 50, 128, // semi-transparent
            10, 20, 240, 255, // opaque
        ];
        let bgra = straight_rgba_to_premul_bgra(&straight);
        assert_eq!(&bgra[0..4], &[0, 0, 0, 0]);
        assert_eq!(
            &bgra[4..8],
            &[
                premultiply_channel(50, 128),  // B
                premultiply_channel(100, 128), // G
                premultiply_channel(200, 128), // R
                128,                           // A
            ]
        );
        assert_eq!(&bgra[8..12], &[240, 20, 10, 255]);
    }

    #[test]
    fn premultiplied_invariants_hold_for_every_pixel() {
        let mut raw = Vec::new();
        for a in [0u8, 1, 16, 17, 128, 254, 255] {
            raw.extend_from_slice(&[255, 180, 90, a]);
        }
        let frame = PremultipliedFrame::from_straight_rgba(raw, 7, 1).unwrap();
        for px in frame.premul_bgra.chunks_exact(4) {
            let a = px[3];
            assert!(px[0] <= a && px[1] <= a && px[2] <= a);
        }
        let stats = frame.alpha_stats(16);
        assert_eq!(stats.total_pixels, 7);
        assert_eq!(stats.fully_transparent, 1);
        assert_eq!(stats.fully_opaque, 1);
        assert_eq!(stats.semi_transparent, 5);
        assert_eq!(stats.above_threshold, 4); // 17, 128, 254, 255
    }

    #[test]
    fn png_roundtrip_load_and_fringe_free_scale() {
        // Generate an in-memory 4x4 PNG: left half transparent (0,0,0,0), right half white opaque (255,255,255,255).
        let mut img = RgbaImage::new(4, 4);
        for y in 0..4 {
            for x in 0..4 {
                if x < 2 {
                    img.put_pixel(x, y, image::Rgba([0, 0, 0, 0]));
                } else {
                    img.put_pixel(x, y, image::Rgba([255, 255, 255, 255]));
                }
            }
        }
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!("meapet_test_sprite_{stamp}.png"));
        img.save(&path).expect("write temp png");

        // Load at 1x
        let loaded = PremultipliedFrame::load_from_path(&path, 1.0, None).expect("load 1x");
        assert_eq!((loaded.width, loaded.height), (4, 4));
        assert_eq!(&loaded.premul_bgra[0..4], &[0, 0, 0, 0]);
        assert_eq!(&loaded.premul_bgra[8..12], &[255, 255, 255, 255]);

        // Load scaled to 6x6 (forces interpolation across the transparent/white boundary!)
        // With premultiplied resize, every semi-transparent boundary pixel MUST remain pure white
        // when unpremultiplied (R == G == B == 255, ZERO darkening / black fringe!).
        let scaled = PremultipliedFrame::load_from_path(&path, 1.5, None).expect("load 1.5x");
        assert_eq!((scaled.width, scaled.height), (6, 6));
        for px in scaled.straight_rgba.chunks_exact(4) {
            if px[3] > 0 {
                assert!(
                    px[0] >= 253 && px[1] >= 253 && px[2] >= 253,
                    "black fringe detected in scaled pixel: {px:?}"
                );
            }
        }
        for px in scaled.premul_bgra.chunks_exact(4) {
            let a = px[3];
            assert!(px[0] <= a && px[1] <= a && px[2] <= a);
        }

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn load_from_bytes_with_dims_decodes_and_scales_png() {
        let mut img = RgbaImage::new(8, 4);
        for px in img.pixels_mut() {
            *px = image::Rgba([255, 180, 200, 255]);
        }
        let mut png_bytes = Vec::new();
        DynamicImage::ImageRgba8(img)
            .write_to(&mut Cursor::new(&mut png_bytes), image::ImageFormat::Png)
            .expect("encode png");

        let frame = PremultipliedFrame::load_from_bytes_with_dims(
            &png_bytes,
            "<embedded>",
            1.0,
            Some(16),
            None,
        )
        .expect("decode embedded png");
        assert_eq!((frame.width, frame.height), (16, 8));
        assert_eq!(frame.straight_rgba.len(), 16 * 8 * 4);
        assert_eq!(frame.straight_rgba[3], 255);
    }
}
