use crate::{digest, Result};
use std::{
    fs::{self, File},
    io::{self, Read, Seek, Write},
    path::{Path, PathBuf},
};

// Same immutable upstream asset as the Python onnx_voice_pack installer.
pub const ONNX_URL: &str = "https://github.com/k2-fsa/sherpa-onnx/releases/download/tts-models/vits-icefall-zh-aishell3.tar.bz2";
pub const ONNX_SHA: &str = "ab468db3a3308cdd861495e0db2f25d79418a0c00639f74944c7cdf5dd8c6ec1";

struct Stage(PathBuf);
impl Drop for Stage {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Extractor {
    root: PathBuf,
    remaining: u64,
    count: u32,
}

impl Extractor {
    fn write(&mut self, name: &str, mut data: impl Read) -> Result<()> {
        self.count += 1;
        if self.count > 50000 || name.len() > 512 || name.contains(['\\', ':', '\0']) {
            return Err("invalid archive entry".into());
        }
        for part in name.split('/') {
            let stem = part
                .split('.')
                .next()
                .unwrap_or_default()
                .to_ascii_uppercase();
            if part.is_empty()
                || part.ends_with(['.', ' '])
                || matches!(stem.as_str(), "NUL" | "CON" | "PRN" | "AUX")
                || (stem.len() == 4
                    && (stem.starts_with("COM") || stem.starts_with("LPT"))
                    && stem.as_bytes()[3].is_ascii_digit())
            {
                return Err("unsafe archive path".into());
            }
        }
        let path = self.root.join(name);
        fs::create_dir_all(path.parent().ok_or("missing parent")?)?;
        let mut file = File::create_new(path)?;
        let len = io::copy(&mut data.by_ref().take(self.remaining + 1), &mut file)?;
        self.remaining = self
            .remaining
            .checked_sub(len)
            .ok_or("expanded size limit exceeded")?;
        Ok(())
    }
}

fn unpack(archive: File, root: PathBuf, onnx: bool) -> Result<()> {
    let mut out = Extractor {
        root,
        remaining: if onnx { 150 << 20 } else { 6 << 30 },
        count: 0,
    };
    if onnx {
        let mut tar = tar::Archive::new(bzip2::read::BzDecoder::new(archive));
        let mut models = 0;
        for entry in tar.entries()? {
            let mut entry = entry?;
            let kind = entry.header().entry_type();
            if kind.is_dir() {
                continue;
            }
            if !kind.is_file() {
                return Err("unexpected ONNX entry type".into());
            }
            let name = String::from_utf8(entry.path_bytes().into_owned())?;
            let name = name
                .strip_prefix("vits-icefall-zh-aishell3/")
                .unwrap_or(&name);
            if name == "rule.far" {
                continue;
            }
            if name.ends_with(".onnx") && !name.contains('/') {
                models += 1;
            }
            out.write(name, &mut entry)?;
        }
        if models != 1 || !out.root.join("tokens.txt").is_file() {
            return Err("expected one .onnx file and tokens.txt".into());
        }
    } else {
        let mut zip = zip::ZipArchive::new(archive)?;
        for i in 0..zip.len() {
            let mut file = zip.by_index(i)?;
            if file.is_dir() {
                continue;
            }
            if file.is_symlink() {
                return Err("archive symlink rejected".into());
            }
            let name = file.name().to_owned();
            if !matches!(
                name.as_str(),
                "model.onnx"
                    | "tokens.txt"
                    | "lexicon.txt"
                    | "speakers.txt"
                    | "LICENSE"
                    | "README.md"
            ) {
                return Err("unexpected file in VITS model archive".into());
            }
            out.write(&name, &mut file)?;
        }
        for name in ["model.onnx", "tokens.txt", "lexicon.txt"] {
            if !out
                .root
                .join(name)
                .metadata()
                .is_ok_and(|m| m.is_file() && m.len() > 0)
            {
                return Err(format!("missing or empty {name}").into());
            }
        }
    }
    Ok(())
}

/// Install side by side. No executables are started and the user's config is untouched.
pub async fn install(data: &Path, source: &str, sha: &str, onnx: bool) -> Result<PathBuf> {
    if sha.len() != 64 || !sha.bytes().all(|b| b.is_ascii_hexdigit()) || (onnx && sha != ONNX_SHA) {
        return Err("invalid pinned SHA-256".into());
    }
    let parent = data.join("addons");
    fs::create_dir_all(&parent)?;
    let kind = if onnx { "onnx" } else { "vits" };
    let dest = parent.join(format!("{kind}-{}", sha.to_ascii_lowercase()));
    if dest.try_exists()? {
        return Err("voice pack already exists".into());
    }
    let tmp = parent.join(format!(".install-{}-{kind}", std::process::id()));
    fs::create_dir(&tmp)?;
    let stage = Stage(tmp);
    let mut archive = File::options()
        .read(true)
        .write(true)
        .create_new(true)
        .open(stage.0.join("archive"))?;
    let limit: u64 = if onnx { 32 << 20 } else { 3 << 30 };
    if source.starts_with("https://") {
        let mut response = crate::download(source).await?;
        let mut remaining = limit;
        while let Some(chunk) = response.chunk().await? {
            remaining = remaining
                .checked_sub(chunk.len() as u64)
                .ok_or("archive too large")?;
            archive.write_all(&chunk)?;
        }
    } else {
        let src = File::open(source)?;
        if io::copy(&mut src.take(limit + 1), &mut archive)? > limit {
            return Err("archive too large".into());
        }
    }
    archive.rewind()?;
    if !digest(&mut archive)?.eq_ignore_ascii_case(sha) {
        return Err("SHA-256 mismatch".into());
    }
    archive.rewind()?;
    let payload = stage.0.join("payload");
    fs::create_dir(&payload)?;
    unpack(archive, payload.clone(), onnx)?;
    fs::rename(payload, &dest)?;
    Ok(dest)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn accepts_native_model_data_only() {
        use zip::{write::SimpleFileOptions, ZipWriter};
        let base = std::env::temp_dir().join(format!("mea-voice-zip-{}", std::process::id()));
        fs::create_dir(&base).unwrap();
        let _stage = Stage(base.clone());
        for (i, extra) in ["speakers.txt", "runtime.exe", "worker.py", "../escape"]
            .into_iter()
            .enumerate()
        {
            let archive = base.join(format!("{i}.zip"));
            let mut zip = ZipWriter::new(File::create(&archive).unwrap());
            for name in ["model.onnx", "lexicon.txt", "tokens.txt", extra] {
                zip.start_file(name, SimpleFileOptions::default()).unwrap();
                zip.write_all(b"test").unwrap();
            }
            drop(zip.finish().unwrap());
            let dest = base.join(i.to_string());
            fs::create_dir(&dest).unwrap();
            assert_eq!(
                unpack(File::open(archive).unwrap(), dest, false).is_ok(),
                i == 0
            );
        }
    }

    #[test]
    fn extraction_is_bounded_and_never_overwrites() {
        let root = std::env::temp_dir().join(format!("mea-extract-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let stage = Stage(root.clone());
        let mut out = Extractor {
            root,
            remaining: 4,
            count: 0,
        };
        for bad in [
            "../escape",
            "C:/a",
            "x\\a",
            "a/../b",
            "/a",
            "NUL.txt",
            "x./a",
        ] {
            assert!(out.write(bad, &b"x"[..]).is_err());
        }
        out.write("nested/ok", &b"abc"[..]).unwrap();
        assert!(out.write("nested/ok", &b"x"[..]).is_err());
        assert!(out.write("large", &b"xx"[..]).is_err());
        assert_eq!(fs::read(stage.0.join("nested/ok")).unwrap(), b"abc");
    }

    #[test]
    fn onnx_tar_bz2_unpack_skips_rule_far_and_validates_entries() {
        fn build_tar_bz2(path: &Path, files: &[(&str, &[u8])]) {
            let file = File::create(path).unwrap();
            let enc = bzip2::write::BzEncoder::new(file, bzip2::Compression::fast());
            let mut tar = tar::Builder::new(enc);
            for (name, data) in files {
                let mut hdr = tar::Header::new_gnu();
                hdr.set_size(data.len() as u64);
                hdr.set_mode(0o644);
                hdr.set_cksum();
                tar.append_data(&mut hdr, name, *data).unwrap();
            }
            tar.into_inner().unwrap().finish().unwrap();
        }

        let base = std::env::temp_dir().join(format!("mea-onnx-tar-{}", std::process::id()));
        fs::create_dir_all(&base).unwrap();
        let _stage = Stage(base.clone());

        let valid = base.join("valid.tar.bz2");
        build_tar_bz2(
            &valid,
            &[
                ("vits-icefall-zh-aishell3/model.onnx", b"onnx-bytes"),
                ("vits-icefall-zh-aishell3/tokens.txt", b"a 1\n"),
                ("vits-icefall-zh-aishell3/lexicon.txt", b"a a\n"),
                ("vits-icefall-zh-aishell3/rule.far", b"skip-me"),
            ],
        );
        let ok_dest = base.join("ok");
        fs::create_dir(&ok_dest).unwrap();
        unpack(File::open(&valid).unwrap(), ok_dest.clone(), true).unwrap();
        assert!(ok_dest.join("model.onnx").is_file());
        assert!(ok_dest.join("tokens.txt").is_file());
        assert!(!ok_dest.join("rule.far").exists());

        let missing_tokens = base.join("missing.tar.bz2");
        build_tar_bz2(
            &missing_tokens,
            &[("vits-icefall-zh-aishell3/model.onnx", b"onnx-bytes")],
        );
        let bad_dest1 = base.join("bad1");
        fs::create_dir(&bad_dest1).unwrap();
        assert!(unpack(File::open(&missing_tokens).unwrap(), bad_dest1, true).is_err());

        let two_onnx = base.join("two.tar.bz2");
        build_tar_bz2(
            &two_onnx,
            &[
                ("vits-icefall-zh-aishell3/a.onnx", b"1"),
                ("vits-icefall-zh-aishell3/b.onnx", b"2"),
                ("vits-icefall-zh-aishell3/tokens.txt", b"tok"),
            ],
        );
        let bad_dest2 = base.join("bad2");
        fs::create_dir(&bad_dest2).unwrap();
        assert!(unpack(File::open(&two_onnx).unwrap(), bad_dest2, true).is_err());
    }
}
