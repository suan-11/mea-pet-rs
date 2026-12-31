//! Render descriptions for the native pages. All widgets, layout and focus
//! live in the host window. Events are dispatched on its UI thread only.
use meapet_protocol::PanelCommand;
use serde_json::{json, Value};
use std::{collections::HashMap, sync::Arc};

pub trait Page {
    fn render(&self, ui: &mut Ui);
    fn chat_actions(&self, _ui: &mut Ui) {}
    #[allow(dead_code)]
    fn accepts_task_reply(&self) -> bool {
        false
    }
    #[allow(dead_code)]
    fn task_reply(&self, _text: &str) -> Option<String> {
        None
    }
    fn on(&mut self, event: &Event, cx: &mut Ctx);
}

pub enum Event {
    Open(String),
    Action(String),
    Edited(String),
    Reply(String, Result<Value, String>),
    Push(String, Value),
    Tick,
    Confirm(String, bool),
    File(String, String),
}

pub(crate) enum Effect {
    Request(String, PanelCommand),
    Go(String, String),
    Draft(String),
    Confirm(String, String, String),
    File(String),
    Copy(String),
    Answer(String, String, String),
    Material(Value),
    Focus(String),
    End,
    Follow,
}

#[derive(Default)]
pub struct Ctx {
    pub(crate) form: HashMap<String, String>,
    pub(crate) effects: Vec<Effect>,
    pub(crate) dirty: bool,
    pub(crate) message: String,
}
impl Ctx {
    pub fn get(&self, key: &str) -> String {
        self.form.get(key).cloned().unwrap_or_default()
    }
    pub fn checked(&self, key: &str) -> bool {
        self.get(key) == "true"
    }
    pub fn set(&mut self, key: &str, value: &str) {
        self.form.insert(key.into(), value.into());
        self.redraw();
    }
    pub fn reset(&mut self, key: &str) {
        self.form.remove(key);
        self.redraw();
    }
    pub fn clear_form(&mut self) {
        self.form.clear();
        self.redraw();
    }
    pub fn redraw(&mut self) {
        self.dirty = true;
    }
    pub fn status(&mut self, s: &str) {
        self.message = s.to_owned();
        self.redraw();
    }
    pub fn go(&mut self, page: &str, arg: &str) {
        self.effects.push(Effect::Go(page.into(), arg.into()));
    }
    pub fn draft(&mut self, s: &str) {
        self.effects.push(Effect::Draft(s.into()));
    }
    pub fn focus(&mut self, key: &str) {
        self.effects.push(Effect::Focus(key.into()));
    }
    pub fn bottom(&mut self) {
        self.effects.push(Effect::End);
    }
    pub fn follow(&mut self) {
        self.effects.push(Effect::Follow);
    }
    pub fn confirm(&mut self, k: &str, title: &str, message: &str) {
        self.effects
            .push(Effect::Confirm(k.into(), title.into(), message.into()));
    }
    pub fn pick_file(&mut self, k: &str) {
        self.effects.push(Effect::File(k.into()));
    }
    pub fn copy(&mut self, text: &str) {
        self.effects.push(Effect::Copy(text.into()));
    }
    pub fn request(&mut self, tag: &str, cmd: PanelCommand) {
        self.effects.push(Effect::Request(tag.into(), cmd));
    }
    pub fn route(&mut self, tag: &str, request: Value) {
        self.request(tag, PanelCommand::ModelRoute { request });
    }
    pub fn skill(&mut self, tag: &str, request: Value) {
        self.request(tag, PanelCommand::SkillTask { request });
    }
    pub fn save_config(&mut self, tag: &str, config: Value) {
        self.request(
            tag,
            PanelCommand::SaveConfig {
                config_json: config.to_string(),
            },
        );
    }
    pub fn answer(&mut self, id: &str, label: &str, body: &str) {
        self.effects
            .push(Effect::Answer(id.into(), label.into(), body.into()));
    }
    pub fn material(&mut self, id: &str, request: &str, body: &str) {
        self.effects.push(Effect::Material(
            json!({"turn_id":id,"request":request,"body":body}),
        ));
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tone {
    Heading,
    Body,
    Muted,
    Warning,
    Progress,
    User,
    Assistant,
}
pub(crate) type Choices = Vec<(String, String)>;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TreeRole {
    Provider(bool), // expanded
    Model(bool),    // selected
    Automatic(bool),
}
pub(crate) enum Node {
    Greeting,
    Label(Tone, String),
    Pair(String, String),
    Field {
        key: String,
        label: String,
        initial: String,
        lines: usize,
        secret: bool,
    },
    Check(String, String, bool),
    CheckRow(String, String, bool, Choices),
    Select(String, String, String, Choices, bool),
    Actions(Choices, bool),
    Toolbar(Choices, Choices),
    Entry(String, String, String, Choices),
    TreeEntry(String, TreeRole, String, String, String, Choices),
    Sections(String, Choices),
    Divider,
    Picture(Arc<Thumbnail>),
    AttachChip {
        key: String,
        name: String,
        preview: Option<Arc<Thumbnail>>,
    },
    CardBegin {
        title: String,
        close_key: Option<String>,
    },
    CardEnd,
    Footer,
}
#[derive(PartialEq)]
pub(crate) struct Thumbnail {
    pub width: i32,
    pub height: i32,
    pub bgra: Vec<u8>,
}
#[derive(Default)]
pub struct Ui {
    pub(crate) chat_progress: Option<&'static str>,
    pub(crate) rows: Vec<Node>,
    pub(crate) active_filter: Option<String>,
}
fn pairs(values: &[(&str, &str)]) -> Choices {
    values
        .iter()
        .map(|(k, t)| (k.to_string(), t.to_string()))
        .collect()
}
impl Ui {
    pub fn heading(&mut self, s: &str) {
        self.rows.push(Node::Label(Tone::Heading, s.into()));
    }
    pub fn text(&mut self, s: &str) {
        self.rows.push(Node::Label(Tone::Body, s.into()));
    }
    pub fn muted(&mut self, s: &str) {
        self.rows.push(Node::Label(Tone::Muted, s.into()));
    }
    pub fn warn(&mut self, s: &str) {
        self.rows.push(Node::Label(Tone::Warning, s.into()));
    }
    pub fn progress(&mut self, s: &str) {
        self.rows.push(Node::Label(Tone::Progress, s.into()));
    }
    pub fn divider(&mut self) {
        self.rows.push(Node::Divider);
    }
    pub fn pair(&mut self, label: &str, value: &str) {
        self.rows.push(Node::Pair(label.into(), value.into()));
    }
    pub fn input(&mut self, k: &str, l: &str, s: &str) {
        self.area(k, l, s, 1);
    }
    pub fn password(&mut self, k: &str, l: &str, s: &str) {
        self.rows.push(Node::Field {
            key: k.into(),
            label: l.into(),
            initial: s.into(),
            lines: 1,
            secret: true,
        });
    }
    pub fn area(&mut self, k: &str, l: &str, s: &str, lines: usize) {
        self.rows.push(Node::Field {
            key: k.into(),
            label: l.into(),
            initial: s.into(),
            lines: lines.clamp(1, 16),
            secret: false,
        });
    }
    pub fn check(&mut self, k: &str, l: &str, on: bool) {
        self.rows.push(Node::Check(k.into(), l.into(), on));
    }
    pub fn check_row(&mut self, k: &str, l: &str, on: bool, actions: &[(&str, &str)]) {
        self.rows
            .push(Node::CheckRow(k.into(), l.into(), on, pairs(actions)));
    }
    pub fn select(&mut self, k: &str, l: &str, sel: &str, items: &[(&str, &str)]) {
        self.rows.push(Node::Select(
            k.into(),
            l.into(),
            sel.into(),
            pairs(items),
            false,
        ));
    }
    /// Editable choices always use the visible string as the submitted value.
    pub fn combo(&mut self, k: &str, label: &str, text: &str, options: &[&str]) {
        let values = options
            .iter()
            .map(|&v| (v.to_owned(), v.to_owned()))
            .collect();
        self.rows.push(Node::Select(
            k.into(),
            label.into(),
            text.into(),
            values,
            true,
        ));
    }
    pub fn button(&mut self, k: &str, l: &str) {
        self.actions(&[(k, l)]);
    }
    pub fn primary(&mut self, k: &str, l: &str) {
        self.rows.push(Node::Actions(pairs(&[(k, l)]), true));
    }
    pub fn actions(&mut self, actions: &[(&str, &str)]) {
        self.rows.push(Node::Actions(pairs(actions), false));
    }
    pub fn toolbar(&mut self, left: &[(&str, &str)], right: &[(&str, &str)]) {
        self.rows.push(Node::Toolbar(pairs(left), pairs(right)));
    }
    pub fn entry(&mut self, title: &str, detail: &str, status: &str, actions: &[(&str, &str)]) {
        self.rows.push(Node::Entry(
            title.into(),
            detail.into(),
            status.into(),
            pairs(actions),
        ));
    }
    pub(crate) fn tree_entry(
        &mut self,
        key: &str,
        role: TreeRole,
        title: &str,
        detail: &str,
        status: &str,
        actions: &[(&str, &str)],
    ) {
        self.rows.push(Node::TreeEntry(
            key.into(),
            role,
            title.into(),
            detail.into(),
            status.into(),
            pairs(actions),
        ));
    }
    pub fn sections(&mut self, selected: &str, items: &[(&str, &str)]) {
        self.rows
            .push(Node::Sections(selected.into(), pairs(items)));
    }
    pub fn bubble(&mut self, user: bool, text: &str) {
        self.rows.push(Node::Label(
            if user { Tone::User } else { Tone::Assistant },
            text.into(),
        ));
    }
    pub fn picture(&mut self, image: &Arc<Thumbnail>) {
        self.rows.push(Node::Picture(Arc::clone(image)));
    }
    pub fn attach_chip(&mut self, key: &str, name: &str, preview: Option<&Arc<Thumbnail>>) {
        self.rows.push(Node::AttachChip {
            key: key.into(),
            name: name.into(),
            preview: preview.map(Arc::clone),
        });
    }
    pub fn card_begin(&mut self, title: &str, close_key: Option<&str>) {
        self.rows.push(Node::CardBegin {
            title: title.into(),
            close_key: close_key.map(str::to_owned),
        });
    }
    pub fn card_end(&mut self) {
        self.rows.push(Node::CardEnd);
    }
    pub fn footer(&mut self) {
        self.rows.push(Node::Footer);
    }
}
