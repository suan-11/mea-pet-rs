//! Draw into the RGBA buffer before submitting the Wayland surface.
//! The same offscreen path can be checked without a display server.

use super::BubbleStyle;
use ab_glyph::{point, Font, FontVec, PxScale, ScaleFont};
use std::path::Path;

fn read_face(path: &Path, face: u32) -> Option<FontVec> {
    FontVec::try_from_vec_and_index(std::fs::read(path).ok()?, face).ok()
}

#[cfg(target_os = "linux")]
pub(super) fn system_font() -> Option<FontVec> {
    // A single face from an installed collection. No fonts are downloaded
    // or bundled. Fontconfig knows the user's preferred Simplified Chinese font.
    if let Ok(output) = std::process::Command::new("fc-match")
        .args(["--format=%{file}\\n%{index}", "sans-serif:lang=zh-cn"])
        .output()
    {
        if output.status.success() {
            let result = String::from_utf8_lossy(&output.stdout);
            let mut fields = result.lines();
            let path = fields.next().unwrap_or_default();
            let face = fields.next().and_then(|s| s.parse().ok()).unwrap_or(0);
            if let Some(font) = read_face(Path::new(path), face) {
                if font.glyph_id('你').0 != 0 {
                    return Some(font);
                }
            }
        }
    }
    [
        ("/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc", 2),
        ("/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc", 2),
        ("/usr/share/fonts/truetype/wqy/wqy-zenhei.ttc", 0),
        ("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf", 0),
    ]
    .into_iter()
    .find_map(|(path, face)| read_face(Path::new(path), face))
}

pub(super) fn paint(rgba: &mut [u8], width: u32, text: &str, style: BubbleStyle, font: &FontVec) {
    let height = rgba.len() as u32 / (width * 4);
    let scale = PxScale::from(
        style.font_px as f32 * font.height_unscaled()
            / font.units_per_em().unwrap_or(font.height_unscaled()),
    );
    let scaled = font.as_scaled(scale);
    let mut line = 0u32;
    let mut x = 16.0;
    for ch in text.chars() {
        if ch == '\r' {
            continue;
        }
        let glyph_id = font.glyph_id(ch);
        let advance = scaled.h_advance(glyph_id);
        if ch == '\n' || x + advance > (width - 16) as f32 {
            line += 1;
            x = 16.0;
        }
        if line >= 8 {
            break;
        }
        if ch == '\n' {
            continue;
        }
        let baseline = 12.0 + (line * style.line_height()) as f32 + scaled.ascent();
        let glyph = glyph_id.with_scale_and_position(scale, point(x, baseline));
        x += advance;
        let Some(outline) = font.outline_glyph(glyph) else {
            continue;
        };
        let origin = outline.px_bounds().min;
        outline.draw(|dx, dy, coverage| {
            let px = origin.x as i32 + dx as i32;
            let py = origin.y as i32 + dy as i32;
            if !(0..width as i32).contains(&px) || !(0..height as i32 - 10).contains(&py) {
                return;
            }
            let offset = ((py as u32 * width + px as u32) * 4) as usize;
            let alpha = coverage.clamp(0.0, 1.0);
            let [r, g, b] = style.foreground;
            for (dst, src) in rgba[offset..offset + 4].iter_mut().zip([r, g, b, 255]) {
                *dst = (f32::from(src) * alpha + f32::from(*dst) * (1.0 - alpha)).round() as u8;
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offscreen_bubble_contains_readable_glyph_pixels_without_breaking_alpha() {
        let explicit = std::env::var_os("MEAPET_TEST_BUBBLE_FONT");
        let font = if let Some(path) = explicit {
            read_face(Path::new(&path), 0).expect("cannot load test font")
        } else {
            #[cfg(target_os = "windows")]
            let installed = std::env::var_os("WINDIR")
                .and_then(|d| read_face(&Path::new(&d).join("Fonts/msyh.ttc"), 0));
            #[cfg(target_os = "linux")]
            let installed = system_font();
            #[cfg(not(any(target_os = "linux", target_os = "windows")))]
            let installed: Option<FontVec> = None;
            let Some(font) = installed else { return };
            font
        };
        let msg = "你好，欢迎回来！\n早安 Rust";
        for theme in ["dark", "light"] {
            let style = BubbleStyle::resolve(theme, "#000000", 1.5);
            let (w, h) = style.measure(msg);
            let blank = super::super::rasterize_with_style(w, h, "happy", false, style);
            let mut image = blank.clone();
            paint(&mut image, w, msg, style, &font);
            let split = (w * 4 * (12 + style.line_height())) as usize;
            assert_ne!(&blank[..split], &image[..split]);
            assert_ne!(&blank[split..], &image[split..]);
            assert!(image
                .chunks_exact(4)
                .all(|p| p[..3].iter().all(|&v| v <= p[3])));
        }
    }
}
