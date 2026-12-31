//! Read-only preflight and digest-bound approval for declarative adapters.
use super::{digest, parse, Registry, Result, MAX_PACKAGE};
use meapet_agent::cli::CliSpec;
use meapet_agent::task_service::{ChatAdapter, ChatInventory, ChatRegistry};
use rusqlite::{params, Connection, OpenFlags, OptionalExtension, TransactionBehavior};
use serde_json::{json, Value};
use std::{fs::File, io::Read, path::Path, time::Duration};

pub(super) fn verified(raw: &[u8], id: &str, version: &str, sha: &str) -> Result<CliSpec> {
    if digest(raw)? != sha {
        return Err("CLI package checksum mismatch".into());
    }
    let (p, _) = parse(raw)?;
    if p.id != id || p.version != version {
        return Err("CLI package identity mismatch".into());
    }
    p.cli.ok_or_else(|| "expected a CLI adapter".into())
}

/// Validate an installed or newly drafted file without a database or any subprocess.
pub fn check_cli(file: &Path) -> Result<Value> {
    let mut raw = Vec::new();
    File::open(file)?
        .take(MAX_PACKAGE as u64 + 1)
        .read_to_end(&mut raw)?;
    let (p, _) = parse(&raw)?;
    let spec = p.cli.ok_or("expected an API 3 CLI adapter")?;
    Ok(json!({
        "id":p.id, "version":p.version, "sha256":digest(raw.as_slice())?,
        "cli":spec.preview(), "detected":spec.detect_installed(),
    }))
}

fn read(db: &Connection, id: &str, enabled: bool) -> Result<(CliSpec, String)> {
    let (version, body, sha): (String, Vec<u8>, String) = db
        .query_row(
            "SELECT version,body,sha FROM plugins WHERE id=?1 AND kind='cli'
         AND length(body)<=65536 AND (?2=0 OR enabled=1)",
            params![id, enabled],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?
        .ok_or("CLI plugin unavailable")?;
    Ok((verified(&body, id, &version, &sha)?, sha))
}

pub fn active_cli(data: &Path, id: &str) -> std::result::Result<(CliSpec, String), String> {
    let db = Connection::open_with_flags(
        data.join("addons/plugins.db"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .map_err(|_| "请先安装本机 CLI 插件。")?;
    db.busy_timeout(Duration::from_millis(100))
        .map_err(|_| "无法打开插件库。")?;
    read(&db, id, true).map_err(|_| "本机 CLI 插件未批准、已停用或校验失败。".into())
}

pub const CHAT_REGISTRY: ChatRegistry = ChatRegistry {
    list: |data| chat_inventory(data).map_err(|_| "无法读取聊天工具开关，请刷新工具清单。".into()),
    switch: |data, id, sha, on| switch_chat(data, id, sha, on).map_err(|e| e.to_string()),
};

fn chat_inventory(data: &Path) -> Result<ChatInventory> {
    let path = data.join("addons/plugins.db");
    if !path.try_exists()? {
        return Ok(ChatInventory::new());
    }
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    db.busy_timeout(Duration::from_millis(100))?;
    // Read older installations without performing a write, even on first chat.
    let sql = if db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='cli_chat_off')",
        [],
        |r| r.get::<_, bool>(0),
    )? {
        "SELECT p.id,p.sha,p.enabled,o.id IS NOT NULL FROM plugins p
         LEFT JOIN cli_chat_off o ON o.id=p.id WHERE p.kind='cli'"
    } else {
        "SELECT id,sha,enabled,0 FROM plugins WHERE kind='cli'"
    };
    let mut stmt = db.prepare(sql)?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get(0)?,
            ChatAdapter {
                sha256: r.get(1)?,
                enabled: r.get(2)?,
                muted: r.get(3)?,
            },
        ))
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn switch_chat(data: &Path, id: &str, sha: &str, on: bool) -> Result<()> {
    let mut registry = Registry::open(data)?;
    let tx = registry
        .db
        .transaction_with_behavior(TransactionBehavior::Immediate)?;
    let (_, actual) = read(&tx, id, on)?;
    if actual != sha {
        return Err("连接器版本已变更，请刷新后重新选择。".into());
    }
    if on {
        tx.execute("DELETE FROM cli_chat_off WHERE id=?", [id])?;
    } else {
        tx.execute("INSERT OR IGNORE INTO cli_chat_off(id) VALUES(?)", [id])?;
    }
    tx.commit()?;
    Ok(())
}

impl Registry {
    /// A new install only. Never replace an independently updated adapter or
    /// conflate installation with enabling, chat consent or execution.
    pub fn install_cli_template(&mut self, id: &str, reviewed_sha: &str) -> Result<()> {
        let template = meapet_agent::cli::shipped_template(id).ok_or("未知的内置 CLI 模板")?;
        let (pkg, _) = parse(template.as_bytes())?;
        if pkg.id != id || pkg.cli.is_none() {
            return Err("内置 CLI 模板标识不符".into());
        }
        self.apply(template.as_bytes(), None, Some(reviewed_sha))
    }

    /// Recheck the exact bytes seen by the user inside the enabling transaction.
    pub fn approve_cli(&mut self, id: &str, reviewed_sha: &str) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (_, sha) = read(&tx, id, false)?;
        if !sha.eq_ignore_ascii_case(reviewed_sha) {
            return Err("CLI 插件已变化，请重新核对 SHA-256 和参数。".into());
        }
        tx.execute(
            "UPDATE plugins SET enabled=1 WHERE id=? AND kind='cli'",
            [id],
        )?;
        tx.commit()?;
        Ok(())
    }
}
