//! Incremental presentation of an immutable layout plan. Native text widgets stay
//! alive across updates so IME composition, undo, selection and caret survive.
use super::paint::Skin;
use super::*;

#[derive(Clone, Default)]
pub(super) struct Reading {
    offset: i32,
    follow: bool,
    unread: bool,
    anchor: Option<(String, i32)>,
    line: Option<(usize, i32)>,
    transcript: Option<u64>,
}

// The hidden page receives pushes, including duplicate/terminal events. Only
// signal new content if a transcript row actually changed. Compare once on
// departure and return, not on each token. Ignore geometry, theme and controls.
fn transcript_stamp<'a>(items: impl IntoIterator<Item = &'a Item>) -> u64 {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut stamp = 0;
    for item in items {
        if !item.scroll {
            continue;
        }
        let role = match &item.skin {
            Skin::Bubble(layout) => u8::from(layout.user),
            Skin::Image(_) => 2,
            Skin::Text(crate::ui::Tone::Warning) => 3,
            _ => continue,
        };
        // The outgoing controls come from a HashMap, so arrival order must
        // not matter. The key distinguishes repeated identical messages.
        let mut h = DefaultHasher::new();
        (role, &item.name, &item.text).hash(&mut h);
        stamp ^= h.finish();
    }
    stamp
}

impl Reading {
    fn new_while_away(&self, notified: bool, items: &[Item]) -> bool {
        notified
            && !self.follow
            && self
                .transcript
                .is_some_and(|old| old != transcript_stamp(items))
    }

    fn needs_anchor(&self, reflow: bool, chat: bool) -> bool {
        self.offset > 0 && !self.follow && (reflow || (chat && self.line.is_some()))
    }
}

fn rect(r: RECT) -> [i32; 4] {
    [r.left, r.top, r.right, r.bottom]
}
fn same(a: &[RECT], b: &[RECT]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| rect(*x) == rect(*y))
}
fn chrome(c: &Control) -> bool {
    let k = &c.item.name;
    k.starts_with("nav.")
        || (!c.item.scroll && matches!(c.item.skin, Skin::Brand | Skin::Title | Skin::Hairline))
}
fn cacheable(page: &str, controls: &HashMap<String, Control>) -> bool {
    matches!(
        page,
        "chat" | "memory" | "tools" | "plugins" | "tasks" | "growth" | "doctor"
    ) && controls.len() <= 176
        && !controls
            .values()
            .any(|c| matches!(c.item.kind, Kind::Edit(_, true)))
}
// Only retain passive row labels and the two inventory button families. Reuse
// requires a matching page, key, kind and parent. Hidden HWNDs are never in the
// active action map or tab order. No draft or password belongs in this pool.
fn reusable_row(page: &str, item: &Item) -> bool {
    item.scroll
        && matches!(page, "tools" | "plugins")
        && match item.kind {
            Kind::Label => item.name.starts_with('~'),
            Kind::Button => item.name.starts_with("skill_") || item.name.starts_with("inspect_"),
            _ => false,
        }
}
const COMMON: u32 =
    SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOOWNERZORDER | SWP_NOREDRAW | SWP_NOCOPYBITS;
#[derive(Clone, Copy)]
struct Placement {
    win: HWND,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    flags: u32,
}
impl Placement {
    fn show(win: HWND, i: &Item, y: i32) -> Self {
        Self {
            win,
            x: i.x,
            y: i.y - y,
            w: i.w,
            h: i.h,
            flags: COMMON | SWP_SHOWWINDOW,
        }
    }
    fn hide(win: HWND) -> Self {
        Self {
            win,
            x: 0,
            y: 0,
            w: 0,
            h: 0,
            flags: COMMON | SWP_HIDEWINDOW | SWP_NOSIZE | SWP_NOMOVE,
        }
    }
}
// All children of one parent move as a single transaction. A failed batch
// has not moved its windows; recover without abandoning a half-drawn page.
unsafe fn place(batch: &[Placement]) {
    if batch.is_empty() {
        return;
    }
    let mut hd = BeginDeferWindowPos(batch.len() as i32);
    for p in batch {
        if hd.is_null() {
            break;
        }
        hd = DeferWindowPos(hd, p.win, null_mut(), p.x, p.y, p.w, p.h, p.flags);
    }
    if hd.is_null() || EndDeferWindowPos(hd) == 0 {
        for p in batch {
            SetWindowPos(p.win, null_mut(), p.x, p.y, p.w, p.h, p.flags);
        }
    }
}
fn changed(old: &Item, new: &Item) -> bool {
    old.text != new.text || old.skin != new.skin || old.bg_hex != new.bg_hex
}

impl Window {
    fn jump(&self) -> Option<bool> {
        (self.screen == "chat"
            && !self.follow
            && (self.unread || self.extent - self.offset > self.view / 2))
            .then_some(self.unread)
    }
    fn reading(&self) -> Reading {
        let offset = self.offset;
        let first = self
            .widgets
            .values()
            .map(|c| &c.item)
            .filter(|i| i.scroll && i.y + i.h > offset && i.y < offset + self.view)
            .min_by_key(|i| (i.y, i.x));
        let line = first.and_then(|i| {
            let Skin::Bubble(layout) = &i.skin else {
                return None;
            };
            if self.follow || offset <= i.y {
                return None;
            }
            if let Some((key, source, delta)) = &self.reading_line {
                if *key == i.name && layout.line_top(*source) == Some(offset - i.y + delta) {
                    return Some((*source, *delta));
                }
            }
            layout.mark(offset - i.y)
        });
        Reading {
            offset,
            follow: self.follow,
            unread: self.unread,
            anchor: first.map(|i| (i.name.clone(), i.y - offset)),
            line,
            transcript: None,
        }
    }
    unsafe fn publish_scroll(&self) {
        SCROLL_INFO_STATE.set((self.view + self.extent, self.view, self.offset));
        // Keep a read-only, non-text position for native accessibility and tests.
        SetPropW(
            self.area,
            w("MeaPet.ScrollPosPlusOne").as_ptr(),
            (self.offset as usize + 1) as HANDLE,
        );
    }
    pub(super) unsafe fn border(&self, win: HWND) {
        let pair = PAINT.with(|state| {
            let g = state.borrow();
            if COMPOSER_HWND.get() == win as usize {
                return g.composer_box.map(|r| (self.root, r));
            }
            g.field_boxes
                .iter()
                .find(|(_, _, h)| *h == win as usize)
                .map(|(r, flow, _)| {
                    let mut r = *r;
                    if *flow {
                        r.top -= self.offset;
                        r.bottom -= self.offset;
                    }
                    (if *flow { self.area } else { self.root }, r)
                })
        });
        if let Some((parent, b)) = pair {
            InvalidateRect(parent, &b, 0);
        }
    }
    pub(super) unsafe fn redraw(&mut self) {
        self.app.dirty = false;
        if IsIconic(self.root) != 0 {
            return;
        }
        BUSY.set(true);
        let dpi = GetDpiForWindow(self.root).max(96) as i32;
        let theme = self.dpi != dpi || self.dark != self.app.dark;
        let page = self.screen != self.app.current;
        let mut before = self.resume_reading.take().unwrap_or_else(|| self.reading());
        if page && self.screen == "chat" && !before.follow {
            before.transcript = Some(transcript_stamp(self.widgets.values().map(|c| &c.item)));
        }
        let prev_offset = self.offset;
        let prev_extent = self.extent;
        let previous_rect = rect(self.panel_rect);
        let mut old = std::mem::take(&mut self.widgets);
        let mut discard = Vec::new();
        let mut restored = false;
        let mut parked = None;
        if page || theme {
            self.stop_wheel();
            bubble::close();
            combos::close();
            if self.dragging_scroll && GetCapture() == self.area {
                ReleaseCapture();
            }
            self.dragging_scroll = false;
        }
        if page {
            if !self.screen.is_empty() {
                self.saved.insert(self.screen.clone(), before.clone());
            }
            let mut previous: HashMap<_, _> = old.extract_if(|_, ctrl| !chrome(ctrl)).collect();
            if let Some(i) = self.cache.iter().position(|(p, _)| p == &self.app.current) {
                if let Some((_, cached)) = self.cache.remove(i) {
                    old.extend(cached);
                    restored = true;
                }
            }
            if cacheable(&self.screen, &previous) && !theme {
                parked = Some((self.screen.clone(), previous));
            } else {
                discard.extend(previous.drain().map(|(_, v)| v));
            }
            self.screen = self.app.current.clone();
        }
        let pos = if page {
            self.saved
                .get(&self.screen)
                .cloned()
                .unwrap_or_else(|| Reading {
                    follow: self.screen == "chat",
                    ..Default::default()
                })
        } else {
            before
        };
        self.offset = pos.offset;
        self.follow = pos.follow;
        self.unread = pos.unread;
        // Release old fonts only *after* every native control has the new font.
        let mut previous_paint = None;
        if theme {
            discard.extend(self.folded.drain().map(|(_, c)| c));
            for (_, c) in self.cache.drain(..) {
                discard.extend(c.into_values());
            }
            self.dpi = dpi;
            self.dark = self.app.dark;
            previous_paint = Some(PAINT.with(|p| p.replace(Paint::new(dpi, self.dark))));
            theme_frame(self.root, paint::Palette::new(self.dark));
        }
        let jump = self.jump();
        let mut p = Plan::make(self.root, &mut self.app, dpi, jump);
        self.unread |= pos.new_while_away(self.app.take_deferred_chat_follow(), &p.items);
        // Reuse only the thumbnail already in this chat. No second file
        // access and no new top-level windows. A removed image or navigation
        // invalidates the view before another control can inherit its key.
        self.photo_preview = self.photo_preview.take().filter(|(key,img)|
            self.screen=="chat" && p.items.iter().any(|i| {
                i.name == *key && matches!(&i.skin, Skin::AttachChip {preview:Some(current)} | Skin::Image(current)
                    if std::sync::Arc::ptr_eq(img,current))
            }));
        let preview = self.photo_preview.is_some();
        if let Some((_, img)) = &self.photo_preview {
            p.items.push(Item {
                name: "chat.preview.close".into(),
                kind: Kind::Button,
                skin: Skin::PhotoPreview(img.clone()),
                text: "关闭图片预览".into(),
                bg_hex: PAINT.with(|g| g.borrow().p.surface_hex),
                x: p.panel.left,
                y: p.panel.top,
                w: p.panel.right - p.panel.left,
                h: p.panel.bottom - p.panel.top,
                scroll: false,
            });
        }
        self.panel_rect = p.panel;
        self.view = (p.panel.bottom - p.panel.top).max(1);
        self.extent = (p.total - self.view).max(0);
        // A brief "loading" page has a shorter extent than the actual list.
        // Clamp its own view, but do not replace the reader's previous position.
        if p.waiting && pos.offset > self.extent {
            self.resume_reading = Some(pos.clone());
        }
        let width_changed = previous_rect[2] - previous_rect[0] != p.panel.right - p.panel.left;
        if page || self.follow {
            self.reading_line = None;
        }
        if self.follow {
            self.offset = self.extent;
            self.unread = false;
        } else {
            // A streaming reply can reflow in place, e.g. when a closing
            // Markdown fence changes the font and spacing of earlier lines.
            // Restore the UTF-16 line anchor before clamping to the bottom.
            if pos.needs_anchor(width_changed || page || theme, self.screen == "chat") {
                if let Some((key, delta)) = pos.anchor {
                    if let Some(i) = p.items.iter().find(|i| i.scroll && i.name == key) {
                        self.offset = i.y - delta.clamp(-i.h + 1, self.view);
                        if let (Skin::Bubble(layout), Some((source, dy))) = (&i.skin, pos.line) {
                            if let Some(top) = layout.line_top(source) {
                                self.offset = i.y + top - dy;
                                self.reading_line = Some((key, source, dy));
                            }
                        }
                    }
                }
            }
            self.offset = self.offset.clamp(0, self.extent);
            if self.screen == "chat" && !p.waiting && self.offset == self.extent {
                self.follow = true;
                self.unread = false;
            }
        }
        self.publish_scroll();
        if self.jump() != jump {
            self.app.dirty = true;
            PostMessageW(self.root, WM_NULL, 0, 0);
        }
        let moved = previous_rect != rect(p.panel);
        if moved {
            self.stop_wheel();
        }
        let mut area_dirty =
            theme || page || moved || prev_offset != self.offset || self.extent != prev_extent;
        let mut root_dirty = theme || moved;
        let font = PAINT.with(|s| {
            let mut g = s.borrow_mut();
            area_dirty |= !same(&g.card_boxes, &p.card_boxes);
            root_dirty |= g.composer_box.map(rect) != p.composer_box.map(rect)
                || g.rail_width != p.left
                || g.top_chrome != p.top_chrome;
            g.composer_box = p.composer_box;
            g.card_boxes = p.card_boxes;
            g.rail_width = p.left;
            g.top_chrome = p.top_chrome;
            if page {
                g.scroll_hover = false;
                g.hover_edit = None;
                g.hovered = None;
            }
            g.fonts[0]
        });
        let mut root_updates = Vec::new();
        let mut area_updates = Vec::new();
        let mut dirty = Vec::new();
        // Hide the transcript as one child, retaining its real scroll position,
        // message controls and ongoing stream. Never scroll a hidden page.
        let showing_preview = GetWindowLongW(self.area, GWL_STYLE) as u32 & WS_VISIBLE == 0;
        let switch_preview = preview != showing_preview;
        if moved || switch_preview {
            root_updates.push(Placement {
                win: self.area,
                x: p.panel.left,
                y: p.panel.top,
                w: p.panel.right - p.panel.left,
                h: self.view,
                flags: COMMON
                    | if preview {
                        SWP_HIDEWINDOW
                    } else {
                        SWP_SHOWWINDOW
                    },
            });
            root_dirty = true;
            area_dirty = true;
        }
        self.sequence.clear();
        let mut fields = Vec::new();
        let focus = GetFocus();
        for item in p.items {
            let name = item.name.clone();
            if self.widgets.contains_key(&name) {
                continue;
            }
            let mut unfolded = false;
            let prior = old
                .remove(&name)
                .or_else(|| {
                    if !reusable_row(&self.screen, &item) {
                        return None;
                    }
                    let row = self.folded.remove(&(self.screen.clone(), name.clone()));
                    unfolded = row.is_some();
                    row
                })
                .and_then(|c| {
                    if (c.item.kind == item.kind
                        || matches!(
                            (&c.item.kind, &item.kind),
                            (Kind::Select(_, true), Kind::Select(_, true))
                        ))
                        && c.item.scroll == item.scroll
                        && bubble::selectable(&c.item) == bubble::selectable(&item)
                    {
                        Some(c)
                    } else {
                        discard.push(c);
                        None
                    }
                });
            let owner = if item.scroll { self.area } else { self.root };
            let win = prior.as_ref().map_or_else(
                || Control::create(owner, &item.kind, &item, item.w),
                |c| c.win,
            );
            if win.is_null() {
                continue;
            }
            let fresh = prior.is_none();
            let visible_again =
                unfolded || (restored && prior.as_ref().is_some_and(|c| !chrome(c)));
            let content_changed = theme || prior.as_ref().is_none_or(|c| changed(&c.item, &item));
            let position = visible_again
                || prior.as_ref().is_none_or(|c| {
                    let last = &c.item;
                    // Offscreen history can stay parked until it can reappear.
                    // Reposition both bands when the viewport changes size.
                    if item.scroll
                        && item.kind == Kind::Label
                        && !moved
                        && ((last.y + last.h <= prev_offset && item.y + item.h <= self.offset)
                            || (last.y >= prev_offset + self.view
                                && item.y >= self.offset + self.view))
                        && !theme
                    {
                        return false;
                    }
                    i32::from(item.scroll) * (prev_offset - self.offset) + item.y != last.y
                        || last.x != item.x
                        || last.w != item.w
                        || last.h != item.h
                });
            if content_changed {
                let text = if matches!(item.kind, Kind::Edit(..)) {
                    String::new()
                } else {
                    item.text.clone()
                };
                PAINT.with(|g| {
                    g.borrow_mut().styles.insert(
                        win as usize,
                        Art {
                            kind: item.skin.clone(),
                            text,
                            bg_hex: item.bg_hex,
                        },
                    )
                });
            }
            if fresh || theme {
                SendMessageW(win, WM_SETFONT, font as usize, 0);
            }
            let text_changed = prior.as_ref().is_none_or(|c| c.item.text != item.text);
            match &item.kind {
                Kind::Select(entries, editable) => {
                    // A catalog can arrive while the owner is typing. Keep the
                    // same native edit child, its draft and its selection.
                    let refill = !fresh && prior.as_ref().is_some_and(|c| c.item.kind != item.kind);
                    let caret = if refill {
                        let sel = SendMessageW(win, CB_GETEDITSEL, 0, 0);
                        SendMessageW(win, CB_RESETCONTENT, 0, 0);
                        Some(sel)
                    } else {
                        None
                    };
                    if fresh || refill {
                        for (_, title) in entries {
                            SendMessageW(win, CB_ADDSTRING, 0, w(title).as_ptr() as isize);
                        }
                    }
                    if text_changed || visible_again || refill {
                        let index = entries
                            .iter()
                            .position(|(key, _)| *key == item.text)
                            .unwrap_or(usize::MAX);
                        if SendMessageW(win, CB_GETCURSEL, 0, 0) as usize != index {
                            SendMessageW(win, CB_SETCURSEL, index, 0);
                        }
                        if *editable && value(win) != item.text {
                            SetWindowTextW(win, w(&item.text).as_ptr());
                        }
                        if let Some(sel) = caret {
                            SendMessageW(win, CB_SETEDITSEL, 0, sel);
                        }
                    }
                }
                Kind::Edit(multi, _) => {
                    if fresh && *multi {
                        edit_scroll::attach(win);
                    }
                    if (fresh || text_changed || visible_again) && value(win) != item.text {
                        SetWindowTextW(win, w(&crlf(&item.text)).as_ptr());
                        SendMessageW(win, EM_SETSEL, usize::MAX, -1);
                        if *multi {
                            edit_scroll::refresh(win);
                        }
                    }
                    if (fresh || theme) && !multi {
                        SendMessageW(win, EM_SETMARGINS, 3, (scale(4, dpi) * 65537) as isize);
                    }
                    if let Some((fr, _, scroll)) = p.field_boxes.iter().find(|(_, k, _)| k == &name)
                    {
                        let mut fr = *fr;
                        if *scroll {
                            fr.top += scale(14, dpi);
                            fr.bottom += scale(14, dpi);
                        }
                        fields.push((fr, *scroll, win as usize));
                    }
                }
                _ => {
                    if text_changed {
                        SetWindowTextW(win, w(&item.text).as_ptr());
                    }
                    if item.kind == Kind::Check {
                        let checked = self.app.form().get(&name).is_some_and(|s| s == "true");
                        if (SendMessageW(win, BM_GETCHECK, 0, 0) != 0) != checked {
                            SendMessageW(win, BM_SETCHECK, usize::from(checked), 0);
                        }
                    }
                }
            }
            if position {
                if item.scroll {
                    area_updates.push(Placement::show(win, &item, self.offset));
                    area_dirty = true;
                } else {
                    root_updates.push(Placement::show(win, &item, 0));
                    root_dirty = true;
                }
            }
            if content_changed || position || theme || (area_dirty && moved && item.scroll) {
                dirty.push((win, item.scroll, item.y, item.h));
            }
            if item.kind != Kind::Label && !(preview && item.scroll) {
                self.sequence.push(win);
            }
            self.widgets.insert(name, Control { win, item });
        }
        PAINT.with(|s| {
            let mut g = s.borrow_mut();
            g.field_boxes = fields;
            g.focused_edit = self
                .widgets
                .values()
                .find(|c| c.win == focus && matches!(c.item.kind, Kind::Edit(..)))
                .map(|c| c.win as usize);
            g.composer_focused = g.focused_edit == Some(COMPOSER_HWND.get());
        });
        if !page && !theme && matches!(self.screen.as_str(), "tools" | "plugins") {
            let free = 48_usize.saturating_sub(self.folded.len());
            for (key, c) in old
                .extract_if(|_, c| reusable_row(&self.screen, &c.item))
                .take(free)
            {
                area_updates.push(Placement::hide(c.win));
                area_dirty = true;
                if let Some(previous) = self.folded.insert((self.screen.clone(), key), c) {
                    discard.push(previous);
                }
            }
        }
        discard.extend(old.into_values());
        // Switch visible children together. Keep navigation and recently used
        // pages alive, but never cache a password form or unbounded task output.
        for c in parked
            .iter()
            .flat_map(|(_, map)| map.values())
            .chain(discard.iter())
        {
            if c.item.scroll {
                area_updates.push(Placement::hide(c.win));
                area_dirty = true;
            } else {
                root_updates.push(Placement::hide(c.win));
                root_dirty = true;
            }
        }
        place(&root_updates);
        place(&area_updates);
        if let Some(c) = self.widgets.get("composer") {
            self.cached_composer_lines =
                (SendMessageW(c.win, EM_GETLINECOUNT, 0, 0) as i32).clamp(1, 6);
            // The first pass during resize must estimate the new wrap. Let
            // EDIT correct it once, without waiting for the next keystroke.
            if p.composer_lines > 0
                && self.cached_composer_lines != p.composer_lines
                && (moved || theme || page)
            {
                self.app.dirty = true;
                PostMessageW(self.root, WM_NULL, 0, 0);
            }
        }
        if let Some(pair) = parked {
            self.cache.push_back(pair);
            if self.cache.len() > 3 {
                if let Some((_, widgets)) = self.cache.pop_front() {
                    discard.extend(widgets.into_values());
                }
            }
        }
        for c in discard {
            c.remove();
        }
        for (win, scroll, y, h) in dirty {
            if !scroll || (y + h > self.offset && y < self.offset + self.view) {
                InvalidateRect(win, null(), 0);
            }
        }
        if root_dirty {
            InvalidateRect(self.root, null(), 0);
        }
        if area_dirty {
            InvalidateRect(self.area, null(), 0);
        }
        drop(previous_paint);
        BUSY.set(false);
    }

    pub(super) unsafe fn move_page(&mut self, target: i32) {
        let jump = self.jump();
        self.resume_reading = None;
        self.reading_line = None;
        let dest = target.clamp(0, self.extent);
        if self.app.current == "chat" {
            self.follow = self.extent == 0 || dest == self.extent;
            if self.follow && self.unread {
                self.unread = false;
                self.app.dirty = true;
            }
        }
        if dest == self.offset {
            return;
        }
        let prior = self.offset;
        self.offset = dest;
        self.app.dirty |= jump != self.jump();
        self.publish_scroll();
        combos::close();
        let batch: Vec<_> = self
            .widgets
            .values()
            .filter(|c| {
                c.item.scroll
                    && !(c.item.kind == Kind::Label
                        && (c.item.y + c.item.h <= prior.min(dest)
                            || c.item.y >= prior.max(dest) + self.view))
            })
            .map(|c| Placement::show(c.win, &c.item, dest))
            .collect();
        place(&batch);
        for p in &batch {
            if p.y + p.h > 0 && p.y < self.view {
                InvalidateRect(p.win, null(), 0);
            }
        }
        InvalidateRect(self.area, null(), 0);
    }
}

#[cfg(test)]
mod reading_tests {
    use super::*;
    use crate::ui::Tone;

    fn row(key: &str, text: &str) -> Item {
        Item {
            name: key.into(),
            kind: Kind::Label,
            skin: Skin::Text(Tone::Warning),
            text: text.into(),
            bg_hex: 0,
            x: 0,
            y: 0,
            w: 400,
            h: 25,
            scroll: true,
        }
    }

    #[test]
    fn background_follow_requires_a_change_in_visible_transcript_content() {
        let mut rows = vec![row("~101", "first"), row("~102", "old")];
        let mut pos = Reading {
            offset: 900,
            transcript: Some(transcript_stamp(&rows)),
            ..Default::default()
        };
        rows.reverse(); // controls are stored in a HashMap
        rows[0].h += 50;
        rows[0].bg_hex = 123;
        let mut footer = row("status", "typing");
        footer.scroll = false;
        rows.push(footer);
        assert!(
            !pos.new_while_away(true, &rows),
            "no false unread for duplicate events or layout changes"
        );
        rows[0].text = "new".into(); // same height and length
        assert!(!pos.new_while_away(false, &rows));
        assert!(pos.new_while_away(true, &rows));
        pos.follow = true;
        assert!(!pos.new_while_away(true, &rows));
    }

    #[test]
    fn a_streaming_line_anchor_is_used_before_clamping_even_at_constant_width() {
        let mut pos = Reading {
            offset: 1270,
            anchor: Some(("~101".into(), -1270)),
            line: Some((234, 0)),
            ..Default::default()
        };
        assert!(pos.needs_anchor(false, true));
        assert!(!pos.needs_anchor(false, false));
        pos.follow = true;
        assert!(!pos.needs_anchor(false, true));
        pos.follow = false;
        pos.line = None;
        assert!(!pos.needs_anchor(false, true));
        assert!(pos.needs_anchor(true, true));
    }
}
