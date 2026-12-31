use crate::bridge::{Bridge, Message};
use crate::ui::{Ctx, Effect, Event, Page, Ui};
use meapet_protocol::PanelCommand;
use serde_json::json;
use std::collections::{HashMap, VecDeque};

pub const NAV: [(&str, &str, u16); 8] = [
    ("chat", "对话", 0xE8BD),
    ("growth", "养成", 0xEB51),
    ("memory", "记忆", 0xE82D),
    ("tools", "工具", 0xE90F),
    ("tasks", "任务", 0xE9D5),
    ("plugins", "插件", 0xE74C),
    ("settings", "设置", 0xE713),
    ("doctor", "诊断", 0xE9D9),
];

pub fn title(page: &str) -> &'static str {
    match page {
        "models" => "模型与优先级",
        "providers" => "模型提供商",
        "mcp" => "MCP 服务",
        "skills" => "技能",
        "permissions" => "工具与权限",
        _ => NAV.iter().find(|n| n.0 == page).map_or("MeaPet", |n| n.1),
    }
}
pub fn parent(page: &str) -> &str {
    match page {
        "models" | "providers" | "permissions" => "settings",
        "mcp" => "plugins",
        "skills" => "tasks",
        _ => page,
    }
}

pub enum Shell {
    Ask(String, String, String, String),
    File(String, String),
    Copy(String),
    Focus(String),
    Bottom,
    Follow,
    Show,
    Quit,
}

/// A task proposed by the current chat may ask once in that conversation.
/// No other page's prompt may surface when its origin is in the background.
pub(crate) fn prompt_here(current: &str, origin: &str, key: &str) -> bool {
    current == origin
        || (current == "chat" && origin == "tasks" && key.starts_with("chat_handoff:"))
}

pub struct App {
    bridge: Bridge,
    pages: HashMap<&'static str, (Box<dyn Page>, Ctx)>,
    pub current: String,
    history: Vec<String>,
    pub pending: VecDeque<Shell>,
    pub dirty: bool,
    pub dark: bool,
    pub online: bool,
    theme_changed: bool,
    deferred_chat_follow: bool,
}
impl App {
    pub fn new() -> Result<Self, String> {
        let bridge = Bridge::connect()?;
        let mut pages = HashMap::new();
        macro_rules! register { ($($module:ident),+)=>{$(
            pages.insert(stringify!($module),(Box::<crate::$module::Screen>::default() as Box<dyn Page>,Ctx::default()));
        )+}; }
        register!(
            chat,
            growth,
            memory,
            tools,
            tasks,
            plugins,
            settings,
            doctor,
            models,
            providers,
            mcp,
            permissions,
            skills
        );
        let target = bridge.initial_target();
        bridge.request("shell", "display", PanelCommand::GetConfig);
        let mut app = Self {
            online: bridge.is_connected(),
            bridge,
            pages,
            current: "chat".into(),
            history: vec![],
            pending: VecDeque::new(),
            dirty: true,
            dark: false,
            theme_changed: false,
            deferred_chat_follow: false,
        };
        app.show(&target);
        Ok(app)
    }
    pub fn render(&self) -> Ui {
        let mut ui = Ui::default();
        self.pages[self.current.as_str()].0.render(&mut ui);
        if self.current == "chat" {
            let mut actions = Ui::default();
            self.pages["tasks"].0.chat_actions(&mut actions);
            if !actions.rows.is_empty() {
                let at = ui
                    .rows
                    .iter()
                    .position(|n| matches!(n, crate::ui::Node::Footer))
                    .unwrap_or(ui.rows.len());
                ui.rows.splice(at..at, actions.rows);
            }
        }
        ui
    }
    pub fn form(&mut self) -> &mut HashMap<String, String> {
        &mut self.pages.get_mut(self.current.as_str()).unwrap().1.form
    }
    pub fn status(&self) -> &str {
        &self.pages[self.current.as_str()].1.message
    }
    pub fn active(&mut self, event: Event) {
        self.dispatch(&self.current.clone(), event);
    }
    pub fn action(&mut self, key: &str) {
        // Pending tools only respond to their own controls. The composer always
        // belongs to the conversation, even while a proposal is visible.
        if self.current == "chat" && key.starts_with("task_inline.") {
            self.dispatch("tasks", Event::Action(key.to_owned()));
            return;
        }
        match key.strip_prefix("nav.") {
            Some("theme") => {
                self.dark = !self.dark;
                self.theme_changed = true;
                self.dirty = true;
            }
            Some("back") => self.back(),
            Some(name) if self.current == name => {}
            Some(name) => self.go(name, ""),
            None => self.active(Event::Action(key.into())),
        }
    }
    pub fn back(&mut self) {
        if parent(&self.current) != self.current {
            let previous = self
                .history
                .pop()
                .unwrap_or_else(|| parent(&self.current).to_owned());
            self.navigate(&previous, "");
        } else {
            self.go("chat", "");
        }
    }
    pub fn go(&mut self, page: &str, arg: &str) {
        if self.current != page && parent(page) != page {
            if self.history.len() >= 12 {
                self.history.remove(0);
            }
            self.history.push(self.current.clone());
        } else if parent(page) == page {
            self.history.clear();
        }
        self.navigate(page, arg);
    }
    fn navigate(&mut self, page: &str, arg: &str) {
        if !self.pages.contains_key(page) {
            return;
        }
        if self.current == "chat" && page != "chat" {
            // A push and navigation can arrive in the same IPC pump. A
            // queued chat follow must never affect the destination page.
            let before = self.pending.len();
            self.pending.retain(|cmd| !matches!(cmd, Shell::Follow));
            self.deferred_chat_follow |= self.pending.len() != before;
        }
        self.current = page.to_owned();
        self.dirty = true;
        self.dispatch(page, Event::Open(arg.into()));
    }
    pub(crate) fn take_deferred_chat_follow(&mut self) -> bool {
        self.current == "chat" && std::mem::take(&mut self.deferred_chat_follow)
    }
    fn show(&mut self, target: &str) {
        let name = match target {
            "open_settings" => "settings",
            "open_status" => "doctor",
            "open_growth" => "growth",
            "open_tools" => "tools",
            "open_plugins" => "plugins",
            "open_tasks" => "tasks",
            _ => "chat",
        };
        self.go(name, target);
        self.pending.push_back(Shell::Show);
    }
    pub fn dispatch(&mut self, page: &str, event: Event) {
        let Some((screen, cx)) = self.pages.get_mut(page) else {
            return;
        };
        screen.on(&event, cx);
        if std::mem::take(&mut cx.dirty)
            && (page == self.current || (page == "tasks" && self.current == "chat"))
        {
            self.dirty = true;
        }
        self.flush_effects(page);
    }
    fn flush_effects(&mut self, page: &str) {
        let Some((_, cx)) = self.pages.get_mut(page) else {
            return;
        };
        let commands = std::mem::take(&mut cx.effects);
        for effect in commands {
            match effect {
                Effect::Request(tag, cmd) => self.bridge.request(page, &tag, cmd),
                Effect::Go(name, arg) if page == self.current => self.go(&name, &arg),
                Effect::Go(name, arg)
                    if page == "skills" && name == "tasks" && arg.starts_with('{') =>
                {
                    self.dispatch("tasks", Event::Open(arg));
                }
                Effect::Draft(text) if page == self.current => {
                    self.go("chat", "");
                    self.dispatch("chat", Event::Push("draft".into(), json!({"text":text})));
                }
                Effect::Confirm(k, t, v) if prompt_here(&self.current, page, &k) => {
                    self.pending.push_back(Shell::Ask(page.into(), k, t, v))
                }
                Effect::Confirm(k, _, _) => self.dispatch(page, Event::Confirm(k, false)),
                Effect::File(k) if page == self.current => {
                    self.pending.push_back(Shell::File(page.into(), k))
                }
                Effect::Copy(text) if page == self.current => {
                    self.pending.push_back(Shell::Copy(text))
                }
                Effect::Focus(k) if page == self.current => self.pending.push_back(Shell::Focus(k)),
                Effect::End if page == self.current => self.pending.push_back(Shell::Bottom),
                Effect::Follow if page == self.current => self.pending.push_back(Shell::Follow),
                Effect::Follow if page == "chat" => self.deferred_chat_follow = true,
                Effect::Answer(id, label, body) => self.dispatch(
                    "chat",
                    Event::Push(
                        "private_answer".into(),
                        json!({"id":id,"label":label,"body":body}),
                    ),
                ),
                Effect::Material(data) => {
                    self.dispatch("tasks", Event::Push("chat_material".into(), data))
                }
                _ => {}
            }
        }
    }
    pub fn on_ready(&self, post: impl Fn() -> bool + Send + Sync + 'static) {
        self.bridge.on_ready(post);
    }

    pub fn update(&mut self, tick: bool) {
        self.bridge.begin_drain();
        for i in 0..128 {
            let Some(msg) = self.bridge.poll() else { break };
            if i == 127 {
                self.bridge.continue_drain();
            }
            match msg {
                Message::Reply(page, tag, result) if page == "shell" && tag == "display" => {
                    if let Ok(cfg) = result {
                        if !self.theme_changed {
                            self.dark = cfg["ui"]["theme"] == "dark";
                            self.dirty = true;
                        }
                    }
                }
                Message::Reply(page, tag, result) => {
                    self.dispatch(&page, Event::Reply(tag, result))
                }
                Message::Push(kind, value) => {
                    let ev = Event::Push(kind, value);
                    for (id, (screen, cx)) in &mut self.pages {
                        screen.on(&ev, cx);
                        if std::mem::take(&mut cx.dirty) && *id == self.current {
                            self.dirty = true;
                        }
                    }
                    let changed = self
                        .pages
                        .iter()
                        .filter(|(_, (_, cx))| !cx.effects.is_empty())
                        .map(|(&id, _)| id)
                        .collect::<Vec<_>>();
                    for id in changed {
                        self.flush_effects(id);
                    }
                }
                Message::Show(reason) => self.show(&reason),
                Message::Disconnected(reason) => {
                    if let Some((_, cx)) = self.pages.get_mut(self.current.as_str()) {
                        cx.status(&reason);
                    }
                    self.online = false;
                    self.dirty = true;
                }
                Message::Close => self.pending.push_back(Shell::Quit),
            }
        }
        if tick {
            for id in ["chat", "tasks", "skills"] {
                if self.current != id {
                    self.dispatch(id, Event::Tick);
                }
            }
            self.active(Event::Tick);
        }
    }
}
