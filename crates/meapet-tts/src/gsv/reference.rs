//! Resolve explicit clips, legacy mood folders and packaged references.
use super::{GsvConfig, Scratch};
use hound::{SampleFormat, WavReader, WavWriter};
use meapet_protocol::canonical_tts_language;
use std::path::{Path, PathBuf};

/// Files selected explicitly or from a legacy folder must never opt the
/// caller in to the packaged reference or its alternate decoder.
pub(super) struct Selected<'a> {
    pub path: PathBuf,
    pub prompt: String,
    pub label: &'static str,
    pub packaged: Option<&'a Path>,
}

fn pair<'a>(path: PathBuf, lang: &str, packaged: Option<&'a Path>) -> Option<Selected<'a>> {
    if !path.is_file() {
        return None;
    }
    let prompt = std::fs::read_to_string(path.with_extension("txt")).ok()?;
    let text = prompt.trim();
    (!text.is_empty()).then(|| Selected {
        path,
        prompt: text.to_owned(),
        label: super::gsv_language_label(lang),
        packaged,
    })
}

/// Older installs kept per-mood subfolders. Pair files by stem so that a
/// partial recording cannot acquire another take's transcript.
fn legacy(dir: &Path, lang: &str, tone: &str) -> Option<Selected<'static>> {
    let mut clips = Vec::new();
    for entry in std::fs::read_dir(dir.join(tone)).ok()?.flatten() {
        if !entry.file_type().is_ok_and(|kind| kind.is_file()) {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
        let Some((prefix, _)) = name.split_once('_') else {
            continue;
        };
        if name.ends_with(".wav") && !name.contains('~') && canonical_tts_language(prefix) == lang {
            clips.push(entry.path());
        }
    }
    clips.sort();
    clips.into_iter().find_map(|path| pair(path, lang, None))
}

/// The unmodified upstream configuration points at GPT-Sovits/{mood}.
/// Only treat a legacy folder entry as the shipped take if its recording
/// and prompt agree. Matching a filename alone would replace custom voices.
fn shipped_copy<'a>(
    dir: &'a Path,
    lang: &str,
    key: &str,
    candidate: &Selected<'_>,
) -> Option<Selected<'a>> {
    let path = dir.join(format!("{lang}_{key}.wav"));
    if path.file_name() != candidate.path.file_name() {
        return None;
    }
    let bundled = pair(path, lang, Some(dir))?;
    let bytes = bundled.path.metadata().ok()?.len();
    if bytes == 0
        || bytes > 4 * 1024 * 1024
        || candidate.path.metadata().ok()?.len() != bytes
        || bundled.prompt != candidate.prompt
        || std::fs::read(&candidate.path).ok()? != std::fs::read(&bundled.path).ok()?
    {
        return None;
    }
    Some(bundled)
}

pub(super) fn select<'a>(cfg: &'a GsvConfig, language: &str, mood: &str) -> Option<Selected<'a>> {
    if let Some((path, prompt, label)) =
        super::resolve_reference_audio(&cfg.reference_audios, language)
    {
        return Some(Selected {
            path: path.into(),
            prompt,
            label,
            packaged: None,
        });
    }
    let target = canonical_tts_language(language);
    let tone = match mood {
        "sad" | "melancholy" | "shy" | "embarrassed" | "teary" | "wistful" => "soft",
        "annoyed" | "angry" => "clam",
        _ => "normal",
    };
    // As upstream, English can use the shipped Japanese voice. Never take
    // a custom recording for a different language from a user's map.
    let languages: &[&str] = match target.as_str() {
        "en" => &["en", "jp"],
        "jp" => &["jp"],
        "zh" | "" => &["zh"],
        _ => return None,
    };
    for lang in languages {
        let tones = std::iter::once(tone).chain((tone != "normal").then_some("normal"));
        if let Some(dir) = cfg.reference_dir.as_deref() {
            for key in tones.clone() {
                if let Some(clip) = legacy(dir, lang, key) {
                    let same = cfg
                        .bundled_reference_dir
                        .as_deref()
                        .and_then(|root| shipped_copy(root, lang, key, &clip));
                    return Some(same.unwrap_or(clip));
                }
            }
        }
        if let Some(dir) = cfg.bundled_reference_dir.as_deref() {
            for key in tones {
                let path = dir.join(format!("{lang}_{key}.wav"));
                if let Some(clip) = pair(path, lang, Some(dir)) {
                    return Some(clip);
                }
            }
        }
    }
    None
}

pub(super) fn prepare(
    cfg: &GsvConfig,
    language: &str,
    source: &Path,
    scratch: &Scratch,
) -> Result<PathBuf, String> {
    let Some(dir) = cfg.bundled_reference_dir.as_deref() else {
        return Ok(source.into());
    };
    if canonical_tts_language(language) != "zh"
        || (source != dir.join("zh_normal.wav") && source != dir.join("zh_soft.wav"))
    {
        return Ok(source.into());
    }

    // These clips include a long zero pad. The worker adds its own silence for
    // the speech encoder, which can make the decoder stop after the greeting.
    let mut reader = WavReader::open(source).map_err(|e| e.to_string())?;
    let spec = reader.spec();
    if spec.channels != 1
        || spec.bits_per_sample != 16
        || spec.sample_format != SampleFormat::Int
        || spec.sample_rate != 32_000
        || reader.duration() > 10 * spec.sample_rate
    {
        return Ok(source.into());
    }
    let samples = reader
        .samples::<i16>()
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    let Some(end) = trimmed_length(&samples, spec.sample_rate as usize) else {
        return Ok(source.into());
    };
    let path = scratch.0.join("reference.wav");
    let mut writer = WavWriter::create(&path, spec).map_err(|e| e.to_string())?;
    for &sample in &samples[..end] {
        writer.write_sample(sample).map_err(|e| e.to_string())?;
    }
    writer.finalize().map_err(|e| e.to_string())?;
    Ok(path)
}

fn trimmed_length(samples: &[i16], rate: usize) -> Option<usize> {
    // Only trim literal zeros, preserving every quiet consonant and internal pause.
    let end = samples.iter().rposition(|&s| s != 0)? + 1;
    if end < rate / 2 || samples.len() - end < rate / 2 {
        return None;
    }
    let block = rate / 20;
    Some((end.div_ceil(block) + 1) * block) // Leave 50–100 ms of silence.
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_unchanged_legacy_pair_uses_the_packaged_decoder() {
        let root = std::env::temp_dir().join(format!(
            "mea-gsv-legacy-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let normal = root.join("normal");
        std::fs::create_dir_all(&normal).unwrap();
        for p in [&root, &normal] {
            std::fs::write(p.join("zh_normal.wav"), b"sample").unwrap();
            std::fs::write(p.join("zh_normal.txt"), "你好。").unwrap();
        }
        let cfg = GsvConfig {
            reference_dir: Some(root.clone()),
            bundled_reference_dir: Some(root.clone()),
            ..Default::default()
        };
        let chosen = || select(&cfg, "zh", "neutral").unwrap();
        assert_eq!(chosen().packaged, Some(root.as_path()));
        std::fs::write(normal.join("zh_normal.txt"), "改了文本。").unwrap();
        assert_eq!(chosen().prompt, "改了文本。");
        assert_eq!(chosen().packaged, None);
        std::fs::write(normal.join("zh_normal.txt"), "你好。").unwrap();
        std::fs::write(normal.join("zh_normal.wav"), b"custom").unwrap();
        assert_eq!(chosen().packaged, None);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn chooses_paired_legacy_mood_files_without_crossing_into_custom_languages() {
        let root = std::env::temp_dir().join(format!(
            "mea-gsv-folder-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let soft = root.join("soft");
        std::fs::create_dir_all(&soft).unwrap();
        let cfg = GsvConfig {
            reference_dir: Some(root.clone()),
            ..Default::default()
        };
        for (name, text) in [
            ("zh_A.wav", "audio"),
            ("zh_B.txt", "wrong"),
            ("jp_A.wav", "audio"),
            ("jp_A.txt", "静かに。"),
            ("zh_~x.wav", "scratch"),
            ("zh_~x.txt", "temporary"),
        ] {
            std::fs::write(soft.join(name), text).unwrap();
        }
        assert!(select(&cfg, "zh", "shy").is_none());
        std::fs::write(soft.join("zh_A.txt"), "小点声。").unwrap();
        let clip = select(&cfg, "zh-CN", "shy").unwrap();
        assert_eq!(clip.prompt, "小点声。");
        assert_eq!(clip.label, "中文");
        assert!(clip.packaged.is_none());
        assert_eq!(select(&cfg, "ja", "shy").unwrap().prompt, "静かに。");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn zero_padding_only_after_the_last_nonzero_sample_is_removed() {
        let mut data = vec![0; 100_480];
        assert_eq!(trimmed_length(&data, 32_000), None);
        data[66_752] = 1;
        assert_eq!(trimmed_length(&data, 32_000), Some(68_800));
        data[99_999] = -1;
        assert_eq!(trimmed_length(&data, 32_000), None);
    }

    #[test]
    fn only_the_bundled_mandarin_prompt_uses_a_temporary_lossless_copy() {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("mea-ref-test-{}-{stamp}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let scratch = Scratch(dir);
        let path = scratch.0.join("zh_normal.wav");
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 32_000,
            bits_per_sample: 16,
            sample_format: SampleFormat::Int,
        };
        let mut writer = WavWriter::create(&path, spec).unwrap();
        let mut samples = vec![0_i16; 100_480];
        samples[1_000] = 40;
        samples[66_752] = -1;
        for &sample in &samples {
            writer.write_sample(sample).unwrap();
        }
        writer.finalize().unwrap();
        let original = std::fs::read(&path).unwrap();
        let mut cfg = GsvConfig::default();
        assert_eq!(prepare(&cfg, "zh", &path, &scratch).unwrap(), path);
        cfg.bundled_reference_dir = Some(scratch.0.clone());
        assert_eq!(prepare(&cfg, "jp", &path, &scratch).unwrap(), path);
        let clam = scratch.0.join("zh_clam.wav");
        assert_eq!(prepare(&cfg, "zh", &clam, &scratch).unwrap(), clam);
        assert!(!scratch.0.join("reference.wav").exists());
        let copy = prepare(&cfg, "zh-CN", &path, &scratch).unwrap();
        assert_ne!(path, copy);
        let actual: Vec<_> = WavReader::open(&copy)
            .unwrap()
            .into_samples::<i16>()
            .map(Result::unwrap)
            .collect();
        assert_eq!(actual, &samples[..68_800]);
        assert_eq!(std::fs::read(&path).unwrap(), original);
        let soft = scratch.0.join("zh_soft.wav");
        std::fs::copy(&path, &soft).unwrap();
        assert_eq!(prepare(&cfg, "zh", &soft, &scratch).unwrap(), copy);
        assert_eq!(std::fs::read(&soft).unwrap(), original);
        std::fs::remove_file(&soft).unwrap();
        std::fs::remove_file(&path).unwrap();
        drop(scratch);
        assert!(!copy.exists());
    }
}
