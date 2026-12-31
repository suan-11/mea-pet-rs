//! Resolve a closed list of local vendor layouts. PATH matches and store
//! aliases are useful for passive inventory only, never as an execution path.
use crate::discovery::local_path;
use aws_lc_rs::digest;
use serde::Serialize;
use std::{
    fs::{File, OpenOptions},
    io::Read,
    os::windows::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::Instant,
};

#[derive(Serialize, PartialEq, Clone)]
pub(super) struct Image {
    pub(super) path: PathBuf,
    sha256: String,
}

#[derive(Serialize, PartialEq, Clone)]
pub(super) struct Installation {
    pub(super) program: Image,
    pub(super) entry: Option<Image>,
}

type Check<T> = Result<T, &'static str>;

fn ordinary(path: &Path, directory: bool) -> bool {
    path.symlink_metadata().is_ok_and(|meta| {
        meta.file_attributes() & 0x400 == 0
            && if directory {
                meta.is_dir()
            } else {
                meta.is_file()
            }
    })
}

fn pin(path: PathBuf, stop: &AtomicBool, until: Instant) -> Check<(Image, File)> {
    if !local_path(&path)
        || path
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
        || !path.ancestors().skip(1).all(|p| ordinary(p, true))
        || !ordinary(&path, false)
    {
        return Err("invalid_installation");
    }
    // FILE_SHARE_READ and FILE_FLAG_OPEN_REPARSE_POINT. Hold both handles
    // across the actual launch so an in-place update cannot change either image.
    let mut file = OpenOptions::new()
        .read(true)
        .share_mode(1)
        .custom_flags(0x0020_0000)
        .open(&path)
        .map_err(|_| "unreadable_installation")?;
    let meta = file.metadata().map_err(|_| "unreadable_installation")?;
    if !meta.is_file()
        || meta.file_attributes() & 0x400 != 0
        || !(1..=512 * 1024 * 1024).contains(&meta.len())
    {
        return Err("invalid_installation");
    }
    let mut digest = digest::Context::new(&digest::SHA256);
    let mut buf = vec![0; 128 * 1024];
    let mut size = 0u64;
    loop {
        if stop.load(Ordering::Acquire) {
            return Err("cancelled");
        }
        if Instant::now() >= until {
            return Err("timeout");
        }
        let n = file.read(&mut buf).map_err(|_| "unreadable_installation")?;
        if n == 0 {
            break;
        }
        size += n as u64;
        if size > meta.len() {
            return Err("installation_changed");
        }
        digest.update(&buf[..n]);
    }
    if size != meta.len() {
        return Err("installation_changed");
    }
    let sha256 = digest
        .finish()
        .as_ref()
        .iter()
        .map(|n| format!("{n:02x}"))
        .collect();
    Ok((Image { path, sha256 }, file))
}

fn hermes() -> Option<PathBuf> {
    use windows_sys::Win32::Storage::Packaging::Appx::{
        GetPackagePathByFullName, GetPackagesByPackageFamily,
    };
    let family = "NousResearch.HermesBundled_e60prshbsznhj\0"
        .encode_utf16()
        .collect::<Vec<_>>();
    let mut names = [std::ptr::null_mut(); 32];
    let mut buffer = [0u16; 8192];
    let (mut count, mut len) = (names.len() as u32, buffer.len() as u32);
    // SAFETY: names point into buffer, which lives until all lookups finish.
    // Reject installations larger than these bounds or with ambiguous entries.
    if unsafe {
        GetPackagesByPackageFamily(
            family.as_ptr(),
            &mut count,
            names.as_mut_ptr(),
            &mut len,
            buffer.as_mut_ptr(),
        )
    } != 0
    {
        return None;
    }
    let mut found = None;
    for name in names.get(..count as usize)? {
        let mut path = [0u16; 2048];
        let mut len = path.len() as u32;
        // SAFETY: package name is OS-provided and path length is in UTF-16 units.
        if name.is_null()
            || unsafe { GetPackagePathByFullName(*name, &mut len, path.as_mut_ptr()) } != 0
        {
            continue;
        }
        let base = String::from_utf16(path.get(..len.checked_sub(1)? as usize)?).ok()?;
        let exe = PathBuf::from(base).join("app/resources/agent-payload/bin/hermes.exe");
        if exe.is_file() && found.replace(exe).is_some() {
            return None;
        }
    }
    found
}

fn workbuddy(local: &Path) -> Option<(PathBuf, PathBuf)> {
    let root = local.join("Programs/WorkBuddy/versions");
    if !ordinary(&root, true) {
        return None;
    }
    let mut candidates = Vec::new();
    for entry in root.read_dir().ok()?.take(40).flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str().filter(|s| s.len() <= 64) else {
            continue;
        };
        let Ok(ver) = name
            .split('.')
            .map(str::parse::<u32>)
            .collect::<Result<Vec<_>, _>>()
        else {
            continue;
        };
        if !(2..=4).contains(&ver.len()) || !ordinary(&entry.path(), true) {
            continue;
        }
        let path = entry
            .path()
            .join("resources/app.asar.unpacked/cli/dist/codebuddy-lite-wb.mjs");
        if path.is_file() {
            candidates.push((ver, path))
        }
    }
    let (_, entry) = candidates.into_iter().max()?;
    let node = local.join("Programs/nodejs/node.exe");
    Some((node, entry))
}

fn paths(local: &Path, id: &str) -> Option<(PathBuf, Option<PathBuf>)> {
    if !local_path(local) {
        return None;
    }
    match id {
        "claude-code" => Some((crate::discovery::claude_binary(local)?, None)),
        "deepseek" => {
            let root = local.join("Programs/DeepSeek Harness/resources");
            Some((
                root.join("runtime/primary-runtime/dependencies/node/bin/node.exe"),
                Some(root.join("app/dsh/node_modules/@deepseek-ai/dsh/lib/bin.js")),
            ))
        }
        "antigravity" => Some((local.join("agy/bin/agy.exe"), None)),
        "hermes" => Some((hermes()?, None)),
        "workbuddy" => workbuddy(local).map(|(p, e)| (p, Some(e))),
        _ => None,
    }
}

pub(super) fn resolve(
    id: &str,
    stop: &AtomicBool,
    until: Instant,
) -> Check<(Installation, Vec<File>)> {
    let local = std::env::var_os("LOCALAPPDATA").ok_or("not_found")?;
    let (exe, script) = paths(Path::new(&local), id).ok_or("not_found")?;
    let (program, handle) = pin(exe, stop, until)?;
    let mut files = vec![handle];
    let entry = if let Some(path) = script {
        let (image, handle) = pin(path, stop, until)?;
        files.push(handle);
        Some(image)
    } else {
        None
    };
    Ok((Installation { program, entry }, files))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn pins_guard_the_file_until_exit_and_reject_late_or_cancelled_hashes() {
        let profile = super::super::profile::Profile::new().unwrap();
        let file = profile.dir.join("fixture.dat");
        std::fs::write(&file, "old").unwrap();
        let until = Instant::now() + Duration::from_secs(10);
        let stop = AtomicBool::new(false);
        let (first, guard) = pin(file.clone(), &stop, until).unwrap();
        assert!(std::fs::write(&file, "changed").is_err());
        drop(guard);
        std::fs::write(&file, "changed").unwrap();
        let (second, guard) = pin(file.clone(), &stop, until).unwrap();
        assert_ne!(first.sha256, second.sha256);
        drop(guard);
        assert!(matches!(
            pin(file.clone(), &stop, Instant::now()),
            Err("timeout")
        ));
        stop.store(true, Ordering::Release);
        assert!(matches!(pin(file, &stop, until), Err("cancelled")));
        assert!(paths(&profile.dir, "./claude-code").is_none());
    }
}
