//! Native Win32 + GDI+ anti-aliased owner drawing.
//! Thread-local presentation state only: no mutable controller borrowed across
//! re-entrant window messages. Parent surfaces and individual controls are buffered.
use super::*;
use crate::ui::{Thumbnail, Tone};
use std::hash::BuildHasher;
use std::sync::{Arc, OnceLock};

thread_local! {
    // Repeated history, button and field labels account for most of the work
    // during an IPC refresh. Keep only keyed sizes, never a second transcript.
    static SIZES: RefCell<HashMap<u64,(i32,i32)>> = RefCell::new(HashMap::new());
}
use windows_sys::Win32::Graphics::GdiPlus::{
    CombineModeIntersect, FillModeAlternate, GdipAddPathArc, GdipClosePathFigure,
    GdipCreateBitmapFromScan0, GdipCreateFromHDC, GdipCreatePath, GdipCreatePen1,
    GdipCreateSolidFill, GdipDeleteBrush, GdipDeleteGraphics, GdipDeletePath, GdipDeletePen,
    GdipDisposeImage, GdipDrawImageRectI, GdipDrawPath, GdipFillEllipse, GdipFillPath,
    GdipSetClipPath, GdipSetInterpolationMode, GdipSetPixelOffsetMode, GdipSetSmoothingMode,
    GdiplusStartup, GdiplusStartupInput, GpBitmap, GpBrush, GpGraphics, GpPath, GpPen, GpSolidFill,
    InterpolationModeHighQualityBicubic, PixelOffsetModeHalf, SmoothingModeAntiAlias8x8, UnitPixel,
};

const PIXEL_FORMAT_32BPP_ARGB: i32 = 0x0026_200A;

pub(super) const fn rgb(hex: u32) -> u32 {
    (hex & 0x0000_FF00) | ((hex & 0x0000_00FF) << 16) | ((hex & 0x00FF_0000) >> 16)
}
pub(super) const fn argb(a: u8, hex: u32) -> u32 {
    ((a as u32) << 24) | (hex & 0x00FF_FFFF)
}

pub(super) fn ensure_gdiplus() {
    static TOKEN: OnceLock<usize> = OnceLock::new();
    TOKEN.get_or_init(|| unsafe {
        let mut token: usize = 0;
        let input = GdiplusStartupInput {
            GdiplusVersion: 1,
            DebugEventCallback: 0,
            SuppressBackgroundThread: 0,
            SuppressExternalCodecs: 0,
        };
        let _ = GdiplusStartup(&mut token, &input, null_mut());
        token
    });
}

#[derive(Clone, Copy)]
pub(super) struct Palette {
    pub surface_hex: u32,
    pub side_hex: u32,
    pub card_hex: u32,
    pub input_hex: u32,
    pub ink_hex: u32,
    pub muted_hex: u32,
    pub line_hex: u32,
    pub line_soft_hex: u32,
    pub rose_hex: u32,
    pub rose_hover_hex: u32,
    pub rose_down_hex: u32,
    pub on_rose_hex: u32,
    pub tint_hex: u32,
    pub tint_border_hex: u32,
    pub button_hex: u32,
    pub button_hover_hex: u32,
    pub button_down_hex: u32,
    pub scroll_hex: u32,
    pub scroll_hover_hex: u32,
    pub green_hex: u32,
    pub error_hex: u32,
    pub code_bg_hex: u32,

    pub surface: u32,
    pub side: u32,
    pub card: u32,
    pub input: u32,
    pub ink: u32,
    pub second: u32,
    pub line: u32,
}

impl Palette {
    pub fn new(dark: bool) -> Self {
        if dark {
            let surface_hex = 0x16161A;
            let side_hex = 0x121216;
            let card_hex = 0x1C1C23;
            let input_hex = 0x1E1E26;
            let ink_hex = 0xF2F1F5;
            let second_hex = 0xA7A6B4;
            let line_hex = 0x2B2B36;
            Self {
                surface_hex,
                side_hex,
                card_hex,
                input_hex,
                ink_hex,
                muted_hex: 0x7E7D8C,
                line_hex,
                line_soft_hex: 0x22222B,
                rose_hex: 0xEB7FA4,
                rose_hover_hex: 0xF393B4,
                rose_down_hex: 0xD6688E,
                on_rose_hex: 0x1E0B14,
                tint_hex: 0x34202B,
                tint_border_hex: 0x4D2F3F,
                button_hex: 0x262631,
                button_hover_hex: 0x31313F,
                button_down_hex: 0x3C3C4C,
                scroll_hex: 0x424252,
                scroll_hover_hex: 0x5C5C70,
                green_hex: 0x5DD39E,
                error_hex: 0xF08A7B,
                code_bg_hex: 0x111116,
                surface: rgb(surface_hex),
                side: rgb(side_hex),
                card: rgb(card_hex),
                input: rgb(input_hex),
                ink: rgb(ink_hex),
                second: rgb(second_hex),
                line: rgb(line_hex),
            }
        } else {
            let surface_hex = 0xFAF9F7;
            let side_hex = 0xF2F0EC;
            let card_hex = 0xFFFFFF;
            let input_hex = 0xFFFFFF;
            let ink_hex = 0x1E1D24;
            let second_hex = 0x5A5866;
            let line_hex = 0xE2DFD9;
            Self {
                surface_hex,
                side_hex,
                card_hex,
                input_hex,
                ink_hex,
                muted_hex: 0x7A7786,
                line_hex,
                line_soft_hex: 0xECE9E4,
                rose_hex: 0xC93B6B,
                rose_hover_hex: 0xB5315E,
                rose_down_hex: 0x9E2750,
                on_rose_hex: 0xFFFFFF,
                tint_hex: 0xFBEAF0,
                tint_border_hex: 0xF0CEDB,
                button_hex: 0xEFECE8,
                button_hover_hex: 0xE5E1DB,
                button_down_hex: 0xDBD6CE,
                scroll_hex: 0xC9C5BD,
                scroll_hover_hex: 0xAAA59B,
                green_hex: 0x1E7F54,
                error_hex: 0xB83227,
                code_bg_hex: 0xF3F1ED,
                surface: rgb(surface_hex),
                side: rgb(side_hex),
                card: rgb(card_hex),
                input: rgb(input_hex),
                ink: rgb(ink_hex),
                second: rgb(second_hex),
                line: rgb(line_hex),
            }
        }
    }
}

#[derive(Clone, PartialEq)]
pub(super) enum Skin {
    Brand,
    Status(bool),
    Title,
    Text(Tone),
    Bubble(std::rc::Rc<transcript::Message>),
    StatusText,
    Tree(crate::ui::TreeRole),
    Section(bool),
    Button {
        primary: bool,
    },
    ComposerAction {
        icon: u16,
        active: bool,
    },
    SendBtn {
        stop: bool,
    },
    CloseBtn,
    AttachChip {
        preview: Option<Arc<Thumbnail>>,
    },
    RemoveFile,
    PhotoPreview(Arc<Thumbnail>),
    JumpLatest(bool),
    ChatProgress,
    Greeting,
    Nav {
        chosen: bool,
        icon: u16,
        compact: bool,
    },
    Toggle {
        dark: bool,
        compact: bool,
    },
    Hairline,
    Image(Arc<Thumbnail>),
    Check,
    Entry,
}

#[derive(Clone)]
pub(super) struct Art {
    pub kind: Skin,
    pub text: String,
    pub bg_hex: u32,
}

pub(super) struct Paint {
    pub p: Palette,
    pub styles: HashMap<usize, Art>,
    pub dpi: i32,
    pub fonts: [HFONT; 7],
    pub fill: HBRUSH,
    pub paper: HBRUSH,
    pub rail: HBRUSH,
    pub card: HBRUSH,
    pub rail_width: i32,
    pub top_chrome: i32,
    pub composer_box: Option<RECT>,
    pub composer_focused: bool,
    pub hover_edit: Option<usize>,
    pub field_boxes: Vec<(RECT, bool, usize)>,
    pub card_boxes: Vec<RECT>,
    pub hovered: Option<usize>,
    pub focused_edit: Option<usize>,
    pub scroll_hover: bool,
}

impl Paint {
    pub fn new(dpi: i32, dark: bool) -> Self {
        ensure_gdiplus();
        SIZES.with(|c| c.borrow_mut().clear());
        transcript::reset();
        let p = Palette::new(dark);
        let specs: [(i32, i32, &str); 7] = [
            (15, 400, "Microsoft YaHei UI"), // 0 body / bubbles / composer
            (13, 400, "Microsoft YaHei UI"), // 1 muted / chips / secondary buttons
            (16, 600, "Microsoft YaHei UI"), // 2 headings / brand
            (20, 600, "Microsoft YaHei UI"), // 3 page title
            (15, 400, "Segoe MDL2 Assets"),  // 4 icons
            (14, 600, "Microsoft YaHei UI"), // 5 primary buttons / active nav
            (13, 400, "Consolas"),           // 6 code blocks
        ];
        let fonts = specs.map(|(size, weight, face)| unsafe {
            CreateFontW(
                -scale(size, dpi),
                0,
                0,
                0,
                weight,
                0,
                0,
                0,
                1,
                0,
                0,
                5,
                0,
                w(face).as_ptr(),
            )
        });
        unsafe {
            Self {
                p,
                styles: HashMap::new(),
                dpi,
                fonts,
                fill: CreateSolidBrush(p.surface),
                paper: CreateSolidBrush(p.input),
                rail: CreateSolidBrush(p.side),
                card: CreateSolidBrush(p.card),
                rail_width: 0,
                top_chrome: 0,
                composer_box: None,
                composer_focused: false,
                hover_edit: None,
                field_boxes: vec![],
                card_boxes: vec![],
                hovered: None,
                focused_edit: None,
                scroll_hover: false,
            }
        }
    }
}

impl Drop for Paint {
    fn drop(&mut self) {
        unsafe {
            for f in self.fonts {
                DeleteObject(f);
            }
            for b in [self.fill, self.paper, self.rail, self.card] {
                DeleteObject(b);
            }
        }
    }
}

pub(super) fn inset(r: RECT, x: i32, y: i32) -> RECT {
    RECT {
        left: r.left + x,
        top: r.top + y,
        right: (r.right - x).max(r.left + x),
        bottom: (r.bottom - y).max(r.top + y),
    }
}

pub(super) unsafe fn solid(dc: HDC, rect: RECT, c: u32) {
    let brush = CreateSolidBrush(c);
    FillRect(dc, &rect, brush);
    DeleteObject(brush);
}

unsafe fn with_gp<R>(dc: HDC, f: impl FnOnce(*mut GpGraphics) -> R) -> R {
    let mut g: *mut GpGraphics = null_mut();
    GdipCreateFromHDC(dc, &mut g);
    if !g.is_null() {
        GdipSetSmoothingMode(g, SmoothingModeAntiAlias8x8);
        GdipSetPixelOffsetMode(g, PixelOffsetModeHalf);
        GdipSetInterpolationMode(g, InterpolationModeHighQualityBicubic);
    }
    let out = f(g);
    if !g.is_null() {
        GdipDeleteGraphics(g);
    }
    out
}

unsafe fn round_path(r: RECT, radius: f32) -> *mut GpPath {
    let mut path: *mut GpPath = null_mut();
    if GdipCreatePath(FillModeAlternate, &mut path) != 0 || path.is_null() {
        return null_mut();
    }
    let x = r.left as f32;
    let y = r.top as f32;
    let w = (r.right - r.left).max(1) as f32;
    let h = (r.bottom - r.top).max(1) as f32;
    let d = (radius * 2.0).min(w).min(h).max(1.0);
    GdipAddPathArc(path, x, y, d, d, 180.0, 90.0);
    GdipAddPathArc(path, x + w - d, y, d, d, 270.0, 90.0);
    GdipAddPathArc(path, x + w - d, y + h - d, d, d, 0.0, 90.0);
    GdipAddPathArc(path, x, y + h - d, d, d, 90.0, 90.0);
    GdipClosePathFigure(path);
    path
}

pub(super) unsafe fn fill_round_rect(dc: HDC, r: RECT, radius: i32, color: u32) {
    if r.right <= r.left || r.bottom <= r.top {
        return;
    }
    with_gp(dc, |g| {
        if g.is_null() {
            return;
        }
        let path = round_path(r, radius as f32);
        let mut brush: *mut GpSolidFill = null_mut();
        GdipCreateSolidFill(color, &mut brush);
        if !path.is_null() && !brush.is_null() {
            GdipFillPath(g, brush.cast::<GpBrush>(), path);
        }
        if !brush.is_null() {
            GdipDeleteBrush(brush.cast::<GpBrush>());
        }
        if !path.is_null() {
            GdipDeletePath(path);
        }
    });
}

pub(super) unsafe fn round_rect_card(
    dc: HDC,
    r: RECT,
    radius: i32,
    fill_argb: u32,
    border_argb: Option<u32>,
    border_w: f32,
) {
    if r.right <= r.left || r.bottom <= r.top {
        return;
    }
    with_gp(dc, |g| {
        if g.is_null() {
            return;
        }
        let path = round_path(r, radius as f32);
        if path.is_null() {
            return;
        }
        let mut brush: *mut GpSolidFill = null_mut();
        GdipCreateSolidFill(fill_argb, &mut brush);
        if !brush.is_null() {
            GdipFillPath(g, brush.cast::<GpBrush>(), path);
            GdipDeleteBrush(brush.cast::<GpBrush>());
        }
        if let Some(bc) = border_argb {
            let mut pen: *mut GpPen = null_mut();
            GdipCreatePen1(bc, border_w, UnitPixel, &mut pen);
            if !pen.is_null() {
                GdipDrawPath(g, pen, path);
                GdipDeletePen(pen);
            }
        }
        GdipDeletePath(path);
    });
}

pub(super) unsafe fn stroke_round_rect(
    dc: HDC,
    r: RECT,
    radius: i32,
    border_w: f32,
    border_argb: u32,
) {
    if r.right <= r.left || r.bottom <= r.top {
        return;
    }
    with_gp(dc, |g| {
        if g.is_null() {
            return;
        }
        let path = round_path(r, radius as f32);
        let mut pen: *mut GpPen = null_mut();
        GdipCreatePen1(border_argb, border_w, UnitPixel, &mut pen);
        if !path.is_null() && !pen.is_null() {
            GdipDrawPath(g, pen, path);
        }
        if !pen.is_null() {
            GdipDeletePen(pen);
        }
        if !path.is_null() {
            GdipDeletePath(path);
        }
    });
}

unsafe fn fill_circle(dc: HDC, cx: f32, cy: f32, diam: f32, color: u32) {
    with_gp(dc, |g| {
        if g.is_null() {
            return;
        }
        let mut brush: *mut GpSolidFill = null_mut();
        GdipCreateSolidFill(color, &mut brush);
        if !brush.is_null() {
            GdipFillEllipse(
                g,
                brush.cast::<GpBrush>(),
                cx - diam / 2.0,
                cy - diam / 2.0,
                diam,
                diam,
            );
            GdipDeleteBrush(brush.cast::<GpBrush>());
        }
    });
}

fn contain(box_: RECT, width: i32, height: i32) -> RECT {
    let room_x = (box_.right - box_.left).max(1);
    let room_y = (box_.bottom - box_.top).max(1);
    let scale = (room_x as f64 / width.max(1) as f64).min(room_y as f64 / height.max(1) as f64);
    let w = ((width as f64 * scale).round() as i32).clamp(1, room_x);
    let h = ((height as f64 * scale).round() as i32).clamp(1, room_y);
    let left = box_.left + (room_x - w) / 2;
    let top = box_.top + (room_y - h) / 2;
    RECT {
        left,
        top,
        right: left + w,
        bottom: top + h,
    }
}

#[test]
fn attachment_thumbs_center_and_keep_ratio_even_for_thin_images() {
    let bounds = RECT {
        left: 6,
        top: 4,
        right: 34,
        bottom: 32,
    };
    for (w, h, expected) in [
        (176, 88, (28, 14)),
        (64, 192, (9, 28)),
        (110, 110, (28, 28)),
        (160, 120, (28, 21)),
        (1, 4096, (1, 28)),
    ] {
        let r = contain(bounds, w, h);
        assert_eq!((r.right - r.left, r.bottom - r.top), expected);
        assert!((r.left + r.right - 40).abs() <= 1 && (r.top + r.bottom - 36).abs() <= 1);
    }
}

unsafe fn draw_image(dc: HDC, r: RECT, img: &Thumbnail, radius: i32) {
    if img.width <= 0 || img.height <= 0 || r.right <= r.left || r.bottom <= r.top {
        return;
    }
    let expected = (img.width as usize)
        .saturating_mul(img.height as usize)
        .saturating_mul(4);
    if img.bgra.len() < expected {
        return;
    }
    let radius = radius.min((r.right - r.left).min(r.bottom - r.top) / 2);
    {
        let mut bmp: *mut GpBitmap = null_mut();
        let stride = img.width * 4;
        if GdipCreateBitmapFromScan0(
            img.width,
            img.height,
            stride,
            PIXEL_FORMAT_32BPP_ARGB,
            img.bgra.as_ptr(),
            &mut bmp,
        ) == 0
            && !bmp.is_null()
        {
            let drawn = with_gp(dc, |g| {
                if !g.is_null() {
                    // A border alone leaves four square pixels beyond the
                    // stroke on opaque images. Clip only this drawing context.
                    let clip = round_path(r, radius as f32);
                    if !clip.is_null() {
                        GdipSetClipPath(g, clip, CombineModeIntersect);
                        GdipDeletePath(clip);
                    }
                    return GdipDrawImageRectI(
                        g,
                        bmp.cast(),
                        r.left,
                        r.top,
                        r.right - r.left,
                        r.bottom - r.top,
                    ) == 0;
                }
                false
            });
            GdipDisposeImage(bmp.cast());
            if drawn {
                return;
            }
        }
    }
    let mut bi: BITMAPINFO = zeroed();
    bi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
    bi.bmiHeader.biPlanes = 1;
    bi.bmiHeader.biBitCount = 32;
    bi.bmiHeader.biWidth = img.width;
    bi.bmiHeader.biHeight = -img.height;
    bi.bmiHeader.biCompression = BI_RGB;
    SetStretchBltMode(dc, HALFTONE);
    StretchDIBits(
        dc,
        r.left,
        r.top,
        r.right - r.left,
        r.bottom - r.top,
        0,
        0,
        img.width,
        img.height,
        img.bgra.as_ptr().cast(),
        &bi,
        DIB_RGB_COLORS,
        SRCCOPY,
    );
}

pub(super) unsafe fn draw_slim_scrollbar(
    dc: HDC,
    track: RECT,
    total: i32,
    page: i32,
    pos: i32,
    thumb_hex: u32,
    dpi: i32,
) {
    if total <= page || page <= 0 || track.bottom <= track.top {
        return;
    }
    let th = (track.bottom - track.top).max(1);
    let thumb_h = ((th as i64 * page as i64) / total as i64)
        .clamp(scale(26, dpi).min(th) as i64, th as i64) as i32;
    let max_pos = (total - page).max(1);
    let travel = (th - thumb_h).max(0);
    let top = track.top + ((travel as i64 * pos.clamp(0, max_pos) as i64) / max_pos as i64) as i32;
    let w = (track.right - track.left).clamp(scale(4, dpi), scale(6, dpi));
    let r = RECT {
        left: track.right - w - scale(2, dpi),
        right: track.right - scale(2, dpi),
        top,
        bottom: top + thumb_h,
    };
    fill_round_rect(dc, r, w / 2, argb(235, thumb_hex));
}

const WRAP: u32 = DT_WORDBREAK | DT_NOPREFIX | DT_EDITCONTROL;
const ONE: u32 = DT_SINGLELINE | DT_NOPREFIX | DT_VCENTER | DT_END_ELLIPSIS;

unsafe fn print(dc: HDC, font: HFONT, color: u32, mut r: RECT, s: &str, align: u32) {
    SelectObject(dc, font);
    SetTextColor(dc, color);
    SetBkMode(dc, TRANSPARENT as i32);
    DrawTextW(dc, w(s).as_ptr(), -1, &mut r, align);
}

pub(super) unsafe fn measure(
    dc: HDC,
    font: HFONT,
    width: i32,
    text: &str,
    wrap: bool,
) -> (i32, i32) {
    let key = SIZES.with(|c| {
        c.borrow()
            .hasher()
            .hash_one((font as usize, wrap, if wrap { width } else { 0 }, text))
    });
    if let Some(size) = SIZES.with(|c| c.borrow().get(&key).copied()) {
        return size;
    }
    let mut r = RECT {
        left: 0,
        top: 0,
        right: width.max(1),
        bottom: 0,
    };
    let save = SelectObject(dc, font);
    DrawTextW(
        dc,
        w(text).as_ptr(),
        -1,
        &mut r,
        DT_CALCRECT | if wrap { WRAP } else { ONE & !DT_END_ELLIPSIS },
    );
    SelectObject(dc, save);
    let value = (r.right, r.bottom);
    SIZES.with(|c| {
        let mut sizes = c.borrow_mut();
        if sizes.len() >= 1024 {
            sizes.clear();
        }
        sizes.insert(key, value);
    });
    value
}

// Preserve the disambiguating suffix of numbered photos on narrow windows.
// The full filename remains in the window text for accessibility.
fn photo_caption(name: &str, fits: impl Fn(&str) -> bool) -> String {
    use unicode_segmentation::UnicodeSegmentation;
    if fits(name) {
        return name.to_owned();
    }
    let stem = name
        .rsplit_once('.')
        .filter(|(s, _)| !s.is_empty())
        .map_or(name, |(s, _)| s);
    let mut best = String::new();
    for (i, _) in stem.grapheme_indices(true).rev() {
        let candidate = if i == 0 {
            stem.to_owned()
        } else {
            format!("…{}", &stem[i..])
        };
        if !fits(&candidate) {
            break;
        }
        best = candidate;
    }
    if best.is_empty() {
        stem.graphemes(true).next_back().unwrap_or("").to_owned()
    } else {
        best
    }
}

#[test]
fn narrow_photo_caption_shows_the_distinguishing_suffix() {
    use unicode_segmentation::UnicodeSegmentation;
    let fits = |s: &str| s.graphemes(true).count() <= 4;
    assert_eq!(photo_caption("第一组长名字第三张.png", fits), "…第三张");
    assert_eq!(photo_caption("第一组长名字第四张.png", fits), "…第四张");
    assert_eq!(photo_caption("第一组长名字第四👩‍💻.png", fits), "…第四👩‍💻");
    assert_eq!(photo_caption("a.png", |_| true), "a.png");
}

pub(super) fn tone_font(t: Tone) -> usize {
    match t {
        Tone::Heading => 2,
        Tone::Muted => 1,
        _ => 0,
    }
}

pub(super) unsafe fn draw(info: &DRAWITEMSTRUCT) -> isize {
    PAINT.with(|cell| {
        let g = cell.borrow();
        let hwnd_key = info.hwndItem as usize;
        let Some(Art { kind, text, bg_hex }) = g.styles.get(&hwnd_key) else {
            return 0;
        };
        let p = g.p;
        let d = |n| scale(n, g.dpi);
        let f = g.fonts;
        let out_dc = info.hDC;
        let full = info.rcItem;
        let w = (full.right - full.left).max(1);
        let h = (full.bottom - full.top).max(1);
        let r = RECT {
            left: 0,
            top: 0,
            right: w,
            bottom: h,
        };
        let down = info.itemState & ODS_SELECTED != 0;
        let disabled = info.itemState & 0x0004 != 0; // ODS_DISABLED
        let hover = g.hovered == Some(hwnd_key) && !disabled;
        let focused = info.itemState & ODS_FOCUS != 0 && info.itemState & ODS_NOFOCUSRECT == 0;

        // A long reply can be many screens high. Allocate just its visible
        // band instead of an entire transcript-sized bitmap on every tick.
        let mut band = RECT {
            top: 0,
            bottom: h,
            ..r
        };
        if matches!(kind, Skin::Bubble(_)) {
            let mut clip = zeroed();
            if GetClipBox(out_dc, &mut clip) > NULLREGION {
                band.top = (clip.top - full.top).clamp(0, h);
                band.bottom = (clip.bottom - full.top).clamp(0, h);
            }
        }
        let paint_h = band.bottom - band.top;
        if paint_h < 1 {
            return 1;
        }
        let mem = CreateCompatibleDC(out_dc);
        let bmp = CreateCompatibleBitmap(out_dc, w, paint_h);
        let old_bmp = if !mem.is_null() && !bmp.is_null() {
            SelectObject(mem, bmp)
        } else {
            null_mut()
        };
        let dc = if !mem.is_null() && !bmp.is_null() {
            mem
        } else {
            out_dc
        };

        let shift = if dc == out_dc { 0 } else { band.top };
        let offset = |mut rect: RECT| {
            rect.top -= shift;
            rect.bottom -= shift;
            rect
        };
        solid(dc, offset(band), rgb(*bg_hex));

        match kind {
            Skin::Brand => {
                if w > d(110) {
                    let side = d(28);
                    let top = (h - side) / 2;
                    let emblem = RECT {
                        left: d(4),
                        right: d(4) + side,
                        top,
                        bottom: top + side,
                    };
                    fill_round_rect(dc, emblem, d(8), argb(255, p.rose_hex));
                    print(dc, f[5], rgb(p.on_rose_hex), emblem, "M", ONE | DT_CENTER);
                    print(dc, f[2], p.ink, RECT { left: d(40), ..r }, text, ONE);
                } else {
                    let side = d(24).min(h - d(4));
                    let top = (h - side) / 2;
                    let emblem = RECT {
                        left: d(2),
                        right: d(2) + side,
                        top,
                        bottom: top + side,
                    };
                    fill_round_rect(dc, emblem, d(7), argb(255, p.rose_hex));
                    print(dc, f[5], rgb(p.on_rose_hex), emblem, "M", ONE | DT_CENTER);
                    if w > d(62) {
                        print(dc, f[5], p.ink, RECT { left: d(32), ..r }, "Mea", ONE);
                    }
                }
            }
            Skin::Title => print(dc, f[3], p.ink, r, text, ONE),
            Skin::Nav {
                chosen,
                icon,
                compact,
            } => {
                if *chosen {
                    round_rect_card(
                        dc,
                        inset(r, 0, d(1)),
                        d(9),
                        argb(255, p.tint_hex),
                        Some(argb(120, p.tint_border_hex)),
                        1.0,
                    );
                } else if down {
                    fill_round_rect(dc, inset(r, 0, d(1)), d(9), argb(255, p.button_down_hex));
                } else if hover {
                    fill_round_rect(dc, inset(r, 0, d(1)), d(9), argb(255, p.button_hex));
                }
                let fg = if *chosen { rgb(p.rose_hex) } else { p.ink };
                let ic = if *chosen { rgb(p.rose_hex) } else { p.second };
                if *compact {
                    print(
                        dc,
                        if *chosen { f[5] } else { f[1] },
                        fg,
                        inset(r, d(3), 0),
                        text,
                        ONE | DT_CENTER,
                    );
                } else {
                    print(
                        dc,
                        f[4],
                        ic,
                        RECT {
                            left: d(12),
                            right: d(34),
                            ..r
                        },
                        &String::from_utf16_lossy(&[*icon]),
                        ONE | DT_CENTER,
                    );
                    print(
                        dc,
                        if *chosen { f[5] } else { f[0] },
                        fg,
                        RECT {
                            left: d(42),
                            right: w - d(6),
                            ..r
                        },
                        text,
                        ONE,
                    );
                }
            }
            Skin::Status(ok) => {
                let color_hex = if *ok { p.green_hex } else { p.error_hex };
                let label = if *ok { "已连接" } else { "未连接" };
                let cy = h as f32 / 2.0;
                if w > d(68) {
                    fill_circle(dc, d(12) as f32, cy, d(7) as f32, argb(255, color_hex));
                    print(dc, f[1], p.second, RECT { left: d(22), ..r }, label, ONE);
                } else {
                    fill_circle(dc, (w as f32) / 2.0, cy, d(8) as f32, argb(255, color_hex));
                }
            }
            Skin::Toggle { dark, compact } => {
                if down {
                    fill_round_rect(dc, inset(r, 0, d(1)), d(8), argb(255, p.button_down_hex));
                } else if hover {
                    fill_round_rect(dc, inset(r, 0, d(1)), d(8), argb(255, p.button_hex));
                }
                let icon = if *dark { "\u{E706}" } else { "\u{E708}" };
                if *compact {
                    print(dc, f[4], p.ink, r, icon, ONE | DT_CENTER);
                } else {
                    print(
                        dc,
                        f[4],
                        p.second,
                        RECT {
                            left: d(12),
                            right: d(34),
                            ..r
                        },
                        icon,
                        ONE | DT_CENTER,
                    );
                    print(dc, f[1], p.ink, RECT { left: d(40), ..r }, text, ONE);
                }
            }
            Skin::Hairline => solid(dc, r, p.line),
            Skin::StatusText => print(dc, f[1], p.second, r, text, WRAP | DT_RIGHT),
            Skin::Tree(role) => {
                use crate::ui::TreeRole::*;
                let active = matches!(role, Model(true) | Automatic(true));
                if active || hover || down {
                    let bg = if down {
                        p.button_down_hex
                    } else if active {
                        p.tint_hex
                    } else {
                        p.button_hover_hex
                    };
                    fill_round_rect(dc, r, d(8), argb(255, bg));
                }
                let mark = RECT { right: d(28), ..r };
                if let Model(false) | Automatic(false) = role {
                    fill_circle(
                        dc,
                        d(14) as f32,
                        h as f32 / 2.0,
                        d(5) as f32,
                        argb(170, p.rose_hex),
                    );
                } else {
                    let icon = match role {
                        Provider(true) => "\u{E70D}",
                        Provider(false) => "\u{E76C}",
                        _ => "\u{E73E}",
                    };
                    print(dc, f[4], rgb(p.rose_hex), mark, icon, ONE | DT_CENTER);
                }
                let font = if matches!(role, Provider(_)) {
                    f[5]
                } else {
                    f[0]
                };
                let body = RECT {
                    left: d(28),
                    right: r.right - d(4),
                    top: d(4),
                    ..r
                };
                print(dc, font, p.ink, body, text, WRAP);
            }
            Skin::Section(active) => {
                let bg = if *active {
                    p.tint_hex
                } else if down {
                    p.button_down_hex
                } else if hover {
                    p.button_hover_hex
                } else {
                    p.button_hex
                };
                fill_round_rect(dc, inset(r, 0, d(1)), d(9), argb(255, bg));
                print(
                    dc,
                    if *active { f[5] } else { f[1] },
                    if *active { rgb(p.rose_hex) } else { p.ink },
                    inset(r, d(7), 0),
                    text,
                    ONE | DT_CENTER,
                );
            }
            Skin::Check => {
                let checked =
                    SendMessageW(info.hwndItem, BM_GETCHECK, 0, 0) == BST_CHECKED as isize;
                let sz = d(17);
                let mark = RECT {
                    left: d(2),
                    top: (h - sz) / 2,
                    right: d(2) + sz,
                    bottom: (h + sz) / 2,
                };
                let fill = if disabled {
                    p.button_hex
                } else if checked && hover {
                    p.rose_hover_hex
                } else if checked {
                    p.rose_hex
                } else if hover {
                    p.button_hover_hex
                } else {
                    p.input_hex
                };
                round_rect_card(
                    dc,
                    mark,
                    d(6),
                    argb(255, fill),
                    Some(argb(
                        230,
                        if checked || hover {
                            p.rose_hex
                        } else {
                            p.muted_hex
                        },
                    )),
                    1.0,
                );
                if checked {
                    print(
                        dc,
                        f[4],
                        rgb(p.on_rose_hex),
                        RECT {
                            top: 0,
                            bottom: h,
                            ..mark
                        },
                        "\u{E73E}",
                        ONE | DT_CENTER,
                    );
                }
                let txt = RECT {
                    left: d(29),
                    right: w - d(3),
                    ..r
                };
                let th = measure(dc, f[0], (txt.right - txt.left).max(1), text, true).1;
                print(
                    dc,
                    f[0],
                    if disabled { p.second } else { p.ink },
                    RECT {
                        top: ((h - th) / 2).max(0),
                        ..txt
                    },
                    text,
                    WRAP,
                );
            }
            Skin::Bubble(layout) => {
                let (fill, line) = if layout.user {
                    (p.tint_hex, p.tint_border_hex)
                } else {
                    (p.card_hex, p.line_hex)
                };
                let body = offset(layout.body());
                round_rect_card(dc, body, d(15), argb(255, fill), Some(argb(255, line)), 1.0);
                if !layout.user && body.bottom - body.top >= d(34) {
                    let accent = RECT {
                        left: body.left + d(2),
                        right: body.left + d(5),
                        top: body.top + d(12),
                        bottom: body.bottom - d(12),
                    };
                    fill_round_rect(dc, accent, d(2), argb(190, p.rose_hex));
                }
                layout.draw_text(dc, &g, offset(layout.content()), text, None);
                let (hot, pressed, done) = bubble::copy_state(info.hwndItem);
                if hover || hot || pressed || done.is_some() {
                    let copy = offset(layout.copy_area());
                    if hot || pressed {
                        fill_round_rect(
                            dc,
                            copy,
                            d(9),
                            argb(
                                255,
                                if pressed {
                                    p.button_down_hex
                                } else {
                                    p.button_hex
                                },
                            ),
                        );
                    }
                    let (ch, colour) = match done {
                        Some(true) => ("\u{E73E}", rgb(p.green_hex)),
                        Some(false) => ("\u{E7BA}", rgb(p.error_hex)),
                        None => ("\u{E8C8}", if hot { p.ink } else { p.second }),
                    };
                    print(dc, f[4], colour, copy, ch, ONE | DT_CENTER);
                }
            }
            Skin::Text(t) => {
                let col = match t {
                    Tone::Warning => rgb(p.error_hex),
                    Tone::Muted => p.second,
                    Tone::Progress => rgb(p.rose_hex),
                    _ => p.ink,
                };
                print(dc, f[tone_font(*t)], col, r, text, WRAP);
            }
            Skin::Button { primary } => {
                let (bg, fg, border) = if disabled {
                    (p.button_hex, p.muted_hex, None)
                } else if *primary {
                    let bg = if down {
                        p.rose_down_hex
                    } else if hover {
                        p.rose_hover_hex
                    } else {
                        p.rose_hex
                    };
                    (bg, p.on_rose_hex, None)
                } else {
                    let bg = if down {
                        p.button_down_hex
                    } else if hover {
                        p.button_hover_hex
                    } else {
                        p.button_hex
                    };
                    (bg, p.ink_hex, Some(argb(200, p.line_hex)))
                };
                round_rect_card(dc, inset(r, 0, d(1)), d(9), argb(255, bg), border, 1.0);
                print(
                    dc,
                    if *primary { f[5] } else { f[1] },
                    rgb(fg),
                    inset(r, d(6), 0),
                    text,
                    ONE | DT_CENTER,
                );
            }
            Skin::Greeting => {
                let mark = if h >= d(95) { d(36) } else { 0 };
                if mark > 0 {
                    let center = w / 2;
                    let badge = RECT {
                        left: center - mark / 2,
                        top: 0,
                        right: center + mark / 2,
                        bottom: mark,
                    };
                    fill_round_rect(dc, badge, d(12), argb(255, p.tint_hex));
                    print(dc, f[3], rgb(p.rose_hex), badge, "M", ONE | DT_CENTER);
                }
                let top = if mark == 0 { 0 } else { mark + d(10) };
                print(
                    dc,
                    f[2],
                    p.ink,
                    RECT {
                        top,
                        bottom: top + d(26),
                        ..r
                    },
                    text,
                    ONE | DT_CENTER,
                );
                if h - top >= d(48) {
                    print(
                        dc,
                        f[1],
                        p.second,
                        RECT {
                            top: top + d(28),
                            bottom: top + d(49),
                            ..r
                        },
                        "Enter 发送     Shift + Enter 换行",
                        ONE | DT_CENTER,
                    );
                }
            }
            Skin::ChatProgress => {
                let pill = inset(r, 0, d(3));
                round_rect_card(
                    dc,
                    pill,
                    d(9),
                    argb(255, p.tint_hex),
                    Some(argb(220, p.tint_border_hex)),
                    1.0,
                );
                if w < d(70) {
                    print(dc, f[1], rgb(p.rose_hex), pill, "···", ONE | DT_CENTER);
                } else {
                    let dot = d(6);
                    let dy = (pill.top + pill.bottom - dot) / 2;
                    let dot_r = RECT {
                        left: pill.left + d(9),
                        right: pill.left + d(9) + dot,
                        top: dy,
                        bottom: dy + dot,
                    };
                    fill_round_rect(dc, dot_r, dot / 2, argb(255, p.rose_hex));
                    let label_r = RECT {
                        left: dot_r.right + d(5),
                        right: pill.right - d(6),
                        ..pill
                    };
                    print(dc, f[1], rgb(p.rose_hex), label_r, text, ONE);
                }
            }
            Skin::ComposerAction { icon, active } => {
                if down {
                    fill_round_rect(dc, r, d(8), argb(255, p.button_down_hex));
                } else if hover {
                    fill_round_rect(
                        dc,
                        r,
                        d(8),
                        argb(
                            255,
                            if *active {
                                p.tint_border_hex
                            } else {
                                p.button_hex
                            },
                        ),
                    );
                } else if *active {
                    round_rect_card(
                        dc,
                        inset(r, 0, d(1)),
                        d(8),
                        argb(255, p.tint_hex),
                        Some(argb(220, p.tint_border_hex)),
                        1.0,
                    );
                }
                let ic_col = if disabled {
                    rgb(p.muted_hex)
                } else if *active {
                    rgb(p.rose_hex)
                } else {
                    p.second
                };
                let fg_col = if disabled {
                    rgb(p.muted_hex)
                } else if *active {
                    rgb(p.rose_hex)
                } else {
                    p.ink
                };
                print(
                    dc,
                    f[4],
                    ic_col,
                    RECT {
                        left: if w < d(57) { 0 } else { d(8) },
                        right: if w < d(57) { w } else { d(26) },
                        ..r
                    },
                    &String::from_utf16_lossy(&[*icon]),
                    ONE | DT_CENTER,
                );
                if w >= d(57) {
                    let caption = if w < d(102) && text.starts_with("模型 ·") {
                        "模型"
                    } else if w < d(89) {
                        match text.as_str() {
                            "收起模型" => "收起",
                            "本次模型" => "本次",
                            "会话模型" => "会话",
                            "看屏·开" if w < d(70) => "看屏",
                            _ => text,
                        }
                    } else {
                        text
                    };
                    print(
                        dc,
                        f[1],
                        fg_col,
                        RECT {
                            left: d(29),
                            right: w - d(5),
                            ..r
                        },
                        caption,
                        ONE,
                    );
                }
            }
            Skin::SendBtn { stop } => {
                let bg = if disabled {
                    p.button_hex
                } else if down {
                    p.rose_down_hex
                } else if hover {
                    p.rose_hover_hex
                } else {
                    p.rose_hex
                };
                let fg = if disabled {
                    rgb(p.muted_hex)
                } else {
                    rgb(p.on_rose_hex)
                };
                fill_round_rect(dc, r, d(10), argb(255, bg));
                let glyph = if *stop { "\u{E71A}" } else { "\u{E724}" };
                let label = if *stop { "停止" } else { text };
                if w >= d(64) {
                    print(
                        dc,
                        f[4],
                        fg,
                        RECT {
                            left: d(9),
                            right: d(26),
                            ..r
                        },
                        glyph,
                        ONE | DT_CENTER,
                    );
                    print(
                        dc,
                        f[5],
                        fg,
                        RECT {
                            left: d(27),
                            right: w - d(6),
                            ..r
                        },
                        label,
                        ONE | DT_CENTER,
                    );
                } else {
                    print(dc, f[4], fg, r, glyph, ONE | DT_CENTER);
                }
            }
            Skin::CloseBtn => {
                if down {
                    fill_round_rect(dc, r, d(7), argb(255, p.button_down_hex));
                } else if hover {
                    fill_round_rect(dc, r, d(7), argb(255, p.button_hex));
                }
                print(dc, f[4], p.second, r, "\u{E8BB}", ONE | DT_CENTER);
            }
            Skin::AttachChip { preview } => {
                let bg = if down {
                    p.button_down_hex
                } else if hover {
                    p.button_hover_hex
                } else {
                    p.button_hex
                };
                round_rect_card(
                    dc,
                    RECT {
                        right: w + d(12),
                        ..r
                    },
                    d(9),
                    argb(255, bg),
                    Some(argb(255, p.line_hex)),
                    1.0,
                );
                let mut left = d(6);
                if let Some(img) = preview {
                    let sz = (h - d(8)).clamp(d(22), d(34));
                    let top = (h - sz) / 2;
                    let thumb = RECT {
                        left,
                        right: left + sz,
                        top,
                        bottom: top + sz,
                    };
                    draw_image(dc, contain(thumb, img.width, img.height), img, d(4));
                    left += sz + d(7);
                }
                let label = photo_caption(text, |s| {
                    measure(dc, f[1], w - left, s, false).0 <= w - left
                });
                print(
                    dc,
                    f[1],
                    p.ink,
                    RECT {
                        left,
                        right: w,
                        ..r
                    },
                    &label,
                    ONE,
                );
            }
            Skin::RemoveFile => {
                let bg = if down {
                    p.button_down_hex
                } else if hover {
                    p.tint_hex
                } else {
                    p.button_hex
                };
                round_rect_card(
                    dc,
                    RECT { left: -d(12), ..r },
                    d(9),
                    argb(255, bg),
                    Some(argb(255, p.line_hex)),
                    1.0,
                );
                print(
                    dc,
                    f[4],
                    if hover || down {
                        rgb(p.rose_hex)
                    } else {
                        p.second
                    },
                    r,
                    "\u{E8BB}",
                    ONE | DT_CENTER,
                );
            }
            Skin::JumpLatest(unread) => {
                let bg = if down {
                    p.button_down_hex
                } else if hover {
                    p.button_hover_hex
                } else if *unread {
                    p.tint_hex
                } else {
                    p.button_hex
                };
                round_rect_card(
                    dc,
                    r,
                    h / 2,
                    argb(255, bg),
                    Some(argb(255, p.line_hex)),
                    1.0,
                );
                let small = w < d(70);
                let colour = if *unread { rgb(p.rose_hex) } else { p.ink };
                print(
                    dc,
                    f[4],
                    colour,
                    RECT {
                        right: if small { w } else { d(36) },
                        ..r
                    },
                    "\u{E70D}",
                    ONE | DT_CENTER,
                );
                if !small {
                    print(
                        dc,
                        f[1],
                        colour,
                        RECT {
                            left: d(28),
                            right: w - d(6),
                            ..r
                        },
                        text,
                        ONE | DT_CENTER,
                    );
                }
            }
            Skin::Image(img) => {
                draw_image(dc, r, img, d(8));
                stroke_round_rect(
                    dc,
                    inset(r, 0, 0),
                    d(8),
                    1.0,
                    argb(180, if hover { p.rose_hex } else { p.line_hex }),
                );
            }
            Skin::PhotoPreview(img) => {
                // A short viewport can still show a wide picture. Keep the
                // close control outside the photo and focus its outline only.
                let room_x = d(550).min(w - d(94)).max(1);
                let room_y = d(420).min(h - d(54)).max(1);
                let x = (w - room_x) / 2;
                let y = (h - room_y - d(28)).max(0) / 2;
                let target = contain(
                    RECT {
                        left: x,
                        top: y,
                        right: x + room_x,
                        bottom: y + room_y,
                    },
                    img.width,
                    img.height,
                );
                draw_image(dc, target, img, d(12));
                let caption = RECT {
                    left: d(8),
                    top: target.bottom + d(5),
                    right: w - d(8),
                    bottom: target.bottom + d(32),
                };
                print(
                    dc,
                    f[1],
                    p.second,
                    caption,
                    "图片预览   ·   点击或按 Esc 返回",
                    ONE | DT_CENTER,
                );
                let close = RECT {
                    left: w - d(44),
                    top: d(6),
                    right: w - d(8),
                    bottom: d(42),
                };
                fill_round_rect(dc, close, d(16), argb(242, p.button_hex));
                if focused {
                    stroke_round_rect(dc, inset(close, 1, 1), d(16), 1.5, argb(215, p.rose_hex));
                }
                print(dc, f[4], p.ink, close, "\u{E8BB}", ONE | DT_CENTER);
            }
            _ => {}
        }

        if focused && !matches!(kind, Skin::PhotoPreview(_)) {
            stroke_round_rect(dc, inset(r, 1, 1), d(9), 1.5, argb(220, p.rose_hex));
        }

        if !mem.is_null() && !bmp.is_null() {
            BitBlt(
                out_dc,
                full.left,
                full.top + shift,
                w,
                paint_h,
                mem,
                0,
                0,
                SRCCOPY,
            );
            SelectObject(mem, old_bmp);
        }
        if !bmp.is_null() {
            DeleteObject(bmp);
        }
        if !mem.is_null() {
            DeleteDC(mem);
        }
        1
    })
}

/// Custom owner-painted closed face for Win32 `COMBOBOX` (`CBS_DROPDOWNLIST`),
/// eliminating classic white inner border & arrow button in dark mode while keeping
/// native combo selection and keyboard navigation intact.
pub(super) unsafe fn draw_combo(
    win: HWND,
    out_dc: HDC,
    text: &str,
    hover: bool,
    focused: bool,
    enabled: bool,
) {
    PAINT.with(|cell| {
        let g = cell.borrow();
        let p = g.p;
        let dpi = g.dpi;
        let d = |n| scale(n, dpi);
        let mut r: RECT = zeroed();
        GetClientRect(win, &mut r);
        let w = (r.right - r.left).max(1);
        let h = (r.bottom - r.top).max(1);
        let mem = CreateCompatibleDC(out_dc);
        let bmp = CreateCompatibleBitmap(out_dc, w, h);
        let old_bmp = if !mem.is_null() && !bmp.is_null() {
            SelectObject(mem, bmp)
        } else {
            null_mut()
        };
        let dc = if !mem.is_null() && !bmp.is_null() {
            mem
        } else {
            out_dc
        };

        let outer_hex = g
            .styles
            .get(&(win as usize))
            .map(|a| a.bg_hex)
            .unwrap_or(p.surface_hex);
        solid(dc, r, rgb(outer_hex));

        let fill_hex = if hover && enabled {
            p.button_hex
        } else {
            p.input_hex
        };
        let (border_argb, bw) = if focused {
            (argb(235, p.rose_hex), 1.5)
        } else if hover && enabled {
            (argb(255, p.scroll_hover_hex), 1.0)
        } else {
            (argb(255, p.line_hex), 1.0)
        };
        round_rect_card(dc, r, d(9), argb(255, fill_hex), Some(border_argb), bw);

        let chevron_w = d(30);
        let text_r = RECT {
            left: d(11),
            right: (w - chevron_w).max(d(12)),
            top: 0,
            bottom: h,
        };
        let ink = if enabled { p.ink } else { rgb(p.muted_hex) };
        print(dc, g.fonts[0], ink, text_r, text, ONE);

        let chev_r = RECT {
            left: (w - chevron_w).max(0),
            right: w - d(4),
            top: 0,
            bottom: h,
        };
        let chev_col = if enabled { p.second } else { rgb(p.muted_hex) };
        print(
            dc,
            g.fonts[4],
            chev_col,
            chev_r,
            "\u{E70D}",
            ONE | DT_CENTER,
        );

        if !mem.is_null() && !bmp.is_null() {
            BitBlt(out_dc, 0, 0, w, h, mem, 0, 0, SRCCOPY);
            SelectObject(mem, old_bmp);
            DeleteObject(bmp);
            DeleteDC(mem);
        }
    });
}
