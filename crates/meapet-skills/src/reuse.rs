//! Chat can offer an existing capability, never a package supplied by a model.
//! Retain only versioned metadata and a body digest until the owner confirms.
use super::{Catalog, Contract, Kind, Package, Result, SkillHost, Source};
use crate::{digest, workflow::Ledger, MAX_BATCH};
use serde_json::{json, Value};
use std::sync::Arc;

/// Constructed by SkillHost only. Neither the job source nor a parameter can be
/// supplied by the client when this review is redeemed.
pub struct ReusePlan {
    id: String,
    sha: String,
    original: Contract,
    factor: Option<i64>,
    kind: Kind,
    body_tag: String,
    only_module: Option<String>,
    info: Value,
}

// Parse only the intent header. A pasted path, code comment or later
// request cannot opt into a filter, and ambiguous scopes never run as "all".
fn checklist_module(header: &str) -> Result<Option<String>> {
    let mut scopes = ["只看", "仅看", "只统计", "仅统计", "限定到", "限定为"]
        .into_iter()
        .flat_map(|key| {
            header
                .match_indices(key)
                .map(move |(pos, _)| &header[pos + key.len()..])
        });
    let Some(tail) = scopes.next() else {
        return Ok(None);
    };
    let hint = "请指定一个以 meapet- 开头的完整模块名";
    if scopes.next().is_some() || header.matches("meapet-").count() > 1 {
        return Err(hint.into());
    }
    let tail = tail.trim_start();
    let tail = tail
        .strip_prefix("模块")
        .unwrap_or(tail)
        .trim_start_matches([' ', '：', ':', '「', '“', '"', '\'', '`']);
    let name = tail
        .split(|c: char| !c.is_ascii_lowercase() && !c.is_ascii_digit() && c != '-')
        .next()
        .unwrap_or_default();
    let remaining = tail[name.len()..].trim_start_matches([' ', '」', '”', '"', '\'', '`']);
    let suffix = name.strip_prefix("meapet-").unwrap_or(name);
    if suffix.is_empty()
        || remaining.starts_with(['.', '/', '\\', '_', '和', '与', '及', '或', '、', '+', '&'])
        || remaining
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric())
        || remaining.contains("meapet-")
    {
        return Err(hint.into());
    }
    Ok(Some(format!("meapet-{suffix}")))
}

fn module_paths(body: &str, name: &str) -> Result<Value> {
    let rows = body.lines().map(Value::from).collect::<Vec<_>>();
    let normalized = crate::rows::relative(&rows);
    let filtered = normalized
        .as_array()
        .ok_or("路径格式无效")?
        .iter()
        .filter_map(Value::as_str)
        .filter(|p| {
            let mut parts = p.split('/');
            matches!(parts.next(), Some("apps" | "crates" | "tools"))
                && parts.next() == Some(name)
                && parts.next().is_some()
        })
        .collect::<Vec<_>>()
        .join("\n");
    if filtered.is_empty() {
        return Err(format!(
            "本次变更没有匹配 {name} 的有效路径，未运行完整清单"
        ));
    }
    parse(Kind::Text, &filtered)
}

fn parse(kind: Kind, body: &str) -> Result<Value> {
    if body.len() > MAX_BATCH || body.trim().is_empty() {
        return Err("请提供这次要处理的材料，最多 32 KiB".into());
    }
    let bad = "请核对本次输入的格式和大小";
    let value = match kind {
        Kind::Text => Value::String(body.into()),
        Kind::Integer => json!(body.trim().parse::<i64>().map_err(|_| "请提供一个整数")?),
        Kind::Integers => {
            let raw = body.trim();
            let error = "请提供整数数组，或用换行、空格、逗号分隔整数";
            let values: Vec<i64> = if raw.starts_with('[') {
                serde_json::from_str(raw).map_err(|_| error)?
            } else {
                let mut values = Vec::new();
                for item in raw.split([',', '，']) {
                    if item.trim().is_empty() {
                        return Err(error.into());
                    }
                    for number in item.split_whitespace() {
                        if values.len() >= 1024 {
                            return Err("每次最多 1024 个整数".into());
                        }
                        values.push(number.parse::<i64>().map_err(|_| error)?);
                    }
                }
                values
            };
            json!(values)
        }
        // Deserialize directly into the host type so duplicate fields are errors.
        Kind::Ledger => {
            json!(serde_json::from_str::<Ledger>(body).map_err(|_| "请提供有效的账目 JSON")?)
        }
        Kind::Lines => return Err("该输入类型请在任务页核对".into()),
    };
    if !kind.accepts(&value) {
        return Err(bad.into());
    }
    Ok(value)
}

impl Contract {
    /// The same parser is used before generation and on subsequent local runs.
    pub fn chat_input(self, body: &str) -> Result<Value> {
        let (kind, _) = self.types().ok_or("未指定验收目标")?;
        parse(kind, body)
    }
}

impl ReusePlan {
    pub fn description(&self) -> &Value {
        &self.info
    }

    /// Bind a single-use selection to this local proposal. The signature
    /// continues to cover all original lines, including excluded modules.
    pub fn for_chat(mut self, header: &str, body: &str) -> Result<Self> {
        if self.original == Contract::ModuleChecklist {
            if let Some(name) = checklist_module(header)? {
                self.only_module = Some(name.clone());
                self.checked_input(body)?;
                self.info["only_module"] = json!(name);
            }
        }
        Ok(self)
    }

    pub(super) fn check_revision(&self, p: &Package) -> Result<()> {
        if p.id() != self.id || p.sha != self.sha || p.contract != self.original {
            return Err("本地技能或验收条件已变化，请重新发起".into());
        }
        Ok(())
    }

    fn checked_input(&self, body: &str) -> Result<Value> {
        if body.len() > MAX_BATCH || digest(body) != self.body_tag {
            return Err("材料与本轮不一致，请重新发起".into());
        }
        match self.only_module.as_deref() {
            Some(name) => module_paths(body, name),
            None => parse(self.kind, body),
        }
    }

    fn from_catalog(db: &Catalog, contract: Contract, body: &str) -> Result<Self> {
        let hit = db
            .reuse(contract)?
            .filter(|p| p["active"] == true)
            .ok_or("没有仍可用的本地能力")?;
        let package = db.resolve(hit["id"].as_str().ok_or("缺少技能标识")?)?;
        let factor = hit["factor"].as_i64();
        let derived = factor.map(|n| package.with_param(n)).transpose()?;
        let effective = derived.as_ref().unwrap_or(&package);
        let kind = effective.skill.workflow.input;
        parse(kind, body)?;
        let info = json!({
            "id":package.id(), "version":package.skill.version,"name":effective.skill.name,
            "builtin":package.builtin(), "sha256":package.sha, "effective_sha256":effective.sha,
            "contract":contract, "factor":factor, "permissions":effective.skill.permissions,
            "input_kind":kind, "output_kind":effective.skill.workflow.output,
            "uses_rhai":effective.skill.workflow.rhai.is_some(),
            "input_bytes":body.len(), "network":false, "cost":0, "model_calls":0,
            "external_submitted":false, "installable":false
        });
        Ok(Self {
            id: package.id().to_owned(),
            sha: package.sha,
            original: package.contract,
            factor,
            kind,
            body_tag: digest(body),
            only_module: None,
            info,
        })
    }
}

impl SkillHost {
    /// Five bounded, pure built-ins have a host-owned reference implementation.
    /// Never evaluate an installed workflow, a package expression or a script
    /// through this path, even if it advertises the same contract.
    pub fn direct_text(&self, contract: Contract, body: &str) -> Result<Option<Value>> {
        use Contract::*;
        if !matches!(
            contract,
            Trim | Uppercase | Sum | UniqueLines | RefundBalance
        ) {
            return Ok(None);
        }
        let db = self.db.lock().unwrap();
        let Some(hit) = db.reuse(contract)?.filter(|h| h["active"] == true) else {
            return Ok(None);
        };
        let p = db.resolve(hit["id"].as_str().ok_or("缺少技能标识")?)?;
        if !p.builtin() || p.contract != contract {
            return Ok(None);
        }
        drop(db);
        let input = contract.chat_input(body)?;
        contract.reference(&input)
    }

    pub fn plan_reuse(&self, contract: Contract, body: &str) -> Result<ReusePlan> {
        ReusePlan::from_catalog(&self.db.lock().unwrap(), contract, body)
    }

    pub fn reuse_current(&self, plan: &ReusePlan) -> Result<()> {
        let p = self.db.lock().unwrap().resolve(&plan.id)?;
        plan.check_revision(&p)
    }

    pub fn review_reuse(&self, plan: &ReusePlan, body: &str) -> Result<()> {
        self.reuse_current(plan)?;
        plan.checked_input(body)?;
        Ok(())
    }

    /// The caller has already consumed a distinct, one-shot confirmation.
    pub fn run_reuse(self: &Arc<Self>, plan: ReusePlan, body: &str) -> Result<Value> {
        let input = plan.checked_input(body)?;
        self.start(
            Source::Installed {
                id: plan.id.clone(),
                preset: None,
                factor: plan.factor,
            },
            input,
            Some(&plan),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn checklist_scope_filters_one_approved_plan_only() {
        let raw = "crates/meapet-pet/src/lib.rs\napps/meapet-pet-ui/src/chat.rs\n.\\crates\\meapet-pet\\src\\lib.rs\ntools/meapet-pet/src/check.rs\ncrates/meapet-pet/target/test.rs\ncrates/meapet-pet/../x\nother/meapet-pet/file.rs";
        let plan = || ReusePlan {
            id: "fixture".into(),
            sha: "fixture".into(),
            original: Contract::ModuleChecklist,
            factor: None,
            kind: Kind::Text,
            body_tag: digest(raw),
            only_module: None,
            info: json!({}),
        };
        for (header, expected) in [
            (
                "模块回归清单，仅本次只看 meapet-pet",
                "- [ ] meapet-pet · 2 个文件",
            ),
            (
                "仅统计 meapet-pet-ui 的清单",
                "- [ ] meapet-pet-ui · 1 个文件",
            ),
            ("这次只看 pet-ui", "- [ ] meapet-pet-ui · 1 个文件"),
            (
                "限定到模块「meapet-pet-ui」",
                "- [ ] meapet-pet-ui · 1 个文件",
            ),
            (
                "完整模块回归清单",
                "- [ ] meapet-pet · 2 个文件\n- [ ] meapet-pet-ui · 1 个文件",
            ),
        ] {
            let current = plan().for_chat(header, raw).unwrap();
            let data = current.checked_input(raw).unwrap();
            assert_eq!(
                Contract::ModuleChecklist.reference(&data).unwrap().unwrap(),
                expected
            );
            assert!(current.checked_input(&raw.replace("other/", "x/")).is_err());
        }
        assert!(plan().for_chat("只看 meapet-nonexistent", raw).is_err());
        assert!(plan()
            .for_chat("只看 meapet-pet 和 meapet-pet-ui", raw)
            .is_err());
        assert!(plan().for_chat("限定到 meapet-pet/ui", raw).is_err());
        assert!(plan().for_chat("只看 pet 和 pet-ui", raw).is_err());
        let full = plan().for_chat("请生成完整清单", raw).unwrap();
        assert_eq!(full.checked_input(raw).unwrap(), raw);
        assert!(full.description().get("only_module").is_none());
    }

    #[test]
    fn chat_input_is_typed_bounded_and_never_interpreted_as_a_command() {
        assert_eq!(parse(Kind::Text, "   A\nB  ").unwrap(), "   A\nB  ");
        assert_eq!(parse(Kind::Integer, "-17").unwrap(), -17);
        for s in ["1， 2\n-8", "1 2 -8", "[1,2,-8]"] {
            assert_eq!(parse(Kind::Integers, s).unwrap(), json!([1, 2, -8]));
        }
        for s in [
            "1,,2",
            "1.5",
            "1,",
            "[1,\"2\"]",
            "1 -3e2",
            "1; exit",
            "1 9223372036854775808",
        ] {
            assert!(parse(Kind::Integers, s).is_err());
        }
        assert!(parse(Kind::Integers, &"1 ".repeat(1025)).is_err());
        assert!(parse(Kind::Text, &"x".repeat(MAX_BATCH + 1)).is_err());
        assert!(parse(Kind::Text, "x\0y").is_err());
        assert!(parse(Kind::Ledger, r#"{"original":2,"original":3,"refunds":[]}"#).is_err());
        assert!(parse(
            Kind::Ledger,
            r#"{"original":2,"refunds":[],"approved":true}"#
        )
        .is_err());
    }
}
