//! The model only proposes an operation graph. The host owns identity, permissions,
//! acceptance contract, tests, output limits and the decision to retain anything.
use crate::{
    catalog::Package,
    workflow::{Case, Step},
    Contract, Result, MAX_PACKAGE,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{sync::atomic::AtomicBool, time::Duration};

pub trait Author: Send + 'static {
    fn name(&self) -> &str;
    /// A pasted answer and an approved single-call generator both prohibit
    /// repairs, but only the latter actually spent a model invocation.
    fn pasted_reply(&self) -> bool {
        false
    }
    fn can_repair(&self) -> bool {
        true
    }
    /// One invocation, no hidden retries, no fallback provider. Receives synthetic data only.
    fn propose(&self, prompt: &str, cancel: &AtomicBool, budget: Duration) -> Result<String>;
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Candidate {
    steps: Vec<Step>,
    rhai: Option<String>,
    tests: Vec<Case>,
}

impl Contract {
    pub(crate) fn target(self) -> Result<(&'static str, String)> {
        match self{
            Self::ModuleChecklist => Ok(("git-module-checklist",
                "从 Git 变更路径生成 Markdown 模块回归清单。输入每行一个相对文件路径，统一斜杠、清理路径，忽略无效和构建产物。只统计 apps、crates 或 tools 根目录下名称满足 meapet-[a-z0-9-]+ 的第二层模块，后面必须还有文件路径。同一完整路径只算一次。每个模块按名称升序列一行，格式严格为 - [ ] 模块名 · N 个文件。无标题、引号或行尾空格，无末尾换行。没有匹配时返回空字符串。".into())),
            Self::SortedUnique=>Ok(("sorted-unique","将输入文本拆分为行，删除重复行，按 Unicode 升序排序，重新用换行连接，不加末尾换行。".into())),
            Self::LogErrors=>Ok(("extract-error-lines","从多行日志中筛选包含 ERROR、WARN、FATAL 或 PANIC 的行并去重，按首次出现顺序以换行连接。".into())),
            Self::LogLevels=>Ok(("tally-log-levels","从多行日志中提取每行首个标准日志级别（TRACE、DEBUG、INFO、WARN、ERROR、FATAL 或 PANIC），按 Unicode 升序统计各级别出现次数，输出为“级别: 次数”。".into())),
            Self::MarkdownTodos=>Ok(("extract-markdown-todos","从 Markdown 文本中提取未完成的 - [ ] 或 * [ ] 待办正文，去除首尾空格与重复项，以换行连接。".into())),
            Self::MarkdownHeadings=>Ok(("extract-markdown-headings","从 Markdown 文档中提取 1 至 6 级 ATX 标题（# 至 ######），去除首尾空白并去重，以换行连接。".into())),
            Self::ExtractUrls=>Ok(("extract-urls","从文本或 Markdown 中提取每行首个 http:// 或 https:// 链接并去重，按首次出现顺序以换行连接。".into())),
            Self::KeyValuePairs=>Ok(("extract-kv-config","从 .env 或 .ini 风格文本中跳过空行与注释，提取合法的 KEY=VALUE 配置项并去重，以换行连接。".into())),
            Self::CompactLines=>Ok(("compact-blank-lines","清理多行文本中每行的首尾空格与制表符并移除纯空白行，保持原有行顺序以换行连接。".into())),
            Self::FrequencyTally=>Ok(("tally-tags","清理多行标签或分类项的首尾空白并忽略空行，按 Unicode 升序统计每项频次，输出为“项: 次数”。".into())),
            Self::Double=>Ok(("double","将输入整数乘以 2，输出整数。".into())),
            Self::Scale{factor} if factor.unsigned_abs()<=1_000_000=>Ok(("scale",format!("将输入整数乘以 {factor}，输出整数。"))),
            _=>Err("已有内置能力，或缺少可独立验证的目标。请先检索或确认需求。".into()),
        }
    }
}

pub fn recipe(contract: Contract, allow_rhai: bool) -> Result<String> {
    let (_, goal) = contract.target()?;
    if contract == Contract::ModuleChecklist {
        return Ok(format!(
            r#"你是工作流作者。请自己选择合适的操作和执行顺序，只返回一个 JSON 对象。
目标：{goal}
合成示例输入（用 JSON 字符串表示）："crates/meapet-z/a.rs\napps/meapet-ab/src/view.js\ncrates/meapet-z/a.rs\napps/meapet-ab/main.rs\ntools/meapet-z/说明.md\ndocs/ignore.md"
对应输出："- [ ] meapet-ab · 2 个文件\n- [ ] meapet-z · 2 个文件"
注意计数单位是不同的完整相对路径。一个模块内的不同路径都必须保留到计数，不能把重复的模块名删掉。模块可能在不同根目录中出现，排序按模块名称，不能按完整路径排序。
对象结构：{{"steps":[{{"id":"s1","op":"操作名","from":["input"]}}],"tests":[{{"input":"合成输入","expect":"正确输出"}}]}}
从 text 类型的 input 开始，最后输出 text。每步依赖恰好一个先前的结果，from 必须是数组，如 ["s2"]。按执行顺序给出步骤，每个 id 仅用小写字母和数字。请另写一个非空合成测试，含同一模块内不同文件。换行用 JSON 转义。给出 JSON 前自行检查每个步骤，提取模块名时不要丢失 meapet- 前缀。
允许操作及参数如下，未提及的字段一律不要填写。
lines.tally.v1  行数组到行数组。对相同的行分组，按第一次出现的顺序输出。此步骤必须带上这个完整字段："template":"- [ ] {{key}} · {{count}} 个文件"。花括号是模板中必须保留的两个字面占位符，不能加 $ 或双层花括号。
lines.join.v1  行数组用换行连接为 text，不另加结尾换行。
lines.unique.v1  对行数组按整行去重，保留首次出现。
lines.capture.v1  从行数组中提取每行的一个捕获组，丢弃不匹配的行。步骤字段 pattern 指定 Rust 正则，必须以 ^ 开头并以 $ 结尾，恰好一个捕获组，其他分组用 (?:...)。斜杠无需转义。
lines.sort.v1  行数组按 Unicode 升序排列。
lines.relative.v1  清理行数组的每行路径，去首尾空白、前导 ./，反斜杠转为 /。过滤绝对、空路径、穿越、含冒号或控制字符以及含 .git、target、node_modules 目录的行。不会去重。
lines.split.v1  将 text 按换行拆为行数组。
不要脚本、注释、工具调用、权限、代码围栏或额外解释。"#
        ));
    }
    let operators=match contract{
        Contract::SortedUnique=>"lines.split.v1 (text to lines), lines.unique.v1 (lines to lines), lines.sort.v1 (lines to lines), lines.join.v1 (lines to text)",
        _=>"integer.scale.v1 (integer to integer, requires numeric value), integer.add.v1 (requires numeric value)",
    };
    let extra = if allow_rhai && cfg!(windows) {
        "仅当上述操作无法表达目标时可用 rhai.integer.v1，另附顶层 rhai 字段，仅限变量 x 的纯整数表达式。"
    } else {
        "不允许脚本。"
    };
    Ok(format!(
        r#"仅返回 JSON 对象。任务：{goal}
格式为 {{"steps":[{{"id":"s1","op":"<操作名>","from":["input"]}}],"tests":[{{"input":<合成值>,"expect":<正确输出>}}]}}。
可用操作：{operators}。步骤按依赖排列，编号 s1、s2 等，每步 from 是数组，第一步从 input 读取，后续如 ["s1"]。仅数值操作带 value 字段。最后一步给出结果。给一个非空、有效、独立的合成测试。不要改权限、添加工具、文件、链接、注释或 Markdown。{extra}"#
    ))
}

pub(crate) fn assemble(raw: &str, contract: Contract, allow_rhai: bool) -> Result<Package> {
    if raw.len() > MAX_PACKAGE {
        return Err("生成结果超过大小上限".into());
    }
    let value: Value = serde_json::from_str(raw).map_err(|_| "生成格式错误")?;
    if value.as_object().is_none_or(|o| {
        o.keys()
            .any(|k| !matches!(k.as_str(), "steps" | "rhai" | "tests"))
    }) {
        return Err("拒绝生成方添加操作、权限或其他字段".into());
    }
    let c: Candidate = serde_json::from_str(raw).map_err(|_| "生成格式错误")?;
    if c.rhai.is_some() && (!allow_rhai || !cfg!(windows)) {
        return Err("未获准使用脚本".into());
    }
    let (id, description) = contract.target()?;
    let (input, output) = contract.types().ok_or("没有独立验收标准")?;
    let name = match contract {
        Contract::SortedUnique => "去重后排序",
        Contract::ModuleChecklist => "Git 模块回归清单",
        Contract::LogErrors => "日志错误行提取",
        Contract::LogLevels => "日志级别统计",
        Contract::MarkdownTodos => "Markdown 待办提取",
        Contract::MarkdownHeadings => "Markdown 标题提取",
        Contract::ExtractUrls => "链接与 URL 提取",
        Contract::KeyValuePairs => "键值配置项提取",
        Contract::CompactLines => "去除空行与首尾空白",
        Contract::FrequencyTally => "标签频次统计",
        Contract::Double => "整数翻倍",
        _ => "整数倍率计算",
    };
    let body = json!({"skill":1,"id":id,"name":name,"version":"1.0.0","description":description,
        "permissions":["input.read","output.preview"],"workflow":{"input":input,"output":output,"steps":c.steps,"rhai":c.rhai},
        "tests":c.tests});
    Package::new(
        serde_json::to_string_pretty(&body).map_err(|_| "生成格式错误")?,
        contract,
    )
}

pub(crate) fn can_repair(reason: &str) -> bool {
    matches!(
        reason,
        "生成格式错误"
            | "输出与冻结的预期不一致"
            | "计算或输入有误"
            | "提取规则需要首尾锚点和一个捕获组"
            | "提取规则格式或复杂度超限"
            | "计数模板需要各一个 {key} 和 {count}"
            | "步骤编号、参数或输入个数无效"
            | "工作流必须按依赖排序，输入类型匹配，单步扇出不超过 4"
            | "存在未使用的步骤或输出类型不符"
            | "请提供 1 到 8 个符合输入输出约束的合成样例"
    )
}

// Repair hints must be derived only from the declared operators. Never forward
// held-out cases, output, paths or generator-controlled text to an author.
pub(crate) fn repair_feedback(
    contract: Contract,
    reason: &str,
    plan: &crate::workflow::Plan,
) -> String {
    use crate::workflow::Op;
    let hint = if contract == Contract::ModuleChecklist {
        let position = |op| plan.steps.iter().position(|step| step.op == op);
        match (position(Op::Relative),position(Op::Unique),position(Op::Capture),position(Op::Sort)) {
            (Some(r),Some(u),Some(c),_) if r>u || c<u => "统一路径后，必须在提取模块名之前对完整路径去重。不同文件提取出的相同模块名都要参与统计。",
            (_,_,Some(c),Some(s)) if s<c => "必须按提取出的模块名排序。相同模块在不同根目录下会有多个文件。",
            _ => "检查路径清理和去重、正则能否捕获带连字符的模块全名、计数与输出模板，确保测试给出的路径和预期一致。",
        }
    } else {
        "请检查步骤顺序与合成样例。"
    };
    format!("\n上一版未通过独立测试，原因是 {reason}。{hint}")
}
