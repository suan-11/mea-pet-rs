//! Versioned JSON add-ons. Execution of approved CLI rules belongs to meapet-agent.
mod cli;
pub use cli::{active_cli, check_cli, CHAT_REGISTRY};
#[cfg(test)]
mod online_test;
mod profiles;
pub use profiles::{Appearance, Profiles};
mod updates;
pub use updates::{Candidate, Check};
pub mod voice;

use rusqlite::{params, Connection, OpenFlags, OptionalExtension, TransactionBehavior};
use semver::Version;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{self, Read},
    path::Path,
    time::Duration,
};

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
const MAX_PACKAGE: usize = 64 * 1024;

fn digest(mut input: impl Read) -> Result<String> {
    let mut sha = Sha256::new();
    io::copy(&mut input, &mut sha)?;
    Ok(format!("{:x}", sha.finalize()))
}

async fn download(source: &str) -> Result<reqwest::Response> {
    Ok(reqwest::Client::builder()
        .https_only(true)
        .timeout(Duration::from_secs(1800))
        .build()?
        .get(source)
        .send()
        .await?
        .error_for_status()?)
}

#[derive(Deserialize, Debug)]
#[serde(deny_unknown_fields)]
struct Plugin {
    api: u32,
    id: String,
    version: String,
    #[serde(default)]
    reactions: Vec<Reaction>,
    profile: Option<Profiles>,
    cli: Option<meapet_agent::cli::CliSpec>,
}

#[derive(Deserialize, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Reaction {
    pub zone: String,
    pub text: String,
    pub mood: String,
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'-' | b'_'))
}

fn parse(raw: &[u8]) -> Result<(Plugin, Version)> {
    if raw.len() > MAX_PACKAGE {
        return Err("plugin exceeds 64 KiB".into());
    }
    let p: Plugin = serde_json::from_slice(raw)?;
    p.validate()?;
    if !valid_id(&p.id) {
        return Err("unsupported plugin API or invalid id".into());
    }
    let version = Version::parse(&p.version)?;
    if !version.build.is_empty() || p.reactions.len() > 128 {
        return Err("invalid version or reaction count".into());
    }
    for r in &p.reactions {
        if !matches!(r.zone.as_str(), "upper" | "lower_left" | "lower_right")
            || r.text.trim().is_empty()
            || r.text.chars().count() > 160
            || r.text.chars().any(char::is_control)
            || r.mood.is_empty()
            || r.mood.len() > 32
            || !r.mood.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
        {
            return Err("invalid reaction".into());
        }
    }
    Ok((p, version))
}

#[derive(Serialize, Debug)]
pub struct Installed {
    pub id: String,
    pub version: String,
    pub enabled: bool,
    pub preferred: bool,
    pub kind: String,
    pub previous: Option<String>,
    pub sha256: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cli: Option<serde_json::Value>,
}

pub struct Registry {
    db: Connection,
    data: std::path::PathBuf,
}

impl Registry {
    pub fn open(data: &Path) -> Result<Self> {
        let dir = data.join("addons");
        fs::create_dir_all(&dir)?;
        let db = Connection::open(dir.join("plugins.db"))?;
        db.execute_batch(
            "PRAGMA foreign_keys = ON;
            CREATE TABLE IF NOT EXISTS plugins(
            id TEXT PRIMARY KEY, version TEXT NOT NULL, enabled INTEGER NOT NULL DEFAULT 1,
            body BLOB NOT NULL, sha TEXT NOT NULL, prev_version TEXT, prev_body BLOB, prev_sha TEXT
        );
        CREATE TABLE IF NOT EXISTS preferred_plugins(
            id TEXT PRIMARY KEY REFERENCES plugins(id) ON DELETE CASCADE
        );
        CREATE TABLE IF NOT EXISTS cli_chat_off(
            id TEXT PRIMARY KEY REFERENCES plugins(id) ON DELETE CASCADE
        );",
        )?;
        let tx = db.unchecked_transaction()?;
        if !tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('plugins') WHERE name='kind')",
            [],
            |r| r.get::<_, bool>(0),
        )? {
            tx.execute_batch(
                "ALTER TABLE plugins ADD COLUMN kind TEXT NOT NULL DEFAULT 'interaction';",
            )?;
        }
        tx.execute_batch(
            "UPDATE plugins SET kind='appearance' WHERE kind='live2d';
            DROP INDEX IF EXISTS active_profile;
            CREATE UNIQUE INDEX IF NOT EXISTS active_profile_v2 ON plugins(kind)
            WHERE enabled=1 AND kind NOT IN ('interaction','cli');",
        )?;
        tx.commit()?;
        Ok(Self {
            db,
            data: data.to_owned(),
        })
    }

    pub fn list(&self) -> Result<Vec<Installed>> {
        let mut stmt = self
            .db
            .prepare("SELECT id,version,enabled,prev_version,sha,id IN (SELECT id FROM preferred_plugins),kind, CASE WHEN kind='cli' AND length(body)<=65536 THEN body END FROM plugins ORDER BY id")?;
        let rows = stmt.query_map([], |row| {
            Ok(Installed {
                id: row.get(0)?,
                version: row.get(1)?,
                enabled: row.get(2)?,
                preferred: row.get(5)?,
                kind: row.get(6)?,
                previous: row.get(3)?,
                sha256: row.get(4)?,
                cli: if let Some(raw) = row.get::<_, Option<Vec<u8>>>(7)? {
                    cli::verified(
                        &raw,
                        &row.get::<_, String>(0)?,
                        &row.get::<_, String>(1)?,
                        &row.get::<_, String>(4)?,
                    )
                    .ok()
                    .map(|c| c.preview())
                } else {
                    None
                },
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Updates must name the installed plugin. CLI revisions must be approved again.
    pub fn apply(
        &mut self,
        raw: &[u8],
        update_id: Option<&str>,
        expected: Option<&str>,
    ) -> Result<()> {
        let sha = digest(raw)?;
        if expected.is_some_and(|h| !h.eq_ignore_ascii_case(&sha)) {
            return Err("SHA-256 mismatch".into());
        }
        let (p, version) = parse(raw)?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some(id) = update_id {
            if p.id != id {
                return Err("plugin id mismatch".into());
            }
            let (current, kind): (String, String) = tx
                .query_row("SELECT version,kind FROM plugins WHERE id=?", [id], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })
                .optional()?
                .ok_or("plugin not installed")?;
            if kind != p.kind() {
                return Err("plugin type cannot change".into());
            }
            if version <= Version::parse(&current)? {
                return Err("update must be newer".into());
            }
            tx.execute(
                "UPDATE plugins SET prev_version=version,prev_body=body,prev_sha=sha,
                         version=?1,body=?2,sha=?3,enabled=CASE WHEN kind='cli' THEN 1 ELSE enabled END WHERE id=?4",
                params![p.version, raw, sha, id],
            )?;
        } else {
            // An explicit local appearance install replaces the current selection atomically.
            if p.kind() == "appearance" {
                tx.execute("UPDATE plugins SET enabled=0 WHERE kind='appearance'", [])?;
            }
            tx.execute(
                "INSERT INTO plugins(id,version,body,sha,kind,enabled)
                 VALUES(?1,?2,?3,?4,?5,?5 IN ('interaction','cli') OR NOT EXISTS(SELECT 1 FROM plugins WHERE kind=?5 AND enabled=1))",
                params![p.id, p.version, raw, sha, p.kind()],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub async fn import(
        &mut self,
        source: &str,
        id: Option<&str>,
        sha: Option<&str>,
    ) -> Result<()> {
        self.import_using(source, id, sha, reqwest::Client::builder())
            .await
    }

    async fn import_using(
        &mut self,
        source: &str,
        id: Option<&str>,
        sha: Option<&str>,
        client: reqwest::ClientBuilder,
    ) -> Result<()> {
        let mut raw = Vec::new();
        if source.starts_with("https://") {
            if !sha.is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())) {
                return Err("an independent SHA-256 is required for remote plugins".into());
            }
            let url = reqwest::Url::parse(source)?;
            if !url.username().is_empty() || url.password().is_some() || url.fragment().is_some() {
                return Err("expected a direct HTTPS URL without credentials or fragment".into());
            }
            let mut response = client
                .https_only(true)
                .timeout(Duration::from_secs(20))
                .build()?
                .get(url)
                .send()
                .await
                .and_then(|r| r.error_for_status())
                .map_err(|e| e.without_url())?;
            while let Some(chunk) = response.chunk().await.map_err(|e| e.without_url())? {
                if raw.len() + chunk.len() > MAX_PACKAGE {
                    return Err("plugin too large".into());
                }
                raw.extend_from_slice(&chunk);
            }
        } else {
            fs::File::open(source)?
                .take(MAX_PACKAGE as u64 + 1)
                .read_to_end(&mut raw)?;
        }
        self.apply(&raw, id, sha)
    }

    pub fn set_enabled(&self, id: &str, enabled: bool) -> Result<()> {
        let tx = self.db.unchecked_transaction()?;
        if enabled {
            tx.execute(
                "UPDATE plugins SET enabled=0 WHERE kind NOT IN ('interaction','cli') AND kind=(SELECT kind FROM plugins WHERE id=?)",
                [id],
            )?;
        }
        if tx.execute(
            "UPDATE plugins SET enabled=? WHERE id=?",
            params![enabled, id],
        )? == 0
        {
            return Err("plugin not installed".into());
        }
        tx.commit()?;
        Ok(())
    }

    pub fn set_preferred(&self, id: &str, preferred: bool) -> Result<()> {
        if !self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM plugins WHERE id=?)",
            [id],
            |r| r.get::<_, bool>(0),
        )? {
            return Err("plugin not installed".into());
        }
        self.db.execute(
            if preferred {
                "INSERT OR IGNORE INTO preferred_plugins(id) VALUES(?)"
            } else {
                "DELETE FROM preferred_plugins WHERE id=?"
            },
            [id],
        )?;
        Ok(())
    }

    pub fn rollback(&self, id: &str) -> Result<()> {
        let tx = self.db.unchecked_transaction()?;
        let (version, raw, sha): (String, Vec<u8>, String) = tx.query_row(
            "SELECT prev_version,prev_body,prev_sha FROM plugins WHERE id=? AND prev_version IS NOT NULL AND length(prev_body)<=65536",
            [id], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?))
        ).optional()?.ok_or("no previous version")?;
        let (p, _) = parse(&raw)?;
        let kind: String =
            tx.query_row("SELECT kind FROM plugins WHERE id=?", [id], |r| r.get(0))?;
        if p.kind() != kind || p.id != id || p.version != version || digest(raw.as_slice())? != sha
        {
            return Err("invalid rollback package".into());
        }
        tx.execute(
            "UPDATE plugins SET version=prev_version,body=prev_body,sha=prev_sha,
              enabled=CASE WHEN kind='cli' THEN 1 ELSE enabled END,
              prev_version=NULL,prev_body=NULL,prev_sha=NULL WHERE id=?",
            [id],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn remove(&self, id: &str) -> Result<()> {
        if self.db.execute("DELETE FROM plugins WHERE id=?", [id])? == 0 {
            return Err("plugin not installed".into());
        }
        Ok(())
    }
}

/// Each click reads a committed snapshot. Locks or invalid packages fall back to built-in behavior.
pub fn reaction(data: &Path, zone: &str, seq: usize) -> Option<Reaction> {
    matching_reaction(data, zone, seq).map(|(r, _)| r)
}

/// Only a user preference may put text ahead of a recorded clip.
pub fn matching_reaction(data: &Path, zone: &str, seq: usize) -> Option<(Reaction, bool)> {
    let db = Connection::open_with_flags(
        data.join("addons/plugins.db"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .ok()?;
    db.busy_timeout(Duration::ZERO).ok()?;
    let mut stmt = db.prepare("SELECT id,version,body,sha,id IN (SELECT id FROM preferred_plugins)
        FROM plugins WHERE enabled=1 AND kind='interaction' AND length(body)<=65536 ORDER BY id")
        .or_else(|_| db.prepare("SELECT id,version,body,sha,0 FROM plugins WHERE enabled=1 AND length(body)<=65536 ORDER BY id")).ok()?;
    let mut rows = stmt.query([]).ok()?;
    let mut choices = Vec::new();
    let mut preferred = Vec::new();
    while let Some(row) = rows.next().ok()? {
        let body: Vec<u8> = row.get(2).ok()?;
        if digest(body.as_slice()).ok()? != row.get::<_, String>(3).ok()? {
            continue;
        }
        let Ok((p, _)) = parse(&body) else { continue };
        if p.id != row.get::<_, String>(0).ok()? || p.version != row.get::<_, String>(1).ok()? {
            continue;
        }
        let pool = if row.get::<_, bool>(4).ok()? {
            &mut preferred
        } else {
            &mut choices
        };
        pool.extend(p.reactions.into_iter().filter(|r| r.zone == zone));
    }
    if !preferred.is_empty() {
        return Some((preferred.swap_remove(seq % preferred.len()), true));
    }
    if choices.is_empty() {
        return None;
    }
    Some((choices.swap_remove(seq % choices.len()), false))
}
