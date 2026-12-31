//! Layout primitives for action groups, responsive settings, and list rows.
//! The render tree stays in keyboard order, even when the actions align right.
use super::*;

fn primary_button(key: &str, index: usize, accent: bool) -> bool {
    (index == 0 && accent) || matches!(key, "save" | "send" | "mcp:approve")
}

impl Plan {
    fn button_width(&self, label: &str, w: i32, strong: bool) -> i32 {
        let d = |n| scale(n, self.dpi);
        let text = self
            .text_size(if strong { 5 } else { 1 }, label, w, false)
            .0;
        (text + if w < d(420) { d(20) } else { d(26) })
            .max(d(58))
            .min(w)
    }

    pub(super) fn strip_width(
        &self,
        actions: &Choices,
        w: i32,
        accent: bool,
        section: bool,
    ) -> i32 {
        let mut n = 0;
        for (idx, (key, label)) in actions.iter().enumerate() {
            if idx != 0 {
                n += scale(7, self.dpi);
            }
            n += self.button_width(label, w, section || primary_button(key, idx, accent));
        }
        n
    }

    // Measure a whole line before placing any child. This avoids an adjustment
    // pass and permits both left and right aligned wrap at small widths.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn strip(
        &mut self,
        items: &Choices,
        x: i32,
        top: i32,
        w: i32,
        right: bool,
        accent: bool,
        section: Option<&str>,
    ) -> i32 {
        let dpi = self.dpi;
        let d = |n| scale(n, dpi);
        let mut y = top;
        let mut first = 0;
        let max = w.max(1);
        let gap = d(7);
        while first < items.len() {
            let mut next = first;
            let mut span = 0;
            let mut line = Vec::new();
            while next < items.len() {
                let (key, label) = &items[next];
                let primary = primary_button(key, next, accent);
                let width = self.button_width(label, max, primary || section.is_some());
                if next != first && span + gap + width > max {
                    break;
                }
                if next > first {
                    span += gap;
                }
                span += width;
                let skin = if let Some(sel) = section {
                    Skin::Section(sel == key)
                } else {
                    Skin::Button { primary }
                };
                line.push((key, label, width, skin));
                next += 1;
            }
            let mut cursor = x + if right { max - span } else { 0 };
            for (key, label, width, skin) in line {
                self.add(key, Kind::Button, skin, label, cursor, y, width, d(34));
                cursor += width + gap;
            }
            first = next;
            y += d(34);
            if first < items.len() {
                y += d(6);
            }
        }
        y - top
    }

    pub(super) fn toolbar(
        &mut self,
        left: &Choices,
        right: &Choices,
        x: i32,
        y: i32,
        w: i32,
        filter: Option<&str>,
    ) -> i32 {
        let dpi = self.dpi;
        let d = |n| scale(n, dpi);
        // The selected filter is semibold. Reserve its measured width for
        // every choice, so selecting a tab cannot move or truncate a label.
        let left_w = self.strip_width(left, w, false, filter.is_some());
        let right_w = self.strip_width(right, w, true, false);
        // When the plugin filters won't fit on one line, keep the four
        // choices together in two balanced rows above the action buttons.
        let lh = if filter.is_some() && left.len() == 4 && left_w > w {
            let half = (w - d(7)) / 2;
            for (i, (key, label)) in left.iter().enumerate() {
                let column = i as i32 % 2;
                self.add(
                    key,
                    Kind::Button,
                    Skin::Section(filter == Some(key.as_str())),
                    label,
                    x + column * (half + d(7)),
                    y + (i as i32 / 2) * d(40),
                    half,
                    d(34),
                );
            }
            d(74)
        } else {
            self.strip(left, x, y, w, false, false, filter)
        };
        let split = lh > 0 && right_w > 0 && left_w + right_w + d(20) > w;
        let dy = if split { lh + d(6) } else { 0 };
        let rh = self.strip(right, x, y + dy, w, true, true, None);
        lh.max(dy + rh) + d(12)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn entry(
        &mut self,
        title: &str,
        detail: &str,
        status: &str,
        buttons: &Choices,
        x: i32,
        y: i32,
        w: i32,
        tree: Option<(&str, TreeRole)>,
    ) -> i32 {
        let dpi = self.dpi;
        let d = |n| scale(n, dpi);
        let pad = d(12);
        let ax = x + pad;
        let width = (w - 2 * pad).max(1);
        let bw = self.strip_width(buttons, width, false, false);
        let sw = if status.is_empty() {
            0
        } else {
            (self.text_size(1, status, width, false).0 + d(10)).min(width)
        };
        let gap = if sw > 0 && bw > 0 { d(18) } else { 0 };
        let tail = bw + gap + sw;
        let compact = tree.is_some() && buttons.is_empty() && detail.is_empty();
        let horizontal = tail == 0
            || (width >= d(480) && width - tail >= d(252))
            || (compact && width - tail >= d(140));
        let tx = if horizontal && tail != 0 {
            width - tail - d(22)
        } else {
            width
        };
        let icon = if tree.is_some() { d(32) } else { 0 };
        let title_h = if tree.is_some() {
            let font = if matches!(tree, Some((_, TreeRole::Provider(_)))) {
                5
            } else {
                0
            };
            self.text_size(font, title, (tx - icon).max(1), true)
                .1
                .max(d(20))
                + d(10)
        } else if title.is_empty() {
            0
        } else {
            self.text_size(0, title, tx, true).1.max(d(20)) + d(2)
        };
        let detail_h = if detail.is_empty() {
            0
        } else {
            self.text_size(1, detail, (tx - icon).max(1), true)
                .1
                .max(d(18))
                + d(2)
        };
        let text_h = title_h + detail_h + if title_h > 0 && detail_h > 0 { d(3) } else { 0 };
        let mut line = text_h.max(if horizontal && tail > 0 { d(36) } else { 0 });
        let inset = if compact { d(3) } else { d(11) };
        let mut top = y + inset + (line - text_h) / 2;
        let old = self.bg_hex;
        self.bg_hex = self.p.card_hex;
        if let Some((key, role)) = tree {
            self.add(
                key,
                Kind::Button,
                Skin::Tree(role),
                title,
                ax,
                top,
                tx,
                title_h,
            );
            top += title_h + d(3);
        } else if title_h > 0 {
            self.add(
                "",
                Kind::Label,
                Skin::Text(Tone::Body),
                title,
                ax,
                top,
                tx,
                title_h,
            );
            top += title_h + d(3);
        }
        if detail_h > 0 {
            self.add(
                "",
                Kind::Label,
                Skin::Text(Tone::Muted),
                detail,
                ax + icon,
                top,
                (tx - icon).max(1),
                detail_h,
            );
        }
        let mut bottom = y + inset + if horizontal { 0 } else { line + d(7) };
        let status_h = if sw == 0 {
            0
        } else {
            self.text_size(1, status, sw, true).1.max(d(18)) + d(2)
        };
        let wrap = tail > width && sw > 0;
        let h = if horizontal {
            line.max(status_h)
        } else {
            status_h.max(if bw > 0 && !wrap { d(34) } else { 0 })
        };
        if sw > 0 {
            let sx = if horizontal { ax + width - tail } else { ax };
            self.add(
                "",
                Kind::Label,
                Skin::StatusText,
                status,
                sx,
                bottom + (h - status_h) / 2,
                sw,
                status_h,
            );
        }
        let mut end = bottom + h;
        if bw > 0 {
            bottom += if wrap { h + d(6) } else { (h - d(34)) / 2 };
            let bh = self.strip(buttons, ax, bottom, width, true, false, None);
            end = end.max(bottom + bh);
        }
        line = line.max(end - y - inset);
        self.bg_hex = old;
        let height = line + 2 * inset;
        self.card_boxes.push(RECT {
            left: x,
            top: y + d(14),
            right: x + w,
            bottom: y + d(14) + height,
        });
        height + if compact { d(3) } else { d(8) }
    }
}
