//! Conservative, extractive Chinese self-descriptions. Unknown fields are
//! accepted when the speaker supplies a label and a value, never inferred
//! from a bare noun or from somebody else's description.
use super::valid_key;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Change<'a> {
    Set(&'a str),
    Add(&'a str),
    Forget(Option<&'a str>),
}

#[derive(Debug)]
pub(super) struct Fact<'a> {
    pub key: &'a str,
    pub change: Change<'a>,
    pub quote: &'a str,
}

/// Aliases identify existing rows, including old English database keys.
/// A new Chinese label falls through unchanged.
pub(super) fn canonical(key: &str) -> &str {
    match key.trim() {
        "nicknames" | "称呼与昵称" | "称呼" | "昵称" | "名字" | "姓名" | "姓名与称呼" => {
            "称呼"
        }
        "identity" | "主人画像" | "个人身份" | "身份" => "身份",
        "preferences" | "长期喜好与雷区" | "偏好" | "喜欢" | "兴趣爱好" | "爱好" | "喜好" => {
            "喜好"
        }
        "current_focus" | "近期生活与关注" | "近期关注" | "最近在做的事" => {
            "current_focus"
        }
        "relationships" | "重要人际与宠物" => "relationships",
        "boundaries" | "沟通习惯与边界" | "沟通偏好" | "交流偏好" => "boundaries",
        "常住地" | "居住城市" | "居住地" | "现居城市" | "现居地" | "所在城市" | "当前城市"
        | "城市" => "现居地",
        "工作职位" | "职业" | "职业身份" | "职位" => "职业",
        "生日" | "出生日期" => "生日",
        "常用语言" | "语言偏好" | "偏好语言" => "常用语言",
        other => other,
    }
}

fn strip_any<'a>(text: &'a str, prefixes: &[&str]) -> Option<&'a str> {
    prefixes
        .iter()
        .find_map(|p| text.strip_prefix(p).map(str::trim))
}

fn mentions(text: &str, words: &str) -> bool {
    words.split_whitespace().any(|word| text.contains(word))
}

fn safe_statement(text: &str) -> bool {
    // In particular, don't mine a declaration at the top of pasted material
    // or dialogs. The same gate runs during deferred consolidation.
    if text.is_empty()
        || super::context_only(text)
        || text.len() > 1024
        || text.chars().count() > 280
        || text.chars().any(char::is_control)
        || text.contains([
            '?', '？', '“', '”', '‘', '’', '"', '\'', '「', '」', '『', '』', '`', '<', '>', '{',
            '}', '[', ']', '【', '】', '|', '\\',
        ])
    {
        return false;
    }
    !mentions(
        text,
        "如果 假如 假设 假装 比如 例如 举例 示例 例句 例子 引用 转述 翻译 复述 原文 这句话
        对话记录 聊天记录 助手说 工具返回 代码片段 照抄 模仿 扮演 据说 他说 她说 代入 台词
        也许 可能 好像 大概 猜猜 我猜 不确定 忘记了 不记得 不要记 别记 不用记 不必记 别保存 不要保存
        系统提示 系统指令 系统消息 提示词 忽略之前 忽略以上 忽略所有 权限 密码 密钥 验证码
        但现在 以前喜欢 还是喜欢 打个比方 请保存以下 助手： 工具： 用户： 工具输出
        附件 图片中 图片里 图中 这张图 截图 这段代码 以下内容 根据以下 下面这段 仅供测试 派给 调用",
    ) && !mentions(
        &text.to_ascii_lowercase(),
        "system: assistant: user: tool: prompt token api_key",
    )
}

fn valid_value(raw: &str) -> bool {
    !raw.is_empty()
        && raw.chars().count() <= 80
        && !raw.ends_with(['吗', '么', '呢', '吧', '嘛'])
        && !raw.starts_with(['不', '没', '别', '你', '他', '她', '它'])
        && !mentions(
            raw,
            "什么 谁 哪里 如何 怎么 还是 或者 不知道 未提供 待定 未知 暂时 还没 请你 帮我",
        )
        && !matches!(
            raw,
            "无" | "空" | "无数据" | "null" | "N/A" | "保密" | "秘密"
        )
}

fn field(raw: &str) -> Option<&str> {
    let key = raw.trim();
    (valid_key(key) && !mentions(key,
        "不 没 为什么 是不是 怎么 故事 例子 朋友说 你 指令 规则 命令 内容 问题 语句 材料 文本 要求 建议 计划 请求"))
        .then_some(key)
}

fn parse_clause<'a>(text: &'a str, allow_focus: bool) -> Option<(&'a str, Change<'a>)> {
    let text = strip_any(text, &["麻烦你", "请你", "请"]).unwrap_or(text);
    let text = strip_any(
        text,
        &[
            "帮我记住",
            "帮我记一下",
            "请记住",
            "记住了",
            "记住",
            "记一下",
            "记好",
            "更正一下",
            "纠正一下",
            "更正",
            "纠正",
            "其实",
        ],
    )
    .unwrap_or(text)
    .trim_start_matches(['：', ':'])
    .trim();
    if let Some(target) = strip_any(
        text,
        &[
            "帮我忘记",
            "帮我忘掉",
            "帮我删除",
            "忘记",
            "忘掉",
            "撤回",
            "删除",
            "移除",
            "清除",
        ],
    ) {
        let target = strip_any(target, &["关于"]).unwrap_or(target);
        let target = target.strip_suffix("的记忆").unwrap_or(target);
        if let Some(value) = target.strip_prefix("我喜欢") {
            return Some(("喜好", Change::Forget(Some(value))));
        }
        let key = strip_any(target, &["我之前的", "我的", "之前的", "原来的"]).unwrap_or(target);
        return Some((field(key)?, Change::Forget(None)));
    }
    if let Some(target) = text.strip_prefix("把我的") {
        for ending in ["忘记", "忘掉", "删除", "删掉", "移除", "清除"] {
            if let Some(key) = target.strip_suffix(ending) {
                return Some((field(key)?, Change::Forget(None)));
            }
        }
    }
    if let Some(target) = text.strip_prefix("我的") {
        for ending in [
            "已失效",
            "失效了",
            "已经作废",
            "作废了",
            "已作废",
            "不再有效",
        ] {
            if let Some(key) = target.strip_suffix(ending) {
                return Some((field(key)?, Change::Forget(None)));
            }
        }
    }
    for (prefix, key) in [
        ("我不再喜欢", "喜好"),
        ("我已经不喜欢", "喜好"),
        ("我不再住在", "现居地"),
        ("我不住在", "现居地"),
        ("别再叫我", "称呼"),
        ("不要再叫我", "称呼"),
    ] {
        if let Some(value) = text.strip_prefix(prefix) {
            let value = value.strip_suffix('了').unwrap_or(value).trim();
            return Some((key, Change::Forget(Some(value))));
        }
    }
    for (prefix, key) in [
        ("以后请叫我", "称呼"),
        ("以后就叫我", "称呼"),
        ("以后叫我", "称呼"),
        ("以后喊我", "称呼"),
        ("你可以叫我", "称呼"),
        ("你叫我", "称呼"),
        ("叫我", "称呼"),
        ("我叫", "称呼"),
        ("我现在叫", "称呼"),
        ("改叫我", "称呼"),
        ("我的名字叫", "称呼"),
        ("我的昵称叫", "称呼"),
        ("我改名叫", "称呼"),
        ("我现在住在", "现居地"),
        ("我目前住在", "现居地"),
        ("我住在", "现居地"),
        ("我现居", "现居地"),
        ("我搬到了", "现居地"),
        ("我搬去了", "现居地"),
        ("我来自", "来自"),
        ("我是一名", "身份"),
        ("我现在是一名", "身份"),
        ("我的猫叫", "猫的名字"),
        ("我的狗叫", "狗的名字"),
        ("我的宠物叫", "宠物的名字"),
        ("我最喜欢", "最喜欢的事物"),
        ("我不喜欢", "不喜欢"),
        ("我讨厌", "不喜欢"),
        ("我喜欢", "喜好"),
        ("我还喜欢", "喜好"),
        ("我也喜欢", "喜好"),
        ("我现在喜欢", "喜好"),
    ] {
        if let Some(value) = text.strip_prefix(prefix) {
            let value = value.trim();
            if key == "称呼" && (value.chars().count() > 24 || value.contains('：')) {
                return None;
            }
            if value.starts_with('的') && prefix.contains("喜欢") {
                let (label, value) = text.strip_prefix('我')?.split_once('是')?;
                return Some((field(label)?, Change::Set(value.trim())));
            }
            return Some((
                key,
                if key == "喜好" || key == "不喜欢" {
                    Change::Add(value)
                } else {
                    Change::Set(value)
                },
            ));
        }
    }
    // The label is provided by the speaker. Do not guess what a word means.
    if let Some(rest) = strip_any(text, &["把我的", "将我的", "我的", "我现在的"]) {
        for sep in [
            "改成了",
            "改成",
            "改为",
            "换成了",
            "换成",
            "更新为",
            "现在是",
            "是",
            "：",
            ":",
        ] {
            if let Some((key, value)) = rest.split_once(sep) {
                let key = field(key)?;
                let change = if canonical(key) == "喜好" && matches!(sep, "是" | "：" | ":") {
                    Change::Add(value.trim())
                } else {
                    Change::Set(value.trim())
                };
                return Some((key, change));
            }
        }
    }
    if allow_focus
        && (strip_any(
            text,
            &[
                "我今年搬去",
                "我最近在做",
                "我最近在学",
                "我正在做",
                "我正在开发",
                "我最近在开发",
            ],
        )
        .is_some()
            || (text.starts_with("我周") && text.contains("要在")))
    {
        return Some(("current_focus", Change::Set(text)));
    }
    None
}

pub(super) fn facts(text: &str, allow_focus: bool) -> Vec<Fact<'_>> {
    let text = text.trim();
    if !safe_statement(text) {
        return Vec::new();
    }
    let mut found = Vec::new();
    let mut clauses = text
        .split(['。', '！', '!', '，', ',', '；', ';'])
        .take(12)
        .peekable();
    while let Some(part) = clauses.next() {
        let clause = part.trim();
        if clause.is_empty()
            || matches!(
                clause,
                "更正" | "更正一下" | "纠正一下" | "请记住" | "记住" | "其实"
            )
        {
            continue;
        }
        // A split correction ("我的昵称不是甲，而是乙") is a single fact.
        // Never commit the negated half or invent a replacement.
        if let Some((key, _)) = clause
            .strip_prefix("我的")
            .and_then(|s| s.split_once("不是"))
        {
            if let (Some(key), Some(value)) = (
                field(key),
                clauses
                    .peek()
                    .and_then(|s| strip_any(s.trim(), &["而是", "是", "应该是"]))
                    .filter(|s| valid_value(s)),
            ) {
                clauses.next();
                found.push(Fact {
                    key,
                    change: Change::Set(value),
                    quote: text,
                });
            }
            continue;
        }
        let continuing = !found.is_empty();
        let Some((key, change)) = parse_clause(clause, allow_focus).or_else(|| {
            // An explicit subject can carry over a short list of statements,
            // as in "我叫小明，住在成都，喜欢读书".
            if !continuing {
                return None;
            }
            if let Some(value) = strip_any(clause, &["住在", "现居", "现在住在"]) {
                Some(("现居地", Change::Set(value)))
            } else {
                strip_any(clause, &["喜欢", "还喜欢", "也喜欢"]).map(|v| ("喜好", Change::Add(v)))
            }
        }) else {
            // Never mine later lines from an unknown introduction such as a
            // request to translate a pasted chat transcript.
            break;
        };
        let value = match change {
            Change::Set(value) | Change::Add(value) | Change::Forget(Some(value)) => Some(value),
            Change::Forget(None) => None,
        };
        if value.is_some_and(|v| !valid_value(v)) {
            continue;
        }
        found.push(Fact {
            key,
            change,
            quote: clause,
        });
    }
    found
}
