//! Opt-in portable upgrade. Neither the previous installation nor its secrets
//! are copied. Hold the per-directory lease until the runtime has shut down.
use super::DesktopCliConfig;
use std::fs::{File, OpenOptions};
use std::os::windows::fs::OpenOptionsExt;

const BUSY: &str = "这个 MeaPet 档案正在使用中。请从托盘退出正在使用该档案的桌宠，再打开新版。";
const MISSING: &str = "找不到原档案的 config.json 或 mea_memory.db，未创建空白档案。";

#[derive(Debug)]
pub(super) struct Lease {
    _profile: File,
    _legacy_host: Option<File>,
}

pub(super) fn acquire(cli: &mut DesktopCliConfig) -> Result<Option<Lease>, String> {
    let Some(root) = cli.existing_profile.as_deref() else {
        return Ok(None);
    };
    let root = std::path::absolute(root).map_err(|_| MISSING)?;
    let config = root.join("config.json");
    let db = root.join("mea_memory.db");
    if !config.is_file() || !db.is_file() {
        return Err(MISSING.into());
    }
    // A stale file after a crash is harmless. Windows releases the exclusive handle.
    let lease = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .share_mode(0)
        .open(root.join(".meapet-profile.lock"))
        .map_err(lock_error)?;
    // The original portable host predates profile leases. A read-only Windows
    // sharing guard prevents launching that executable into the same profile
    // while this version runs. No rename, write, ACL change or process kill.
    let legacy = root.join("meapet-desktop.exe");
    let legacy_host = if legacy.is_file()
        && !legacy.is_symlink()
        && std::env::current_exe().and_then(|p| p.canonicalize()).ok() != legacy.canonicalize().ok()
    {
        Some(
            OpenOptions::new()
                .read(true)
                .share_mode(0)
                .open(legacy)
                .map_err(lock_error)?,
        )
    } else {
        None
    };
    // Older releases don't know the lease but keep their SQLite connection
    // open. Probe before starting the runtime, including any schema migrations.
    drop(
        OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&db)
            .map_err(lock_error)?,
    );
    cli.config_path = Some(config);
    cli.db_path = Some(db);
    Ok(Some(Lease {
        _profile: lease,
        _legacy_host: legacy_host,
    }))
}

fn lock_error(e: std::io::Error) -> String {
    match e.raw_os_error() {
        Some(32 | 33) => BUSY.into(),
        _ => format!("无法访问原档案，请检查目录和文件权限。{e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn existing_profile_rejects_missing_mixed_legacy_and_double_open() {
        let root = std::env::temp_dir().join(format!("档案 with spaces-{}", std::process::id()));
        let mut cli = DesktopCliConfig {
            existing_profile: Some(root.clone()),
            ..Default::default()
        };
        assert!(super::super::parse_cli_args(["--existing-profile", "A", "--db", "B"]).is_err());
        assert_eq!(acquire(&mut cli).unwrap_err(), MISSING);
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("config.json"), b"{}").unwrap();
        let db = root.join("mea_memory.db");
        std::fs::write(&db, b"test").unwrap();
        let legacy = File::open(&db).unwrap();
        assert_eq!(acquire(&mut cli).unwrap_err(), BUSY);
        drop(legacy);
        let lease = acquire(&mut cli).unwrap().unwrap();
        assert_eq!(cli.config_path, Some(root.join("config.json")));
        assert_eq!(cli.db_path.as_ref(), Some(&db));
        assert_eq!(acquire(&mut cli).unwrap_err(), BUSY);
        drop(lease);
        drop(acquire(&mut cli).unwrap().unwrap());
        assert_eq!(std::fs::read(db).unwrap(), b"test");
        for file in ["config.json", "mea_memory.db", ".meapet-profile.lock"] {
            std::fs::remove_file(root.join(file)).unwrap();
        }
        std::fs::remove_dir(root).unwrap();
    }
}
