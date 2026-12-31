use super::{id_ok, Result, MAX_BATCH, MAX_PACKAGE, MAX_WIRE};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Write};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Text,
    Lines,
    Integer,
    Integers,
    Ledger,
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub(crate) struct Refund {
    pub(crate) id: String,
    pub(crate) amount: i64,
}
#[derive(Serialize, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub(crate) struct Ledger {
    pub(crate) original: i64,
    pub(crate) refunds: Vec<Refund>,
}

impl Kind {
    pub(crate) fn accepts(self, value: &Value) -> bool {
        if value.to_string().len() > MAX_BATCH {
            return false;
        }
        let safe = |s: &str| !s.contains('\0') && !s.contains('\u{1b}');
        match self {
            Self::Text => value.as_str().is_some_and(safe),
            Self::Integer => value.as_i64().is_some(),
            Self::Lines => value
                .as_array()
                .is_some_and(|a| a.len() <= 1024 && a.iter().all(|x| x.as_str().is_some_and(safe))),
            Self::Integers => value
                .as_array()
                .is_some_and(|a| a.len() <= 1024 && a.iter().all(|x| x.as_i64().is_some())),
            Self::Ledger => serde_json::from_value::<Ledger>(value.clone()).is_ok_and(|v| {
                v.original >= 0
                    && v.refunds.len() <= 512
                    && v.refunds.iter().all(|r| {
                        r.amount >= 0
                            && !r.id.is_empty()
                            && r.id.len() <= 64
                            && r.id
                                .bytes()
                                .all(|c| c.is_ascii_alphanumeric() || b"-_".contains(&c))
                    })
            }),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Op {
    #[serde(rename = "text.trim.v1")]
    Trim,
    #[serde(rename = "text.upper.v1")]
    Upper,
    #[serde(rename = "lines.split.v1")]
    Split,
    #[serde(rename = "lines.unique.v1")]
    Unique,
    #[serde(rename = "lines.relative.v1")]
    Relative,
    #[serde(rename = "lines.filter.v1")]
    Filter,
    #[serde(rename = "lines.capture.v1")]
    Capture,
    #[serde(rename = "lines.tally.v1")]
    Tally,
    #[serde(rename = "lines.sort.v1")]
    Sort,
    #[serde(rename = "lines.join.v1")]
    Join,
    #[serde(rename = "integers.sum.v1")]
    Sum,
    #[serde(rename = "integer.scale.v1")]
    Scale,
    #[serde(rename = "integer.add.v1")]
    Add,
    #[serde(rename = "integer.merge.v1")]
    Merge,
    #[serde(rename = "ledger.balance.v1")]
    Balance,
    #[serde(rename = "rhai.integer.v1")]
    Script,
}

impl Op {
    fn types(self) -> (Kind, Kind) {
        use Kind::*;
        match self {
            Self::Trim | Self::Upper => (Text, Text),
            Self::Split => (Text, Lines),
            Self::Unique
            | Self::Sort
            | Self::Relative
            | Self::Filter
            | Self::Capture
            | Self::Tally => (Lines, Lines),
            Self::Join => (Lines, Text),
            Self::Sum => (Integers, Integer),
            Self::Balance => (Ledger, Integer),
            Self::Add | Self::Scale | Self::Merge | Self::Script => (Integer, Integer),
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Step {
    pub(crate) id: String,
    pub(crate) op: Op,
    pub(crate) from: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) value: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) pattern: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) template: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Plan {
    pub(crate) input: Kind,
    pub(crate) output: Kind,
    pub(crate) steps: Vec<Step>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) rhai: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Case {
    pub(crate) input: Value,
    pub(crate) expect: Value,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Skill {
    pub(crate) skill: u8,
    pub(crate) id: String,
    pub(crate) version: String,
    pub(crate) name: String,
    pub(crate) description: String,
    #[serde(default)]
    pub(crate) aliases: Vec<String>,
    pub(crate) permissions: Vec<String>,
    pub(crate) workflow: Plan,
    pub(crate) tests: Vec<Case>,
}

impl Skill {
    pub fn parse(raw: &str) -> Result<Self> {
        if raw.len() > MAX_PACKAGE {
            return Err("技能包超过 64 KiB".into());
        }
        let s: Self = serde_json::from_str(raw)
            .map_err(|e| format!("Skill v1 字段无效，位置 {} 行 {} 列", e.line(), e.column()))?;
        let label = |v: &str, n| {
            !v.trim().is_empty()
                && v.chars().count() <= n
                && !v.chars().any(|c| {
                    c.is_control() || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
                })
        };
        if s.skill != 1
            || !id_ok(&s.id)
            || !label(&s.name, 48)
            || !label(&s.description, 256)
            || s.aliases.len() > 8
            || !s.aliases.iter().all(|a| label(a, 32))
            || !semver::Version::parse(&s.version)
                .is_ok_and(|v| v.build.is_empty() && v.pre.is_empty())
        {
            return Err("技能标识、版本或说明无效".into());
        }
        let wanted = s
            .permissions
            .iter()
            .map(String::as_str)
            .collect::<BTreeSet<_>>();
        if wanted != BTreeSet::from(["input.read", "output.preview"]) || s.permissions.len() != 2 {
            return Err(
                "权限被拒绝。技能只可读取本次选定数据并提交预览，不能访问系统资源。".into(),
            );
        }
        s.workflow.validate()?;
        if s.tests.is_empty()
            || s.tests.len() > 8
            || s.tests.iter().any(|c| {
                !s.workflow.input.accepts(&c.input) || !s.workflow.output.accepts(&c.expect)
            })
        {
            return Err("请提供 1 到 8 个符合输入输出约束的合成样例".into());
        }
        Ok(s)
    }
}

impl Plan {
    // Serialized in topological order. No loops, unreachable nodes, forward edges or unbounded branching.
    pub(crate) fn validate(&self) -> Result<()> {
        if self.steps.is_empty() || self.steps.len() > 16 {
            return Err("步骤数必须为 1 至 16".into());
        }
        let mut types = BTreeMap::from([("input", self.input)]);
        let mut edges = BTreeMap::new();
        let mut scripts = 0;
        for step in &self.steps {
            let (input, output) = step.op.types();
            if !id_ok(&step.id)
                || types.contains_key(step.id.as_str())
                || step.from.len() != if step.op == Op::Merge { 2 } else { 1 }
                || step.pattern.is_some() != matches!(step.op, Op::Capture | Op::Filter)
                || step.template.is_some() != (step.op == Op::Tally)
                || step.value.is_some() != matches!(step.op, Op::Scale | Op::Add)
                || step.value.is_some_and(|v| v.unsigned_abs() > 1_000_000)
            {
                return Err("步骤编号、参数或输入个数无效".into());
            }
            if let Some(pattern) = &step.pattern {
                match step.op {
                    Op::Capture => {
                        crate::rows::capture_pattern(pattern)?;
                    }
                    Op::Filter => {
                        crate::rows::filter_pattern(pattern)?;
                    }
                    _ => unreachable!(),
                }
            }
            if let Some(template) = &step.template {
                crate::rows::validate_template(template)?;
            }
            for source in &step.from {
                let count = edges.entry(source.as_str()).or_insert(0);
                *count += 1;
                if *count > 4 || types.get(source.as_str()) != Some(&input) {
                    return Err("工作流必须按依赖排序，输入类型匹配，单步扇出不超过 4".into());
                }
            }
            types.insert(step.id.as_str(), output);
            scripts += usize::from(step.op == Op::Script);
        }
        if self
            .steps
            .iter()
            .rev()
            .skip(1)
            .any(|s| !edges.contains_key(s.id.as_str()))
            || self.steps.last().unwrap().op.types().1 != self.output
        {
            return Err("存在未使用的步骤或输出类型不符".into());
        }
        if scripts != usize::from(self.rhai.is_some())
            || self
                .rhai
                .as_deref()
                .is_some_and(|s| s.len() > 4096 || s.trim().is_empty() || s.contains('\0'))
        {
            return Err("每个技能只可包含一个有界 Rhai 表达式".into());
        }
        if self.rhai.is_some() && !cfg!(windows) {
            return Err("当前平台未启用隔离脚本".into());
        }
        Ok(())
    }

    fn evaluate(&self, input: Value) -> Result<Value> {
        self.validate()?;
        if !self.input.accepts(&input) {
            return Err("input".into());
        }
        let mut values = BTreeMap::from([("input", input)]);
        for step in &self.steps {
            let x = &values[step.from[0].as_str()];
            let int = || x.as_i64().ok_or("type");
            let items = || x.as_array().ok_or("type");
            let string = || x.as_str().ok_or("type");
            let value = match step.op {
                Op::Trim => json!(string()?.trim()),
                Op::Upper => json!(string()?.to_uppercase()),
                Op::Split => json!(string()?.lines().collect::<Vec<_>>()),
                Op::Relative => crate::rows::relative(items()?),
                Op::Filter => {
                    crate::rows::filter(items()?, step.pattern.as_deref().ok_or("missing")?)?
                }
                Op::Capture => {
                    crate::rows::capture(items()?, step.pattern.as_deref().ok_or("missing")?)?
                }
                Op::Tally => {
                    crate::rows::tally(items()?, step.template.as_deref().ok_or("missing")?)?
                }
                Op::Unique => {
                    let mut seen = BTreeSet::new();
                    json!(items()?
                        .iter()
                        .filter(|s| seen.insert(s.as_str()))
                        .collect::<Vec<_>>())
                }
                Op::Sort => {
                    let mut rows = items()?
                        .iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>();
                    rows.sort_unstable();
                    json!(rows)
                }
                Op::Join => json!(items()?
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join("\n")),
                Op::Sum => json!(items()?
                    .iter()
                    .try_fold(0i64, |sum, v| sum.checked_add(v.as_i64()?))
                    .ok_or("overflow")?),
                Op::Scale => json!(int()?
                    .checked_mul(step.value.ok_or("value")?)
                    .ok_or("overflow")?),
                Op::Add => json!(int()?
                    .checked_add(step.value.ok_or("value")?)
                    .ok_or("overflow")?),
                Op::Merge => json!(int()?
                    .checked_add(values[step.from[1].as_str()].as_i64().ok_or("type")?)
                    .ok_or("overflow")?),
                Op::Balance => {
                    let data: Ledger = serde_json::from_value(x.clone()).map_err(|_| "ledger")?;
                    let mut seen = BTreeMap::new();
                    let mut balance = data.original;
                    for r in data.refunds {
                        if let Some(previous) = seen.insert(r.id, r.amount) {
                            if previous != r.amount {
                                return Err("ambiguous".into());
                            }
                        } else {
                            balance = balance
                                .checked_sub(r.amount)
                                .filter(|v| *v >= 0)
                                .ok_or("overdrawn")?;
                        }
                    }
                    json!(balance)
                }
                Op::Script => json!(expression(self.rhai.as_deref().ok_or("missing")?, int()?)?),
            };
            if !step.op.types().1.accepts(&value) {
                return Err("limit".into());
            }
            values.insert(step.id.as_str(), value);
        }
        values
            .remove(self.steps.last().unwrap().id.as_str())
            .ok_or_else(|| "empty".into())
    }
}

// Intentionally numeric only. A raw engine has no host API, package resolver, I/O or callbacks.
fn expression(script: &str, x: i64) -> Result<i64> {
    if !crate::isolate::worker_is_restricted() {
        return Err("isolation".into());
    }
    let mut engine = rhai::Engine::new_raw();
    engine
        .set_max_operations(1_000_000)
        .set_max_expr_depths(32)
        .set_max_string_size(4096)
        .set_max_array_size(64)
        .set_max_variables(16);
    for keyword in [
        "eval", "print", "debug", "import", "export", "fn", "while", "loop", "for", "do", "try",
        "throw", "let", "const", "switch",
    ] {
        engine.disable_symbol(keyword);
    }
    let mut scope = rhai::Scope::new();
    scope.push_constant("x", x);
    engine
        .eval_expression_with_scope::<i64>(&mut scope, script)
        .map_err(|_| "expression".into())
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Request {
    pub(crate) protocol: u8,
    pub(crate) job_id: String,
    pub(crate) plan: Plan,
    pub(crate) input: Value,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Response {
    pub(crate) protocol: u8,
    pub(crate) job_id: String,
    pub(crate) progress: usize,
    pub(crate) output: Option<Value>,
    pub(crate) error: Option<WorkerError>,
}
#[derive(Serialize, Deserialize, Clone, Copy)]
#[serde(rename_all = "snake_case")]
pub(crate) enum WorkerError {
    Ambiguous,
    Limit,
    Invalid,
    Isolation,
}

pub fn worker_main() -> Result<()> {
    #[cfg(windows)]
    if !crate::isolate::worker_is_restricted() {
        return Err("restricted token required".into());
    }
    let mut data = Vec::new();
    std::io::stdin()
        .lock()
        .take(MAX_WIRE as u64 + 1)
        .read_to_end(&mut data)
        .map_err(|_| "read")?;
    if data.len() > MAX_WIRE {
        return Err("frame too large".into());
    }
    if data
        .strip_prefix(b"MEAPET_SKILL_V1 ")
        .is_some_and(|v| v.len() == 64 && v.iter().all(u8::is_ascii_hexdigit))
    {
        return std::io::stdout()
            .lock()
            .write_all(&data)
            .map_err(|_| "preflight".into());
    }
    let req: Request = serde_json::from_slice(&data).map_err(|_| "wire")?;
    if req.protocol != 1
        || req.job_id.len() != 64
        || !req.job_id.bytes().all(|c| c.is_ascii_hexdigit())
    {
        return Err("protocol".into());
    }
    let (output, error) = match req.plan.evaluate(req.input) {
        Ok(out) => (Some(out), None),
        Err(e) => (
            None,
            Some(match e.as_str() {
                "ambiguous" => WorkerError::Ambiguous,
                "limit" | "overflow" => WorkerError::Limit,
                "isolation" => WorkerError::Isolation,
                _ => WorkerError::Invalid,
            }),
        ),
    };
    let reply = Response {
        protocol: 1,
        job_id: req.job_id,
        progress: if output.is_some() {
            req.plan.steps.len()
        } else {
            0
        },
        output,
        error,
    };
    let bytes = serde_json::to_vec(&reply).map_err(|_| "encode")?;
    if bytes.len() > MAX_WIRE {
        return Err("frame too large".into());
    }
    std::io::stdout()
        .lock()
        .write_all(&bytes)
        .map_err(|_| "write".into())
}
