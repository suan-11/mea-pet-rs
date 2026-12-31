//! Geometry for the transcript. Painting, pointer hit tests and the read-only
//! selection surface use the same UTF-16 ranges. The cache holds only offsets
//! and sizes, never message strings. Formatting has no actions or hyperlinks.
use super::*;
use std::{hash::BuildHasher, ops::Range, rc::Rc};
use unicode_segmentation::UnicodeSegmentation;

thread_local! {
    static CACHE: RefCell<HashMap<u64,Rc<Message>>> = RefCell::new(HashMap::new());
}

#[derive(PartialEq)]
struct Run {
    source: Range<usize>,
    x: i32,
    top: i32,
    center: i32,
    font: usize,
    width: i32,
    height: i32,
    inline: bool,
}

#[derive(PartialEq)]
pub(super) struct Message {
    pub user: bool,
    dpi: i32,
    pub width: i32,
    pub height: i32,
    pad: i32,
    inset: i32,
    action: i32,
    runs: Vec<Run>,
    code: Vec<Range<i32>>,
    clusters: Clusters,
}

pub(super) fn reset() {
    CACHE.with(|cache| cache.borrow_mut().clear());
}

// Only record where a single displayed character spans several EDIT units.
// Both wrapping and selecting must keep e.g. family emoji together.
#[derive(Default, PartialEq)]
struct Clusters(Vec<Range<usize>>);

impl Clusters {
    fn from_text(text: &str) -> Self {
        let mut clusters = Self::default();
        if text.is_ascii() {
            return clusters;
        }
        let mut i = 0;
        for part in text.graphemes(true) {
            let end = i + part.encode_utf16().count();
            if end > i + 1 && part != "\r\n" {
                clusters.0.push(i..end);
            }
            i = end;
        }
        clusters
    }
    fn inside(&self, boundary: usize) -> Option<&Range<usize>> {
        let i = self.0.partition_point(|c| c.end <= boundary);
        self.0.get(i).filter(|c| c.start < boundary)
    }
    fn split(&self, start: usize, n: usize, end: usize) -> usize {
        match self.inside(start + n) {
            None => n,
            Some(c) if c.start > start => c.start - start,
            Some(c) => c.end.min(end) - start,
        }
    }
}

// Opening markers are also common in explanations. Only suppress an
// unambiguous pair surrounding actual content, even while streaming.
fn fenced_lines(source: &str) -> Vec<usize> {
    let mut out = Vec::new();
    let mut start = None;
    let mut content = false;
    for (index, raw) in source.split("\r\n").enumerate() {
        let line = raw.trim();
        if let Some(first) = start {
            if line == "```" {
                if content {
                    out.extend([first, index]);
                }
                start = None;
            } else {
                content |= !line.is_empty();
            }
        } else if let Some(lang) = line.strip_prefix("```") {
            let lang = lang.trim();
            if lang.len() <= 32
                && lang
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_+-.#".contains(&b))
            {
                start = Some(index);
                content = false;
            }
        }
    }
    out
}

fn syntax(line: &str) -> (usize, usize) {
    // Preserve literal source in user messages and code. Only complete
    // heading and list prefixes in assistant prose affect its layout.
    let n = line.bytes().take_while(|c| *c == b'#').count();
    if (1..=6).contains(&n) && line[n..].starts_with(' ') && !line[n..].trim().is_empty() {
        return (n + 1, 2);
    }
    (0, 0)
}

fn list_prefix(line: &str) -> Option<&str> {
    let s = line.trim_start();
    let rest = if let Some(rest) = s
        .strip_prefix("- ")
        .or_else(|| s.strip_prefix("* "))
        .or_else(|| s.strip_prefix("• "))
    {
        rest
    } else {
        let (n, rest) = s.split_once(". ")?;
        if n.is_empty() || n.len() > 3 || !n.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        rest
    };
    Some(&line[..line.len() - rest.trim_start().len()])
}

fn closes(c: u16) -> bool {
    char::from_u32(c as u32).is_some_and(|c| "，。、！？；：）》」』】…％”’!?.,:;%)".contains(c))
}

fn opens(c: u16) -> bool {
    char::from_u32(c as u32).is_some_and(|c| "（《「『【“‘(".contains(c))
}
fn ascii_word(c: u16) -> bool {
    c < 128 && ((c as u8).is_ascii_alphanumeric() || c == b'_' as u16)
}

fn closing_prefix(units: &[u16]) -> &[u16] {
    let n = units.iter().take(4).take_while(|&&c| closes(c)).count();
    &units[..n]
}

fn keep_together(p: &Piece, n: usize, heading: bool) -> bool {
    (p.inline && n < 24) || (p.font == 2 && !heading && n <= 10)
}

// Wrap long inline paths between components whenever it leaves at least
// half a line of text. The source offsets and separators remain unchanged.
fn inline_cut(units: &[u16], n: usize) -> usize {
    if n >= units.len() || n < 5 {
        return n;
    }
    let min = n.div_ceil(2);
    for separators in [b"/\\".as_slice(), b"-_ ".as_slice()] {
        if let Some(i) = (min..=n)
            .rev()
            .find(|&i| units[i - 1] < 128 && separators.contains(&(units[i - 1] as u8)))
        {
            return i;
        }
    }
    n
}

fn cut(units: &[u16], n: usize, code: bool) -> usize {
    if n >= units.len() {
        return units.len();
    }
    if n == 0 {
        return 1;
    }
    let mut end = n;
    if !code {
        // Avoid leaving a word fragment or a Chinese opening bracket behind.
        if ascii_word(units[end - 1]) && ascii_word(units[end]) {
            let mut k = end;
            while k > 0 && ascii_word(units[k - 1]) {
                k -= 1;
            }
            if k > 0 && end - k <= 15 {
                end = k;
            }
        }
        while end > 1 && (closes(units[end]) || opens(units[end - 1])) {
            end -= 1;
        }
    }
    end
}

unsafe fn extent(dc: HDC, units: &[u16]) -> i32 {
    let mut size: SIZE = zeroed();
    if !units.is_empty() {
        GetTextExtentPoint32W(dc, units.as_ptr(), units.len() as i32, &mut size);
    }
    size.cx.max(0)
}

#[derive(Clone)]
struct Piece {
    range: Range<usize>,
    font: usize,
    inline: bool,
}

// A literal star (including a bullet) cannot end rich text parsing. Leave
// recursive path globs and longer punctuation runs completely untouched.
fn markup(s: &str) -> Option<(usize, usize, usize)> {
    let mut open = None;
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let ch = bytes[i];
        if !matches!(ch, b'*' | b'`') {
            i += 1;
            continue;
        }
        let start = i;
        while bytes.get(i) == Some(&ch) {
            i += 1;
        }
        let n = i - start;
        if (ch == b'`' && n != 1)
            || (ch == b'*'
                && (n != 2 || s[..start].ends_with(['/', '\\']) || s[i..].starts_with(['/', '\\'])))
        {
            continue;
        }
        if let Some((left, len)) = open {
            if len == n && start > left + len && !s[..start].ends_with(char::is_whitespace) {
                return Some((left, start, len));
            }
        } else if !s[i..].starts_with(char::is_whitespace) {
            open = Some((start, n));
        }
    }
    None
}

fn pieces(line: &str, offset: usize, rich: bool, code: bool) -> Vec<Piece> {
    if !rich || code {
        return vec![Piece {
            range: offset..offset + line.encode_utf16().count(),
            font: if code { 6 } else { 0 },
            inline: false,
        }];
    }
    let (head, font) = syntax(line);
    let mut rest = &line[head..];
    let mut at = offset + head;
    let mut result = Vec::new();
    // Bound work on generated punctuation. Keep unmatched markup literal.
    while result.len() < 48 {
        let Some((next, end, mark_len)) = markup(rest) else {
            break;
        };
        let prefix = rest[..next].encode_utf16().count();
        if prefix > 0 {
            result.push(Piece {
                range: at..at + prefix,
                font,
                inline: false,
            });
        }
        let start = at + prefix + mark_len;
        let stop = start + rest[next + mark_len..end].encode_utf16().count();
        let inline = mark_len == 1;
        result.push(Piece {
            range: start..stop,
            font: if inline { 6 } else { 2 },
            inline,
        });
        at = stop + mark_len;
        rest = &rest[end + mark_len..];
    }
    if !rest.is_empty() {
        result.push(Piece {
            range: at..at + rest.encode_utf16().count(),
            font,
            inline: false,
        });
    }
    result
}

impl Message {
    // Keep the same source character on the top line, even across many
    // consecutive soft-wrap changes during one window resize.
    pub fn mark(&self, skipped: i32) -> Option<(usize, i32)> {
        let run = self
            .runs
            .iter()
            .find(|r| self.inset + r.top + r.height > skipped)?;
        Some((run.source.start, self.inset + run.top - skipped))
    }
    pub fn line_top(&self, source: usize) -> Option<i32> {
        let i = self.runs.partition_point(|r| r.source.end <= source);
        self.runs.get(i).map(|r| self.inset + r.top)
    }
    pub fn body(&self) -> RECT {
        let left = if self.user { self.action } else { 0 };
        RECT {
            left,
            top: 0,
            right: left + self.width - self.action,
            bottom: self.height,
        }
    }
    pub fn content(&self) -> RECT {
        paint::inset(self.body(), self.pad, self.inset)
    }
    pub fn copy_area(&self) -> RECT {
        let d = |n| scale(n, self.dpi);
        let size = d(30);
        let left = if self.user { 0 } else { self.width - size };
        let top = ((self.height - size) / 2).clamp(0, d(7));
        RECT {
            left,
            top,
            right: left + size,
            bottom: top + size,
        }
    }

    pub unsafe fn arrange(
        dc: HDC,
        fonts: &[HFONT; 7],
        user: bool,
        available: i32,
        text: &str,
        dpi: i32,
    ) -> Rc<Self> {
        let key = CACHE.with(|c| c.borrow().hasher().hash_one((dpi, available, user, text)));
        if let Some(layout) = CACHE.with(|c| c.borrow().get(&key).cloned()) {
            return layout;
        }
        let d = |n| scale(n, dpi);
        let action = d(36);
        let pad = if available >= d(480) { d(15) } else { d(13) };
        let inset = d(10);
        let percent = match (available < d(480), user) {
            (true, true) => 84,
            (true, false) => 90,
            (false, true) => 76,
            (false, false) => 84,
        };
        let max_body = (available * percent / 100)
            .min(d(if user { 594 } else { 666 }))
            .min(available - action);
        let max_width = (max_body - 2 * pad - d(3)).max(d(32));
        let line_height = d(25);
        let mut runs = Vec::new();
        let mut blocks = Vec::new();
        let saved = SaveDC(dc);
        let source = crlf(text);
        let units: Vec<u16> = source.encode_utf16().collect();
        let clusters = Clusters::from_text(&source);
        let mut fences = if !user && source.contains("```") {
            fenced_lines(&source)
        } else {
            Vec::new()
        }
        .into_iter()
        .peekable();
        let mut offset = 0;
        let mut code = None;
        let mut y = 0;
        let mut width = 0;
        let mut gap = 0;
        let mut last_was_list = false;
        let mut heights = [0; 7];
        for font in [0, 2, 6] {
            SelectObject(dc, fonts[font]);
            let mut tm: TEXTMETRICW = zeroed();
            GetTextMetricsW(dc, &mut tm);
            heights[font] = tm.tmHeight.max(d(14));
        }
        let mut lines = source.split("\r\n").enumerate().peekable();
        while let Some((index, line)) = lines.next() {
            let start = offset;
            offset += line.encode_utf16().count() + 2;
            if fences.peek() == Some(&index) {
                fences.next();
                if let Some(top) = code.take() {
                    y += d(8);
                    blocks.push(top..y);
                    gap = d(10);
                } else {
                    y += if y > 0 { d(10) } else { 0 };
                    code = Some(y);
                    y += d(9);
                    gap = 0;
                }
                continue;
            }
            let mono = code.is_some();
            if line.is_empty() && !mono {
                if y > 0 && lines.peek().is_some() {
                    gap = d(11);
                }
                continue;
            }
            let heading = !user && !mono && syntax(line).0 > 0;
            let prefix = if user || mono {
                None
            } else {
                list_prefix(line)
            };
            let list = prefix.is_some();
            if y > 0 && !mono {
                y += gap.max(if heading {
                    d(12)
                } else if list || last_was_list {
                    d(6)
                } else {
                    d(3)
                });
            }
            last_was_list = list;
            gap = 0;
            let mut x = if mono { d(10) } else { 0 };
            let right = max_width - x;
            let indent = if let Some(prefix) = prefix {
                SelectObject(dc, fonts[0]);
                let end = start + prefix.encode_utf16().count();
                extent(dc, &units[start..end]).min(right / 2)
            } else {
                x
            };
            let step = if mono {
                d(21)
            } else if heading {
                d(27)
            } else {
                line_height
            };
            let parts = pieces(line, start, !user, mono);
            for (idx, part) in parts.iter().enumerate() {
                let mut at = part.range.start;
                let font = part.font;
                // Keep punctuation next to the styled phrase it encloses.
                // Measure at most the next short phrase and its closing marks.
                let measure = |p: &Piece, span: &[u16]| {
                    if span.is_empty() {
                        return 0;
                    }
                    SelectObject(dc, fonts[p.font]);
                    extent(dc, span) + if p.inline { d(8) } else { 0 }
                };
                let closing_width = |p: &Piece| measure(p, closing_prefix(&units[p.range.clone()]));
                let reserve = parts.get(idx + 1).map_or(0, |next| {
                    if !part.range.is_empty() && opens(units[part.range.end - 1]) {
                        let head = &units[next.range.clone()];
                        if keep_together(next, head.len(), heading) {
                            measure(next, head) + parts.get(idx + 2).map_or(0, closing_width)
                        } else {
                            let n = clusters.split(next.range.start, 1, next.range.end);
                            measure(next, &head[..n])
                        }
                    } else {
                        closing_width(next)
                    }
                });
                SelectObject(dc, fonts[font]);
                let border = if part.inline { d(4) } else { 0 };
                while at < part.range.end {
                    let slice = &units[at..part.range.end];
                    let mut count = 0i32;
                    let mut size: SIZE = zeroed();
                    let room = (right - x - 2 * border).max(1);
                    // The text is untrusted. A long unbroken URL must not
                    // make measurement quadratic or escape the padded column.
                    let batch = slice.len().min(512);
                    GetTextExtentExPointW(
                        dc,
                        slice.as_ptr(),
                        batch as i32,
                        room,
                        &mut count,
                        null_mut(),
                        &mut size,
                    );
                    if reserve > 0 && count as usize == slice.len() && size.cx + reserve > room {
                        let fit = count;
                        count = 0;
                        GetTextExtentExPointW(
                            dc,
                            slice.as_ptr(),
                            batch as i32,
                            (room - reserve).max(0),
                            &mut count,
                            null_mut(),
                            &mut size,
                        );
                        // A phrase wider than an empty row must wrap on its
                        // own. Do not reduce every preceding line to one glyph.
                        if count <= 0 && x <= indent {
                            count = fit;
                        }
                    }
                    if x > indent
                        && (count <= 0
                            || (keep_together(part, slice.len(), heading)
                                && (count as usize) < slice.len()))
                    {
                        y += step;
                        x = indent;
                        continue;
                    }
                    let fit = (count.max(1) as usize).min(batch);
                    let n = if part.inline {
                        inline_cut(slice, fit)
                    } else {
                        cut(slice, fit, mono)
                    };
                    let n = clusters.split(at, n, part.range.end);
                    let w = extent(dc, &slice[..n]);
                    x += border;
                    let height = heights[font];
                    runs.push(Run {
                        source: at..at + n,
                        x,
                        top: y + (step - height) / 2,
                        center: y + step / 2,
                        font,
                        width: w,
                        height,
                        inline: part.inline,
                    });
                    x += w + border;
                    width = width.max(x + if mono { d(10) } else { 0 });
                    at += n;
                    if at < part.range.end {
                        y += step;
                        x = indent;
                    }
                }
            }
            y += step;
        }
        debug_assert!(code.is_none());
        if saved != 0 {
            RestoreDC(dc, saved);
        }
        if !blocks.is_empty() {
            width = width.max(d(200).min(max_width));
        }
        let width = (width + 2 * pad + d(3)).clamp(d(48), max_body.max(d(48))) + action;
        let height = y.max(line_height) + 2 * inset;
        let out = Rc::new(Self {
            user,
            dpi,
            width,
            height,
            pad,
            inset,
            action,
            runs,
            code: blocks,
            clusters,
        });
        if units.len() <= 16384 {
            CACHE.with(|cache| {
                let mut c = cache.borrow_mut();
                if c.len() >= 384 {
                    c.clear();
                }
                c.insert(key, out.clone());
            });
        }
        out
    }

    fn nearest(&self, x: i32, y: i32) -> Option<&Run> {
        self.runs.iter().min_by_key(|r| {
            // All fonts sharing one row must have the same vertical score.
            let dy = r.center.abs_diff(y);
            let dx = (r.x - x).max(0).max(x - r.x - r.width);
            (dy, dx)
        })
    }

    // A position between two adjacent runs can be either side of a hidden
    // delimiter. Prefer the inner boundary for the selected direction.
    // Internal delimiters, source line breaks and full-copy stay untouched.
    pub fn selection(&self, anchor: usize, end: usize) -> (usize, usize) {
        if anchor == end {
            return (anchor, end);
        }
        let (mut lo, mut hi) = (anchor.min(end), anchor.max(end));
        let i = self.runs.partition_point(|r| r.source.end <= lo);
        if i > 0 && i < self.runs.len() {
            let (a, b) = (&self.runs[i - 1], &self.runs[i]);
            if a.center == b.center && a.source.end == lo {
                if b.source.start == hi {
                    return (anchor, anchor);
                }
                if b.source.start < hi {
                    lo = b.source.start;
                }
            }
        }
        let j = self.runs.partition_point(|r| r.source.start < hi);
        if j > 0 && j < self.runs.len() {
            let (a, b) = (&self.runs[j - 1], &self.runs[j]);
            if a.center == b.center && b.source.start == hi && a.source.end > lo {
                hi = a.source.end;
            }
        }
        if anchor < end {
            (lo, hi)
        } else {
            (hi, lo)
        }
    }

    // Position within the content rectangle, in the same CRLF offsets EDIT
    // expects. No synthetic line breaks or markup edits enter the clipboard.
    pub unsafe fn hit(&self, dc: HDC, fonts: &[HFONT; 7], text: &str, x: i32, y: i32) -> usize {
        let units: Vec<u16> = crlf(text).encode_utf16().collect();
        if y < 0 {
            return 0;
        }
        if y >= self.height - 2 * self.inset {
            return units.len();
        }
        let Some(run) = self.nearest(x, y) else {
            return 0;
        };
        let Some(s) = units.get(run.source.clone()) else {
            return 0;
        };
        if x <= run.x {
            return run.source.start;
        }
        if x >= run.x + run.width {
            return run.source.end;
        }
        let old = SelectObject(dc, fonts[run.font]);
        let mut ticks = vec![0i32; s.len()];
        let mut size = zeroed();
        GetTextExtentExPointW(
            dc,
            s.as_ptr(),
            s.len() as i32,
            i32::MAX,
            null_mut(),
            ticks.as_mut_ptr(),
            &mut size,
        );
        SelectObject(dc, old);
        let mut origin = 0;
        let mut start = 0;
        for (i, &end) in ticks.iter().enumerate() {
            if self.clusters.inside(run.source.start + i + 1).is_some() {
                continue;
            }
            if x - run.x < (origin + end + 1) / 2 {
                return run.source.start + start;
            }
            start = i + 1;
            origin = end;
        }
        run.source.end
    }

    pub unsafe fn draw_text(
        &self,
        dc: HDC,
        g: &Paint,
        box_: RECT,
        text: &str,
        selection: Option<Range<usize>>,
    ) {
        let saved = SaveDC(dc);
        let d = |n| scale(n, self.dpi);
        let p = g.p;
        let units: Vec<u16> = crlf(text).encode_utf16().collect();
        if saved != 0 {
            IntersectClipRect(dc, box_.left, box_.top, box_.right, box_.bottom);
        }
        let mut clip = zeroed();
        GetClipBox(dc, &mut clip);
        let first = clip.top - box_.top;
        let last = clip.bottom - box_.top;
        for b in &self.code {
            if b.end <= first || b.start >= last {
                continue;
            }
            let region = RECT {
                top: box_.top + b.start,
                bottom: box_.top + b.end,
                ..box_
            };
            paint::round_rect_card(
                dc,
                region,
                d(8),
                argb(255, p.code_bg_hex),
                Some(argb(255, p.line_hex)),
                1.0,
            );
            if region.bottom - region.top >= d(18) {
                let strip = RECT {
                    left: region.left + d(1),
                    right: region.left + d(4),
                    top: region.top + d(6),
                    bottom: region.bottom - d(6),
                };
                paint::fill_round_rect(dc, strip, d(2), argb(210, p.tint_border_hex));
            }
        }
        SetBkMode(dc, TRANSPARENT as i32);
        for run in &self.runs {
            if run.top + run.height < first || run.top > last {
                continue;
            }
            let Some(slice) = units.get(run.source.clone()) else {
                continue;
            };
            SelectObject(dc, g.fonts[run.font]);
            let x = box_.left + run.x;
            let y = box_.top + run.top;
            if run.inline {
                let rect = RECT {
                    left: x - d(3),
                    right: x + run.width + d(3),
                    top: y - d(2),
                    bottom: y + run.height + d(2),
                };
                paint::round_rect_card(
                    dc,
                    rect,
                    d(4),
                    argb(255, p.button_hex),
                    Some(argb(180, p.line_hex)),
                    1.0,
                );
            }
            SetTextColor(dc, p.ink);
            TextOutW(dc, x, y, slice.as_ptr(), slice.len() as i32);
            if let Some(sel) = &selection {
                let a = sel.start.max(run.source.start);
                let b = sel.end.min(run.source.end);
                if b > a {
                    let area = RECT {
                        left: x + extent(dc, &slice[..a - run.source.start]),
                        right: x + extent(dc, &slice[..b - run.source.start]),
                        top: y,
                        bottom: y + run.height,
                    };
                    SetTextColor(dc, GetSysColor(COLOR_HIGHLIGHTTEXT));
                    SetBkColor(dc, GetSysColor(COLOR_HIGHLIGHT));
                    ExtTextOutW(
                        dc,
                        x,
                        y,
                        ETO_OPAQUE | ETO_CLIPPED,
                        &area,
                        slice.as_ptr(),
                        slice.len() as u32,
                        null(),
                    );
                }
            }
        }
        if saved != 0 {
            RestoreDC(dc, saved);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn long_inline_paths_break_between_components_without_dropping_text() {
        for (example, fit, expected) in [
            ("packages/src/commands/main.rs", 18, "packages/src/"),
            (r"src\pages\commands\main.rs", 13, "src\\pages\\"),
            ("meapet-native-panel", 15, "meapet-native-"),
            ("verylongname", 6, "verylo"),
            ("tables/foo.rs", 13, "tables/foo.rs"),
        ] {
            let u: Vec<_> = example.encode_utf16().collect();
            let n = inline_cut(&u, fit);
            assert_eq!(String::from_utf16(&u[..n]).unwrap(), expected);
            assert_eq!([&u[..n], &u[n..]].concat(), u);
        }
    }
    #[test]
    fn breaks_cjk_punctuation_words_and_surrogate_pairs() {
        let check = |s: &str, n: usize| {
            let u: Vec<u16> = s.encode_utf16().collect();
            let end = Clusters::from_text(s).split(0, cut(&u, n, false), u.len());
            String::from_utf16(&u[..end]).unwrap()
        };
        assert_eq!(check("今天下雨，带把伞", 4), "今天下");
        assert_eq!(check("先读《风声》", 3), "先读");
        assert_eq!(check("看一下 return 值", 7), "看一下 ");
        assert_eq!(check("好🌸啊", 2), "好");
        assert_eq!(check("🌸啊", 1), "🌸");
        assert_eq!(check("前👩‍💻后", 4), "前");
        assert_eq!(check("👩‍💻后", 2), "👩‍💻");
        assert_eq!(check("看☀️吧", 2), "看");
        assert_eq!(check("e\u{301}好", 1), "e\u{301}");
    }
    #[test]
    fn literal_and_unfinished_fences_never_hide_a_line() {
        for literal in [
            "```",
            "```rust\r\npartial",
            "```print('hello')```",
            "```一行示例\r\n正文\r\n```",
            "```\r\n\r\n```",
        ] {
            assert!(fenced_lines(literal).is_empty());
        }
        assert_eq!(
            fenced_lines("解释\r\n```c++\r\nint i;\r\n```\r\n```\r\nx\r\n```"),
            vec![1, 3, 4, 6]
        );
    }
    #[test]
    fn lists_and_literal_stars_keep_later_styles_and_glob_paths() {
        for (source, expected) in [
            ("* **重点**，见 `main.rs`", "* 重点，见 main.rs"),
            ("2 * 3，再看 **结果**", "2 * 3，再看 结果"),
            (
                "**/*.rs 与 src/**/a.rs 和 tests/**/b.rs",
                "**/*.rs 与 src/**/a.rs 和 tests/**/b.rs",
            ),
            (
                r"C:\用户\**\a.rs 和 D:\备份\**\b.rs **通过**",
                r"C:\用户\**\a.rs 和 D:\备份\**\b.rs 通过",
            ),
            ("`**/*.rs` 和 **已验证**", "**/*.rs 和 已验证"),
            ("🌸 *** 保持原文", "🌸 *** 保持原文"),
        ] {
            let units: Vec<u16> = format!("🌸\r\n{source}").encode_utf16().collect();
            let shown: String = pieces(source, 4, true, false)
                .into_iter()
                .map(|p| String::from_utf16(&units[p.range]).unwrap())
                .collect();
            assert_eq!(shown, expected);
        }
        assert_eq!(list_prefix("  12.  **标题**"), Some("  12.  "));
        assert_eq!(list_prefix("    • 路径"), Some("    • "));
        assert_eq!(list_prefix("   * 一个"), Some("   * "));
        let line = "说明（**重点**），继续";
        let units: Vec<u16> = line.encode_utf16().collect();
        let spans = pieces(line, 0, true, false);
        assert!(opens(units[spans[0].range.end - 1]));
        assert!(keep_together(&spans[1], spans[1].range.len(), false));
        assert_eq!(
            String::from_utf16(closing_prefix(&units[spans[2].range.clone()])).unwrap(),
            "），"
        );
    }

    #[test]
    fn mixed_fonts_share_a_row_and_selection_does_not_pick_half_a_marker() {
        // 输出**重点**结束
        let run = |source, x, center, height| Run {
            source,
            x,
            center,
            top: center - height / 2,
            width: 32,
            height,
            font: 0,
            inline: false,
        };
        let layout = Message {
            user: false,
            dpi: 96,
            width: 180,
            height: 56,
            pad: 0,
            inset: 0,
            action: 0,
            code: Vec::new(),
            clusters: Clusters::default(),
            runs: vec![
                run(0..2, 0, 12, 22),
                run(4..6, 32, 12, 14),
                run(8..10, 64, 12, 22),
                run(12..14, 0, 40, 20),
            ],
        };
        for y in [3, 12, 22] {
            assert_eq!(layout.nearest(54, y).unwrap().source, 4..6);
        }
        assert_eq!(layout.selection(2, 6), (4, 6));
        assert_eq!(layout.selection(8, 2), (6, 4));
        assert_eq!(layout.selection(2, 4), (2, 2));
        assert_eq!(layout.selection(0, 10), (0, 10));
        assert_eq!(layout.selection(10, 12), (10, 12));
        assert_eq!(layout.selection(10, 14), (10, 14));
    }

    #[test]
    fn source_offsets_are_utf16_and_markup_is_presentation_only() {
        let line = "## 本轮🌸 **通过**，检查 `main.rs`";
        let units: Vec<u16> = line.encode_utf16().collect();
        let parse = |rich, code| {
            pieces(line, 0, rich, code)
                .into_iter()
                .map(|p| String::from_utf16(&units[p.range]).unwrap())
                .collect::<String>()
        };
        assert_eq!(parse(true, false), "本轮🌸 通过，检查 main.rs");
        assert_eq!(parse(false, false), line);
        assert_eq!(parse(true, true), line);
        assert_eq!(pieces("未结束 **示例", 0, true, false).len(), 1);
        assert_eq!(list_prefix("12. 复查"), Some("12. "));
        assert_eq!(list_prefix("src/a.rs"), None);
    }
}
