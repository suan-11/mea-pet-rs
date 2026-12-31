//! Offline ONNX & VITS/GPT-SoVITS voice pack discovery and inspection (Phase 3C).
//!
//! Scans configured local voice directories without downloading or executing untrusted code,
//! reporting honest pack readiness and missing files for `meapet-panel` and `--doctor`.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Discovered offline voice pack summary.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VoicePackInfo {
    /// `"sherpa_onnx"` | `"vits"` | `"gpt_sovits"`
    pub kind: String,
    pub name: String,
    pub path: String,
    pub ready: bool,
    pub files_found: Vec<String>,
    pub missing_files: Vec<String>,
}

/// Inspects a single directory and classifies it if it looks like an ONNX / VITS / GSV voice pack.
pub fn inspect_voice_pack_dir(dir: &Path) -> Option<VoicePackInfo> {
    if !dir.is_dir() {
        return None;
    }
    let entries: Vec<String> = fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter(|e| e.path().is_file())
        .filter_map(|e| e.file_name().into_string().ok())
        .collect();
    if entries.is_empty() {
        return None;
    }

    let name = dir
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("voice-pack")
        .to_string();

    let has_ext = |ext: &str| {
        entries
            .iter()
            .any(|n| n.to_ascii_lowercase().ends_with(ext))
    };
    // The Mandarin verifier has two decoder graphs, a recognizer and a
    // transcript vocabulary. It is a component of GPT-SoVITS, not another
    // selectable TTS model. Do not hide a whole converted voice by name.
    let helper = matches!(name.as_str(), "gsv-zh" | "g2p_en" | "g2p_ja")
        && !dir.join("t2s_encoder.onnx").is_file()
        && !dir.join("model.onnx").is_file();
    if helper || matches!(name.as_str(), "voice_kws" | "voice_vad" | "voice_asr") {
        return None;
    }
    let gsv = has_ext(".ckpt")
        || dir.join("t2s_encoder.onnx").is_file()
        || dir.join("t2s_s_decoder.onnx").is_file()
        || name == "gpt-sovits";
    let vits = name == "mea-vits"
        || name.starts_with("vits-")
        || has_ext(".pth")
        || dir.join("config.json").is_file() && !has_ext(".onnx");
    let (kind, required): (&str, &[&str]) = if gsv {
        ("gpt_sovits", crate::gsv::GSV_FILES)
    } else if vits {
        ("vits", &["model.onnx", "tokens.txt", "lexicon.txt"])
    } else if has_ext(".onnx") || dir.join("tokens.txt").is_file() {
        ("sherpa_onnx", &["tokens.txt"])
    } else {
        return None;
    };
    let mut missing_files: Vec<String> = required
        .iter()
        .filter(|f| {
            !dir.join(f)
                .metadata()
                .is_ok_and(|m| m.is_file() && m.len() > 0)
        })
        .map(|f| f.to_string())
        .collect();
    if kind == "sherpa_onnx" && !has_ext(".onnx") {
        missing_files.push("*.onnx".into());
    }
    Some(VoicePackInfo {
        kind: kind.into(),
        name,
        path: dir.display().to_string(),
        ready: missing_files.is_empty(),
        files_found: entries,
        missing_files,
    })
}

/// Scans candidate root directories (plus 1-level subdirectories) for offline voice packs.
pub fn scan_voice_packs(roots: &[PathBuf]) -> Vec<VoicePackInfo> {
    let mut found = Vec::new();
    let mut seen = std::collections::BTreeSet::new();

    for root in roots {
        if !root.is_dir() {
            continue;
        }
        if let Some(info) = inspect_voice_pack_dir(root) {
            if seen.insert(info.path.clone()) {
                found.push(info);
            }
        }
        if let Ok(entries) = fs::read_dir(root) {
            let mut subdirs: Vec<PathBuf> = entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_dir())
                .collect();
            subdirs.sort();
            for sub in subdirs {
                if let Some(info) = inspect_voice_pack_dir(&sub) {
                    if seen.insert(info.path.clone()) {
                        found.push(info);
                    }
                }
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scans_onnx_vits_and_gpt_sovits_packs_honestly() {
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("meapet_vpacks_{ts}"));
        let onnx_dir = root.join("mea-onnx");
        let gsv_dir = root.join("mea-gsv");
        let incomplete_vits = root.join("broken-vits");
        fs::create_dir_all(&onnx_dir).unwrap();
        fs::create_dir_all(&gsv_dir).unwrap();
        fs::create_dir_all(&incomplete_vits).unwrap();

        fs::write(onnx_dir.join("model.onnx"), b"onnx").unwrap();
        fs::write(onnx_dir.join("tokens.txt"), b"tok").unwrap();

        fs::write(gsv_dir.join("mea.ckpt"), b"gpt").unwrap();
        fs::write(gsv_dir.join("mea.pth"), b"sovits").unwrap();

        fs::write(incomplete_vits.join("config.json"), b"{}").unwrap();

        for name in ["gsv-zh", "g2p_en", "g2p_ja"] {
            let helper = root.join(name);
            fs::create_dir(&helper).unwrap();
            fs::write(helper.join("tokens.txt"), b"symbols").unwrap();
            fs::write(helper.join("model.int8.onnx"), b"recognizer").unwrap();
            if name == "gsv-zh" {
                fs::write(helper.join("t2s_s_decoder.onnx"), b"decoder").unwrap();
            }
            assert!(inspect_voice_pack_dir(&helper).is_none());
        }
        let packs = scan_voice_packs(std::slice::from_ref(&root));
        assert_eq!(packs.len(), 3);
        let onnx = packs.iter().find(|p| p.name == "mea-onnx").unwrap();
        assert_eq!(onnx.kind, "sherpa_onnx");
        assert!(onnx.ready);

        let gsv = packs.iter().find(|p| p.name == "mea-gsv").unwrap();
        assert_eq!(gsv.kind, "gpt_sovits");
        assert!(!gsv.ready);
        for file in crate::gsv::GSV_FILES {
            fs::write(gsv_dir.join(file), b"fixture").unwrap();
        }
        assert!(inspect_voice_pack_dir(&gsv_dir).unwrap().ready);

        let broken = packs.iter().find(|p| p.name == "broken-vits").unwrap();
        assert_eq!(broken.kind, "vits");
        assert!(!broken.ready);
        assert_eq!(
            broken.missing_files,
            vec!["model.onnx", "tokens.txt", "lexicon.txt"]
        );
        let bundle = root.join("mea-vits");
        fs::create_dir(&bundle).unwrap();
        for file in ["model.onnx", "tokens.txt"] {
            fs::write(bundle.join(file), b"fixture").unwrap();
        }
        assert!(!inspect_voice_pack_dir(&bundle).unwrap().ready);
        fs::write(bundle.join("lexicon.txt"), b"fixture").unwrap();
        assert!(inspect_voice_pack_dir(&bundle).unwrap().ready);
        let helper = root.join("gsv-zh");
        for file in crate::gsv::GSV_FILES {
            fs::write(helper.join(file), b"fixture").unwrap();
        }
        assert!(inspect_voice_pack_dir(&helper).unwrap().ready);
        let _ = fs::remove_dir_all(&root);
    }
}
