//! Appearance shared by the native speech surfaces. Color checks match
//! the panel's three background tokens and the original desktop threshold.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct BubbleStyle {
    pub light: bool,
    pub foreground: [u8; 3],
    pub font_px: u32,
}

const DARK_TEXT: [u8; 3] = [0xfa, 0xf6, 0xfb];
const LIGHT_TEXT: [u8; 3] = [0x1c, 0x1c, 0x1e];

impl Default for BubbleStyle {
    fn default() -> Self {
        Self {
            light: false,
            foreground: DARK_TEXT,
            font_px: 16,
        }
    }
}

fn parse_color(value: &str) -> Option<[u8; 3]> {
    let s = value.trim();
    let hex = s.strip_prefix('#').unwrap_or(s);
    if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let [_, r, g, b] = u32::from_str_radix(hex, 16).ok()?.to_be_bytes();
    Some([r, g, b])
}

fn luminance(rgb: [u8; 3]) -> f64 {
    let [r, g, b] = rgb.map(|value| {
        let x = f64::from(value) / 255.0;
        if x <= 0.04045 {
            x / 12.92
        } else {
            ((x + 0.055) / 1.055).powf(2.4)
        }
    });
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

impl BubbleStyle {
    pub fn resolve(theme: &str, text_color: &str, font_scale: f32) -> Self {
        let light = theme.trim().eq_ignore_ascii_case("light");
        let (backgrounds, default) = if light {
            (
                [[244, 244, 246], [255, 255, 255], [239, 239, 242]],
                LIGHT_TEXT,
            )
        } else {
            ([[22, 17, 31], [34, 26, 46], [46, 36, 64]], DARK_TEXT)
        };
        let foreground = parse_color(text_color)
            .filter(|&rgb| {
                let fg = luminance(rgb);
                backgrounds.iter().all(|&color| {
                    let bg = luminance(color);
                    (fg.max(bg) + 0.05) / (fg.min(bg) + 0.05) >= 4.5
                })
            })
            .unwrap_or(default);
        let scale = if font_scale.is_finite() {
            font_scale.clamp(0.8, 1.5)
        } else {
            1.0
        };
        Self {
            light,
            foreground,
            font_px: (16.0 * scale).round() as u32,
        }
    }

    pub fn columns(self) -> usize {
        (344 / self.font_px) as usize
    }

    pub fn line_height(self) -> u32 {
        (self.font_px * 3).div_ceil(2)
    }

    pub fn scaled_for_dpi(self, dpi: u32) -> Self {
        let clamped = dpi.clamp(96, 288);
        Self {
            font_px: ((self.font_px * clamped) + 48) / 96,
            ..self
        }
    }

    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    pub fn max_text_width(dpi: u32) -> u32 {
        let clamped = dpi.clamp(96, 288);
        (368 * clamped + 48) / 96
    }

    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    pub fn clamp_box(self, text_w: u32, text_h: u32, dpi: u32) -> (u32, u32) {
        let clamped = dpi.clamp(96, 288);
        let s = |n: u32| (n * clamped + 48) / 96;
        let min_w = s(160);
        let max_w = s(400);
        let pad_x = s(36);
        let chrome_h = s(34);
        let min_h = self.line_height() + chrome_h;
        let max_h = self.line_height() * 8 + s(44);
        let w = (text_w.saturating_add(pad_x)).clamp(min_w, max_w);
        let h = (text_h.saturating_add(chrome_h)).clamp(min_h, max_h);
        (w, h)
    }

    pub fn measure(self, text: &str) -> (u32, u32) {
        let col_units = self.columns().max(1) * 100;
        let mut lines = 0usize;
        let mut longest_units = 0usize;
        for line in text.lines() {
            let units: usize = line
                .chars()
                .map(|c| if c.is_ascii() { 56usize } else { 100usize })
                .sum::<usize>()
                .max(100);
            lines += units.div_ceil(col_units);
            longest_units = longest_units.max(units);
            if lines >= 8 {
                break;
            }
        }
        let lines = lines.clamp(1, 8);
        let width = if lines > 1 {
            380
        } else {
            let text_px = ((longest_units as u32) * self.font_px).div_ceil(100);
            (text_px + 52).clamp(160, 380)
        };
        (width, lines as u32 * self.line_height() + 44)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors_are_checked_against_all_surfaces_and_size_is_bounded() {
        let light = BubbleStyle::resolve("light", "#F5F5F5", 2.0);
        assert_eq!(light.foreground, LIGHT_TEXT);
        assert_eq!(light.font_px, 24);
        assert_eq!(
            BubbleStyle::resolve("light", "004488", 1.0).foreground,
            [0, 68, 136]
        );
        assert_eq!(
            BubbleStyle::resolve("dark", "#001122", 1.0),
            BubbleStyle::default()
        );
        assert_eq!(
            BubbleStyle::resolve("light", "#000000", 0.5).foreground,
            [0; 3]
        );
        assert_eq!(
            BubbleStyle::resolve("dark", "＃xx", f32::NAN),
            BubbleStyle::default()
        );
        assert_eq!(
            BubbleStyle::resolve("ink-sakura-night", "FaF6fB", 1.0),
            BubbleStyle::default()
        );
        let message = "今天把文件保存好了，明天再继续吧。";
        assert!(light.measure(message).1 > BubbleStyle::default().measure(message).1);
        assert_eq!(light.measure(&"你".repeat(500)), (380, 332));
    }

    #[test]
    fn ascii_and_dpi_scaling_measure_proportionally_and_clamp_safely() {
        let base = BubbleStyle::default();
        let (ascii_w, ascii_h) = base.measure("Build passed (0 errors)");
        let (cjk_w, _) = base.measure("构建已全部通过没有任何报错提示信息");
        assert!(
            ascii_w < cjk_w,
            "ASCII width {ascii_w} should be narrower than CJK {cjk_w}"
        );
        assert_eq!(ascii_h, base.line_height() + 44);

        let hidpi = base.scaled_for_dpi(144);
        assert_eq!(hidpi.font_px, 24);
        let (bw, bh) = hidpi.clamp_box(180, 48, 144);
        assert!((240..=600).contains(&bw));
        assert!(bh >= hidpi.line_height() + 51);
    }
}
