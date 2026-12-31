//! Per-profile local choices. Neither the asset bytes nor their paths are part
//! of the shared model configuration, plugin registry, or panel snapshots.
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use meapet_core::Appearance;
use meapet_pet_window::PetControlHandle;
use serde::{Deserialize, Serialize};

use crate::bubble::SpeechBubbleHost;
use crate::context_menu::ContextMenuAction;

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum Mode {
    #[default]
    Plugin,
    Sprite,
    Live2d,
}

#[derive(Default, Clone, Debug, PartialEq, Deserialize, Serialize)]
struct Choice {
    mode: Mode,
    sprite: Option<PathBuf>,
    model: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    framing: Option<Framing>,
}

// Only camera settings belong to the selected file. Display size and fps
// remain desktop preferences. Never write the local asset into config.json.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
struct Framing {
    scale: f32,
    offset: [f32; 2],
    viewport: meapet_config::Live2dViewport,
}

impl Framing {
    fn automatic() -> Self {
        Self {
            scale: 1.0,
            offset: [0.0; 2],
            viewport: Default::default(),
        }
    }

    fn apply(&self, live: &mut meapet_config::Live2dConfig) {
        live.scale = self.scale;
        [live.offset_x, live.offset_y] = self.offset;
        live.viewport = self.viewport.clone();
    }
}

impl Choice {
    fn select_model(&mut self, path: PathBuf) {
        if self.model.as_ref() != Some(&path) {
            self.framing = None;
        }
        self.model = Some(path);
        self.mode = Mode::Live2d;
    }

    fn scoped_display(&self, raw: &meapet_config::Live2dConfig) -> meapet_config::Live2dConfig {
        let mut display = raw.clone();
        if self.mode == Mode::Live2d {
            self.framing
                .clone()
                .unwrap_or_else(Framing::automatic)
                .apply(&mut display);
        }
        display
    }

    fn read(path: &Path) -> Result<Self, &'static str> {
        let invalid = "无法读取之前的形象选择。右键桌宠，选择“形象”重新指定。";
        match fs::symlink_metadata(path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Ok(meta) if meta.is_file() && meta.len() <= 256 * 1024 => (),
            _ => return Err(invalid),
        }
        serde_json::from_slice(&fs::read(path).map_err(|_| invalid)?).map_err(|_| invalid)
    }

    fn save(&self, path: &Path) -> std::io::Result<()> {
        let json = serde_json::to_vec_pretty(self)?;
        let tmp = path.with_extension(format!("{}.tmp", meapet_config::generate_hex_id(8)));
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        let written = file.write_all(&json).and_then(|_| file.sync_all());
        drop(file);
        let result = written.and_then(|_| fs::rename(&tmp, path));
        if result.is_err() {
            let _ = fs::remove_file(tmp);
        }
        result
    }

    fn fallback_sprite(&self, plugin: &Appearance) -> Option<PathBuf> {
        self.sprite
            .clone()
            .filter(|p| Appearance::check_local(p, false).is_ok())
            .or_else(|| plugin.sprite.clone())
    }

    fn resolve(&self, plugin: &Appearance) -> Result<Appearance, &'static str> {
        match self.mode {
            Mode::Plugin => Ok(plugin.clone()),
            Mode::Sprite => {
                let path = self.sprite.as_deref().ok_or("请先选择一张立绘。")?;
                Appearance::check_local(path, false)?;
                Ok(Appearance {
                    sprite: self.sprite.clone(),
                    ..Default::default()
                })
            }
            Mode::Live2d => {
                if !cfg!(feature = "live2d") {
                    return Err("此版本没有 Live2D 渲染器，请使用立绘或打开支持 Live2D 的版本。");
                }
                let path = self.model.as_deref().ok_or("请先选择一个 Live2D 模型。")?;
                Appearance::check_local(path, true)?;
                Ok(Appearance {
                    model: self.model.clone(),
                    sprite: self.fallback_sprite(plugin),
                    ..Default::default()
                })
            }
        }
    }

    fn choose(&mut self, action: ContextMenuAction) -> Result<bool, String> {
        use ContextMenuAction::*;
        match action {
            ChooseSprite | ChooseLive2d => {
                let live = action == ChooseLive2d;
                if live && !cfg!(feature = "live2d") {
                    return Err("此版本没有 Live2D 渲染器，可以选择 PNG 或 WebP 立绘。".into());
                }
                let Some(path) = crate::appearance_picker::pick(live)? else {
                    return Ok(false);
                };
                if live {
                    self.select_model(path);
                } else {
                    self.sprite = Some(path);
                    self.mode = Mode::Sprite;
                }
            }
            UseSprite => self.mode = Mode::Sprite,
            UseLive2d => self.mode = Mode::Live2d,
            UseDefaultAppearance => self.mode = Mode::Plugin,
            _ => return Ok(false),
        }
        Ok(true)
    }
}

struct State {
    current: Choice,
    applying: bool,
}

pub(crate) struct LocalAppearance {
    path: PathBuf,
    state: Mutex<State>,
}

impl LocalAppearance {
    pub fn open(
        config: Option<&Path>,
        plugin: &Appearance,
    ) -> (Arc<Self>, Appearance, Option<String>) {
        let path = meapet_config::state_path_for_config(config, "appearance.local.json");
        let (choice, mut notice) = match Choice::read(&path) {
            Ok(v) => (v, None),
            Err(e) => (Choice::default(), Some(e.to_owned())),
        };
        let active = choice.resolve(plugin).unwrap_or_else(|e| {
            let sprite = choice.fallback_sprite(plugin);
            let fallback = if sprite.is_some() {
                "已改用立绘。"
            } else {
                "暂时显示灰色方块。"
            };
            notice = Some(format!("{e}{fallback}"));
            Appearance {
                sprite,
                ..Default::default()
            }
        });
        let shared = Self {
            path,
            state: Mutex::new(State {
                current: choice,
                applying: false,
            }),
        };
        (Arc::new(shared), active, notice)
    }

    pub fn available(&self) -> (bool, bool) {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        (
            state.current.sprite.is_some(),
            state.current.model.is_some() && cfg!(feature = "live2d"),
        )
    }

    pub fn display(&self, raw: &meapet_config::Live2dConfig) -> meapet_config::Live2dConfig {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .current
            .scoped_display(raw)
    }

    // An unrelated settings reload must not restore an old model's crop or
    // offsets. Only values deliberately changed since the last event transfer.
    pub fn update_display(
        &self,
        before: &meapet_config::Live2dConfig,
        next: &meapet_config::Live2dConfig,
    ) -> meapet_config::Live2dConfig {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let current = &mut state.current;
        if current.mode == Mode::Live2d && before != next {
            let mut f = current.framing.clone().unwrap_or_else(Framing::automatic);
            if before.scale != next.scale {
                f.scale = next.scale;
            }
            if before.offset_x != next.offset_x {
                f.offset[0] = next.offset_x;
            }
            if before.offset_y != next.offset_y {
                f.offset[1] = next.offset_y;
            }
            if before.viewport != next.viewport {
                f.viewport = next.viewport.clone();
            }
            current.framing = Some(f);
            if current.save(&self.path).is_err() {
                eprintln!("[appearance] cannot persist local framing");
            }
        }
        current.scoped_display(next)
    }

    pub fn reset_framing(&self) -> Result<(), &'static str> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.applying {
            return Err("正在切换形象，请稍后再试。");
        }
        if state.current.mode == Mode::Live2d {
            state.current.framing = None;
            state
                .current
                .save(&self.path)
                .map_err(|_| "无法保存自动适配设置。")?;
        }
        Ok(())
    }

    pub fn reload_plugin(&self, plugin: &Appearance, ctrl: &PetControlHandle) {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if !state.applying && state.current.mode == Mode::Plugin {
            ctrl.set_appearance(
                plugin.model.clone().filter(|_| cfg!(feature = "live2d")),
                plugin.sprite.clone(),
            );
        }
    }

    // Called on the menu helper, never from the window event loop. Do not
    // hold the state lock while a native file dialog is open.
    pub fn select(
        self: &Arc<Self>,
        action: ContextMenuAction,
        plugin: &Appearance,
        ctrl: &PetControlHandle,
        bubble: &Arc<SpeechBubbleHost>,
    ) -> Result<(), String> {
        let mut candidate = self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .current
            .clone();
        if !candidate.choose(action)? {
            return Ok(());
        }
        let assets = candidate.resolve(plugin)?;
        {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.applying {
                return Err("正在切换形象，请稍等。".into());
            }
            state.applying = true;
        }
        let store = Arc::clone(self);
        let display_ctrl = ctrl.clone();
        let bubble = Arc::clone(bubble);
        let requested = candidate.mode;
        // Initial graphics setup can take several seconds. Never interrupt
        // a visible chat reply, and never clear a newer reply on completion.
        if requested == Mode::Live2d && !bubble.snapshot().visible {
            bubble.show("正在加载 Live2D 模型…", "neutral", Some(2500));
        }
        let sent = ctrl.try_set_appearance(
            assets.model.filter(|_| cfg!(feature = "live2d")),
            assets.sprite,
            move |success| {
                let mut state = store.state.lock().unwrap_or_else(|e| e.into_inner());
                state.applying = false;
                if success {
                    state.current = candidate;
                    if state.current.mode == Mode::Live2d {
                        let view = state.current.scoped_display(&Default::default());
                        display_ctrl.apply_framing(&view, None);
                    }
                    if state.current.save(&store.path).is_err() {
                        bubble.show(
                            "形象已切换，但没能保存到当前档案。重启后请重新选择。",
                            "neutral",
                            Some(6000),
                        );
                    }
                } else {
                    let reason = match requested {
                        Mode::Sprite => "立绘无法显示，请检查文件是否损坏、过大或完全透明。",
                        Mode::Live2d => {
                            "Live2D 加载失败，请检查模型文件、贴图和显卡支持，或选择立绘。"
                        }
                        Mode::Plugin => "插件形象无法显示，请检查形象插件或选择本机立绘。",
                    };
                    bubble.show(reason, "neutral", Some(6000));
                }
            },
        );
        if !sent {
            self.state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .applying = false;
            return Err("桌宠窗口已关闭。".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn framing_is_scoped_to_a_local_model_and_survives_restart() {
        let dir =
            std::env::temp_dir().join(format!("mea-fit-{}", meapet_config::generate_hex_id(8)));
        fs::create_dir(&dir).unwrap();
        let config = dir.join("config.json");
        let path = dir.join("appearance.local.json");
        let mut choice: Choice =
            serde_json::from_str(r#"{"mode":"live2d","model":"first.model3.json","sprite":null}"#)
                .unwrap();
        let mut raw = meapet_config::Live2dConfig {
            offset_x: 0.7,
            scale: 2.5,
            ..Default::default()
        };
        raw.viewport.window_mask.enabled = true;
        assert_eq!(
            choice.scoped_display(&raw),
            meapet_config::Live2dConfig::default()
        );
        choice.save(&path).unwrap();
        let open = || LocalAppearance::open(Some(&config), &Appearance::default()).0;
        let mut adjusted = raw.clone();
        adjusted.offset_y = 0.08;
        adjusted.scale = 1.25;
        let scoped = open().update_display(&raw, &adjusted);
        assert_eq!(
            (scoped.scale, scoped.offset_x, scoped.offset_y),
            (1.25, 0.0, 0.08)
        );
        assert!(!scoped.viewport.window_mask.enabled);
        assert_eq!(open().update_display(&adjusted, &adjusted), scoped);
        choice = Choice::read(&path).unwrap();
        choice.select_model("first.model3.json".into());
        assert_eq!(choice.scoped_display(&adjusted), scoped);
        choice.select_model("second.model3.json".into());
        assert_eq!(
            choice.scoped_display(&adjusted),
            meapet_config::Live2dConfig::default()
        );
        open().reset_framing().unwrap();
        assert_eq!(
            open().display(&adjusted),
            meapet_config::Live2dConfig::default()
        );
        assert!(!config.exists());
        fs::remove_file(path).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn local_file_choice_is_profile_scoped_and_never_discovers_unselected_art() {
        let dir = std::env::temp_dir().join(format!(
            "mea-appearance-{}",
            meapet_config::generate_hex_id(8)
        ));
        fs::create_dir(&dir).unwrap();
        let config = dir.join("config.json");
        let image = dir.join("透明 图.PNG");
        let model = dir.join("模型.model3.json");
        fs::write(&image, b"mock, renderer checks pixels separately").unwrap();
        fs::write(&model, br#"{"FileReferences":{"Moc":"../outside.moc3"}}"#).unwrap();
        let plugin = Appearance::default();
        let (store, start, notice) = LocalAppearance::open(Some(&config), &plugin);
        assert_eq!(start, plugin);
        assert!(notice.is_none());
        let mut choice = Choice {
            mode: Mode::Sprite,
            sprite: Some(image.clone()),
            model: Some(model.clone()),
            framing: None,
        };
        choice.save(&store.path).unwrap();
        assert_eq!(Choice::read(&store.path).unwrap(), choice);
        assert_eq!(
            LocalAppearance::open(Some(&config), &plugin)
                .1
                .sprite
                .as_ref(),
            Some(&image)
        );
        assert!(Appearance::check_local(&model, true).is_err());
        choice.mode = Mode::Live2d;
        choice.save(&store.path).unwrap();
        let (_, fallback, error) = LocalAppearance::open(Some(&config), &plugin);
        assert!(error.is_some());
        assert_eq!(fallback.sprite.as_ref(), Some(&image));
        assert!(fallback.model.is_none());
        fs::remove_file(&image).unwrap();
        let (_, empty, error) = LocalAppearance::open(Some(&config), &plugin);
        assert_eq!(empty, plugin);
        assert!(error.is_some());
        choice.mode = Mode::Plugin;
        choice.save(&store.path).unwrap();
        assert_eq!(LocalAppearance::open(Some(&config), &plugin).1, plugin);
        assert_eq!(
            Choice::read(&store.path).unwrap().model,
            Some(model.clone())
        );
        assert!(!config.exists());
        fs::remove_file(store.path.clone()).unwrap();
        fs::remove_file(model).unwrap();
        fs::remove_dir(dir).unwrap();
    }
}
