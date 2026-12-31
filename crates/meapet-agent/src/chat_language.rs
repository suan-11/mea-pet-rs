//! Split an owner's request before matching tools. Only the assignee slot is
//! a tool name. Words in the subject, code and pasted examples never vote.
use super::{builtin_id, has, words, Access, BTreeMap};

pub(super) struct Input<'a> {
    pub request: &'a str,
    pub material: &'a str,
    pub inline: bool,
}

fn phrase<'a>(q: &'a str, choices: &[&str]) -> Option<&'a str> {
    choices
        .iter()
        .find_map(|p| q.strip_prefix(p))
        .map(str::trim_start)
}

fn leading(mut q: &str) -> &str {
    loop {
        let tail = q.trim_start_matches([' ', '，', ',', '!', '！', '：', ':', '。', '？', '?']);
        if let Some(rest) = phrase(
            tail,
            &[
                "mea，",
                "mea,",
                "mea ",
                "mea！",
                "mea。",
                "梅尔",
                "我想请",
                "我希望",
                "我想要",
                "我想",
                "我需要",
                "可不可以",
                "能否",
                "可以",
                "能不能",
                "你能否",
                "你可以",
                "你现在能",
                "你能",
                "你会",
                "请你",
                "请帮我",
                "请帮忙",
                "帮我",
                "帮忙",
                "替我",
                "麻烦你",
                "麻烦",
                "请",
                "先",
                "现在",
                "直接",
                "试试看",
                "试一下",
                "试试",
                "尝试",
                "can you ",
                "could you ",
                "would you ",
                "please ",
            ],
        ) {
            q = rest;
        } else {
            return tail;
        }
    }
}

pub(super) fn normalize(request: &str) -> String {
    let mut q = request
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase();
    for (source, spoken) in [
        ("能不能", "能否"),
        ("可不可以", "能否"),
        ("克劳德代码", "claude-code"),
        ("克劳德编程", "claude-code"),
        ("克劳德", "claude"),
        ("克洛德", "claude"),
        ("克劳迪", "claude"),
        ("反重力", "antigravity"),
        ("深度求索助手", "deepseek"),
        ("深度求索", "deepseek"),
        ("爱马仕", "hermes"),
        ("扣得克斯", "codex"),
    ] {
        if q.contains(source) {
            q = q.replace(source, spoken);
        }
    }
    q
}

fn material_hint(head: &str) -> bool {
    has(
        head,
        &[
            "代码",
            "函数",
            "片段",
            "报错",
            "日志",
            "错误",
            "变更",
            "路径",
            "清单",
            "去重",
            "翻倍",
            "乘以",
            "求和",
            "退款",
            "对账",
            "转大写",
            "空白",
            "整理",
            "问题",
            "这段",
            "以下",
            "解释",
            "审查",
            "审阅",
            "审计",
            "排查",
            "帮我看",
            "看看",
            "看看这个",
            "规划",
            "方案",
            "分析",
            "诊断",
            "解读",
            "咨询",
            "请教",
            "想问",
            "问问",
            "回答",
            "这份",
            "检查",
            "识别",
            "辨认",
            "审阅",
            "这条",
            "review",
            "debug",
            "explain",
            "diagnose",
            "code snippet",
            "this code",
        ],
    )
}

// Permit a line break after a vocative or addressee. Never reclassify a
// quoted message, ordinary paragraph, or the payload of a complete request.
fn continues(head: &str, next: &str) -> bool {
    let head = head.trim_end_matches(['，', ',', '：', ':', ' ']);
    let intro = leading(head);
    (intro.is_empty()
        || head == "mea"
        || head == "梅尔"
        || ((has(
            intro,
            &["调用", "交给", "委托", "使用", "帮我用", "外部工具"],
        ) || intro.starts_with(['用', '让', '@'])
            || words(intro).next().is_some_and(|w| builtin_id(w).is_some()))
            && !material_hint(intro)))
        && (next.starts_with([
            '请', '用', '让', '对', '帮', '我', '把', '想', '看', '审', '查', '检', '排', '解',
            '分', '读', '统', '做', '生', '给', '找', '调', '能', '这', '执', '整', '跑',
        ]) || next.starts_with("review ")
            || next.starts_with("explain "))
}

pub(super) fn parts(text: &str) -> Input<'_> {
    let mut start = 0;
    for _ in 0..3 {
        let tail = &text[start..];
        let end = start + tail.find('\n').unwrap_or(tail.len());
        let line = &text[..end];
        for (pos, c) in tail[..end - start].match_indices(['：', ':']) {
            let head = &text[..start + pos];
            let following = &text[start + pos + c.len()..];
            if c == ":" && (following.starts_with([':', '/', '\\']) || head.ends_with(':')) {
                continue;
            }
            let q = normalize(head);
            if !material_hint(&q) || continues(&q, following.trim_start()) {
                continue;
            }
            let material = following.trim_start_matches([' ', '\t', '\r', '\n']);
            if !material.is_empty() {
                return Input {
                    request: head,
                    material,
                    inline: true,
                };
            }
        }
        let lower = line.to_ascii_lowercase();
        if let Some(index) = [
            "`",
            "fn ",
            "pub fn ",
            "function ",
            "const ",
            "let ",
            "def ",
            "#include ",
            "error[",
            "crates/",
            "apps/",
            "tools/",
        ]
        .into_iter()
        .filter_map(|p| lower[start..].find(p).map(|i| start + i))
        .filter(|&i| {
            i > 0
                && material_hint(&lower[..i])
                && !lower[..i].ends_with(|c: char| {
                    c.is_ascii_alphanumeric() || matches!(c, '/' | '\\' | '_' | '-')
                })
                && !is_addressee(&lower[..i])
        })
        .min()
        {
            return Input {
                request: &text[..index],
                material: &text[index..],
                inline: true,
            };
        }
        if end == text.len() {
            break;
        }
        let body = &text[end + 1..];
        if continues(&normalize(line), body.trim_start()) && start == 0 {
            start = end + 1;
            continue;
        }
        return Input {
            request: line,
            material: body,
            inline: start != 0,
        };
    }
    Input {
        request: text,
        material: "",
        inline: false,
    }
}

#[derive(Default)]
pub(super) struct Target {
    pub names: Vec<String>,
    pub directed: bool,
    pub connection: bool,
    pub invalid: bool,
}

fn strip_quotes(q: &str) -> &str {
    q.trim_start_matches([
        ' ', '「', '」', '“', '”', '‘', '’', '"', '\'', '`', '@', '【', '】', '《', '》',
    ])
}

fn known(word: &str, grants: &BTreeMap<String, Access>) -> bool {
    builtin_id(word).is_some()
        || grants.contains_key(word)
        || grants.values().any(|a| a.aliases.iter().any(|s| s == word))
}

fn read_name<'a>(q: &'a str) -> (&'a str, &'a str) {
    let q = strip_quotes(q);
    for (display, id) in [
        ("claude code", "claude-code"),
        ("deepseek harness", "deepseek"),
        ("deep seek harness", "deepseek"),
        ("deep seek", "deepseek"),
        ("work buddy", "workbuddy"),
        ("anti gravity", "antigravity"),
        ("kimi cli", "kimi-cli"),
    ] {
        if let Some(t) = q
            .strip_prefix(display)
            .filter(|t| !t.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_'))
        {
            return (id, strip_quotes(t));
        }
    }
    let end = q
        .find(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '-' | '_'))
        .unwrap_or(q.len());
    (&q[..end], strip_quotes(&q[end..]))
}

fn generic(q: &str) -> bool {
    matches!(q, "cli" | "harness" | "agent" | "tools" | "tool" | "the")
}

fn is_addressee(prefix: &str) -> bool {
    let s = prefix.trim_end();
    [
        "交给", "转给", "委托", "调用", "请让", "让", "改用", "换成", "用", "问问", "请教", "接入",
        "连接", "ask", "use",
    ]
    .iter()
    .any(|v| s.ends_with(v))
}

// Only a new independent delegation can replace the previous destination.
// Do not treat instructions in a quotation, a translation or a code sample
// as a correction, and never use a correction for automatic dispatch.
pub(super) fn revision(q: &str) -> Option<String> {
    let (old, new) = q.rsplit_once(['，', ',', '。', '！', '；', ';'])?;
    let tail = phrase(
        new.trim(),
        &[
            "换成让",
            "换成用",
            "改成让",
            "改成用",
            "还是让",
            "还是用",
            "改用",
            "换用",
            "改让",
            "换成",
            "改成",
            "换为",
            "改为",
            "转给",
            "而是让",
            "而是用",
        ],
    )?;
    if tail.is_empty()
        || tail.starts_with(['不', '别', '没'])
        || has(
            old,
            &[
                "引用",
                "“",
                "「",
                "\"",
                "`",
                "他说",
                "她说",
                "翻译",
                "复述",
                "假设",
                "举例",
                "比如",
                "例如",
                "如果",
                "这句话",
                "如何",
                "怎么",
                "是什么",
                "不准",
                "禁止",
            ],
        )
    {
        return None;
    }
    let first = leading(old);
    let first = phrase(
        first,
        &["不要", "不用", "别", "不想", "不是", "不让", "不需要"],
    )
    .unwrap_or(first);
    if phrase(
        first,
        &["用", "让", "请", "调用", "交给", "委托", "找", "问", "叫"],
    )
    .is_none()
        && builtin_id(read_name(first).0).is_none()
    {
        return None;
    }
    // Keep the subject of an existing request when only the assignee changed.
    let mut corrected = format!("让{tail}");
    if !material_hint(tail) {
        if let Some(at) = [
            "审查",
            "审阅",
            "检查",
            "排查",
            "分析",
            "看看",
            "解释",
            "帮我看",
            "诊断",
            "生成",
            "规划",
            "识别",
        ]
        .iter()
        .filter_map(|p| old.find(p))
        .min()
        {
            let task = old[at..].split(['，', ',', '。', '！', '；', ';']).next()?;
            corrected.push(' ');
            corrected.push_str(task);
        }
    }
    Some(corrected)
}

fn task_word(q: &str) -> bool {
    matches!(
        q,
        "check"
            | "connect"
            | "status"
            | "list"
            | "available"
            | "please"
            | "of"
            | "and"
            | "or"
            | "use"
            | "review"
            | "explain"
            | "diagnose"
            | "debug"
            | "to"
            | "for"
            | "help"
            | "git"
            | "rust"
            | "python"
            | "javascript"
            | "typescript"
            | "css"
            | "json"
            | "sql"
            | "toml"
            | "java"
            | "html"
            | "diff"
            | "audit"
            | "what"
            | "why"
            | "how"
    )
}

// Parse the subject of the delegation once. Never scan the rest of a sentence
// for another adapter. A named but unknown/revoked assignee is still binding.
pub(super) fn target(q: &str, grants: &BTreeMap<String, Access>) -> Target {
    let mut out = Target::default();
    if let Some(tail) = q.strip_prefix("/cli ") {
        let (name, _) = read_name(tail);
        if !name.is_empty() {
            out.names.push(name.to_owned());
        }
        return out;
    }
    let q = q
        .split_once(['，', ','])
        .filter(|(p, _)| {
            matches!(
                p.trim(),
                "有权限" | "有权限哦" | "已经有权限了" | "好的" | "好"
            )
        })
        .map_or(q, |(_, s)| s.trim_start());
    let head = leading(q);
    let connect = phrase(
        head,
        &[
            "连接一下",
            "连接到",
            "连接",
            "连上",
            "连一下",
            "接入",
            "试连",
            "连一连",
            "connect ",
        ],
    );
    let passive = phrase(
        head,
        &[
            "检查一下",
            "检查",
            "检测",
            "查看",
            "看看",
            "查询",
            "check ",
            "list ",
        ],
    );
    let assign = [
        "交给",
        "转给",
        "委托",
        "调用一下",
        "调用",
        "调一下",
        "问一下",
        "问问",
        "请教一下",
        "请教",
        "找一下",
        "改用",
        "改让",
        "换用",
        "让",
        "叫",
        "使用",
        "用",
        "找",
        "问",
        "@",
        "ask ",
        "use ",
    ];
    let direct = phrase(head, &assign);
    let mut slot = connect.or(direct).or(passive).unwrap_or(head);
    out.connection = connect.is_some();
    let mut forced = direct.is_some() || connect.is_some();
    if !forced && passive.is_none() && !known(read_name(head).0, grants) {
        // Natural postposed addressee, e.g. “这段代码交给 Claude Code 看看”.
        if let Some((_, tail)) = [
            "交给",
            "转给",
            "委托",
            "请调用",
            "请让",
            "想让",
            "让",
            "问问",
            "请教",
            "帮我用",
            "找一下",
            "ask ",
            " with ",
        ]
        .iter()
        .filter_map(|v| head.find(v).map(|i| (i, head[i + v.len()..].trim_start())))
        .filter(|(i, tail)| {
            !tail.is_empty()
                && !has(
                    &head[..*i],
                    &[
                        "引用",
                        "说",
                        "写着",
                        "如何",
                        "怎么",
                        "为什么",
                        "解释",
                        "介绍",
                        "意思",
                        "“",
                        "「",
                        "\"",
                        "`",
                    ],
                )
        })
        .min_by_key(|(i, _)| *i)
        {
            slot = tail;
            forced = true;
        }
    }
    if forced {
        slot = slot.trim_start_matches(['，', ',', '：', ':', ' ']);
    }
    // An explicit local generation request has no adapter addressee. Match
    // the entire local qualifier and a known skill, not any name starting
    // with 本机/本地. Keep mixed delegations out of the local shortcut.
    if direct.is_some()
        && phrase(slot, &["本机模型", "本地模型", "本机", "本地"])
            .and_then(|tail| phrase(leading(tail), &["生成", "创建", "制作"]))
            .is_some_and(|task| {
                !task.starts_with('器')
                    && !has(
                        task,
                        &["交给", "转给", "委托", "调用", "让", "cli", "harness"],
                    )
                    && super::Contract::recognize(task).is_some()
            })
    {
        return out;
    }
    if let Some(rem) = phrase(
        slot,
        &[
            "外部工具",
            "外部 agent",
            "外部agent",
            "外部助手",
            "外援",
            "命令行工具",
            "一个工具",
            "个工具",
            "个外援",
            "一个助手",
            "个助手",
            "工具",
            "连接器",
        ],
    ) {
        out.directed = forced || out.connection;
        slot = rem;
        forced = false;
    }
    let (word, rest) = read_name(slot);
    if generic(word) {
        out.directed = forced || out.connection;
        slot = rest;
        if task_word(read_name(slot).0) {
            return out;
        }
        forced = forced || (passive.is_some() && !read_name(slot).0.is_empty());
    }
    loop {
        let (word, rest) = read_name(slot);
        if word.is_empty() {
            // A Chinese name in an explicit delegation is still binding.
            // An unfamiliar name must not silently select the only enabled
            // tool. Everyday phrases such as “找个能检查代码的工具” have
            // no named addressee and follow the existing candidate search.
            if forced
                && out.names.is_empty()
                && !out.directed
                && !slot.is_empty()
                && !external_request(q)
                && phrase(
                    slot,
                    &[
                        "你",
                        "我",
                        "大家",
                        "我们",
                        "中文",
                        "英文",
                        "英语",
                        "汉语",
                        "普通话",
                        "这种",
                        "这个方法",
                        "下面的",
                        "以下的",
                    ],
                )
                .is_none()
                && (connect.is_some()
                    || has(
                        head,
                        &[
                            "交给", "转给", "委托", "调用", "让", "找", "请教", "问问", "使用", "@",
                        ],
                    )
                    || slot.starts_with(['「', '“', '【', '《'])
                    || has(
                        slot,
                        &[
                            "帮我", "替我", "帮忙", "检查", "审查", "审阅", "排查", "诊断", "审计",
                            "解释", "看看", "生成", "翻倍", "去重", "求和", "工具", "助手", "cli",
                        ],
                    ))
            {
                out.invalid = true;
                out.directed = true;
            }
            break;
        }
        let known = known(word, grants);
        let named_cli =
            word.ends_with("-cli") || rest.starts_with("cli") || rest.starts_with("harness");
        if !known && !named_cli && (!forced || task_word(word)) {
            if forced && !out.names.is_empty() {
                out.invalid = true;
            }
            break;
        }
        // A product being checked is the subject, not the assignee.
        if passive.is_some()
            && out.names.is_empty()
            && !forced
            && (rest.starts_with('的') || rest.starts_with("里的") || rest.starts_with("中的"))
            && !has(rest, &["状态", "是否安装", "是否可用", "连上", "连接情况"])
        {
            break;
        }
        if out.names.is_empty() {
            out.directed |= forced;
        }
        out.names.push(word.to_owned());
        let tail = strip_quotes(phrase(rest, &["harness cli", "cli", "harness"]).unwrap_or(rest));
        if let Some(next) = phrase(
            tail,
            &[
                "或者", "还是", "以及", "还有", "和", "与", "或", "、", " / ", "/", "and ", "or ",
                "&",
            ],
        ) {
            if read_name(next).0.is_empty() {
                if !next.is_empty() {
                    out.invalid = true;
                }
                break;
            }
            slot = next;
            forced = true;
        } else {
            break;
        }
    }
    out
}

pub(super) fn project(q: &str) -> bool {
    let repo = has(
        q,
        &[
            "项目",
            "仓库",
            "代码库",
            "整个工程",
            "本机目录",
            "源文件",
            "代码目录",
            "工作区",
            "repository",
            "repo ",
            "workspace",
            "codebase",
            "project",
        ],
    );
    let action = has(
        q,
        &[
            "帮",
            "怎么",
            "怎样",
            "看看",
            "查",
            "审计",
            "分析",
            "读取",
            "统计",
            "检查",
            "找出",
            "梳理",
            "测试",
            "遍历",
            "打开",
            "读一下",
            "搜",
            "研究",
            "评估",
            "改一下",
            "修复",
            "audit",
            "review",
            "inspect",
            "scan",
            "read ",
        ],
    );
    (repo
        && action
        && !has(
            q,
            &[
                "项目名称",
                "项目名叫",
                "聊聊",
                "想聊",
                "项目管理",
                "项目计划",
                "方案",
                "规划",
                "怎么建",
                "创建项目",
                "如何创建",
                "项目是什么",
            ],
        ))
        || has(
            q,
            &[
                "运行测试",
                "执行测试",
                "执行回归测试",
                "跑一下测试",
                "跑测试",
                "运行命令",
                "执行命令",
                "扫描目录",
                "本机文件",
                "读取文件",
                "run tests",
                "run the tests",
            ],
        )
}

pub(super) fn external_request(q: &str) -> bool {
    has(
        q,
        &[
            "找个工具",
            "找一个工具",
            "找工具",
            "找个能",
            "找一个能",
            "找外援",
            "找个外援",
            "交给外援",
            "请外援",
            "外部工具",
            "外部助手",
            "外部 agent",
            "外部agent",
            "找个助手",
            "找个智能体",
            "找个合适的工具",
            "挑个工具",
            "借助工具",
            "用工具",
            "让工具",
            "工具帮",
            "帮我选工具",
            "用个工具",
            "选个工具",
            "挑一个工具",
            "用一个工具",
            "找个可以",
            "找一个可以",
        ],
    )
}

pub(super) fn code_request(q: &str) -> bool {
    has(
        q,
        &[
            "代码",
            "函数",
            "这段程序",
            "这段实现",
            "this code",
            "code snippet",
        ],
    ) && has(
        q,
        &[
            "帮我看",
            "帮忙看",
            "看一下",
            "看看",
            "帮看",
            "检查",
            "过一遍",
            "找问题",
            "哪里",
            "出错",
            "有问题",
            "有错",
            "漏洞",
            "挑错",
            "找 bug",
            "找bug",
            "审阅",
            "审查",
            "评审",
            "review",
        ],
    )
}

pub(super) fn question(text: &str) -> Option<&str> {
    let lower = text.to_ascii_lowercase();
    [
        "为什么",
        "怎么",
        "如何",
        "有什么",
        "是什么",
        "哪里",
        "是否",
        " what ",
        " how ",
        " why ",
    ]
    .iter()
    .filter_map(|w| lower.find(w))
    .min()
    .map(|i| {
        let at = text[..i]
            .rfind(['，', ',', '：', ':', '？', '?'])
            .map(|j| j + text[j..].chars().next().unwrap().len_utf8())
            .unwrap_or(0);
        text[at..].trim_start()
    })
}
