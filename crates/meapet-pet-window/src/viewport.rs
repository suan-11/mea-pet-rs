//! Full model canvas -> visible pet window. Geometry, hit testing and
//! presentation must use the same integer crop, including the Linux buffer.
use crate::image_surface::PremultipliedFrame;
use meapet_config::{
    viewport::{ContourOperation, PlacementAnchor, WindowShape},
    Live2dViewport,
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Layout {
    full: (u32, u32),
    left: u32,
    top: u32,
    width: u32,
    height: u32,
}

impl Layout {
    pub fn new(full: (u32, u32), viewport: &Live2dViewport) -> Self {
        let (w, h) = full;
        let mask = viewport.window_mask;
        let edges = |n: u32, center: f64, half: f64| {
            if !mask.enabled {
                return (0, n);
            }
            let edge = |r: f64| (r.clamp(0.0, 1.0) * n as f64).round_ties_even() as u32;
            let begin = edge(center - half).min(n - 1);
            (begin, edge(center + half).max(begin + 1) - begin)
        };
        let (left, width) = edges(w, mask.cx, mask.rw);
        let (top, height) = edges(h, mask.cy, mask.rh);
        Self {
            full,
            left,
            top,
            width,
            height,
        }
    }

    pub fn local_anchor(self, point: PlacementAnchor) -> (i32, i32) {
        (
            (self.full.0 as f64 * point.x).round_ties_even() as i32 - self.left as i32,
            (self.full.1 as f64 * point.y).round_ties_even() as i32 - self.top as i32,
        )
    }

    pub fn full_origin(self, x: i32, y: i32) -> (i32, i32) {
        (x - self.left as i32, y - self.top as i32)
    }

    fn copy_rows(self, src: &[u8], dst: &mut Vec<u8>) {
        if src.is_empty() {
            dst.clear();
            return;
        }
        let stride = self.full.0 as usize * 4;
        let begin = self.top as usize * stride + self.left as usize * 4;
        let row = self.width as usize * 4;
        dst.resize(self.height as usize * row, 0);
        for (y, line) in dst.chunks_exact_mut(row).enumerate() {
            let offset = begin + y * stride;
            line.copy_from_slice(&src[offset..offset + row]);
        }
    }

    /// Precompute the union of additions minus all holes with the same
    /// even-odd fill rule as the original QRegion. Never clip to nothing.
    fn cutouts(self, shape: &WindowShape) -> Vec<std::ops::Range<usize>> {
        if !shape.enabled || shape.contours.is_empty() {
            return vec![];
        }
        let mut keep = vec![false; (self.width * self.height) as usize];
        let mut crossings = Vec::new();
        for op in [ContourOperation::Add, ContourOperation::Subtract] {
            for contour in shape.contours.iter().filter(|c| c.operation == op) {
                let points: Vec<_> = contour
                    .points
                    .iter()
                    .map(|p| {
                        (
                            (p[0] * self.full.0 as f64).round_ties_even() - self.left as f64,
                            (p[1] * self.full.1 as f64).round_ties_even() - self.top as f64,
                        )
                    })
                    .collect();
                for row in 0..self.height {
                    let y = row as f64 + 0.5;
                    crossings.clear();
                    for (&(x0, y0), &(x1, y1)) in points.iter().zip(points.iter().cycle().skip(1)) {
                        if (y0 > y) != (y1 > y) {
                            let x = x0 + (y - y0) * (x1 - x0) / (y1 - y0);
                            crossings.push((x - 0.5).ceil().clamp(0.0, self.width as f64) as usize);
                        }
                    }
                    crossings.sort_unstable();
                    let start = (row * self.width) as usize;
                    for pair in crossings.chunks_exact(2) {
                        keep[start + pair[0]..start + pair[1]].fill(op == ContourOperation::Add);
                    }
                }
            }
        }
        if !keep.iter().any(|&pixel| pixel) {
            return vec![];
        }
        let mut holes = Vec::new();
        let mut x = 0;
        while x < keep.len() {
            if keep[x] {
                x += 1;
                continue;
            }
            let start = x;
            while x < keep.len() && !keep[x] {
                x += 1;
            }
            holes.push(start * 4..x * 4);
        }
        holes
    }
}

pub(crate) struct Viewport {
    pub layout: Layout,
    holes: Vec<std::ops::Range<usize>>,
    frame: Option<PremultipliedFrame>,
}

impl Viewport {
    pub fn new(full: (u32, u32), config: &Live2dViewport) -> Self {
        let layout = Layout::new(full, config);
        let holes = layout.cutouts(&config.window_shape);
        let copy = (layout.width, layout.height) != full || !holes.is_empty();
        let frame = copy.then(|| PremultipliedFrame {
            width: layout.width,
            height: layout.height,
            straight_rgba: Vec::new(),
            premul_rgba: Vec::new(),
            premul_bgra: Vec::new(),
        });
        Self {
            layout,
            holes,
            frame,
        }
    }

    pub fn update(&mut self, full: &PremultipliedFrame) {
        let Some(frame) = self.frame.as_mut() else {
            return;
        };
        self.layout
            .copy_rows(&full.premul_bgra, &mut frame.premul_bgra);
        self.layout
            .copy_rows(&full.straight_rgba, &mut frame.straight_rgba);
        for hole in &self.holes {
            frame.premul_bgra[hole.clone()].fill(0);
            if !frame.straight_rgba.is_empty() {
                frame.straight_rgba[hole.clone()].fill(0);
            }
        }
    }

    pub fn visible<'a>(&'a self, full: &'a PremultipliedFrame) -> &'a PremultipliedFrame {
        self.frame.as_ref().unwrap_or(full)
    }
}

/// Source is only the offscreen Cubism frame. No window or screen capture.
pub(crate) fn preview(full: &PremultipliedFrame) -> Result<String, String> {
    use base64::{engine::general_purpose::STANDARD, Engine};
    use image::ImageEncoder;
    let mut rgba = crate::image_surface::premul_rgba_to_straight_rgba(&full.premul_bgra);
    for pixel in rgba.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }
    let img =
        image::RgbaImage::from_raw(full.width, full.height, rgba).ok_or("模型画布大小异常")?;
    let img = if full.width.max(full.height) > 512 {
        image::DynamicImage::ImageRgba8(img)
            .thumbnail(512, 512)
            .into_rgba8()
    } else {
        img
    };
    let mut png = Vec::new();
    image::codecs::png::PngEncoder::new_with_quality(
        &mut png,
        image::codecs::png::CompressionType::Fast,
        image::codecs::png::FilterType::Sub,
    )
    .write_image(
        &img,
        img.width(),
        img.height(),
        image::ExtendedColorType::Rgba8,
    )
    .map_err(|e| e.to_string())?;
    Ok(format!("data:image/png;base64,{}", STANDARD.encode(png)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hit_mask::AlphaHitMask;
    use serde_json::json;

    #[test]
    fn crop_and_size_change_keep_the_same_full_canvas_point() {
        let mut v: Live2dViewport =
            serde_json::from_value(json!({"window_mask": {"enabled":true}})).unwrap();
        let a = Layout::new((500, 700), &v);
        assert_eq!((a.left, a.top, a.width, a.height), (120, 0, 300, 560));
        assert_eq!(a.local_anchor(v.placement_anchor), (150, 560));
        let foot = PlacementAnchor { x: 0.51, y: 0.78 };
        v.window_mask.cx = 0.45;
        v.window_mask.cy = 0.50;
        v.window_mask.rh = 0.34;
        let b = Layout::new((625, 875), &v);
        let start = a.local_anchor(foot);
        let end = b.local_anchor(foot);
        let origin = (1500, -180);
        let moved = (origin.0 + start.0 - end.0, origin.1 + start.1 - end.1);
        assert_eq!(
            (moved.0 + end.0, moved.1 + end.1),
            (origin.0 + start.0, origin.1 + start.1)
        );
        assert_eq!(a.full_origin(origin.0, origin.1), (1380, -180));
    }

    #[test]
    fn visible_pixels_and_hit_test_share_the_same_crop_and_polygon_holes() {
        let cfg = json!({
            "window_mask":{"enabled":true,"cx":0.5,"cy":0.5,"rw":0.3,"rh":0.4},
            "window_shape":{"enabled":true,"contours":[
             {"operation":"subtract","points":[[0.4,0.4],[0.6,0.4],[0.6,0.6],[0.4,0.6]]},
             {"operation":"add","points":[[0.3,0],[1,0],[1,1],[0.3,1]]}
            ]}
        });
        let v: Live2dViewport = serde_json::from_value(cfg).unwrap();
        let mut source = vec![];
        for y in 0..10 {
            for x in 0..10 {
                source.extend([x, y, 20, 255]);
            }
        }
        let raw = PremultipliedFrame::from_straight_rgba(source, 10, 10).unwrap();
        let mut view = Viewport::new((10, 10), &v);
        view.update(&raw);
        let f = view.visible(&raw);
        assert_eq!((f.width, f.height), (6, 8));
        assert_eq!(&f.straight_rgba[4..8], &[3, 1, 20, 255]);
        assert_eq!(&f.premul_bgra[4..8], &[20, 1, 3, 255]);
        let mask = AlphaHitMask::from_rgba(&f.premul_bgra, 6, 8, 16);
        assert!(!mask.is_opaque(0, 1));
        assert!(mask.is_opaque(1, 1));
        assert!(!mask.is_opaque(2, 3));
        assert!(mask.is_opaque(4, 4));
        for (p, q) in f
            .premul_bgra
            .chunks_exact(4)
            .zip(f.straight_rgba.chunks_exact(4))
        {
            assert_eq!(p[3], q[3]);
        }
        let unmasked = Viewport::new((10, 10), &Live2dViewport::default());
        assert!(std::ptr::eq(unmasked.visible(&raw), &raw));
    }

    #[test]
    fn full_canvas_preview_is_rgba_png_without_premultiplication() {
        use base64::{engine::general_purpose::STANDARD, Engine};
        let frame =
            PremultipliedFrame::from_straight_rgba(vec![255, 0, 0, 128, 0, 0, 255, 255], 2, 1)
                .unwrap();
        let image = preview(&frame).unwrap();
        let bytes = STANDARD
            .decode(image.strip_prefix("data:image/png;base64,").unwrap())
            .unwrap();
        let rgba = image::load_from_memory(&bytes).unwrap().to_rgba8();
        assert_eq!(rgba.as_raw(), &frame.straight_rgba);
    }
}
