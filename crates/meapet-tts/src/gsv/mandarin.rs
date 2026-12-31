//! Select packaged Mandarin assets without changing custom reference clips.
use super::request::{MandarinCheck, Reference};
use std::fs;
use std::path::{Path, PathBuf};

pub(super) fn assets(worker: &Path) -> Option<PathBuf> {
    Some(worker.parent()?.parent()?.join("models/gsv-zh"))
}

pub(super) fn missing(dir: &Path) -> Option<String> {
    [
        "model.int8.onnx",
        "tokens.txt",
        "t2s_fs_decoder.onnx",
        "t2s_s_decoder.onnx",
        "zh_clear.wav",
        "zh_clear.txt",
    ]
    .iter()
    .find(|file| !dir.join(file).is_file())
    .map(|name| format!("中文 GPT-SoVITS 缺少 gsv-zh/{name}"))
}

fn clip(audio: PathBuf, language: &str) -> Result<Reference, String> {
    let prompt = fs::read_to_string(audio.with_extension("txt")).map_err(|e| e.to_string())?;
    if prompt.trim().is_empty() {
        return Err("参考音频缺少对应文本".into());
    }
    Ok(Reference {
        audio,
        prompt: prompt.trim().to_owned(),
        language: language.to_owned(),
    })
}

pub(super) fn prepare(
    packaged: Option<&Path>,
    worker: &Path,
    model: &Path,
    original: &Path,
    reference: &mut Reference,
) -> Result<MandarinCheck, String> {
    let dir = assets(worker).ok_or("无法定位中文校验模型")?;
    if let Some(error) = missing(&dir) {
        return Err(error);
    }
    let library = worker
        .parent()
        .and_then(Path::parent)
        .ok_or("无法定位语音库")?
        .join("sherpa-onnx")
        .join(format!(
            "{}sherpa-onnx-c-api{}",
            std::env::consts::DLL_PREFIX,
            std::env::consts::DLL_SUFFIX
        ));
    if !library.is_file() {
        return Err("找不到本地中文校验运行库".into());
    }
    let bundled = dir
        .parent()
        .and_then(|p| p.join("gpt-sovits").canonicalize().ok())
        .as_deref()
        == Some(model);
    let alternate = match packaged {
        Some(clips) if bundled && original == clips.join("zh_normal.wav") => {
            *reference = clip(dir.join("zh_clear.wav"), "zh")?;
            // The original Mandarin prompt preserves short greetings on
            // the alternate decoder. Feed it the complete unmodified take.
            Some(clip(original.to_path_buf(), "zh")?)
        }
        Some(clips) if bundled && original.parent() == Some(clips) => {
            // The short padded Mandarin mood prompts often yield just a sigh
            // with E50. Use the matching longer take for the same character
            // and emotion. Keep the original Mandarin take for the retry.
            let tone = match original.file_stem().and_then(|s| s.to_str()) {
                Some("zh_soft") => Some("jp_soft.wav"),
                Some("zh_clam") => Some("jp_clam.wav"),
                _ => None,
            };
            tone.map(|name| {
                let backup = reference.clone();
                let jp = clips.join(name);
                if jp.is_file() && model.join("g2p_ja/metadata.json").is_file() {
                    *reference = clip(jp, "ja")?;
                }
                Ok::<_, String>(backup)
            })
            .transpose()?
        }
        _ => None,
    };
    Ok(MandarinCheck {
        library,
        recognizer: dir,
        alternate,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_shipped_model_and_references_can_switch_decoder_or_prompt() {
        let root = std::env::temp_dir().join(format!(
            "mea-zh-policy-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let model = root.join("models/gpt-sovits");
        let clips = root.join("models/references");
        let custom = root.join("custom-model");
        let worker = root.join("gpt-sovits/meapet-gsv");
        let dir = assets(&worker).unwrap();
        for path in [
            &dir,
            &clips,
            &custom,
            &model.join("g2p_ja"),
            &root.join("sherpa-onnx"),
        ] {
            fs::create_dir_all(path).unwrap();
        }
        let library = root.join("sherpa-onnx").join(format!(
            "{}sherpa-onnx-c-api{}",
            std::env::consts::DLL_PREFIX,
            std::env::consts::DLL_SUFFIX
        ));
        fs::write(library, "fake").unwrap();
        fs::write(model.join("g2p_ja/metadata.json"), "{}").unwrap();
        assert!(missing(&dir).is_some());
        for file in [
            "model.int8.onnx",
            "tokens.txt",
            "zh_clear.wav",
            "zh_clear.txt",
            "t2s_fs_decoder.onnx",
            "t2s_s_decoder.onnx",
        ] {
            fs::write(dir.join(file), "清楚的中文").unwrap();
        }
        let model = model.canonicalize().unwrap();
        let original = clips.join("zh_normal.wav");
        fs::write(&original, "sample").unwrap();
        fs::write(original.with_extension("txt"), "原版短语").unwrap();
        let mut reference = Reference {
            audio: original.clone(),
            prompt: "自选录音".into(),
            language: "zh".into(),
        };
        let check = prepare(None, &worker, &model, &original, &mut reference).unwrap();
        assert!(check.alternate.is_none());
        assert_eq!(reference.prompt, "自选录音");
        let packaged = Some(clips.as_path());
        let check = prepare(
            packaged,
            &worker,
            &custom.canonicalize().unwrap(),
            &original,
            &mut reference,
        )
        .unwrap();
        assert!(check.alternate.is_none());
        assert_eq!(reference.audio, original);
        let check = prepare(packaged, &worker, &model, &original, &mut reference).unwrap();
        assert_eq!(reference.prompt, "清楚的中文");
        let retry = check.alternate.unwrap();
        assert_eq!(retry.audio, original);
        assert_eq!(retry.prompt, "原版短语");
        for mood in ["soft", "clam"] {
            let zh = clips.join(format!("zh_{mood}.wav"));
            let jp = clips.join(format!("jp_{mood}.wav"));
            fs::write(&jp, "sample").unwrap();
            fs::write(jp.with_extension("txt"), "静かに。").unwrap();
            let mut r = Reference {
                audio: zh.clone(),
                prompt: "中文录音".into(),
                language: "zh".into(),
            };
            let check = prepare(packaged, &worker, &model, &zh, &mut r).unwrap();
            assert_eq!(r.audio, jp);
            assert_eq!(r.language, "ja");
            assert_eq!(check.alternate.unwrap().audio, zh);
        }
        fs::remove_file(dir.join("t2s_s_decoder.onnx")).unwrap();
        assert!(prepare(packaged, &worker, &model, &original, &mut reference).is_err());
        fs::remove_dir_all(root).unwrap();
    }
}
