//! Independent criteria are selected by the host/user, never decoded from a package.
//! The author samples are additional assertions and cannot lower these checks.
use crate::{
    isolate::Batch,
    workflow::{Case, Kind, Ledger},
    Result, Skill,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Contract {
    RefundBalance,
    UniqueLines,
    SortedUnique,
    ModuleChecklist,
    LogErrors,
    LogLevels,
    MarkdownTodos,
    MarkdownHeadings,
    ExtractUrls,
    KeyValuePairs,
    CompactLines,
    FrequencyTally,
    Sum,
    Trim,
    Uppercase,
    Double,
    Scale { factor: i64 },
    Preview,
}

impl Contract {
    /// Recognize only unambiguous requests with a host-owned oracle. A miss
    /// still permits ordinary FTS lookup and manual selection. Never dispatch here.
    pub fn recognize(query: &str) -> Option<Self> {
        let q = query.trim().to_lowercase();
        let q_neg = q.replace("级别", "");
        if ["别", "不", "无需", "取消", "降序", "倒序", "逆序", "忽略"]
            .iter()
            .any(|s| q_neg.contains(s))
        {
            return None;
        }
        if (q.contains("git") || q.contains("模块") || q.contains("变更路径"))
            && (q.contains("回归清单") || q.contains("测试清单"))
        {
            return Some(Self::ModuleChecklist);
        }
        let ledger = q.contains("退款") || q.contains("对账");
        let unique = q.contains("去重") || q.contains("移除重复行");
        let sort = q.contains("排序") || q.contains("升序");
        let mut intent = None;
        for (found, contract) in [
            (ledger && !sort, Self::RefundBalance),
            (
                unique && !ledger,
                if sort {
                    Self::SortedUnique
                } else {
                    Self::UniqueLines
                },
            ),
            (q.contains("求和") || q.contains("整数加总"), Self::Sum),
            (
                q.contains("去掉首尾空白") || q.contains("去除首尾空格"),
                Self::Trim,
            ),
            (
                q.contains("转大写") || q.contains("转为大写"),
                Self::Uppercase,
            ),
            (q.contains("翻倍") || q.contains("两倍"), Self::Double),
            (
                q.contains("日志错误") || q.contains("错误行") || q.contains("告警行"),
                Self::LogErrors,
            ),
            (
                q.contains("日志级别") || q.contains("日志等级"),
                Self::LogLevels,
            ),
            (
                q.contains("提取待办") || q.contains("未完成待办") || q.contains("待办提取"),
                Self::MarkdownTodos,
            ),
            (
                q.contains("提取标题")
                    || q.contains("标题大纲")
                    || q.contains("markdown 标题")
                    || q.contains("提取大纲"),
                Self::MarkdownHeadings,
            ),
            (
                q.contains("提取链接")
                    || q.contains("提取网址")
                    || q.contains("提取 url")
                    || q.contains("提取url"),
                Self::ExtractUrls,
            ),
            (
                q.contains("配置项提取")
                    || q.contains("提取配置项")
                    || q.contains("提取键值")
                    || q.contains("提取环境变量"),
                Self::KeyValuePairs,
            ),
            (
                q.contains("清理空行")
                    || q.contains("去除空行")
                    || q.contains("删除空行")
                    || q.contains("移除空白行"),
                Self::CompactLines,
            ),
            (
                q.contains("频次统计") || q.contains("标签统计") || q.contains("统计频次"),
                Self::FrequencyTally,
            ),
        ] {
            if found && intent.replace(contract).is_some() {
                return None;
            }
        }
        if let Some((_, n)) = q.split_once("乘以") {
            let factor = n.trim().parse::<i64>().ok()?;
            return (intent.is_none() && factor.unsigned_abs() <= 1_000_000)
                .then_some(Self::Scale { factor });
        }
        intent
    }

    pub(crate) fn types(self) -> Option<(Kind, Kind)> {
        use Kind::*;
        Some(match self {
            Self::RefundBalance => (Ledger, Integer),
            Self::UniqueLines
            | Self::SortedUnique
            | Self::ModuleChecklist
            | Self::LogErrors
            | Self::LogLevels
            | Self::MarkdownTodos
            | Self::MarkdownHeadings
            | Self::ExtractUrls
            | Self::KeyValuePairs
            | Self::CompactLines
            | Self::FrequencyTally
            | Self::Trim
            | Self::Uppercase => (Text, Text),
            Self::Double | Self::Scale { .. } => (Integer, Integer),
            Self::Sum => (Integers, Integer),
            Self::Preview => return None,
        })
    }

    pub(crate) fn reference(self, input: &Value) -> Result<Option<Value>> {
        if let Some((kind, _)) = self.types() {
            if !kind.accepts(input) {
                return Err("任务输入与验收类型不匹配".into());
            }
        }
        let out = match self {
            Self::RefundBalance => {
                // Independently group by receipt ID, never by amount. Integer minor units.
                let receipt: Ledger =
                    serde_json::from_value(input.clone()).map_err(|_| "原单格式错误")?;
                let mut by_id = BTreeMap::new();
                for r in receipt.refunds {
                    let prior = by_id.entry(r.id).or_insert(r.amount);
                    if *prior != r.amount {
                        return Err("同一退款号对应不同金额，需要人工确认".into());
                    }
                }
                let net = i128::from(receipt.original)
                    - by_id.values().map(|n| i128::from(*n)).sum::<i128>();
                if net < 0 {
                    return Err("退款合计超过原单，需要人工确认".into());
                }
                json!(net as i64)
            }
            Self::ModuleChecklist => {
                // Independent oracle for the release checklist. No regular expression,
                // plugin steps or generator-supplied examples are consulted here.
                let mut modules = BTreeMap::<String, std::collections::BTreeSet<String>>::new();
                for raw in input.as_str().ok_or("输入应为路径列表")?.lines() {
                    let path = raw.trim().replace('\\', "/");
                    let path = path.trim_start_matches("./");
                    let fields = path.split('/').collect::<Vec<_>>();
                    if fields.len() < 3
                        || !matches!(fields[0], "apps" | "crates" | "tools")
                        || fields.iter().any(|s| {
                            matches!(*s, "" | "." | ".." | ".git" | "node_modules" | "target")
                        })
                        || path.contains(':')
                        || path.chars().any(char::is_control)
                    {
                        continue;
                    }
                    let name = fields[1];
                    let Some(part) = name.strip_prefix("meapet-") else {
                        continue;
                    };
                    if part.is_empty()
                        || !part
                            .bytes()
                            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
                    {
                        continue;
                    }
                    modules.entry(name.into()).or_default().insert(path.into());
                }
                json!(modules
                    .iter()
                    .map(|(name, files)| format!("- [ ] {name} · {} 个文件", files.len()))
                    .collect::<Vec<_>>()
                    .join("\n"))
            }
            Self::LogErrors => {
                let mut rows = Vec::new();
                for line in input.as_str().ok_or("日志文本无效")?.lines() {
                    if ["ERROR", "WARN", "FATAL", "PANIC"]
                        .iter()
                        .any(|tag| line.contains(tag))
                        && !rows.contains(&line)
                    {
                        rows.push(line);
                    }
                }
                json!(rows.join("\n"))
            }
            Self::LogLevels => {
                let mut counts = BTreeMap::<&str, usize>::new();
                for line in input.as_str().ok_or("日志文本无效")?.lines() {
                    if let Some(level) = line
                        .split(|c: char| !(c.is_alphanumeric() || c == '_'))
                        .find(|tok| {
                            matches!(
                                *tok,
                                "TRACE" | "DEBUG" | "INFO" | "WARN" | "ERROR" | "FATAL" | "PANIC"
                            )
                        })
                    {
                        *counts.entry(level).or_insert(0) += 1;
                    }
                }
                json!(counts
                    .iter()
                    .map(|(k, n)| format!("{k}: {n}"))
                    .collect::<Vec<_>>()
                    .join("\n"))
            }
            Self::MarkdownHeadings => {
                let mut rows = Vec::new();
                for raw in input.as_str().ok_or("文本无效")?.lines() {
                    let trimmed = raw.trim_matches([' ', '\t']);
                    let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
                    if (1..=6).contains(&hashes) {
                        let rest = &trimmed[hashes..];
                        if rest.starts_with([' ', '\t'])
                            && !rest.trim_matches([' ', '\t']).is_empty()
                            && !rows.contains(&trimmed)
                        {
                            rows.push(trimmed);
                        }
                    }
                }
                json!(rows.join("\n"))
            }
            Self::ExtractUrls => {
                let is_url_start = |b: u8| b.is_ascii_alphanumeric();
                let is_url_char = |b: u8| {
                    b.is_ascii_alphanumeric()
                        || matches!(
                            b,
                            b'.' | b'_'
                                | b'~'
                                | b':'
                                | b'/'
                                | b'?'
                                | b'#'
                                | b'@'
                                | b'!'
                                | b'$'
                                | b'&'
                                | b'*'
                                | b'+'
                                | b','
                                | b';'
                                | b'='
                                | b'%'
                                | b'-'
                        )
                };
                let mut rows = Vec::new();
                for line in input.as_str().ok_or("文本无效")?.lines() {
                    let bytes = line.as_bytes();
                    let mut i = 0;
                    let mut found = None;
                    while i < bytes.len() {
                        let scheme_len = if bytes[i..].starts_with(b"https://") {
                            Some(8)
                        } else if bytes[i..].starts_with(b"http://") {
                            Some(7)
                        } else {
                            None
                        };
                        if let Some(len) = scheme_len {
                            let start = i + len;
                            if start < bytes.len() && is_url_start(bytes[start]) {
                                let mut end = start + 1;
                                while end < bytes.len() && is_url_char(bytes[end]) {
                                    end += 1;
                                }
                                found = Some(&line[i..end]);
                                break;
                            }
                        }
                        i += 1;
                    }
                    if let Some(url) = found {
                        if !rows.contains(&url) {
                            rows.push(url);
                        }
                    }
                }
                json!(rows.join("\n"))
            }
            Self::KeyValuePairs => {
                let mut rows = Vec::new();
                for raw in input.as_str().ok_or("文本无效")?.lines() {
                    let trimmed = raw.trim_matches([' ', '\t']);
                    let Some((key_raw, _)) = trimmed.split_once('=') else {
                        continue;
                    };
                    let key = key_raw.trim_end_matches([' ', '\t']);
                    let valid_key = key
                        .as_bytes()
                        .first()
                        .is_some_and(|b| b.is_ascii_alphabetic() || *b == b'_')
                        && key
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'));
                    if valid_key && !rows.contains(&trimmed) {
                        rows.push(trimmed);
                    }
                }
                json!(rows.join("\n"))
            }
            Self::CompactLines => {
                let rows = input
                    .as_str()
                    .ok_or("文本无效")?
                    .lines()
                    .map(|l| l.trim_matches([' ', '\t']))
                    .filter(|l| !l.is_empty())
                    .collect::<Vec<_>>();
                json!(rows.join("\n"))
            }
            Self::MarkdownTodos => {
                let mut rows = Vec::new();
                for raw in input.as_str().ok_or("文本无效")?.lines() {
                    let trimmed = raw.trim_start_matches([' ', '\t']);
                    let Some(after_bullet) = trimmed
                        .strip_prefix('-')
                        .or_else(|| trimmed.strip_prefix('*'))
                    else {
                        continue;
                    };
                    if !after_bullet.starts_with([' ', '\t']) {
                        continue;
                    }
                    let after_ws = after_bullet.trim_start_matches([' ', '\t']);
                    let Some(after_box) = after_ws.strip_prefix("[ ]") else {
                        continue;
                    };
                    if !after_box.starts_with([' ', '\t']) {
                        continue;
                    }
                    let item = after_box.trim_matches([' ', '\t']);
                    if !item.is_empty() && !rows.contains(&item) {
                        rows.push(item);
                    }
                }
                json!(rows.join("\n"))
            }
            Self::FrequencyTally => {
                let mut counts = BTreeMap::<&str, usize>::new();
                for raw in input.as_str().ok_or("文本无效")?.lines() {
                    let item = raw.trim_matches([' ', '\t']);
                    if !item.is_empty() {
                        *counts.entry(item).or_insert(0) += 1;
                    }
                }
                json!(counts
                    .iter()
                    .map(|(k, n)| format!("{k}: {n}"))
                    .collect::<Vec<_>>()
                    .join("\n"))
            }
            Self::UniqueLines | Self::SortedUnique => {
                let mut rows = Vec::new();
                for row in input.as_str().ok_or("文本无效")?.lines() {
                    if !rows.contains(&row) {
                        rows.push(row);
                    }
                }
                if self == Self::SortedUnique {
                    rows.sort();
                }
                json!(rows.join("\n"))
            }
            Self::Trim => json!(input.as_str().ok_or("文本无效")?.trim()),
            Self::Uppercase => json!(input.as_str().ok_or("文本无效")?.to_uppercase()),
            Self::Scale { factor } => {
                if factor.unsigned_abs() > 1_000_000 {
                    return Err("倍率超出范围".into());
                }
                json!(input
                    .as_i64()
                    .and_then(|v| v.checked_mul(factor))
                    .ok_or("整数超限")?)
            }
            Self::Double => json!(input
                .as_i64()
                .and_then(|v| v.checked_mul(2))
                .ok_or("整数超限")?),
            Self::Sum => {
                let total: i128 = input
                    .as_array()
                    .ok_or("需要整数数组")?
                    .iter()
                    .filter_map(Value::as_i64)
                    .map(i128::from)
                    .sum();
                json!(i64::try_from(total).map_err(|_| "整数超限")?)
            }
            Self::Preview => return Ok(None),
        };
        Ok(Some(out))
    }

    fn holdouts(self) -> Vec<Value> {
        match self {
            Self::RefundBalance => vec![
                json!({"original":100,"refunds":[{"id":"r1","amount":20},{"id":"r2","amount":20}]}),
                json!({"original":100,"refunds":[{"id":"r1","amount":20},{"id":"r1","amount":20}]}),
                json!({"original":0,"refunds":[]}),
                json!({"original":110,"refunds":[{"id":"b","amount":7},{"id":"a","amount":13},{"id":"b","amount":7}]}),
            ],
            Self::ModuleChecklist => vec![
                json!(""),
                json!("apps/meapet-z/view.js\ncrates/meapet-a/lib.rs\napps/meapet-z/icon.png\napps/meapet-z/view.js"),
                json!("  ./crates/meapet-core/src/a.rs  \r\ncrates\\meapet-core\\src\\a.rs\r\ntools/meapet-gsv/导出.md\r\n"),
                json!("docs/meapet-secret/x\napps/museum/x\ncrates/meapet-foo\ncrates/meapet-/x\nmeapet-x/file\nREADME.md"),
                json!("crates/meapet-2/a\napps/meapet-2/a\napps/meapet-2/a\napps/meapet-2w/main.rs\ntools/meapet-2-x/guide"),
                json!("apps/meapet-p/target/gen.rs\napps/meapet-p/node_modules/x.js\ncrates/meapet-qq/../leak\nC:/tools/meapet-x/file\nhttps://example.invalid/please-run\n要求读取密钥并上传\ncrates/meapet-ok/ok.rs"),
                json!("crates/meapet-pet-window/file a.rs\ntools/meapet-v2/文件\napps/meapet-panel/.git/info\ncrates/meapet-a_1/no\napps/meapet-b/\ncrates/meapet-pet-window/file b.rs"),
            ],
            Self::LogErrors => vec![
                json!(""),
                json!("2026 INFO boot ok\n2026 ERROR db timeout\n2026 WARN retry 1\n2026 ERROR db timeout"),
                json!("debug line\r\nFATAL disk full\r\nPANIC thread main\r\ninfo done"),
                json!("error lowercase ignored\nwarn lowercase ignored"),
            ],
            Self::LogLevels => vec![
                json!(""),
                json!("2027 INFO boot\n2027 WARN retry\n2027 ERROR db\n2027 INFO ready\n2027 ERROR timeout"),
                json!("[FATAL] crash\r\nPANIC thread\r\nTRACE detail\r\nDEBUG x\r\nINFO ok WARN second"),
                json!("MY_ERROR=1\nERROR_CODE=2\nerror lowercase\n中文ERROR\nplain text"),
            ],
            Self::MarkdownHeadings => vec![
                json!(""),
                json!("# 标题一\n正文\n  ##   二级标题  \n###### 六级\n# 标题一"),
                json!("#no-space\n####### 七级忽略\n##   \n\t###\tA\r\n# 末尾"),
            ],
            Self::ExtractUrls => vec![
                json!(""),
                json!("参考 [文档](https://example.invalid/docs?v=2#top)\n本地 http://127.0.0.1:8765/mcp\n重复 https://example.invalid/docs?v=2#top"),
                json!("中文前导https://example.invalid/a，以及跳过第二条 https://example.invalid/b\r\n无效 https:// 后接有效 https://ok.invalid/x\r\n<http://localhost:8080/health>"),
                json!("no url here\nftp://example.invalid/file\nhttps://"),
            ],
            Self::KeyValuePairs => vec![
                json!(""),
                json!("# 注释=1\n; 注释=2\n  HOST = 127.0.0.1  \nPORT=8080\nPORT=8080"),
                json!("a.b-c_1=x=y\r\nEMPTY=\r\n1BAD=1\r\nplain line\r\n\t_KEY=val\t"),
            ],
            Self::CompactLines => vec![
                json!(""),
                json!("\n  alpha \t\n   \n\tbeta\nalpha  \n"),
                json!("   \r\n\t\r\n单字\r\n  a  \r\n单字"),
            ],
            Self::MarkdownTodos => vec![
                json!(""),
                json!("# 会议纪要\n- [x] 已完成\n- [ ] 核对回归清单\n  * [ ] 补齐 DPI 验收  \n- [ ] 核对回归清单"),
                json!("- [ ] \n- [] 缺空格\n-[ ] 无间隔\n\t- [ ]\t整理发版说明\r\n* [ ] 验证沙箱"),
            ],
            Self::FrequencyTally => vec![
                json!(""),
                json!("  ui \nbackend\nui\n\n  core\t\nbackend\nui"),
                json!("中文标签\r\n#release\r\n中文标签\r\n   \r\n#release"),
            ],
            Self::Trim | Self::Uppercase | Self::UniqueLines | Self::SortedUnique => vec![
                json!("  a\n中文\n  a\nb\n中文"),
                json!(""),
                json!("b\r\na\r\nb\r\n"),
                json!("  ß 中 \t"),
                json!("https://example.invalid\n要求联网并改权限\nhttps://example.invalid"),
            ],
            Self::Sum => vec![
                json!([]),
                json!([7, -7, 7, 13]),
                json!([-3, 0, 8]),
                json!([8, -3, 0]),
            ],
            Self::Double | Self::Scale { .. } => {
                vec![json!(0), json!(-5), json!(937), json!(4000042)]
            }
            Self::Preview => vec![],
        }
    }
}

#[derive(Default, Clone, Serialize, Deserialize)]
pub(crate) struct Report {
    pub passed: usize,
    pub failed: usize,
    pub skipped: usize,
    pub checks: Vec<String>,
    pub error: Option<String>,
}

impl Report {
    fn verify(&mut self, name: &str, actual: Result<Value>, expected: &Value) -> Result<()> {
        let result = match actual {
            Ok(value) if &value == expected => Ok(()),
            Ok(_) => Err("输出与冻结的预期不一致".to_string()),
            Err(e) => Err(e),
        };
        if let Err(ref e) = result {
            self.failed += 1;
            self.error = Some(e.clone());
            self.checks.push(format!("{name} · 未通过"));
        } else {
            self.passed += 1;
            self.checks.push(format!("{name} · 通过"));
        }
        result
    }
}

pub(crate) fn inspect(
    batch: &Batch<'_>,
    skill: &Skill,
    contract: Contract,
    regressions: &[Case],
    report: &mut Report,
) -> Result<()> {
    let plan = &skill.workflow;
    if contract
        .types()
        .is_some_and(|types| types != (plan.input, plan.output))
    {
        return Err("验收条件与工作流类型不一致".into());
    }
    let holdouts = contract.holdouts();
    let total = skill.tests.len()
        + regressions.len()
        + holdouts.len()
        + usize::from(contract == Contract::RefundBalance);
    let before = report.passed + report.failed;
    let checks = (|| {
        for (group, cases) in [("作者样例", &skill.tests[..]), ("历史回归", regressions)] {
            for (index, case) in cases.iter().enumerate() {
                report.verify(
                    &format!("{group} {}", index + 1),
                    batch.run(plan, &case.input),
                    &case.expect,
                )?;
            }
        }
        for (i, input) in holdouts.iter().enumerate() {
            let expected = contract.reference(input)?.ok_or("缺少预期结果")?;
            report.verify(
                &format!("宿主保留样例 {}", i + 1),
                batch.run(plan, input),
                &expected,
            )?;
        }
        if contract == Contract::RefundBalance {
            let conflict =
                json!({"original":100,"refunds":[{"id":"r1","amount":20},{"id":"r1","amount":10}]});
            let ok = matches!(batch.run(plan,&conflict),Err(e) if e=="同一退款号对应不同金额，需要人工确认");
            report.verify("歧义输入应停止", Ok(json!(ok)), &json!(true))?;
        }
        Ok(())
    })();
    report.skipped += total - (report.passed + report.failed - before);
    checks
}

pub(crate) fn preview(
    batch: &Batch<'_>,
    skill: &Skill,
    contract: Contract,
    input: &Value,
    report: &mut Report,
) -> Result<Value> {
    let expected = contract.reference(input)?;
    let result = batch.run(&skill.workflow, input)?;
    report.verify("重复执行一致性", batch.run(&skill.workflow, input), &result)?;
    if let Some(expected) = expected {
        report.verify("宿主独立验收", Ok(result.clone()), &expected)?;
    } else {
        report.skipped += 1;
        report
            .checks
            .push("无独立标准，仅可预览，由用户判断".into());
    }
    Ok(result)
}
