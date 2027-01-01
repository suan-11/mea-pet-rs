use super::*;
use crate::{
    app::{parent, title, NAV},
    ui::{Choices, Node, Tone, TreeRole},
};
use paint::{measure, tone_font, Skin};
mod rows;

#[derive(Clone, PartialEq)]
pub(super) enum Kind {
    Label,
    Button,
    Edit(bool, bool),
    Check,
    Select(Choices, bool),
}

pub(super) struct Item {
    pub name: String,
    pub kind: Kind,
    pub skin: Skin,
    pub text: String,
    pub bg_hex: u32,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub scroll: bool,
}

pub(super) struct Plan {
    pub panel: RECT,
    pub items: Vec<Item>,
    pub total: i32,
    pub waiting: bool,
    pub left: i32,
    pub top_chrome: i32,
    pub composer_box: Option<RECT>,
    pub composer_lines: i32,
    pub field_boxes: Vec<(RECT, String, bool)>,
    pub card_boxes: Vec<RECT>,
    dpi: i32,
    dc: HDC,
    fonts: [HFONT; 7],
    p: paint::Palette,
    content_x: i32,
    content_w: i32,
    scroll: bool,
    serial: usize,
    bg_hex: u32,
}

/// Pure responsive geometry calculation (shared by Plan::make and unit tests).
#[derive(Debug, Clone, Copy)]
pub(super) struct Chrome {
    pub wide: bool,
    pub medium: bool,
    pub narrow: bool,
    pub left: i32,
    pub top_chrome: i32,
    pub pad: i32,
    pub col_x: i32,
    pub col_w: i32,
}

pub(super) fn compute_chrome(w: i32, _h: i32, dpi: i32, is_chat: bool) -> Chrome {
    let d = |n| scale(n, dpi);
    let wide = w >= d(720);
    let medium = !wide && w >= d(520);
    let narrow = !wide && !medium;
    let left = if wide { d(192) } else { 0 };
    let top_chrome = if wide {
        d(52)
    } else if medium {
        d(84)
    } else {
        d(106)
    };
    let pad = if narrow {
        d(12)
    } else if medium {
        d(18)
    } else {
        d(24)
    };
    let avail = (w - left - 2 * pad).max(d(120));
    // Forms and lists use the workspace. Limit paragraph width separately.
    let col_w = if is_chat { avail.min(d(888)) } else { avail };
    let col_x = left + (w - left - col_w) / 2;
    Chrome {
        wide,
        medium,
        narrow,
        left,
        top_chrome,
        pad,
        col_x,
        col_w,
    }
}

#[derive(Clone, Copy)]
pub(super) struct ComposerSlots {
    pub attach: RECT,
    pub voice: Option<RECT>,
    pub watch: Option<RECT>,
    pub model: RECT,
    pub task: Option<RECT>,
    pub jump: RECT,
    pub send: Option<RECT>,
}

/// Pure single-row composer toolbar layout inside `[box_left..box_left+box_w]`.
/// Adapts between icon+label on wide cards and compact 32px icon buttons on
/// narrow windows so every action and Send/Stop stay aligned without overlap.
#[allow(clippy::too_many_arguments)]
pub(super) fn composer_slots(
    box_left: i32,
    box_w: i32,
    bar_y: i32,
    dpi: i32,
    narrow: bool,
    has_send: bool,
    has_voice: bool,
    has_watch: bool,
    has_task: bool,
    long_model: bool,
) -> ComposerSlots {
    let d = |n| scale(n, dpi);
    let h = d(32);
    let inner_l = box_left + d(10);
    let inner_r = box_left + box_w - d(10);
    let gap = d(4);
    let send_gap = d(6);
    let wide_bar = box_w >= d(580);
    let send_w = if has_send {
        if narrow {
            d(68)
        } else {
            d(80)
        }
    } else {
        0
    };
    let send = has_send.then_some(RECT {
        left: inner_r - send_w,
        right: inner_r,
        top: bar_y,
        bottom: bar_y + h,
    });
    let limit = if has_send {
        inner_r - send_w - send_gap
    } else {
        inner_r
    };
    let jump_w = if box_w >= d(560) { d(96) } else { d(32) };
    let jump = RECT {
        left: (limit - jump_w - gap).max(inner_l),
        right: (limit - gap).max(inner_l),
        top: bar_y,
        bottom: bar_y + h,
    };
    let attach_w = if wide_bar { d(64) } else { d(32) };
    let attach = RECT {
        left: inner_l,
        right: inner_l + attach_w,
        top: bar_y,
        bottom: bar_y + h,
    };
    let mut cur = attach.right;
    let voice = has_voice.then(|| {
        let w = if wide_bar { d(64) } else { d(32) };
        let r = RECT {
            left: cur + gap,
            right: cur + gap + w,
            top: bar_y,
            bottom: bar_y + h,
        };
        cur = r.right;
        r
    });
    let watch = has_watch.then(|| {
        let w = if wide_bar { d(72) } else { d(32) };
        let r = RECT {
            left: cur + gap,
            right: cur + gap + w,
            top: bar_y,
            bottom: bar_y + h,
        };
        cur = r.right;
        r
    });
    let model_l = cur + gap;
    let task_w = if has_task {
        if wide_bar {
            d(64)
        } else {
            d(32)
        }
    } else {
        0
    };
    let model_max_r = jump.left - if has_task { task_w + gap * 2 } else { gap };
    let desired_model_w = if long_model { d(280) } else { d(114) };
    let model_r = (model_l + desired_model_w)
        .min(model_max_r)
        .max(model_l + d(28));
    let model = RECT {
        left: model_l,
        right: model_r,
        top: bar_y,
        bottom: bar_y + h,
    };
    let task = has_task.then_some(RECT {
        left: model.right + gap,
        right: model.right + gap + task_w,
        top: bar_y,
        bottom: bar_y + h,
    });
    ComposerSlots {
        attach,
        voice,
        watch,
        model,
        task,
        jump,
        send,
    }
}

/// Pure composer toolbar button rects inside [box_left..box_left+box_w].
/// Guarantees send/stop is ALWAYS on the exact same row and NEVER wraps/clips.
#[cfg(test)]
pub(super) fn composer_toolbar_rects(
    box_left: i32,
    box_w: i32,
    bar_y: i32,
    dpi: i32,
    narrow: bool,
    has_send: bool,
) -> (RECT, RECT, Option<RECT>) {
    let slots = composer_slots(
        box_left, box_w, bar_y, dpi, narrow, has_send, false, false, false, false,
    );
    (slots.attach, slots.model, slots.send)
}

impl Plan {
    // A native button for the picture and a separate one for removing the file.
    // Only the latter issues a detach action, including via the keyboard.
    fn attachment(
        &mut self,
        key: &str,
        name: &str,
        preview: Option<std::sync::Arc<crate::ui::Thumbnail>>,
        r: RECT,
        bg: u32,
    ) {
        let remove = scale(30, self.dpi);
        let split = r.right - remove;
        let kind = if preview.is_some() {
            Kind::Button
        } else {
            Kind::Label
        };
        self.add_bg(
            &format!("view.{key}"),
            kind,
            Skin::AttachChip { preview },
            name,
            r.left,
            r.top,
            split - r.left,
            r.bottom - r.top,
            bg,
        );
        self.add_bg(
            key,
            Kind::Button,
            Skin::RemoveFile,
            &format!("移除 {name}"),
            split,
            r.top,
            remove,
            r.bottom - r.top,
            bg,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn add(&mut self, k: &str, kind: Kind, skin: Skin, t: &str, x: i32, y: i32, w: i32, h: i32) {
        self.add_bg(k, kind, skin, t, x, y, w, h, self.bg_hex);
    }

    #[allow(clippy::too_many_arguments)]
    fn add_bg(
        &mut self,
        k: &str,
        kind: Kind,
        skin: Skin,
        t: &str,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        bg_hex: u32,
    ) {
        let name = if k.is_empty() && !self.scroll && matches!(&skin, Skin::Brand | Skin::Title) {
            if matches!(&skin, Skin::Title) {
                "~title".into()
            } else {
                "~brand".into()
            }
        } else if k.is_empty() {
            self.serial += 1;
            format!("~{}", self.serial)
        } else {
            k.to_string()
        };
        self.items.push(Item {
            name,
            kind,
            skin,
            text: t.replace('\0', ""),
            bg_hex,
            x,
            y,
            w: w.max(1),
            h: h.max(1),
            scroll: self.scroll,
        });
    }

    fn text_size(&self, font: usize, text: &str, w: i32, wrap: bool) -> (i32, i32) {
        unsafe { measure(self.dc, self.fonts[font], w, text, wrap) }
    }

    fn flow(
        &mut self,
        rows: Vec<Node>,
        data: &mut HashMap<String, String>,
        filter: Option<&str>,
    ) -> i32 {
        let dpi = self.dpi;
        let d = |u| scale(u, dpi);
        let base_x = self.content_x;
        let base_w = self.content_w;
        let mut y = 0;
        let mut card_start: Option<(usize, i32)> = None;
        let mut active_x = base_x;
        let mut active_w = base_w;

        let mut previous = None;
        let mut photo_index = 0usize;
        let mut rows = rows.into_iter().peekable();
        while let Some(node) = rows.next() {
            let speaker = match &node {
                Node::Label(Tone::User, _) | Node::Picture(_) => Some(true),
                Node::Label(Tone::Assistant, _) => Some(false),
                _ => None,
            };
            if speaker.is_some() && previous == speaker {
                y -= d(8);
            }
            previous = speaker;
            match node {
                Node::Greeting => {
                    let available = self.panel.bottom - self.panel.top - d(38);
                    let height = d(102).min(available.max(d(44)));
                    y = ((available - height).max(0) * 46) / 100;
                    self.add(
                        "chat.greeting",
                        Kind::Label,
                        Skin::Greeting,
                        "与 Mea 对话",
                        active_x,
                        y,
                        active_w,
                        height,
                    );
                    y += height;
                }
                Node::CardBegin { title, close_key } => {
                    if y > 0 {
                        y += d(6);
                    }
                    let card_top = y;
                    let idx = self.items.len();
                    card_start = Some((idx, card_top));
                    let pad_x = d(14);
                    active_x = base_x + pad_x;
                    active_w = (base_w - 2 * pad_x).max(d(80));
                    self.bg_hex = self.p.card_hex;
                    y += d(12);
                    let close_w = if close_key.is_some() { d(30) } else { 0 };
                    self.add(
                        "",
                        Kind::Label,
                        Skin::Text(Tone::Heading),
                        &title,
                        active_x,
                        y,
                        (active_w - close_w).max(d(40)),
                        d(26),
                    );
                    if let Some(ck) = close_key {
                        self.add(
                            &ck,
                            Kind::Button,
                            Skin::CloseBtn,
                            "",
                            active_x + active_w - d(28),
                            y - d(1),
                            d(28),
                            d(28),
                        );
                    }
                    y += d(32);
                }
                Node::CardEnd => {
                    if let Some((_idx, card_top)) = card_start.take() {
                        y += d(8);
                        self.card_boxes.push(RECT {
                            left: base_x,
                            top: card_top + d(14),
                            right: base_x + base_w,
                            bottom: y + d(14),
                        });
                        y += d(12);
                    }
                    active_x = base_x;
                    active_w = base_w;
                    self.bg_hex = self.p.surface_hex;
                }
                Node::Label(t, text) => {
                    if text.is_empty() {
                        continue;
                    }
                    let bubble = matches!(t, Tone::User | Tone::Assistant);
                    if bubble {
                        let text = text.replace('\0', "");
                        let message = unsafe {
                            transcript::Message::arrange(
                                self.dc,
                                &self.fonts,
                                t == Tone::User,
                                active_w,
                                &text,
                                dpi,
                            )
                        };
                        let (bw, h) = (message.width, message.height);
                        let bx = if message.user {
                            active_x + active_w - bw
                        } else {
                            active_x
                        };
                        self.add("", Kind::Label, Skin::Bubble(message), &text, bx, y, bw, h);
                        y += h + d(15);
                    } else {
                        let max_text = active_w.min(d(920));
                        let (_, th) = self.text_size(tone_font(t), &text, max_text, true);
                        let h = th.max(d(20)) + d(2);
                        if t == Tone::Heading && y > 0 {
                            y += d(8);
                        }
                        self.add(
                            "",
                            Kind::Label,
                            Skin::Text(t),
                            &text,
                            active_x,
                            y,
                            max_text,
                            h,
                        );
                        y += h + d(7);
                    }
                }
                Node::Pair(l, v) => {
                    let stacked = active_w < d(340)
                        || self.text_size(1, &l, active_w, false).0 > active_w / 3 - d(8);
                    let lw = if stacked {
                        active_w
                    } else {
                        (active_w / 3).min(d(165))
                    };
                    let h1 = self.text_size(1, &l, lw, true).1.max(d(19)) + d(2);
                    self.add(
                        "",
                        Kind::Label,
                        Skin::Text(Tone::Muted),
                        &l,
                        active_x,
                        y,
                        lw,
                        h1,
                    );
                    if stacked {
                        y += h1 + d(2);
                    }
                    let offset = if stacked { 0 } else { lw + d(10) };
                    let h2 = self.text_size(0, &v, active_w - offset, true).1.max(d(20)) + d(2);
                    self.add(
                        "",
                        Kind::Label,
                        Skin::Text(Tone::Body),
                        &v,
                        active_x + offset,
                        y,
                        active_w - offset,
                        h2,
                    );
                    y += if stacked { h2 } else { h2.max(h1) } + d(8);
                }
                Node::Divider => {
                    y += d(6);
                    self.add(
                        "",
                        Kind::Label,
                        Skin::Hairline,
                        "",
                        active_x,
                        y,
                        active_w,
                        1,
                    );
                    y += d(14);
                }
                Node::Check(k, label, on) => {
                    data.entry(k.clone()).or_insert_with(|| on.to_string());
                    let h = self
                        .text_size(0, &label, active_w - d(32), true)
                        .1
                        .max(d(22))
                        + d(8);
                    self.add(
                        &k,
                        Kind::Check,
                        Skin::Check,
                        &label,
                        active_x,
                        y,
                        active_w,
                        h,
                    );
                    y += h + d(6);
                }
                Node::CheckRow(k, label, on, buttons) => {
                    data.entry(k.clone()).or_insert_with(|| on.to_string());
                    let bw = self.strip_width(&buttons, active_w, false, false);
                    let inline = active_w - bw >= d(310);
                    let tw = if inline {
                        active_w - bw - d(16)
                    } else {
                        active_w
                    };
                    let h = self.text_size(0, &label, tw - d(32), true).1.max(d(26)) + d(8);
                    self.add(&k, Kind::Check, Skin::Check, &label, active_x, y, tw, h);
                    let by = if inline {
                        y + (h - d(34)) / 2
                    } else {
                        y + h + d(3)
                    };
                    let bh = self.strip(&buttons, active_x, by, active_w, true, false, None);
                    y = (y + h).max(by + bh) + d(9);
                }
                Node::Field {
                    key,
                    label,
                    initial,
                    lines,
                    secret,
                } => {
                    let val = data.entry(key.clone()).or_insert(initial);
                    let inline = !label.is_empty()
                        && active_w >= d(520)
                        && self.text_size(1, &label, active_w, false).0 <= d(166);
                    let gutter = if inline { d(184) } else { 0 };
                    if !label.is_empty() {
                        let lh = self.text_size(1, &label, active_w, true).1.max(d(18)) + d(3);
                        self.add(
                            "",
                            Kind::Label,
                            Skin::Text(Tone::Muted),
                            &label,
                            active_x,
                            y + if inline { d(7) } else { 0 },
                            if inline { gutter - d(10) } else { active_w },
                            lh,
                        );
                        if !inline {
                            y += lh + d(3);
                        }
                    }
                    let outer_h = d(22 * lines as i32 + 12);
                    let outer = RECT {
                        left: active_x + gutter,
                        top: y,
                        right: active_x + active_w,
                        bottom: y + outer_h,
                    };
                    self.field_boxes.push((outer, key.clone(), self.scroll));
                    let inner = paint::inset(outer, d(8), d(5));
                    self.add_bg(
                        &key,
                        Kind::Edit(lines > 1, secret),
                        Skin::Entry,
                        val,
                        inner.left,
                        inner.top,
                        inner.right - inner.left,
                        inner.bottom - inner.top,
                        self.p.input_hex,
                    );
                    y += outer_h + d(10);
                }
                Node::Select(k, label, current, choices, editable) => {
                    let v = data.entry(k.clone()).or_insert(current.clone());
                    if !editable && !choices.iter().any(|(s, _)| s == v) {
                        *v = current;
                    }
                    let inline = !label.is_empty()
                        && active_w >= d(520)
                        && self.text_size(1, &label, active_w, false).0 <= d(166);
                    let gutter = if inline { d(184) } else { 0 };
                    if !label.is_empty() {
                        let lh = self.text_size(1, &label, active_w, true).1.max(d(18)) + d(3);
                        self.add(
                            "",
                            Kind::Label,
                            Skin::Text(Tone::Muted),
                            &label,
                            active_x,
                            y + if inline { d(7) } else { 0 },
                            if inline { gutter - d(10) } else { active_w },
                            lh,
                        );
                        if !inline {
                            y += lh + d(3);
                        }
                    }
                    self.add_bg(
                        &k,
                        Kind::Select(choices, editable),
                        Skin::Entry,
                        v,
                        active_x + gutter,
                        y,
                        active_w - gutter,
                        d(34),
                        self.bg_hex,
                    );
                    y += d(44);
                }
                Node::Toolbar(left, right) => {
                    y += self.toolbar(&left, &right, active_x, y, active_w, filter);
                }
                Node::Sections(selected, choices) => {
                    y += self.strip(
                        &choices,
                        active_x,
                        y,
                        active_w,
                        false,
                        false,
                        Some(&selected),
                    ) + d(12);
                }
                Node::Entry(title, description, status, actions) => {
                    y += self.entry(
                        &title,
                        &description,
                        &status,
                        &actions,
                        active_x,
                        y,
                        active_w,
                        None,
                    );
                }
                Node::TreeEntry(key, role, title, description, status, actions) => {
                    let indent = match role {
                        TreeRole::Model(_) if active_w < d(480) => d(19),
                        TreeRole::Model(_) => d(32),
                        _ => 0,
                    };
                    y += self.entry(
                        &title,
                        &description,
                        &status,
                        &actions,
                        active_x + indent,
                        y,
                        active_w - indent,
                        Some((&key, role)),
                    );
                }
                Node::Actions(items, primary) => {
                    if !items.is_empty() {
                        let trailing =
                            !self.scroll || primary || (active_w >= d(512) && card_start.is_none());
                        y += self.strip(&items, active_x, y, active_w, trailing, primary, None)
                            + d(10);
                    }
                }
                Node::Picture(img) => {
                    let mut pics = vec![img];
                    while pics.len() < 4 && matches!(rows.peek(), Some(Node::Picture(_))) {
                        if let Some(Node::Picture(next)) = rows.next() {
                            pics.push(next);
                        }
                    }
                    // Keep the aspect ratio even for long screenshots. A group
                    // of photos travels with its caption instead of consuming
                    // one whole line and a separate "picture" bubble per file.
                    let gap = d(6);
                    let columns = if pics.len() > 2 && active_w < d(490) {
                        2
                    } else {
                        pics.len()
                    };
                    let space = (active_w * 87 / 100 - (columns as i32 - 1) * gap) / columns as i32;
                    for band in pics.chunks(columns) {
                        let sizes: Vec<_> = band
                            .iter()
                            .map(|p| {
                                let long = p.width.max(p.height).max(1);
                                let side =
                                    d(long.clamp(96, if pics.len() == 1 { 236 } else { 148 }))
                                        .min(space);
                                (
                                    (side * p.width / long).max(1),
                                    (side * p.height / long).max(1),
                                )
                            })
                            .collect();
                        let wide =
                            sizes.iter().map(|s| s.0).sum::<i32>() + (sizes.len() as i32 - 1) * gap;
                        let high = sizes.iter().map(|s| s.1).max().unwrap_or_default();
                        let mut x = active_x + active_w - wide;
                        for (p, (iw, ih)) in band.iter().zip(sizes) {
                            self.add(
                                &format!("chat.photo.{photo_index}"),
                                Kind::Button,
                                Skin::Image(p.clone()),
                                "查看图片预览",
                                x,
                                y,
                                iw,
                                ih,
                            );
                            photo_index += 1;
                            x += iw + gap;
                        }
                        y += high + gap;
                    }
                    y += d(8);
                }
                Node::AttachChip { key, name, preview } => {
                    let chip_h = d(36);
                    let chip_w = (active_w).min(d(220));
                    self.attachment(
                        &key,
                        &name,
                        preview,
                        RECT {
                            left: active_x,
                            top: y,
                            right: active_x + chip_w,
                            bottom: y + chip_h,
                        },
                        self.bg_hex,
                    );
                    y += chip_h + d(6);
                }
                Node::Footer => {}
            }
        }
        y
    }

    pub unsafe fn make(root: HWND, app: &mut App, dpi: i32, jump: Option<bool>) -> Self {
        let mut rc = zeroed();
        GetClientRect(root, &mut rc);
        let (w, h) = (rc.right.max(1), rc.bottom.max(1));
        let (p, fonts) = PAINT.with(|g| {
            let b = g.borrow();
            (b.p, b.fonts)
        });
        let dc = GetDC(root);
        let d = |n| scale(n, dpi);
        let is_chat = app.current == "chat";
        let chrome = compute_chrome(w, h, dpi, is_chat);
        let mut plan = Self {
            panel: rc,
            items: vec![],
            total: 0,
            waiting: false,
            left: chrome.left,
            top_chrome: chrome.top_chrome,
            composer_box: None,
            composer_lines: 0,
            field_boxes: vec![],
            card_boxes: vec![],
            dpi,
            dc,
            fonts,
            p,
            content_x: 0,
            content_w: 0,
            scroll: false,
            serial: 0,
            bg_hex: p.side_hex,
        };

        // ---- Navigation Chrome ----
        if chrome.wide {
            let rx = d(12);
            let rw = chrome.left - rx * 2;
            plan.add("", Kind::Label, Skin::Brand, "MeaPet", rx, d(12), rw, d(38));

            let nav_top = d(62);
            let footer_reserve = d(96);
            let avail_nav = (h - nav_top - footer_reserve).max(8 * d(28));
            let row_h = (avail_nav / 8).clamp(d(28), d(40));
            for (i, (id, label, icon)) in NAV.iter().enumerate() {
                plan.add(
                    &format!("nav.{id}"),
                    Kind::Button,
                    Skin::Nav {
                        chosen: *id == parent(&app.current),
                        icon: *icon,
                        compact: false,
                    },
                    label,
                    rx,
                    nav_top + i as i32 * row_h,
                    rw,
                    row_h - d(4),
                );
            }
            plan.add(
                "nav.theme",
                Kind::Button,
                Skin::Toggle {
                    dark: app.dark,
                    compact: false,
                },
                if app.dark {
                    "浅色主题"
                } else {
                    "深色主题"
                },
                rx,
                h - d(80),
                rw,
                d(34),
            );
            plan.add(
                "nav.connection",
                Kind::Label,
                Skin::Status(app.online),
                if app.online {
                    "IPC 已连接"
                } else {
                    "连接中断"
                },
                rx,
                h - d(40),
                rw,
                d(28),
            );

            // Right workspace header
            plan.bg_hex = p.surface_hex;
            let mut tx = chrome.col_x;
            if parent(&app.current) != app.current {
                plan.add(
                    "nav.back",
                    Kind::Button,
                    Skin::Button { primary: false },
                    "返回",
                    tx,
                    d(11),
                    d(58),
                    d(30),
                );
                tx += d(68);
            }
            plan.add(
                "",
                Kind::Label,
                Skin::Title,
                title(&app.current),
                tx,
                d(6),
                (chrome.col_x + chrome.col_w - tx).max(d(80)),
                d(40),
            );
            plan.add(
                "",
                Kind::Label,
                Skin::Hairline,
                "",
                chrome.left,
                chrome.top_chrome - 1,
                w - chrome.left,
                1,
            );
        } else if chrome.medium {
            let bar_y = d(6);
            plan.add(
                "",
                Kind::Label,
                Skin::Brand,
                "MeaPet",
                d(14),
                bar_y,
                d(118),
                d(32),
            );
            plan.add(
                "nav.theme",
                Kind::Button,
                Skin::Toggle {
                    dark: app.dark,
                    compact: true,
                },
                if app.dark { "浅色" } else { "深色" },
                w - d(46),
                bar_y,
                d(34),
                d(32),
            );
            plan.add(
                "nav.connection",
                Kind::Label,
                Skin::Status(app.online),
                if app.online {
                    "IPC 已连接"
                } else {
                    "连接中断"
                },
                w - d(132),
                bar_y + d(2),
                d(80),
                d(28),
            );
            let gap = d(4);
            let total_w = w - d(24);
            let pw = ((total_w - 7 * gap) / 8).max(d(46));
            for (i, (id, label, icon)) in NAV.iter().enumerate() {
                plan.add(
                    &format!("nav.{id}"),
                    Kind::Button,
                    Skin::Nav {
                        chosen: *id == parent(&app.current),
                        icon: *icon,
                        compact: true,
                    },
                    label,
                    d(12) + i as i32 * (pw + gap),
                    d(44),
                    pw,
                    d(32),
                );
            }
            plan.add(
                "",
                Kind::Label,
                Skin::Hairline,
                "",
                0,
                chrome.top_chrome - 1,
                w,
                1,
            );
            plan.bg_hex = p.surface_hex;
        } else {
            // Narrow (< 520px): compact header + 2×4 pill grid (every nav.w <= 90px!)
            plan.add(
                "",
                Kind::Label,
                Skin::Brand,
                "MeaPet",
                d(10),
                d(5),
                d(30),
                d(28),
            );
            plan.add(
                "nav.theme",
                Kind::Button,
                Skin::Toggle {
                    dark: app.dark,
                    compact: true,
                },
                if app.dark { "浅色" } else { "深色" },
                w - d(40),
                d(4),
                d(30),
                d(30),
            );
            plan.add(
                "nav.connection",
                Kind::Label,
                Skin::Status(app.online),
                if app.online {
                    "IPC 已连接"
                } else {
                    "连接中断"
                },
                w - d(if w < d(430) { 64 } else { 122 }),
                d(6),
                d(if w < d(430) { 20 } else { 78 }),
                d(26),
            );
            let gap = d(4);
            let margin = d(8);
            let pw = ((w - 2 * margin - 3 * gap) / 4).min(d(88)).max(d(48));
            let row_w = 4 * pw + 3 * gap;
            let start_x = (w - row_w) / 2;
            for (i, (id, label, icon)) in NAV.iter().enumerate() {
                let r = i as i32 / 4;
                let c = i as i32 % 4;
                plan.add(
                    &format!("nav.{id}"),
                    Kind::Button,
                    Skin::Nav {
                        chosen: *id == parent(&app.current),
                        icon: *icon,
                        compact: true,
                    },
                    label,
                    start_x + c * (pw + gap),
                    d(38) + r * (d(29) + d(4)),
                    pw,
                    d(29),
                );
            }
            plan.add(
                "",
                Kind::Label,
                Skin::Hairline,
                "",
                0,
                chrome.top_chrome - 1,
                w,
                1,
            );
            plan.bg_hex = p.surface_hex;
        }

        if !chrome.wide && parent(&app.current) != app.current {
            plan.add_bg(
                "nav.back",
                Kind::Button,
                Skin::Button { primary: false },
                "返回",
                d(if chrome.narrow { 44 } else { 128 }),
                d(4),
                d(56),
                d(30),
                p.side_hex,
            );
        }
        // ---- Split page content & footer ----
        let mut ui = app.render();
        plan.waiting = !is_chat
            && ui
                .rows
                .iter()
                .any(|n| matches!(n, Node::Label(Tone::Progress, _)));
        let footer = ui
            .rows
            .iter()
            .position(|row| matches!(row, Node::Footer))
            .map(|i| ui.rows.split_off(i))
            .unwrap_or_default();

        let mut bottom = h - if chrome.narrow { d(10) } else { d(16) };
        if !is_chat && !app.status().is_empty() {
            let msg = app.status().to_string();
            let mh = (plan.text_size(1, &msg, chrome.col_w, true).1 + d(4)).clamp(d(20), d(48));
            bottom -= mh;
            plan.add(
                "nav.feedback",
                Kind::Label,
                Skin::Text(Tone::Muted),
                &msg,
                chrome.col_x,
                bottom,
                chrome.col_w,
                mh,
            );
            bottom -= d(6);
        }

        let is_composer_footer = footer
            .iter()
            .any(|n| matches!(n, Node::Field { key, .. } if key == "composer"));
        if is_composer_footer {
            let mut chips = Vec::new();
            let mut buttons = Vec::new();
            for n in footer {
                match n {
                    Node::AttachChip { key, name, preview } => chips.push((key, name, preview)),
                    Node::Actions(list, _) => buttons.extend(list),
                    _ => {}
                }
            }

            let box_l = chrome.col_x;
            let box_w = chrome.col_w;
            let edit_val = app.form().get("composer").cloned().unwrap_or_default();
            let pad_x = d(14);
            // Single-line button measurement vertically centers in an empty
            // RECT and can report only half the actual EDIT line height.
            let line_h = plan.text_size(0, "中", d(80), true).1.max(d(18));
            let probe_w = (box_w - 2 * pad_x - d(14)).max(d(60));
            let edit = COMPOSER_HWND.get() as HWND;
            let mut size = zeroed();
            let visible_lines = if edit_val.is_empty() {
                1
            } else if !edit.is_null()
                && GetClientRect(edit, &mut size) != 0
                && size.right == box_w - 2 * pad_x
                && value(edit) == edit_val
            {
                // The native editor is authoritative for soft wrapping,
                // trailing Shift+Enter, pasted text and full-width Chinese.
                (SendMessageW(edit, EM_GETLINECOUNT, 0, 0) as i32).clamp(1, 6)
            } else {
                let (_, raw_h) = plan.text_size(0, &edit_val, probe_w, true);
                ((raw_h + line_h - 1) / line_h + i32::from(edit_val.ends_with('\n'))).clamp(1, 6)
            };
            plan.composer_lines = visible_lines;
            let status = app.status().to_owned();
            let status_h = if status.is_empty() {
                0
            } else {
                (plan.text_size(1, &status, box_w, true).1 + d(4)).clamp(d(20), d(48)) + d(6)
            };
            // Always reserve a readable viewport, even with a full draft,
            // multiple attachments and an error in the shortest window.
            let room = (bottom - chrome.top_chrome - d(90) - d(64) - status_h).max(d(30));
            let chip_h = d(36);
            let chip_gap = d(6);
            let row_limit = ((room - d(30) - d(2)) / (chip_h + chip_gap)).clamp(0, 2) as usize;
            let inner_w = box_w - d(20);
            let columns = ((inner_w + chip_gap) / (d(138) + chip_gap)).max(1) as usize;
            let chip_max = if chips.len() > 1 {
                ((inner_w + chip_gap) / (columns.min(chips.len()) as i32) - chip_gap).min(d(210))
            } else {
                inner_w.min(d(210))
            };
            let extras = chips.len().saturating_sub(columns * row_limit);
            for (key, name, preview) in chips.drain(..extras) {
                ui.rows.push(Node::AttachChip { key, name, preview });
            }
            let mut chip_rows = 0;
            if !chips.is_empty() {
                chip_rows = 1;
                let mut cx = 0;
                let inner_w = box_w - d(20);
                for (_, name, preview) in &chips {
                    let tw = plan.text_size(1, name, d(160), false).0;
                    let thumb_w = if preview.is_some() { d(34) } else { 0 };
                    let cw = (tw + thumb_w + d(38)).clamp(d(84).min(chip_max), chip_max);
                    if cx > 0 && cx + cw > inner_w {
                        chip_rows += 1;
                        cx = 0;
                    }
                    cx += cw + chip_gap;
                }
            }
            let strip_h = if chip_rows > 0 {
                chip_rows * chip_h + (chip_rows - 1) * chip_gap + d(8)
            } else {
                0
            };

            let bar_h = d(32);
            let max_edit_h = (h * 30 / 100).min(room - strip_h).max(d(30));
            let edit_h = (visible_lines * line_h + d(6)).min(max_edit_h).max(d(28));
            let card_h = d(11) + strip_h + edit_h + d(4) + bar_h + d(9);
            let box_top = bottom - card_h;
            let cbox = RECT {
                left: box_l,
                top: box_top,
                right: box_l + box_w,
                bottom,
            };
            plan.composer_box = Some(cbox);

            // Place attachment chips inside top of composer card
            let mut cur_y = box_top + d(11);
            if !chips.is_empty() {
                let inner_w = box_w - d(20);
                let mut cx = 0;
                for (key, name, preview) in chips {
                    let tw = plan.text_size(1, &name, d(160), false).0;
                    let thumb_w = if preview.is_some() { d(34) } else { 0 };
                    let cw = (tw + thumb_w + d(38)).clamp(d(84).min(chip_max), chip_max);
                    if cx > 0 && cx + cw > inner_w {
                        cur_y += chip_h + chip_gap;
                        cx = 0;
                    }
                    let left = box_l + d(10) + cx;
                    plan.attachment(
                        &key,
                        &name,
                        preview,
                        RECT {
                            left,
                            top: cur_y,
                            right: left + cw,
                            bottom: cur_y + chip_h,
                        },
                        p.input_hex,
                    );
                    cx += cw + chip_gap;
                }
                cur_y += chip_h + d(8);
            }

            // Borderless EDIT inside composer card
            let edit_r = RECT {
                left: box_l + pad_x,
                top: cur_y,
                right: box_l + box_w - pad_x,
                bottom: cur_y + edit_h,
            };
            plan.add_bg(
                "composer",
                Kind::Edit(true, false),
                Skin::Entry,
                &edit_val,
                edit_r.left,
                edit_r.top,
                edit_r.right - edit_r.left,
                edit_r.bottom - edit_r.top,
                p.input_hex,
            );

            // Single bottom toolbar row: Attach + Voice + Watch + Model + Tasks (left), Jump/Progress + Send/Stop (right)
            let bar_y = edit_r.bottom + d(4);
            let send_entry = buttons.iter().find(|(k, _)| k == "send" || k == "cancel");
            let voice = buttons.iter().find(|(k, _)| k == "chat.voice");
            let watch = buttons.iter().find(|(k, _)| k == "chat.watch");
            let task = buttons.iter().find(|(k, _)| k == "chat.tasks");
            let long_model = buttons
                .iter()
                .any(|(k, label)| k == "chat.models" && label.chars().count() > 7);
            let slots = composer_slots(
                box_l,
                box_w,
                bar_y,
                dpi,
                chrome.narrow,
                send_entry.is_some(),
                voice.is_some(),
                watch.is_some(),
                task.is_some(),
                long_model,
            );

            if let Some((k, label)) = buttons.iter().find(|(k, _)| k == "attach") {
                plan.add_bg(
                    k,
                    Kind::Button,
                    Skin::ComposerAction {
                        icon: 0xE723,
                        active: false,
                    },
                    label,
                    slots.attach.left,
                    slots.attach.top,
                    slots.attach.right - slots.attach.left,
                    slots.attach.bottom - slots.attach.top,
                    p.input_hex,
                );
            }
            if let (Some((k, label)), Some(vr)) = (voice, slots.voice) {
                let active = matches!(label.as_str(), "停麦" | "转写中");
                let icon = if label == "停麦" { 0xE71A } else { 0xE720 };
                plan.add_bg(
                    k,
                    Kind::Button,
                    Skin::ComposerAction { icon, active },
                    label,
                    vr.left,
                    vr.top,
                    vr.right - vr.left,
                    vr.bottom - vr.top,
                    p.input_hex,
                );
            }
            if let (Some((k, label)), Some(wr)) = (watch, slots.watch) {
                let active = matches!(label.as_str(), "看屏·开" | "看屏中");
                plan.add_bg(
                    k,
                    Kind::Button,
                    Skin::ComposerAction {
                        icon: 0xE7F4,
                        active,
                    },
                    label,
                    wr.left,
                    wr.top,
                    wr.right - wr.left,
                    wr.bottom - wr.top,
                    p.input_hex,
                );
            }
            if let Some((k, label)) = buttons.iter().find(|(k, _)| k == "chat.models") {
                plan.add_bg(
                    k,
                    Kind::Button,
                    Skin::ComposerAction {
                        icon: 0xE9E9,
                        active: label == "收起模型",
                    },
                    label,
                    slots.model.left,
                    slots.model.top,
                    slots.model.right - slots.model.left,
                    slots.model.bottom - slots.model.top,
                    p.input_hex,
                );
            }
            if let (Some((k, label)), Some(tr)) = (task, slots.task) {
                plan.add_bg(
                    k,
                    Kind::Button,
                    Skin::ComposerAction {
                        icon: 0xE9D5,
                        active: false,
                    },
                    label,
                    tr.left,
                    tr.top,
                    tr.right - tr.left,
                    tr.bottom - tr.top,
                    p.input_hex,
                );
            }
            if let (Some((k, label)), Some(sr)) = (send_entry, slots.send) {
                plan.add_bg(
                    k,
                    Kind::Button,
                    Skin::SendBtn {
                        stop: k == "cancel",
                    },
                    label,
                    sr.left,
                    sr.top,
                    sr.right - sr.left,
                    sr.bottom - sr.top,
                    p.input_hex,
                );
            }

            if let Some(unread) = jump {
                plan.add_bg(
                    "nav.jump_latest",
                    Kind::Button,
                    Skin::JumpLatest(unread),
                    if unread {
                        "有新消息"
                    } else {
                        "回到最新"
                    },
                    slots.jump.left,
                    slots.jump.top,
                    slots.jump.right - slots.jump.left,
                    slots.jump.bottom - slots.jump.top,
                    p.input_hex,
                );
            } else if let Some(text) = ui.chat_progress {
                plan.add_bg(
                    "chat.progress",
                    Kind::Label,
                    Skin::ChatProgress,
                    text,
                    slots.jump.left,
                    slots.jump.top,
                    slots.jump.right - slots.jump.left,
                    slots.jump.bottom - slots.jump.top,
                    p.input_hex,
                );
            }
            bottom = box_top - d(8);
            if status_h > 0 {
                bottom -= status_h;
                plan.add(
                    "nav.feedback",
                    Kind::Label,
                    Skin::Text(Tone::Muted),
                    &status,
                    box_l,
                    bottom + d(4),
                    box_w,
                    status_h - d(6),
                );
            }
        } else if !footer.is_empty() {
            plan.content_x = chrome.col_x;
            plan.content_w = chrome.col_w;
            let start = plan.items.len();
            let height = plan.flow(footer, app.form(), None);
            bottom -= height;
            for item in &mut plan.items[start..] {
                item.y += bottom;
            }
            plan.add(
                "",
                Kind::Label,
                Skin::Hairline,
                "",
                chrome.col_x,
                bottom - d(9),
                chrome.col_w,
                1,
            );
            bottom -= d(10);
        }

        // ---- Scrollable body ----
        plan.panel = RECT {
            left: chrome.left,
            top: chrome.top_chrome,
            right: w,
            bottom: bottom.max(chrome.top_chrome + d(90)),
        };
        plan.scroll = true;
        plan.bg_hex = p.surface_hex;
        // Translate centered col_x into `area` child coordinates (minus right 12px slim scrollbar lane)
        let scroll_lane = d(16);
        let max_area_w = (w - chrome.left - chrome.pad - chrome.pad.max(scroll_lane)).max(d(110));
        let inner_w = chrome.col_w.min(max_area_w);
        plan.content_w = inner_w;
        plan.content_x = chrome.col_x - chrome.left;
        // Fixed subnavigation remains reachable when a long form scrolls.
        if let Some(Node::Sections(_, items)) = ui.rows.first() {
            let menu_width = d(164);
            let needed = items.len() as i32 * d(42);
            if inner_w >= d(650) && needed + d(18) <= plan.panel.bottom - plan.panel.top {
                let Node::Sections(selected, items) = ui.rows.remove(0) else {
                    unreachable!()
                };
                // The fixed menu starts at the padded column, not at the
                // sidebar boundary. Keep its rounded ends and separator
                // clear of the scrolling child regardless of sibling Z order.
                let divider = chrome.col_x + menu_width + d(10);
                let form_left = chrome.col_x + menu_width + d(20);
                plan.panel.left = divider + d(6);
                plan.content_x = form_left - plan.panel.left;
                plan.content_w = chrome.col_x + inner_w - form_left;
                plan.scroll = false;
                for (index, (key, label)) in items.into_iter().enumerate() {
                    plan.add(
                        &key,
                        Kind::Button,
                        Skin::Section(key == selected),
                        &label,
                        chrome.col_x,
                        plan.panel.top + d(14) + (index as i32) * d(42),
                        menu_width,
                        d(36),
                    );
                }
                plan.add(
                    "",
                    Kind::Label,
                    Skin::Hairline,
                    "",
                    divider,
                    plan.panel.top + d(14),
                    1,
                    plan.panel.bottom - plan.panel.top - d(28),
                );
                plan.scroll = true;
            }
        }

        let body_start = plan.items.len();
        // A different number of controls in the narrow header must not shift
        // the identity of every bubble (and therefore the reading anchor).
        plan.serial = 100;
        // Keep the first few messages in place while the reply is arriving
        // or the draft grows. Only push them up once the page fills up.
        let conversation = is_chat
            && ui.rows.iter().any(|n| {
                matches!(
                    n,
                    Node::Label(Tone::User | Tone::Assistant, _) | Node::Picture(_)
                )
            });
        plan.total = plan.flow(ui.rows, app.form(), ui.active_filter.as_deref()) + d(24);
        let spare = if conversation {
            let lead = ((h - chrome.top_chrome - d(110)).max(0) / 4).min(d(144));
            (plan.panel.bottom - plan.panel.top - plan.total).clamp(0, lead)
        } else {
            0
        };
        for row in &mut plan.items[body_start..] {
            row.y += d(14) + spare;
        }
        if spare > 0 {
            for r in &mut plan.card_boxes {
                r.top += spare;
                r.bottom += spare;
            }
            for (r, _, in_scroll) in &mut plan.field_boxes {
                if *in_scroll {
                    r.top += spare;
                    r.bottom += spare;
                }
            }
        }

        ReleaseDC(root, dc);
        plan
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connector_and_bridge_actions_stay_in_bounds_on_a_memory_dc() {
        // Exercise actual Win32 font metrics and production wrapping. No
        // window, input events, registry or on-screen pixels are involved.
        for dpi in [96, 120, 144, 168, 192] {
            for dark in [false, true] {
                let art = Paint::new(dpi, dark);
                for logical in [344, 360, 394, 480, 640, 720, 1016] {
                    let width = scale(logical, dpi);
                    let chrome = compute_chrome(width, scale(560, dpi), dpi, false);
                    let dc = unsafe { CreateCompatibleDC(null_mut()) };
                    assert!(!dc.is_null());
                    let mut plan = Plan {
                        panel: unsafe { zeroed() },
                        items: vec![],
                        total: 0,
                        waiting: false,
                        left: chrome.left,
                        top_chrome: chrome.top_chrome,
                        composer_box: None,
                        composer_lines: 0,
                        field_boxes: vec![],
                        card_boxes: vec![],
                        dpi,
                        dc,
                        fonts: art.fonts,
                        p: art.p,
                        content_x: 0,
                        content_w: chrome.col_w,
                        scroll: true,
                        serial: 0,
                        bg_hex: art.p.side_hex,
                    };
                    let mut ui = crate::ui::Ui::default();
                    ui.toolbar(
                        crate::plugins::PLUGIN_FILTERS,
                        &[("install", "从文件安装"), ("refresh", "刷新")],
                    );
                    ui.entry(
                        "模型连接器",
                        "让外部助手参与任务。可选数量按聊天开关统计，未检查登录。",
                        "可选 20 / 已接入 32",
                        &[("plugins", "管理")],
                    );
                    ui.entry(
                        "平台桥接器",
                        "连接消息平台",
                        "1 已启用 / 1 已接入",
                        &[("category", "收起")],
                    );
                    ui.entry(
                        "OneBot v11",
                        "QQ 私聊、群消息和任务通知",
                        "已启用 · 未就绪",
                        &[("details", "管理"), ("switch", "停用")],
                    );
                    ui.entry(
                        "其他",
                        "尚未分类的插件",
                        "0 已启用 / 0 已接入",
                        &[("others", "展开")],
                    );
                    ui.tree_entry(
                        "branch.close.a",
                        crate::ui::TreeRole::Provider(true),
                        "服务名称 · host.example.invalid:18444 · 账户 2",
                        "",
                        "2 个模型",
                        &[("svc", "编辑"), ("add", "+ 模型")],
                    );
                    ui.tree_entry(
                        "leaf",
                        crate::ui::TreeRole::Model(true),
                        "长模型名称-2026-instruct",
                        "文字 · 工具调用",
                        "当前使用",
                        &[("edit", "编辑"), ("del", "删除")],
                    );
                    let h = plan.flow(ui.rows, &mut HashMap::new(), Some("platform_bridge"));
                    let keys = [
                        "all",
                        "connectors",
                        "platform_bridge",
                        "appearance",
                        "install",
                        "refresh",
                    ];
                    for k in keys.into_iter().chain([
                        "plugins",
                        "category",
                        "details",
                        "switch",
                        "others",
                        "branch.close.a",
                        "svc",
                        "add",
                        "leaf",
                        "edit",
                        "del",
                    ]) {
                        let item = plan
                            .items
                            .iter()
                            .find(|item| item.name == k)
                            .expect("entry button");
                        assert!(
                            item.w > 0
                                && item.x >= 0
                                && item.x + item.w <= chrome.col_w
                                && item.y >= 0
                                && item.y + item.h <= h,
                            "{logical}@{dpi} {k}"
                        );
                        for other in plan
                            .items
                            .iter()
                            .filter(|it| it.name != k && keys.contains(&it.name.as_str()))
                        {
                            assert!(
                                item.x + item.w <= other.x
                                    || other.x + other.w <= item.x
                                    || item.y + item.h <= other.y
                                    || other.y + other.h <= item.y,
                                "overlap {k} {} {logical}@{dpi}",
                                other.name
                            );
                        }
                    }
                    unsafe {
                        DeleteDC(dc);
                    }
                }
            }
        }
    }

    #[test]
    fn track2_live_controls_watch_picker_and_probes_stay_in_bounds_and_non_overlapping() {
        use crate::ui::{Ctx, Event, Page, Ui};
        use serde_json::json;
        use std::collections::HashSet;

        // 1. Chat screen with watch card open in application-window picker mode.
        let mut chat = crate::chat::Screen::default();
        let mut chat_cx = Ctx::default();
        chat.on(&Event::Open(String::new()), &mut chat_cx);
        chat.on(
            &Event::Reply(
                "chat.cfg".into(),
                Ok(json!({
                    "vision": { "enabled": true },
                    "watcher": { "enabled": true, "idle_only": true },
                    "voice_input": {
                        "enabled": true,
                        "mode": "toggle",
                        "ptt_hotkey": "Alt+Space",
                        "wake_word": { "enabled": false }
                    }
                })),
            ),
            &mut chat_cx,
        );
        chat.on(
            &Event::Reply(
                "chat.state".into(),
                Ok(json!({
                    "state": { "voice_state": "idle", "watcher_enabled": true }
                })),
            ),
            &mut chat_cx,
        );
        chat.on(
            &Event::Push(
                "voice_state_changed".into(),
                json!({
                    "state": "idle",
                    "detail": "麦克风就绪，可按快捷键或点击底部按钮开始语音听写。"
                }),
            ),
            &mut chat_cx,
        );
        chat.on(&Event::Action("chat.watch".into()), &mut chat_cx);
        chat_cx.set("chat.watch.scope", "application");
        chat.on(&Event::Action("chat.watch.scope".into()), &mut chat_cx);
        chat.on(
            &Event::Reply(
                "chat.watch.windows".into(),
                Ok(json!({
                    "windows": [
                        {
                            "title": "Visual Studio Code - d:\\mea-pet-rs\\apps\\meapet-native-panel\\src\\chat.rs（超长中文与ASCII混合窗口标题测试 2026）",
                            "width": 1920,
                            "height": 1080
                        },
                        {
                            "title": "Mozilla Firefox — 技术文档与布局回归验证",
                            "width": 1440,
                            "height": 900
                        },
                        {
                            "title": "Windows Terminal",
                            "width": 1200,
                            "height": 800
                        }
                    ]
                })),
            ),
            &mut chat_cx,
        );

        // 2. Doctor screen loaded with probes idle AND with a probe result summary.
        let make_doctor = |with_result: bool| {
            let mut doctor = crate::doctor::Screen::default();
            let mut cx = Ctx::default();
            doctor.on(&Event::Open(String::new()), &mut cx);
            doctor.on(
                &Event::Reply(
                    "report_1".into(),
                    Ok(json!({
                        "summary": { "chat": "ready", "memory": "ready" },
                        "tts": {
                            "enabled": true,
                            "active_engine": "sherpa_onnx",
                            "sherpa_onnx": { "state": "ready" }
                        },
                        "audio": { "status": { "state": "ready" } },
                        "voice": {
                            "enabled": true,
                            "mode": "toggle",
                            "input_devices": { "count": 2 },
                            "asr": { "state": "ready" }
                        },
                        "vision": { "state": "ready" },
                        "watcher": { "enabled": true },
                        "onebot": { "state": "running" },
                        "companion_mcp": { "state": "disabled" }
                    })),
                ),
                &mut cx,
            );
            doctor.on(&Event::Action("expand".into()), &mut cx);
            if with_result {
                doctor.on(&Event::Action("probe.tts_audition".into()), &mut cx);
                doctor.on(
                    &Event::Reply(
                        "probe.tts_audition".into(),
                        Ok(json!({
                            "ok": true,
                            "target": "tts_audition",
                            "duration_ms": 1250,
                            "synthesis_ms": 320,
                            "played": true
                        })),
                    ),
                    &mut cx,
                );
            }
            doctor
        };
        let doctor_idle = make_doctor(false);
        let doctor_done = make_doctor(true);

        // 3. Settings screen on "audio" group with mics, ready/missing voice packs, and TTS audition result.
        let mut audio_cfg = serde_json::to_value(meapet_config::ConfigV2::default()).unwrap();
        audio_cfg["tts"]["enabled"] = json!(true);
        audio_cfg["tts"]["engine"] = json!("sherpa_onnx");
        audio_cfg["voice_input"]["enabled"] = json!(true);
        audio_cfg["voice_input"]["input_device_name"] = json!("Saved Legacy USB Mic");
        let mut settings_audio = crate::settings::Screen::default();
        let mut audio_cx = Ctx::default();
        settings_audio.on(&Event::Open("audio".into()), &mut audio_cx);
        settings_audio.on(&Event::Reply("config".into(), Ok(audio_cfg)), &mut audio_cx);
        settings_audio.on(
            &Event::Reply(
                "audio.mics".into(),
                Ok(json!({
                    "devices": [
                        "USB Condenser Microphone (Realtek High Definition Audio)",
                        "头戴式蓝牙耳机麦克风 Hands-Free AG Audio"
                    ]
                })),
            ),
            &mut audio_cx,
        );
        settings_audio.on(
            &Event::Reply(
                "audio.packs".into(),
                Ok(json!({
                    "packs": [
                        {
                            "kind": "sherpa_onnx",
                            "name": "mea-zh-vits",
                            "path": "C:\\packs\\mea-zh-vits",
                            "ready": true,
                            "files_found": ["model.onnx", "tokens.txt", "lexicon.txt"],
                            "missing_files": []
                        },
                        {
                            "kind": "gpt_sovits",
                            "name": "mea-gsv-custom",
                            "path": "C:\\packs\\mea-gsv-custom",
                            "ready": false,
                            "files_found": ["ref.wav"],
                            "missing_files": ["gpt.ckpt", "sovits.pth"]
                        }
                    ]
                })),
            ),
            &mut audio_cx,
        );
        settings_audio.on(&Event::Action("audio.audition_tts".into()), &mut audio_cx);
        settings_audio.on(
            &Event::Reply(
                "audio.audition_tts".into(),
                Ok(json!({
                    "ok": true,
                    "duration_ms": 980,
                    "synthesis_ms": 215,
                    "played": true
                })),
            ),
            &mut audio_cx,
        );

        // 4. Settings screen on "pet" group with populated live pet controls card.
        let pet_cfg = serde_json::to_value(meapet_config::ConfigV2::default()).unwrap();
        let mut settings_pet = crate::settings::Screen::default();
        let mut pet_cx = Ctx::default();
        settings_pet.on(&Event::Open("pet".into()), &mut pet_cx);
        settings_pet.on(&Event::Reply("config".into(), Ok(pet_cfg)), &mut pet_cx);
        settings_pet.on(
            &Event::Reply(
                "pet.state".into(),
                Ok(json!({
                    "event": "state_snapshot",
                    "id": 1,
                    "state": {
                        "render_mode": "live2d",
                        "standby_click_through": true,
                        "size_factor": 1.2,
                        "live2d_scale": 1.15,
                        "live2d_offset": [0.15, -0.10],
                        "fps": 60,
                        "last_motion": "TapHead",
                        "last_expression": "happy"
                    }
                })),
            ),
            &mut pet_cx,
        );
        settings_pet.on(&Event::Action("pet.live.l2d_preview".into()), &mut pet_cx);
        settings_pet.on(
            &Event::Reply(
                "pet.live.preview".into(),
                Ok(json!({ "width": 512, "height": 640 })),
            ),
            &mut pet_cx,
        );

        // 5. Memory screen with ClearMemory maintenance button alongside overview toolbar.
        let mut memory_screen = crate::memory::Screen::default();
        let mut memory_cx = Ctx::default();
        memory_screen.on(&Event::Open(String::new()), &mut memory_cx);
        memory_screen.on(
            &Event::Reply(
                "overview.1".into(),
                Ok(json!({
                    "mode": "direct",
                    "memory_enabled": true,
                    "sleep_enabled": true,
                    "embedding_enabled": true,
                    "scope": "owner",
                    "scopes": ["owner", "onebot_group:42"],
                    "slot_defs": [{"slot_key": "bio", "label": "近况"}],
                    "profile_slots": [{"slot_key": "bio", "content": "布局回归样本", "locked": false, "scope": "owner"}],
                    "diagnostics": {"pending_consolidation_chats": 3}
                })),
            ),
            &mut memory_cx,
        );

        // 6. Providers editor with all 22 built-in presets loaded and a preset note visible.
        let mut providers_screen = crate::providers::Screen::default();
        let mut providers_cx = Ctx::default();
        providers_screen.on(&Event::Open(String::new()), &mut providers_cx);
        providers_screen.on(
            &Event::Reply(
                "providers-presets".into(),
                Ok(json!({ "presets": meapet_config::builtin_provider_presets() })),
            ),
            &mut providers_cx,
        );
        providers_screen.on(
            &Event::Reply(
                "providers-1".into(),
                Ok(json!({ "model_router": { "providers": [], "models": [] } })),
            ),
            &mut providers_cx,
        );
        providers_screen.on(&Event::Action("add".into()), &mut providers_cx);
        providers_cx.set("provider_protocol", "preset:azure");
        providers_screen.on(
            &Event::Action("provider_protocol".into()),
            &mut providers_cx,
        );

        let screens: [(&str, &dyn Page, bool, &[&str]); 7] = [
            (
                "chat_watch",
                &chat,
                true,
                &[
                    "chat.watch.close",
                    "chat.watch.scope",
                    "chat.watch.window",
                    "chat.watch.now",
                    "chat.watch.refresh_windows",
                    "chat.watcher.toggle",
                    "chat.watch.settings",
                ],
            ),
            (
                "doctor_probes_idle",
                &doctor_idle,
                false,
                &[
                    "probe.direct",
                    "probe.agent",
                    "probe.tts",
                    "probe.tts_audition",
                    "probe.vision",
                ],
            ),
            (
                "doctor_probes_result",
                &doctor_done,
                false,
                &[
                    "probe.direct",
                    "probe.agent",
                    "probe.tts",
                    "probe.tts_audition",
                    "probe.vision",
                ],
            ),
            (
                "settings_audio",
                &settings_audio,
                false,
                &[
                    "audio.test_tts",
                    "audio.audition_tts",
                    "audio.mic_pick",
                    "audio.scan_mics",
                    "audio.scan_packs",
                    "audio.install_onnx",
                    "audio.use_pack:0",
                ],
            ),
            (
                "settings_pet",
                &settings_pet,
                false,
                &[
                    "pet.live.standby",
                    "pet.live.vol_down",
                    "pet.live.vol_up",
                    "pet.live.vol_mute",
                    "pet.live.size_down",
                    "pet.live.size_reset",
                    "pet.live.size_up",
                    "pet.live.refresh",
                    "pet.live.l2d_zoom_out",
                    "pet.live.l2d_zoom_in",
                    "pet.live.l2d_left",
                    "pet.live.l2d_right",
                    "pet.live.l2d_up",
                    "pet.live.l2d_down",
                    "pet.live.l2d_reset",
                    "pet.live.l2d_preview",
                    "pet.live.expr_pick",
                    "pet.live.motion_pick",
                    "pet.live.expr_apply",
                    "pet.live.motion_apply",
                ],
            ),
            (
                "memory_clear",
                &memory_screen,
                false,
                &["reload", "settings", "export", "consolidate", "clear_all"],
            ),
            (
                "providers_presets",
                &providers_screen,
                false,
                &[
                    "provider_protocol",
                    "provider_base",
                    "provider_secret",
                    "provider_model",
                    "test",
                    "save",
                ],
            ),
        ];

        for dpi in [96, 120, 144, 168, 192] {
            for dark in [false, true] {
                let art = Paint::new(dpi, dark);
                for logical in [344, 360, 394, 480, 640, 720, 1016] {
                    let width = scale(logical, dpi);
                    for &(label, page, is_chat, required_keys) in &screens {
                        let chrome = compute_chrome(width, scale(560, dpi), dpi, is_chat);
                        let dc = unsafe { CreateCompatibleDC(null_mut()) };
                        assert!(!dc.is_null());
                        let mut plan = Plan {
                            panel: unsafe { zeroed() },
                            items: vec![],
                            total: 0,
                            waiting: false,
                            left: chrome.left,
                            top_chrome: chrome.top_chrome,
                            composer_box: None,
                            composer_lines: 0,
                            field_boxes: vec![],
                            card_boxes: vec![],
                            dpi,
                            dc,
                            fonts: art.fonts,
                            p: art.p,
                            content_x: 0,
                            content_w: chrome.col_w,
                            scroll: true,
                            serial: 0,
                            bg_hex: art.p.surface_hex,
                        };
                        let mut ui = Ui::default();
                        page.render(&mut ui);
                        let height = plan.flow(ui.rows, &mut HashMap::new(), None);
                        assert!(
                            height > 0,
                            "{label} {logical}@{dpi} dark={dark}: height <= 0"
                        );

                        let mut seen = HashSet::with_capacity(plan.items.len());
                        for item in &plan.items {
                            assert!(
                                seen.insert(item.name.as_str()),
                                "duplicate widget name '{}' in {label} {logical}@{dpi} dark={dark}",
                                item.name
                            );
                            assert!(
                                item.w > 0
                                    && item.h > 0
                                    && item.x >= 0
                                    && item.x + item.w <= chrome.col_w
                                    && item.y >= 0
                                    && item.y + item.h <= height,
                                "out of bounds '{}' ({},{} {}x{}) vs col_w={} h={} in {label} {logical}@{dpi} dark={dark}",
                                item.name,
                                item.x,
                                item.y,
                                item.w,
                                item.h,
                                chrome.col_w,
                                height
                            );
                        }
                        for key in required_keys {
                            assert!(
                                seen.contains(key),
                                "missing expected control '{key}' in {label} {logical}@{dpi} dark={dark}"
                            );
                        }
                        for i in 0..plan.items.len() {
                            let a = &plan.items[i];
                            for b in &plan.items[i + 1..] {
                                let separated = a.x + a.w <= b.x
                                    || b.x + b.w <= a.x
                                    || a.y + a.h <= b.y
                                    || b.y + b.h <= a.y;
                                assert!(
                                    separated,
                                    "overlap between '{}' ({},{} {}x{}) and '{}' ({},{} {}x{}) in {label} {logical}@{dpi} dark={dark}",
                                    a.name,
                                    a.x,
                                    a.y,
                                    a.w,
                                    a.h,
                                    b.name,
                                    b.x,
                                    b.y,
                                    b.w,
                                    b.h
                                );
                            }
                        }

                        unsafe {
                            DeleteDC(dc);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn responsive_chrome_and_single_row_composer_across_all_sizes_and_dpis() {
        let sizes = [
            (1000, 696),
            (1280, 800),
            (640, 840),
            (394, 560),
            (360, 490),
            (1000, 520),
        ];
        for dpi in [96, 120, 144, 192] {
            let d = |n: i32| scale(n, dpi);
            for (lw, lh) in sizes {
                let w = d(lw);
                let h = d(lh);
                let ch = compute_chrome(w, h, dpi, true);
                assert!(ch.col_x >= ch.left, "col_x < left at {lw}x{lh}@{dpi}");
                assert!(
                    ch.col_x + ch.col_w <= w,
                    "col overflows right at {lw}x{lh}@{dpi}"
                );
                let (att, mdl, snd) =
                    composer_toolbar_rects(ch.col_x, ch.col_w, d(400), dpi, ch.narrow, true);
                let snd = snd.expect("send rect");
                // Send/Stop MUST sit on the exact same row and NEVER clip
                assert_eq!(att.top, snd.top);
                assert_eq!(mdl.top, snd.top);
                assert!(
                    att.right <= mdl.left,
                    "attach overlaps model at {lw}x{lh}@{dpi}"
                );
                assert!(
                    mdl.right <= snd.left,
                    "model overlaps send at {lw}x{lh}@{dpi}"
                );
                assert!(
                    snd.right <= ch.col_x + ch.col_w,
                    "send clipped at {lw}x{lh}@{dpi}"
                );

                // Full toolbar with Voice + Watch + Model + Tasks + Jump + Send
                for long_model in [false, true] {
                    let s = composer_slots(
                        ch.col_x,
                        ch.col_w,
                        d(400),
                        dpi,
                        ch.narrow,
                        true,
                        true,
                        true,
                        true,
                        long_model,
                    );
                    let vr = s.voice.expect("voice rect");
                    let wr = s.watch.expect("watch rect");
                    let tr = s.task.expect("task rect");
                    let sr = s.send.expect("send rect");
                    assert_eq!(s.attach.top, sr.top);
                    assert_eq!(vr.top, sr.top);
                    assert_eq!(wr.top, sr.top);
                    assert_eq!(s.model.top, sr.top);
                    assert_eq!(tr.top, sr.top);
                    assert_eq!(s.jump.top, sr.top);
                    assert!(
                        s.attach.right <= vr.left,
                        "attach overlaps voice at {lw}x{lh}@{dpi}"
                    );
                    assert!(
                        vr.right <= wr.left,
                        "voice overlaps watch at {lw}x{lh}@{dpi}"
                    );
                    assert!(
                        wr.right <= s.model.left,
                        "watch overlaps model at {lw}x{lh}@{dpi}"
                    );
                    assert!(
                        s.model.right <= tr.left,
                        "model overlaps task at {lw}x{lh}@{dpi}"
                    );
                    assert!(
                        tr.right <= s.jump.left,
                        "task overlaps jump at {lw}x{lh}@{dpi}"
                    );
                    assert!(
                        s.jump.right <= sr.left,
                        "jump overlaps send at {lw}x{lh}@{dpi}"
                    );
                    assert!(
                        sr.right <= ch.col_x + ch.col_w,
                        "send clipped at {lw}x{lh}@{dpi}"
                    );
                }

                // Compatibility contract for test-native-panel.mjs:
                if lw <= 394 {
                    let pw = ((w - 2 * d(8) - 3 * d(4)) / 4).min(d(88)).max(d(48));
                    assert!(pw <= 90 * dpi / 96, "narrow nav width {pw} > 90*dpi/96");
                }
                if lw >= 900 {
                    assert!(
                        ch.left - 2 * d(12) > 90 * dpi / 96,
                        "wide nav width must exceed 90*dpi/96"
                    );
                }
            }
        }
    }
}
