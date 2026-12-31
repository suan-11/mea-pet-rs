//! Offline, explicit updates. Never activate a file just because it appeared on disk.
use super::{digest, parse, Registry, Result, MAX_PACKAGE};
use semver::Version;
use serde::Serialize;
use std::{fs, io::Read, path::Path};

#[derive(Debug, Serialize)]
pub struct Candidate {
    pub version: String,
    pub sha256: String,
    pub reactions: usize,
}

#[derive(Debug, Serialize)]
pub struct Check {
    pub id: String,
    pub candidate: Option<Candidate>,
    pub error: Option<String>,
}

fn read(data: &Path, id: &str) -> Result<Option<Vec<u8>>> {
    // Even callers supplying an arbitrary id must never select a path.
    if !super::valid_id(id) {
        return Err("invalid plugin id".into());
    }
    let path = data.join("addons/updates").join(format!("{id}.json"));
    let meta = match fs::symlink_metadata(&path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    if !meta.is_file() || meta.len() > MAX_PACKAGE as u64 {
        return Err("expected a regular JSON file up to 64 KiB".into());
    }
    let mut raw = Vec::new();
    fs::File::open(path)?
        .take(MAX_PACKAGE as u64 + 1)
        .read_to_end(&mut raw)?;
    Ok(Some(raw))
}

impl Registry {
    pub fn check_updates(&self) -> Result<Vec<Check>> {
        let mut checks = Vec::new();
        for installed in self.list()? {
            let id = installed.id;
            let check = (|| -> Result<Option<Candidate>> {
                let Some(raw) = read(&self.data, &id)? else {
                    return Ok(None);
                };
                let (plugin, version) = parse(&raw)?;
                if plugin.kind() != installed.kind {
                    return Err("plugin type cannot change".into());
                }
                if plugin.id != id {
                    return Err("plugin id mismatch".into());
                }
                if version <= Version::parse(&installed.version)? {
                    return Ok(None);
                }
                Ok(Some(Candidate {
                    version: plugin.version,
                    sha256: digest(raw.as_slice())?,
                    reactions: plugin.reactions.len(),
                }))
            })();
            match check {
                Ok(None) => (),
                Ok(candidate) => checks.push(Check {
                    id,
                    candidate,
                    error: None,
                }),
                Err(e) => checks.push(Check {
                    id,
                    candidate: None,
                    error: Some(e.to_string()),
                }),
            }
        }
        Ok(checks)
    }

    pub fn apply_update(&mut self, id: &str, reviewed_sha: &str) -> Result<()> {
        let raw = read(&self.data, id)?.ok_or("update file missing")?;
        self.apply(&raw, Some(id), Some(reviewed_sha))
    }
}
