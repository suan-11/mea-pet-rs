//! Independent catalog. No attachment, transcript, memory record or task input is indexed.
use super::{
    digest, nonce, validation::Report, workflow::Op, Contract, Kind, Result, Skill, VERSION,
};
use meapet_memory::embedding::tokenize_for_fts;
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde_json::{json, Value};
use std::{collections::BTreeMap, path::Path, time::Duration};

pub(crate) const BUILTINS: &[(Contract, &str)] = &[
    (
        Contract::RefundBalance,
        include_str!("../../../examples/skills/refund-balance.json"),
    ),
    (
        Contract::UniqueLines,
        include_str!("../../../examples/skills/unique-lines.json"),
    ),
    (
        Contract::Sum,
        include_str!("../../../examples/skills/sum-integers.json"),
    ),
    (
        Contract::Trim,
        include_str!("../../../examples/skills/trim-text.json"),
    ),
    (
        Contract::Uppercase,
        include_str!("../../../examples/skills/uppercase.json"),
    ),
];
const DAY: i64 = 86400;

fn db_error(_: rusqlite::Error) -> String {
    "技能库操作失败，原有版本已保留".into()
}

pub(crate) struct Catalog {
    db: Connection,
    salt: String,
}
#[derive(Clone)]
pub(crate) struct Package {
    pub raw: String,
    pub skill: Skill,
    pub contract: Contract,
    pub sha: String,
    pub sig: String,
}

impl Package {
    pub fn new(raw: String, contract: Contract) -> Result<Self> {
        let skill = Skill::parse(&raw)?;
        if contract
            .types()
            .is_some_and(|t| t != (skill.workflow.input, skill.workflow.output))
        {
            return Err("输入输出与所选的验收条件不同".into());
        }
        // Normalize step IDs, display names, versions and parameter values. A different
        // filename, CLI or constant must not silently create another capability.
        let plan = &skill.workflow;
        let mut ids = BTreeMap::from([("input", 0)]);
        let mut shape = Vec::new();
        for (i, s) in plan.steps.iter().enumerate() {
            let from = s.from.iter().map(|v| ids[v.as_str()]).collect::<Vec<_>>();
            ids.insert(s.id.as_str(), i + 1);
            // Preserve pre-existing fingerprints. Text matchers and output
            // templates determine behaviour, not just display or a preset.
            if s.pattern.is_some() || s.template.is_some() {
                shape.push(json!([s.op, from, s.pattern, s.template]));
            } else {
                shape.push(json!([s.op, from]));
            }
        }
        let code = plan
            .rhai
            .as_ref()
            .map(|s| s.split_whitespace().collect::<String>());
        let sig = digest(json!([plan.input, plan.output, shape, code]).to_string());
        Ok(Self {
            sha: digest(&raw),
            raw,
            skill,
            contract,
            sig,
        })
    }
    pub fn id(&self) -> &str {
        &self.skill.id
    }
    pub fn builtin(&self) -> bool {
        BUILTINS.iter().any(|(_, raw)| self.raw == *raw)
    }
    pub fn public(&self) -> Value {
        json!({"id":self.id(),"name":self.skill.name,"description":self.skill.description,
            "aliases":self.skill.aliases,"version":self.skill.version,"sha256":self.sha,
            "contract":self.contract,"input":self.skill.workflow.input,"output":self.skill.workflow.output,
            "permissions":self.skill.permissions,"factor":self.param(),"builtin":self.builtin(),"example":self.skill.tests[0].input})
    }
    pub fn param(&self) -> Option<i64> {
        let [step] = self.skill.workflow.steps.as_slice() else {
            return None;
        };
        if step.op != Op::Scale
            || !matches!(self.contract, Contract::Double | Contract::Scale { .. })
        {
            return None;
        }
        step.value
    }
    pub fn with_param(&self, value: i64) -> Result<Self> {
        let old = self.param().ok_or("此工作流没有可调整的倍率")?;
        if old == value {
            return Ok(self.clone());
        }
        let contract = Contract::Scale { factor: value };
        let mut skill = self.skill.clone();
        skill.workflow.steps[0].value = Some(value);
        skill.description = contract.target()?.1;
        skill.name = format!("整数乘以 {value}");
        // Recompute expectations with the host's oracle. Keep the approved
        // graph and test inputs unchanged. No model sees these values.
        for test in &mut skill.tests {
            test.expect = contract
                .reference(&test.input)?
                .ok_or("预设需要确定的验收条件")?;
        }
        Self::new(
            serde_json::to_string(&skill).map_err(|_| "预设无效")?,
            contract,
        )
    }
}

fn unpack(raw: String, sha: String, contract: String) -> Result<Package> {
    if digest(&raw) != sha {
        return Err("技能内容与批准的摘要不一致".into());
    }
    Package::new(
        raw,
        serde_json::from_str(&contract).map_err(|_| "验收条件无效")?,
    )
}
fn builtins() -> Result<Vec<Package>> {
    BUILTINS
        .iter()
        .map(|(c, s)| Package::new(s.to_string(), *c))
        .collect()
}

/// Read-only discovery for a model request. Do not open a worker, create a
/// catalogue, recover jobs or expose package source, labels or test inputs.
pub fn conversation_contracts(data: &Path) -> Vec<Contract> {
    let mut out = BUILTINS.iter().map(|(c, _)| *c).collect::<Vec<_>>();
    let Ok(base) = crate::isolate::checked_root(data) else {
        return out;
    };
    let dir = base.join("skills");
    let file = dir.join("catalog.db");
    if !crate::isolate::ordinary(&dir, true) || !crate::isolate::ordinary(&file, false) {
        return out;
    }
    let flags =
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let Ok(db) = Connection::open_with_flags(file, flags) else {
        return out;
    };
    let _ = db.busy_timeout(Duration::from_millis(30));
    let Ok(mut st) = db.prepare("SELECT contract FROM skills WHERE active=1 ORDER BY id LIMIT 64")
    else {
        return out;
    };
    if let Ok(rows) = st.query_map([], |r| r.get::<_, String>(0)) {
        for row in rows.flatten() {
            if let Ok(c) = serde_json::from_str::<Contract>(&row) {
                if c != Contract::Preview && !out.contains(&c) {
                    out.push(c);
                }
            }
        }
    }
    out
}

impl Catalog {
    pub fn open(path: &Path) -> Result<Self> {
        let db = Connection::open(path).map_err(db_error)?;
        db.busy_timeout(Duration::from_millis(400))
            .map_err(db_error)?;
        db.execute_batch("
        PRAGMA foreign_keys=ON;
        PRAGMA secure_delete=ON;
        CREATE TABLE IF NOT EXISTS meta(key TEXT PRIMARY KEY,value TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS skills(
          id TEXT PRIMARY KEY,sig TEXT UNIQUE NOT NULL,body TEXT NOT NULL,sha TEXT NOT NULL,
          contract TEXT NOT NULL,active INTEGER NOT NULL,review TEXT NOT NULL,
          stable_body TEXT,stable_sha TEXT,created INTEGER NOT NULL,last_used INTEGER NOT NULL);
        CREATE TABLE IF NOT EXISTS jobs(
          id TEXT PRIMARY KEY, sig TEXT NOT NULL,sha TEXT NOT NULL, input_tag TEXT NOT NULL,
          started INTEGER NOT NULL,state TEXT NOT NULL,attempt INTEGER NOT NULL DEFAULT 1,
          accepted INTEGER, kept INTEGER, policy TEXT NOT NULL);
        CREATE INDEX IF NOT EXISTS used ON jobs(sig,started,state);
        CREATE TABLE IF NOT EXISTS drafts(sig TEXT PRIMARY KEY,body TEXT NOT NULL,sha TEXT NOT NULL,
          contract TEXT NOT NULL,expires INTEGER NOT NULL,report TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS muted(sig TEXT PRIMARY KEY,until INTEGER NOT NULL);
        CREATE TABLE IF NOT EXISTS presets(id TEXT REFERENCES skills(id) ON DELETE CASCADE,label TEXT NOT NULL,
          value INTEGER NOT NULL,PRIMARY KEY(id,label),UNIQUE(id,value));
        CREATE VIRTUAL TABLE IF NOT EXISTS capability_fts USING fts5(id UNINDEXED,words);
        UPDATE jobs SET state='interrupted' WHERE state IN ('running','pending');
        ").map_err(db_error)?;
        db.execute("INSERT OR IGNORE INTO meta VALUES ('salt',?)", [nonce()?])
            .map_err(db_error)?;
        let salt = db
            .query_row("SELECT value FROM meta WHERE key='salt'", [], |r| r.get(0))
            .map_err(db_error)?;
        let this = Self { db, salt };
        this.prune()?;
        this.reindex()?;
        Ok(this)
    }

    pub fn prune(&self) -> Result<()> {
        self.db.execute_batch("DELETE FROM drafts WHERE expires<=unixepoch();
            DELETE FROM muted WHERE until<=unixepoch();
            DELETE FROM jobs WHERE started<unixepoch()-90*86400 AND state NOT IN ('running','pending');").map_err(db_error)
    }

    pub fn stored(&self, id: &str, stable: bool) -> Result<Option<(Package, bool)>> {
        let row:Option<(String,String,String,bool)>=self.db.query_row(if stable {
            "SELECT stable_body,stable_sha,contract,active FROM skills WHERE id=? AND stable_sha IS NOT NULL"
        }else{
            "SELECT body,sha,contract,active FROM skills WHERE id=?"
        },[id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).optional().map_err(db_error)?;
        row.map(|(raw, sha, c, a)| {
            let p = unpack(raw, sha, c)?;
            if p.id() != id {
                return Err("技能 ID 已发生变化".into());
            }
            Ok((p, a))
        })
        .transpose()
    }

    pub fn draft(&self, sig: &str) -> Result<Package> {
        self.prune()?;
        let (body, sha, contract) = self
            .db
            .query_row(
                "SELECT body,sha,contract FROM drafts WHERE sig=?",
                [sig],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(db_error)?
            .ok_or("草稿已过期")?;
        let package = unpack(body, sha, contract)?;
        if package.sig != sig {
            return Err("草稿标识不符".into());
        }
        Ok(package)
    }

    pub fn resolve(&self, id: &str) -> Result<Package> {
        if let Some(p) = builtins()?.into_iter().find(|p| p.id() == id) {
            return Ok(p);
        }
        self.stored(id, false)?
            .filter(|(_, a)| *a)
            .map(|(p, _)| p)
            .ok_or_else(|| "该技能不可用或已归档".into())
    }

    pub fn duplicate(&self, p: &Package) -> Result<Option<String>> {
        for item in builtins()? {
            if item.id() == p.id() && item.sha != p.sha {
                return Err("内置操作不能被覆盖".into());
            }
            if item.sig == p.sig && item.id() != p.id() {
                return Ok(Some(item.skill.id));
            }
        }
        self.db
            .query_row(
                "SELECT id FROM skills WHERE sig=? AND id<>?",
                params![p.sig, p.id()],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_error)
    }

    pub fn list(&self) -> Result<Vec<Value>> {
        let mut out = Vec::new();
        for p in builtins()? {
            let mut item = p.public();
            item["active"] = json!(true);
            out.push(item);
        }
        let mut stmt = self
            .db
            .prepare(
                "SELECT id,last_used<unixepoch()-60*86400,stable_sha,sha FROM skills ORDER BY id",
            )
            .map_err(db_error)?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, bool>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, String>(3)?,
                ))
            })
            .map_err(db_error)?;
        for row in rows {
            let (id, old, stable, sha) = row.map_err(db_error)?;
            let Some((p, active)) = self.stored(&id, false)? else {
                continue;
            };
            let mut item = p.public();
            item["active"] = json!(active);
            item["suggest_archive"] = json!(active && old);
            item["rollback"] = json!(stable.is_some_and(|prev| prev != sha));
            let mut presets = self
                .db
                .prepare("SELECT label,value FROM presets WHERE id=? ORDER BY label")
                .map_err(db_error)?;
            item["presets"] = json!(presets
                .query_map([&id], |r| Ok(
                    json!({"name":r.get::<_,String>(0)?,"value":r.get::<_,i64>(1)?})
                ))
                .map_err(db_error)?
                .collect::<rusqlite::Result<Vec<_>>>()
                .map_err(db_error)?);
            out.push(item);
        }
        Ok(out)
    }

    pub fn drafts(&self) -> Result<Vec<Value>> {
        self.prune()?;
        let mut stmt = self
            .db
            .prepare("SELECT sig,expires FROM drafts ORDER BY expires")
            .map_err(db_error)?;
        let rows = stmt
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
            .map_err(db_error)?;
        let mut out = Vec::new();
        for row in rows {
            let (sig, expires) = row.map_err(db_error)?;
            let p = self.draft(&sig)?;
            out.push(json!({"sig":sig,"name":p.skill.name,"contract":p.contract,"expires":expires,"example":p.skill.tests[0].input}));
        }
        Ok(out)
    }

    fn reindex(&self) -> Result<()> {
        let entries = self.list()?;
        let tx = self.db.unchecked_transaction().map_err(db_error)?;
        tx.execute("DELETE FROM capability_fts", [])
            .map_err(db_error)?;
        for item in entries {
            let text = format!(
                "{} {} {} {} {}",
                item["id"], item["name"], item["description"], item["aliases"], item["presets"]
            );
            tx.execute(
                "INSERT INTO capability_fts(id,words) VALUES(?,?)",
                params![item["id"].as_str(), tokenize_for_fts(&text)],
            )
            .map_err(db_error)?;
        }
        tx.commit().map_err(db_error)
    }

    pub fn search(
        &self,
        query: &str,
        input: Option<Kind>,
        output: Option<Kind>,
    ) -> Result<Vec<Value>> {
        if query.chars().count() > 256 {
            return Err("检索词过长".into());
        }
        let q = query.trim().to_lowercase();
        let words = tokenize_for_fts(&q);
        let expr = words
            .split_whitespace()
            .take(16)
            .map(|s| format!("\"{}\"", s.replace('"', "\"\"")))
            .collect::<Vec<_>>()
            .join(" OR ");
        let mut ranks = BTreeMap::new();
        if !expr.is_empty() {
            let mut stmt = self
                .db
                .prepare("SELECT id FROM capability_fts WHERE capability_fts MATCH ? ORDER BY rank")
                .map_err(db_error)?;
            for (n, id) in stmt
                .query_map([expr], |r| r.get::<_, String>(0))
                .map_err(db_error)?
                .enumerate()
            {
                ranks.insert(id.map_err(db_error)?, n);
            }
        }
        let mut matched = Vec::new();
        for item in self.list()? {
            if input.is_some_and(|k| item["input"] != json!(k))
                || output.is_some_and(|k| item["output"] != json!(k))
            {
                continue;
            }
            let id = item["id"].as_str().unwrap_or_default();
            let exact = q == id || item["name"].as_str().is_some_and(|s| s.to_lowercase() == q);
            let alias = item["aliases"]
                .as_array()
                .is_some_and(|v| v.iter().any(|a| a.as_str().is_some_and(|s| q.contains(s))));
            let rank = ranks.get(id).copied().unwrap_or(usize::MAX);
            if exact || alias || rank != usize::MAX || q.is_empty() {
                matched.push(((!exact, item["active"] != true, !alias, rank), item));
            }
        }
        matched.sort_by_key(|(k, _)| *k);
        Ok(matched.into_iter().take(3).map(|(_, v)| v).collect())
    }

    pub fn reuse(&self, contract: Contract) -> Result<Option<Value>> {
        let factor = match contract {
            Contract::Scale { factor } if factor.unsigned_abs() <= 1_000_000 => Some(factor),
            Contract::Double => Some(2),
            Contract::Scale { .. } => return Err("倍率超出范围".into()),
            _ => None,
        };
        let mut items = self.list()?;
        items.sort_by_key(|v| (v["active"] != true, v["contract"] != json!(contract)));
        for p in items {
            let same = p["contract"] == json!(contract);
            if same || (factor.is_some() && p["factor"].is_i64()) {
                return Ok(Some(
                    json!({"state":"reuse","id":p["id"],"active":p["active"],
                    "factor":if same{None}else{factor}}),
                ));
            }
        }
        if let Some(p) = self
            .drafts()?
            .iter()
            .find(|p| p["contract"] == json!(contract))
        {
            return Ok(Some(json!({"state":"reuse","draft":p["sig"]})));
        }
        Ok(None)
    }

    pub fn preset(&self, p: &Package, name: &str) -> Result<Package> {
        let value = self
            .db
            .query_row(
                "SELECT value FROM presets WHERE id=? AND label=?",
                params![p.id(), name],
                |r| r.get(0),
            )
            .map_err(db_error)?;
        p.with_param(value)
    }

    pub fn archive(&self, id: &str) -> Result<()> {
        if self
            .db
            .execute("UPDATE skills SET active=0 WHERE id=? AND active=1", [id])
            .map_err(db_error)?
            != 1
        {
            return Err("只能归档已启用的自定义技能".into());
        }
        Ok(())
    }

    // Keep only the adapter revision and a job marker for crash recovery. A
    // consultation is never a successful skill use or a training sample.
    pub fn reserve_consult(&self, id: &str, sha: &str) -> Result<()> {
        self.db
            .execute(
                "INSERT INTO jobs(id,sig,sha,input_tag,started,state,policy,attempt)
             VALUES(?,'cli-text-v1',?,'',unixepoch(),'running',?,1)",
                params![id, sha, VERSION],
            )
            .map_err(db_error)?;
        Ok(())
    }

    pub fn reserve_generation(&self, id: &str, contract: Contract, input: &Value) -> Result<()> {
        self.db.execute("INSERT INTO jobs(id,sig,sha,input_tag,started,state,policy,attempt) VALUES(?,?,'',?,unixepoch(),'running',?,0)",
            params![id,digest(json!(contract).to_string()),digest(format!("{}{}",self.salt,input)),VERSION]).map_err(db_error)?;
        Ok(())
    }

    pub fn claim(&self, id: &str) -> Result<()> {
        // Commit the attempt before the first byte is sent. Never replay after a crash.
        if self
            .db
            .execute(
                "UPDATE jobs SET attempt=attempt+1 WHERE id=? AND state='running'
            AND started>unixepoch()-300 AND attempt<2",
                [id],
            )
            .map_err(db_error)?
            != 1
        {
            return Err("生成预算已用尽，不重发请求".into());
        }
        Ok(())
    }

    pub fn bind_candidate(&self, id: &str, p: &Package) -> Result<()> {
        if self
            .db
            .execute(
                "UPDATE jobs SET sha=?,sig=? WHERE id=? AND state='running'",
                params![p.sha, p.sig, id],
            )
            .map_err(db_error)?
            != 1
        {
            return Err("请求状态已变化".into());
        }
        Ok(())
    }

    pub fn begin(&self, id: &str, p: &Package, input: &Value) -> Result<()> {
        let tag = digest(format!("{}{}", self.salt, input));
        self.db.execute("INSERT INTO jobs(id,sig,sha,input_tag,started,state,policy) VALUES(?,?,?,?,unixepoch(),'running',?)",
            params![id,p.sig,p.sha,tag,VERSION]).map_err(db_error)?;
        Ok(())
    }

    pub fn phase(&self, id: &str, state: &str) -> Result<()> {
        if self
            .db
            .execute(
                "UPDATE jobs SET state=? WHERE id=? AND state IN ('running','pending','failed')",
                params![state, id],
            )
            .map_err(db_error)?
            != 1
        {
            return Err("任务状态已变化，禁止重复投递".into());
        }
        Ok(())
    }

    pub fn recommend(&self, p: &Package) -> Result<bool> {
        self.db.query_row("SELECT COUNT(*)>=3 AND COUNT(DISTINCT input_tag)>=2
            AND NOT EXISTS(SELECT 1 FROM muted WHERE sig=?1 AND until>unixepoch())
            AND NOT EXISTS(SELECT 1 FROM skills WHERE sig=?1)
            FROM jobs WHERE sig=?1 AND started>=unixepoch()-30*86400 AND state='delivered' AND accepted=1",
            [&p.sig],|r|r.get(0)).map_err(db_error)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn decide(
        &mut self,
        id: &str,
        p: &Package,
        prior: Option<&str>,
        decision: &str,
        accepted: bool,
        report: &Report,
        review: &str,
        preset: Option<&str>,
    ) -> Result<bool> {
        self.prune()?;
        let duplicate = self.duplicate(p)?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_error)?;
        if decision != "discard" {
            let current: Option<(String, String, String)> = tx
                .query_row(
                    "SELECT body,sha,contract FROM skills WHERE id=?",
                    [p.id()],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()
                .map_err(db_error)?;
            if current.as_ref().map(|v| v.1.as_str()) != prior {
                return Err("技能已变化，请重新测试".into());
            }
            if let Some((raw, sha, contract)) = current {
                let base = unpack(raw, sha, contract)?;
                if base.id() != p.id() || (decision == "install" && base.contract != p.contract) {
                    return Err("已安装能力或验收条件已变化".into());
                }
            }
        }
        let install = decision == "install";
        let delivered = matches!(decision, "once" | "install" | "preset" | "later");
        let state = if delivered { "delivered" } else { "discarded" };
        if tx
            .execute(
                "UPDATE jobs SET accepted=?,kept=?,state=? WHERE id=? AND sha=? AND sig=?
            AND (state='pending' OR (state='failed' AND ?='discarded'))",
                params![accepted, install, state, id, p.sha, p.sig, state],
            )
            .map_err(db_error)?
            != 1
        {
            return Err("批准已失效，不能重复提交".into());
        }
        // Displaying an installed result does not decide the fate of a draft
        // with the same signature, or count as a positive user evaluation.
        if decision != "once" || accepted {
            tx.execute("DELETE FROM drafts WHERE sig=?", [&p.sig])
                .map_err(db_error)?;
        }
        match decision {
            "install" => {
                if p.builtin()
                    || duplicate.is_some()
                    || p.contract == Contract::Preview
                    || !accepted
                    || report.failed > 0
                    || report.skipped > 0
                {
                    return Err("只能安装通过独立验收并明确确认的非重复技能".into());
                }
                let active: usize = tx
                    .query_row(
                        "SELECT COUNT(*) FROM skills WHERE active=1 AND id<>?",
                        [p.id()],
                        |r| r.get(0),
                    )
                    .map_err(db_error)?;
                if active >= 12 {
                    return Err("已启用 12 个技能，请先归档或选择只用一次".into());
                }
                tx.execute("INSERT INTO skills(id,sig,body,sha,contract,active,review,created,last_used)
                    VALUES(?1,?2,?3,?4,?5,1,?6,unixepoch(),unixepoch()) ON CONFLICT(id) DO UPDATE SET
                    sig=excluded.sig,body=excluded.body,sha=excluded.sha,contract=excluded.contract,
                    active=1,review=excluded.review,last_used=unixepoch()",
                    params![p.id(),p.sig,p.raw,p.sha,json!(p.contract).to_string(),review]).map_err(db_error)?;
                if prior.is_some_and(|sha| sha != p.sha) {
                    tx.execute("DELETE FROM presets WHERE id=?", [p.id()])
                        .map_err(db_error)?;
                }
            }
            "later" => {
                let count: usize = tx
                    .query_row("SELECT COUNT(*) FROM drafts", [], |r| r.get(0))
                    .map_err(db_error)?;
                if count >= 5 {
                    return Err("待确认草稿最多 5 个".into());
                }
                tx.execute(
                    "INSERT INTO drafts VALUES(?,?,?,?,unixepoch()+?,?)",
                    params![
                        p.sig,
                        p.raw,
                        p.sha,
                        json!(p.contract).to_string(),
                        7 * DAY,
                        json!(report).to_string()
                    ],
                )
                .map_err(db_error)?;
            }
            "discard" => {
                tx.execute(
                    "INSERT OR REPLACE INTO muted VALUES(?,unixepoch()+?)",
                    params![p.sig, 30 * DAY],
                )
                .map_err(db_error)?;
            }
            "preset" => {
                if !accepted
                    || p.contract == Contract::Preview
                    || report.failed != 0
                    || report.skipped != 0
                {
                    return Err("预设必须先通过验收".into());
                }
                let label = preset
                    .filter(|v| {
                        !v.trim().is_empty()
                            && v.chars().count() <= 32
                            && !v.chars().any(char::is_control)
                    })
                    .ok_or("预设名称无效")?;
                let base = duplicate.as_deref().unwrap_or(p.id());
                let value = p.param().ok_or("只支持单一数值参数")?;
                let count: usize = tx
                    .query_row("SELECT COUNT(*) FROM presets WHERE id=?", [base], |r| {
                        r.get(0)
                    })
                    .map_err(db_error)?;
                if count >= 5 {
                    return Err("每个技能最多 5 个常用预设".into());
                }
                if tx.execute("INSERT INTO presets SELECT id,?,? FROM skills WHERE id=? AND sig=? AND active=1",
                    params![label,value,base,p.sig]).map_err(db_error)?!=1{return Err("预设与原能力不匹配".into());}
            }
            "once" => (),
            _ => return Err("无效的决定".into()),
        }
        if delivered && accepted {
            tx.execute(
                "UPDATE skills SET last_used=unixepoch() WHERE sig=?",
                [&p.sig],
            )
            .map_err(db_error)?;
            // A new revision can displace the previous stable copy only after two
            // independently accepted real batches, with no unresolved correction.
            tx.execute("UPDATE skills SET stable_body=body,stable_sha=sha WHERE sha=?1 AND active=1
                AND (SELECT COUNT(DISTINCT input_tag) FROM jobs WHERE sha=?1 AND state='delivered' AND accepted=1)>=2
                AND NOT EXISTS(SELECT 1 FROM jobs WHERE sha=?1 AND state='delivered' AND accepted=0)",[&p.sha]).map_err(db_error)?;
        }
        tx.commit().map_err(db_error)?;
        if install || decision == "preset" {
            self.reindex()?;
        }
        Ok(delivered && accepted && !p.builtin() && self.recommend(p)?)
    }
}
