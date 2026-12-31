//! Versioned, declarative adapters. No credentials, code, paths or service URLs.
use super::{digest, parse, valid_id, Plugin, Result};
use meapet_config::ConfigV2;
use rusqlite::{Connection, OpenFlags};
use serde::Deserialize;
use std::{path::Path, time::Duration};

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Voice {
    pub engine: String,
    pub speed: Option<f32>,
    pub speaker: Option<i32>,
    pub pack: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Growth {
    pub chat: u8,
    pub pet: u8,
    // Read and bound old API 2 packages without exposing a retired reward to the host.
    #[serde(default, rename = "care")]
    legacy_care: u8,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Profiles {
    pub voice: Option<Voice>,
    pub model: Option<String>,
    pub live2d: Option<String>,
    pub sprite: Option<String>,
    #[serde(skip)]
    pub appearance_revision: Option<String>,
    pub growth: Option<Growth>,
}

impl Plugin {
    pub(crate) fn kind(&self) -> &'static str {
        if self.cli.is_some() {
            return "cli";
        }
        match &self.profile {
            Some(p) if p.voice.is_some() => "voice",
            Some(p) if p.model.is_some() => "model",
            Some(p) if p.live2d.is_some() || p.sprite.is_some() => "appearance",
            Some(_) => "growth",
            None => "interaction",
        }
    }

    pub(crate) fn validate(&self) -> Result<()> {
        if let Some(cli) = &self.cli {
            if self.api != 3 || self.profile.is_some() || !self.reactions.is_empty() {
                return Err("API 3 requires exactly one CLI adapter".into());
            }
            cli.validate()?;
            return Ok(());
        }
        let Some(p) = &self.profile else {
            return if self.api == 1 && !self.reactions.is_empty() {
                Ok(())
            } else {
                Err("expected API 1 reactions, API 2 profile or API 3 CLI adapter".into())
            };
        };
        if self.api != 2
            || !self.reactions.is_empty()
            || [
                p.voice.is_some(),
                p.model.is_some(),
                p.live2d.is_some(),
                p.sprite.is_some(),
                p.growth.is_some(),
            ]
            .into_iter()
            .filter(|x| *x)
            .count()
                != 1
        {
            return Err("API 2 requires exactly one profile".into());
        }
        if let Some(v) = &p.voice {
            if !matches!(
                v.engine.as_str(),
                "sherpa_onnx" | "vits_onnx" | "gpt_sovits"
            ) || v
                .speed
                .is_some_and(|s| !(0.5..=2.0).contains(&s) || v.engine == "vits_onnx")
                || v.speaker
                    .is_some_and(|s| !(0..=65535).contains(&s) || v.engine != "sherpa_onnx")
                || v.pack.as_ref().is_some_and(|s| !valid_id(s))
            {
                return Err("invalid local voice profile".into());
            }
        }
        if p.live2d.iter().chain(p.sprite.iter()).any(|s| !valid_id(s)) {
            return Err("expected a local appearance folder name".into());
        }
        if p.model.as_ref().is_some_and(|s| {
            s.is_empty()
                || s.len() > 128
                || s.contains("..")
                || !s.starts_with(|c: char| c.is_ascii_alphanumeric())
                || !s
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-:".contains(&b))
        }) {
            return Err("invalid direct model identifier".into());
        }
        if p.growth
            .as_ref()
            .is_some_and(|g| [g.legacy_care, g.chat, g.pet].into_iter().any(|v| v > 10))
        {
            return Err("growth rewards must be between 0 and 10".into());
        }
        Ok(())
    }
}

impl Profiles {
    pub fn load(data: &Path) -> Self {
        Self::read(data).unwrap_or_default()
    }

    fn read(data: &Path) -> Result<Self> {
        let db = Connection::open_with_flags(
            data.join("addons/plugins.db"),
            OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?;
        db.busy_timeout(Duration::from_millis(50))?;
        let mut stmt = db.prepare("SELECT id,version,body,sha,kind FROM plugins WHERE enabled=1 AND kind NOT IN ('interaction','cli') AND length(body)<=65536")?;
        let mut rows = stmt.query([])?;
        let mut out = Self::default();
        while let Some(row) = rows.next()? {
            let raw: Vec<u8> = row.get(2)?;
            let Ok((plugin, _)) = parse(&raw) else {
                continue;
            };
            if digest(raw.as_slice())? != row.get::<_, String>(3)?
                || plugin.id != row.get::<_, String>(0)?
                || plugin.version != row.get::<_, String>(1)?
                || plugin.kind() != row.get::<_, String>(4)?
            {
                continue;
            }
            if let Some(p) = plugin.profile {
                if p.voice.is_some() {
                    out.voice = p.voice;
                }
                if p.model.is_some() {
                    out.model = p.model;
                }
                if p.live2d.is_some() || p.sprite.is_some() {
                    out.live2d = p.live2d;
                    out.sprite = p.sprite;
                    out.appearance_revision = Some(row.get(3)?);
                }
                if p.growth.is_some() {
                    out.growth = p.growth;
                }
            }
        }
        Ok(out)
    }

    /// Apply to a disposable runtime snapshot only. Preserve consent and network settings.
    pub fn overlay(&self, cfg: &mut ConfigV2, dir: &Path) {
        if let Some(id) = &self.model {
            cfg.llm.direct.model.clone_from(id);
        }
        if let Some(id) = &self.live2d {
            let folder = format!("addons/appearances/{id}");
            let local = dir.join(&folder);
            cfg.live2d.model_dir = if local.is_dir() {
                local.canonicalize().unwrap_or(local).display().to_string()
            } else {
                folder
            };
        }
        let Some(v) = &self.voice else { return };
        let t = &mut cfg.tts;
        if let Some(pack) = &v.pack {
            let path = dir.join("voice_packs").join(pack);
            if !path.is_dir() {
                return;
            }
            let Ok(path) = path.canonicalize() else {
                return;
            };
            let target = match v.engine.as_str() {
                "gpt_sovits" => &mut t.gsv_root,
                "sherpa_onnx" => &mut t.onnx_model_dir,
                _ => &mut t.vits_model_dir,
            };
            *target = path.display().to_string();
        }
        t.engine.clone_from(&v.engine);
        if let Some(speed) = v.speed {
            if v.engine == "gpt_sovits" {
                t.gsv_speed = speed
            } else {
                t.onnx_speed = speed
            }
        }
        if let Some(speaker) = v.speaker {
            t.onnx_speaker = speaker;
        }
    }
}

/// An API 2 appearance or an explicit desktop file choice. Legacy directories,
/// the working directory and ambient environment are never searched for art.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Appearance {
    pub sprite: Option<std::path::PathBuf>,
    pub model: Option<std::path::PathBuf>,
    pub revision: Option<String>,
}

fn regular(path: &Path, dir: bool) -> bool {
    let Ok(m) = std::fs::symlink_metadata(path) else {
        return false;
    };
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if m.file_attributes() & 0x400 != 0 {
            return false;
        }
    }
    if dir {
        m.is_dir()
    } else {
        m.is_file() && m.len() > 0 && m.len() <= 32 * 1024 * 1024
    }
}

impl Appearance {
    /// Validate a file explicitly chosen in the local desktop picker. Apply
    /// the same resource boundary again when reopening a saved selection.
    pub fn check_local(path: &Path, live: bool) -> std::result::Result<(), &'static str> {
        use std::path::Component;
        let local = "请选择这台电脑上的普通文件。";
        if !path.is_absolute() || path.to_str().is_none() {
            return Err(local);
        }
        #[cfg(windows)]
        if !matches!(path.components().next(), Some(Component::Prefix(p))
            if matches!(p.kind(), std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_)))
        {
            return Err(local);
        }
        let parent = path.parent().ok_or(local)?;
        let mut dir = std::path::PathBuf::new();
        for part in parent.components() {
            dir.push(part);
            match part {
                Component::Prefix(_) | Component::RootDir => (),
                Component::Normal(_) if regular(&dir, true) => (),
                _ => return Err("找不到本机形象目录，或目录包含文件链接。"),
            }
        }
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or(local)?
            .to_ascii_lowercase();
        if name.contains(':') || !regular(path, false) {
            return Err("找不到形象文件，或文件为空、是链接、超过 32 MB。");
        }
        if live {
            if !name.ends_with(".model3.json") || !model_references_local(parent, path) {
                return Err(
                    "无法读取 Live2D 模型。请检查 .model3.json 及同目录下的模型和贴图文件。",
                );
            }
        } else if !name.ends_with(".png") && !name.ends_with(".webp") {
            return Err("请选择 PNG 或 WebP 立绘。");
        }
        Ok(())
    }
}

impl Profiles {
    pub fn appearance(&self, dir: &Path) -> Appearance {
        let mut found = Appearance {
            revision: self.appearance_revision.clone(),
            ..Default::default()
        };
        let Some(id) = self
            .sprite
            .as_ref()
            .or(self.live2d.as_ref())
            .filter(|s| valid_id(s))
        else {
            return found;
        };
        let mut folder = dir.to_owned();
        for component in ["addons", "appearances", id.as_str()] {
            folder.push(component);
            if !regular(&folder, true) {
                return found;
            }
        }
        found.sprite = ["sprite.png", "sprite.webp"]
            .iter()
            .map(|name| folder.join(name))
            .find(|p| regular(p, false));
        if self.live2d.is_some() {
            let model = folder.join("model.model3.json");
            if regular(&model, false) && model_references_local(&folder, &model) {
                found.model = Some(model);
            }
        }
        found
    }
}

fn model_references_local(dir: &Path, path: &Path) -> bool {
    fn valid(dir: &Path, name: &str) -> bool {
        let name = name.strip_prefix("./").unwrap_or(name);
        if name.is_empty()
            || name.contains(['\\', ':'])
            || name.starts_with('/')
            || name.chars().any(char::is_control)
        {
            return false;
        }
        let mut path = dir.to_owned();
        let mut parts = name.split('/').peekable();
        while let Some(part) = parts.next() {
            if part.is_empty() || part == "." || part == ".." || part.ends_with([' ', '.']) {
                return false;
            }
            path.push(part);
            if !regular(&path, parts.peek().is_some()) {
                return false;
            }
        }
        true
    }
    fn visit(dir: &Path, node: &serde_json::Value) -> bool {
        match node {
            serde_json::Value::Array(items) => items.iter().all(|v| visit(dir, v)),
            serde_json::Value::Object(map) => map.iter().all(|(key, v)| match key.as_str() {
                "Moc" | "Physics" | "Pose" | "UserData" | "DisplayInfo" | "File" | "Sound" => {
                    v.as_str().is_some_and(|s| valid(dir, s))
                }
                "Textures" => v
                    .as_array()
                    .is_some_and(|a| a.iter().all(|v| v.as_str().is_some_and(|s| valid(dir, s)))),
                _ => visit(dir, v),
            }),
            _ => true,
        }
    }
    if !path.metadata().is_ok_and(|m| m.len() <= 1024 * 1024) {
        return false;
    }
    let Some(value) = std::fs::read(path).ok().and_then(|bytes| {
        serde_json::from_slice::<serde_json::Value>(
            bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes),
        )
        .ok()
    }) else {
        return false;
    };
    let files = &value["FileReferences"];
    files["Moc"].is_string() && visit(dir, files)
}
