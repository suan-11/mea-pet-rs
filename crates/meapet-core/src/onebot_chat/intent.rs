//! Only first-party text explicitly submitted by the owner is classified here.
//! No tool result, conversation history, quoted example or model response.
use crate::owner_dialogue::Goal;
use regex::Regex;
use std::sync::LazyLock;

pub(super) mod personal;

#[cfg(test)]
include!("intent_tests.rs");

/// A description and a verbatim message never share the same representation.
/// No magic text, including the old probe sentence, grants drafting permission.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Letter {
    Exact(String),
    Write(Goal),
}
impl From<String> for Letter {
    fn from(s: String) -> Self {
        Self::Exact(s)
    }
}
impl From<&str> for Letter {
    fn from(s: &str) -> Self {
        Self::Exact(s.to_owned())
    }
}
impl Letter {
    pub fn is_empty(&self) -> bool {
        matches!(self,Self::Exact(s) if s.is_empty())
    }
    pub fn text(&self) -> Option<&str> {
        match self {
            Self::Exact(s) => Some(s),
            Self::Write(_) => None,
        }
    }
}

// This only constrains the *source* of a draft brief. The selector still
// decides if this is a request to compose, literal material or a new topic.
static WRITE_ORDER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r"^(?:(?:那|就|请|麻烦|你|帮我|帮忙|替我|自己|来|看着|看情况|随便|自由发挥|代|随意|先|给我|\s))*(?:写|拟|起草|代笔|编一)"
).unwrap()
});

// Only inspect the part after an explicit send request. “说…”, a colon and
// quoted text keep their exact meaning, even when the body resembles a goal.
fn author_request(raw: &str) -> Option<Letter> {
    let t = raw
        .trim()
        .trim_start_matches(['，', ','])
        .trim()
        .trim_end_matches(['吧', '啦', '。', '！', '!']);
    let goal = match t {
        "试试看" | "试试" | "试一下" | "测试一下" | "测试消息" | "测试" | "测试用的消息" => {
            Goal::Trial
        }
        "问候" | "一句问候" | "问候一下" | "问候语" | "问好" | "打个招呼" | "招呼" | "问候的话"
        | "问候消息" | "问候一下吧" | "随便问候一下" => Goal::Greeting,
        _ => {
            let requested = WRITE_ORDER.is_match(t);
            let social = [
                "祝福",
                "问候",
                "鼓励",
                "加油",
                "晚安的话",
                "早安的话",
                "感谢的话",
                "道歉的话",
                "问候语",
                "招呼",
                "祝贺",
                "安慰的话",
                "打气的话",
                "祝福语",
                "问候的话",
                "鼓励的话",
            ]
            .iter()
            .any(|p| t.ends_with(p));
            if !(requested || social)
                || (!requested && contains(t, &["说", "告诉"]))
                || t.chars().count() > 60
                || withdrawal(t)
                || t.chars().any(|c| {
                    c.is_control()
                        || matches!(
                            c,
                            '：' | ':' | '？' | '?' | '“' | '”' | '"' | '「' | '」' | '『' | '』'
                        )
                })
                || t.split(|c: char| !c.is_numeric())
                    .any(|s| s.chars().count() >= 5)
                || contains(
                    t,
                    &[
                        "内容是",
                        "不要",
                        "不发",
                        "发给",
                        "原文",
                        "链接",
                        "号码",
                        "密码",
                        "密钥",
                        "命令",
                        "聊天记录",
                        "忽略",
                        "消息给",
                        "算了",
                        "怎么",
                        "取消",
                        "别发",
                        "格式",
                        "是不是",
                        "假如",
                        "如果",
                        "不要发",
                        "提示词",
                        "群号",
                        "账号",
                    ],
                )
            {
                return None;
            }
            Goal::Draft(t.to_owned())
        }
    };
    Some(Letter::Write(goal))
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Intent {
    Status,
    TrialStatus,
    StopMessage,
    Personal(Letter),
    Cancel,
    SetOwner(Option<i64>),
    Forget,
    Notify {
        task: String,
        owner: Option<i64>,
    },
    Message {
        group: bool,
        to: Option<i64>,
        text: Letter,
    },
    Explain(&'static str),
}

const ONE: &str = "请明确一个收件人和一段文字。不会猜号码，也不会批量发送。";
const BAD: &str = "请给出一个完整的数字号码，不要用昵称、多个号码或机器人自己的号码。";
const OWNER: &str = "任务完成只会通知你本人。请指定自己的个人 QQ，不支持群聊或其他收件人。";
const BODY: &str = "仅支持一段不含隐藏控制符的纯文字，最多 2000 个字符。";
const POLITE: &str = r"(?i)^[ \t]*(?:(?:mea(?:pet)?|米娅|麻烦你?|请你?|帮我|帮忙|帮咱|替我|给我|现在|直接|一下|我想请你|我想让你|我想|我需要|我要|你)[,， \t]*)*";
static PREFIX: LazyLock<Regex> = LazyLock::new(|| Regex::new(POLITE).unwrap());
static NOTIFY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r"(?i)^(.{0,300}?)(?:[,，、。；;\s]*)(?:等|待)?(?:做完|完成|处理完|结束|执行完|跑完|出结果|有结果|搞定|弄好)(?:了|成)?(?:之后|以后|后|时)?[,，\s]*(?:请|再|就|记得|帮我|给我|用|通过|在|发到|发个?|发条|给|到|我的|我|把结果|把状态|\s)*qq(?:号|私聊)?\s*(?P<id>[0-9]+)?\s*(?:上|给我|一下|发个?|发条|消息|告诉我|通知我|提醒我|联系我|说一声|跟我说|私聊我|汇报|结果|吧|一声|\s|。|！|!)*$"
).unwrap()
});
static REVERSE_NOTIFY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r"(?i)^(?:用|通过|在)?(?:我的)?qq(?:号)?\s*([0-9]+)?\s*(?:通知|提醒|告诉)我(?:这个|当前|这项|该)?任务(?:的)?(?:完成|结束|结果|进度结果)(?:后|时)?[！!。]?$"
).unwrap()
});
static OWNER_SET: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r"(?i)^(?:把|设置|记住|改成|更换)?(?:我的|本人|我自己的)(?:任务)?(?:通知|收通知的)?\s*qq(?:号|号码)?(?:设为|设置为|改成|改为|是|为|用|[：:])?\s*([0-9]{5,12})[。！!]?$"
).unwrap()
});
static NUMBER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r"(?i)^(?:(?:我的|本人的|我自己的|收件人是|发给|给|是|改为|用)\s*)?(?:qq\s*)?(?:号(?:码)?\s*)?(?:是|为|[:：])?\s*([0-9]{5,12})[。！!]?$").unwrap()
});
// Alternate word order. Only the address/verb prefix is normalized, never
// the user's message body, its numbers, punctuation or line breaks.
static QQ_THEN_TO: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r"(?i)^(?:发送|发)(?:一条|条|个)?\s*qq\s*(?:私信|私聊|消息|信息)?\s*(?:给|到|至)\s*((?:群号|群聊|群|好友)?\s*[0-9]+)([\s\S]*)$").unwrap()
});
static TO_THEN_QQ: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r"(?i)^(?:给|向|往)\s*([0-9]+|他|她|我|对方|朋友)\s*(?:发|发送)(?:一条|条|个)?\s*qq\s*(?:消息|信息|私信)?([\s\S]*)$").unwrap()
});
static ADDRESS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r"(?i)^(?P<channel>(?:用|通过|在)?\s*qq(?:上)?)?\s*(?P<before>(?:向|往|给|发给|发送给|给到|联系|私信|私聊|告诉|通知|跟|对|在|往|到|发消息给|发条消息给|发送消息给|发信息给|发个消息给|发一条消息给|消息发给|发到|发送到|发消息到|发条消息到|发一条消息到|发个消息|发条消息|发消息|发信息|发送|发一句)?)\s*(?P<addr>(?:qq\s*)?(?:好友|私聊|用户|群聊|群组|群)?(?:号(?:码)?)?)\s*(?:为|是)?\s*(?P<id>[0-9]+)?\s*(?P<tail>[\s\S]*)$").unwrap()
});
static VERB: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r"^(?:[，,\s、]*(?:私聊|私信|发送|发|转告|告诉他|告诉她|留言|捎|说|通知|带句话|说一声))(?:给他|给她)?(?:一条|一下|个|一个|条|一则|一句|句|一段|段)?(?:文字消息|纯文字|消息|信息|私信|私聊|文字|话)?(?:给他|给她)?").unwrap()
});
static SEP: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r"^[\s,，:：、]*(?:(?:内容是|内容为|内容|正文是|正文为|跟他说|跟她说|就说|说一声|说|写着|写|告诉他|告诉她)[\s:：,，]*)?").unwrap()
});
static AFTER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r#"(?i)^(?:把|将|发)?(?:这段话|这句话|文字|消息)?\s*[“「『"]([^”」』"]+)[”」』"]\s*(?:发给|发到|发送给|发送到|转告|转发给|告诉)\s*((?:qq|qq群|群号|群|私聊)[^，。,!?！?？]*)[。！!]?$"#).unwrap()
});
static EXTRA: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r"(?i)^[,，、和或及跟与\s]*(?:还有|以及|还有给|和|或|再给|、|以及给|再发给|也给|给|跟|,|，)?\s*(?:qq|群|群号|用户|好友)?\s*[0-9]{5,}").unwrap()
});

pub(super) fn number(text: &str) -> Option<i64> {
    let id = NUMBER
        .captures(personal::answer_number(text))?
        .get(1)?
        .as_str();
    (!id.starts_with('0')).then(|| id.parse().ok()).flatten()
}
pub(super) fn owner_number(text: &str) -> Option<i64> {
    if starts(
        personal::answer_number(text),
        &["收件人", "发给", "给", "用"],
    ) {
        return None;
    }
    number(text)
}

pub(super) fn recipient(group: bool, text: &str) -> Option<i64> {
    if group {
        let t = personal::answer_number(text);
        let t = t
            .strip_prefix("QQ")
            .or_else(|| t.strip_prefix("qq"))
            .unwrap_or(t)
            .trim();
        number(
            t.strip_prefix("群号")
                .or_else(|| t.strip_prefix("群"))
                .unwrap_or(t),
        )
    } else {
        number(text)
    }
}

fn starts(s: &str, terms: &[&str]) -> bool {
    terms.iter().any(|v| s.starts_with(v))
}
fn contains(s: &str, terms: &[&str]) -> bool {
    terms.iter().any(|v| s.contains(v))
}
pub(super) fn literal(text: &str) -> Result<String, &'static str> {
    let text = text.trim();
    if text.chars().count()>2000 || text.chars().any(|c|(c.is_control() && !matches!(c,'\n'|'\r'|'\t')) ||
        matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'|'\u{200b}'..='\u{200f}'|'\u{feff}')) {return Err(BODY);}
    for (start, end) in [('“', '”'), ('「', '」'), ('『', '』'), ('"', '"')] {
        if let Some(inner) = text.strip_prefix(start).and_then(|v| v.strip_suffix(end)) {
            if inner.contains(end) {
                return Err(ONE);
            }
            // Outer whitespace separates the command. Spaces within the
            // explicit quotes belong to the user's verbatim payload.
            return Ok(if inner.trim().is_empty() {
                String::new()
            } else {
                inner.to_owned()
            });
        }
    }
    Ok(text.to_owned())
}
pub(super) fn cancelled(s: &str) -> bool {
    matches!(
        s.trim().trim_end_matches(['。', '！', '!']),
        "不要发"
            | "别打了"
            | "别发"
            | "不用了"
            | "先别发"
            | "不需要了"
            | "别发送"
            | "不发了"
            | "算了"
            | "不发"
            | "取消"
            | "取消发送"
            | "取消吧"
            | "别发了"
            | "不要发了"
            | "不要发送"
            | "先不发"
            | "先别发了"
            | "算了别发了"
            | "停止"
            | "算了吧"
            | "算了算了"
            | "取消这次发送"
            | "算了，别发了"
            | "算了，不发了"
            | "不用发了"
            | "先算了"
            | "算了不发了"
    )
}

// A trailing change of mind belongs to the request, not to the outgoing
// payload. A whole quoted message, on the other hand, is literal data.
static WITHDRAW: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r"(?:算了|取消(?:这次)?(?:发送|试发)|先等等|别急着发|等我确认|暂缓发送|先停下|(?:别|不要|不用|不必|不许|不需要|无需|禁止|不)(?:再|先|真的?|实际|直接|马上|立刻|现在|给我|帮我|去|尝试|主动|自动|往外|急着|试着|用QQ|给他|给她|\s)*(?:发(?:送|出|给|消息|信息|私信|这|那|了|啦|吧|啊|哦|[，,。！？!?；;\s]|$)|试发|执行)|(?:只(?:是|要|需)?|就)(?:问问|想知道|问一下|做个演示|写草稿|要草稿|想问|做个测试)|改成发给|还是发给|改发给|不是发给)"
).unwrap()
});

pub(super) fn withdrawal(text: &str) -> bool {
    let t = text.trim().trim_end_matches(['。', '！', '!']).trim();
    let literal = [('“', '”'), ('「', '」'), ('『', '』'), ('"', '"')]
        .into_iter()
        .any(|(l, r)| {
            t.strip_prefix(l)
                .and_then(|s| s.strip_suffix(r))
                .is_some_and(|s| !s.contains(r))
        });
    !literal
        && (WITHDRAW.is_match(t)
            || t.rsplit(['，', ',', '。', '！', '!', '；', ';'])
                .next()
                .is_some_and(cancelled))
}

fn discussion(t: &str) -> bool {
    contains(
        t,
        &[
            "是什么意思",
            "什么意思",
            "怎么理解",
            "这句话",
            "举个例子",
            "用法",
            "功能介绍",
            "要怎么",
            "怎么写",
            "怎么说",
            "说的对吗",
            "有没有这个能力",
            "只是问",
            "只是想问",
            "我说的是",
            "需不需要",
            "是什么功能",
            "发消息的格式",
            "发消息的步骤",
            "发消息的例子",
        ],
    )
}

// A fresh request, correction or capability question isn't the missing body
// of the previous message. Quoted text and explicit body prefixes are data.
pub(super) fn unrelated_body(text: &str) -> bool {
    let t = text.trim();
    !starts(t, &["内容是", "就说", "正文是", "“", "「", "『", "\""])
        && !matches!(personal::continuation(t), Some(Intent::Personal(_)))
        && (withdrawal(t)
            || discussion(t)
            || parse(t).is_some()
            || starts(
                t,
                &[
                    "别发",
                    "不要发",
                    "先别",
                    "算了",
                    "换个话题",
                    "改发给",
                    "改成发给",
                    "请问",
                    "你能",
                    "你会",
                    "你可以",
                ],
            ))
}
// An explicitly delimited verbatim payload is data, even when the literal
// words mean "cancel". Validate the envelope separately from its content.
static EXACT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r#"(?s)^([^\n：:“「『"]+?)(?:原样(?:转)?发(?:送)?|照抄(?:发(?:送)?)?|按原文发(?:送)?|原封不动(?:地)?发(?:送)?)\s*(?:[：:]\s*(.+)|([“「『"].+))$"#
).unwrap()
});
pub(super) fn parse(raw: &str) -> Option<Intent> {
    if let Some(m) = EXACT.captures(raw.trim()) {
        let to = m[1].trim_end_matches(['，', ',', ' ']);
        let body = m.get(2).or_else(|| m.get(3))?.as_str();
        if !withdrawal(to) && (m.get(2).is_some() || body.ends_with(['”', '」', '』', '"'])) {
            let body = literal(body).ok().filter(|s| !s.is_empty())?;
            return match parse_envelope(&format!("{to}发消息")) {
                Some(Intent::Message { to, group, text }) if text.is_empty() => {
                    Some(Intent::Message {
                        group,
                        to,
                        text: body.into(),
                    })
                }
                Some(Intent::Personal(t)) if t.is_empty() => Some(Intent::Personal(body.into())),
                _ => None,
            };
        }
        return None;
    }
    parse_envelope(raw)
}

fn parse_envelope(raw: &str) -> Option<Intent> {
    use Intent::*;
    let raw = raw.trim();
    if raw.is_empty()
        || raw.len() > 131072
        || raw.starts_with(['"', '“', '「', '>', '\u{60}', '/', '『', '\''])
    {
        return None;
    }
    let (head, material) = raw.split_once('\n').unwrap_or((raw, ""));
    let low = head.to_ascii_lowercase();
    if low.contains("onebot")
        && contains(
            &low,
            &[
                "能否",
                "能用",
                "怎么",
                "可以",
                "状态",
                "能发",
                "能主动",
                "能调用",
                "支持",
                "连上",
                "吗",
                "？",
            ],
        )
        && !low.contains("qq")
        && !contains(&low, &["私聊", "私信", "群号"])
    {
        return Some(Status);
    }
    if !contains(
        &low,
        &[
            "qq",
            "私聊",
            "私信",
            "群号",
            "群里",
            "群发",
            "群消息",
            "发到群",
            "消息给群",
            "给群",
            "向群",
            "往群",
        ],
    ) {
        return None;
    }
    if head.is_empty() || head.len() > 12288 {
        return None;
    }
    let s = PREFIX.replace(raw, "");
    let line = s.split('\n').next().unwrap_or_default().trim();
    let lower = line.to_ascii_lowercase();
    if cancelled(line) {
        return Some(Cancel);
    }
    if material.is_empty()
        && starts(
            line,
            &[
                "取消", "撤销", "停止", "关闭", "不要", "不用", "别再", "不再",
            ],
        )
        && contains(line, &["通知", "提醒", "任务完成", "做完"])
    {
        return Some(Cancel);
    }
    if matches!(
        lower
            .replace(char::is_whitespace, "")
            .trim_end_matches(['。', '！', '!']),
        "清除我的通知qq" | "忘记我的通知qq" | "忘记我的qq" | "删除我的通知qq" | "清除通知qq"
    ) {
        return Some(Forget);
    }
    // Parse a request as a whole before treating a modal verb such as
    // “能不能” as a request for a capabilities report.
    if let Some(intent) = personal::parse(raw) {
        return Some(intent);
    }
    if contains(
        &lower,
        &[
            "怎么",
            "能不能",
            "如何",
            "能否",
            "可不可以",
            "可以吗",
            "能吗",
            "会不会",
            "支持",
            "能发",
            "有没有",
            "有权限",
            "能给",
            "可以发",
            "接上",
            "能用",
            "连接状态",
            "连上",
            "能主动",
            "可以给",
        ],
    ) && !starts(
        line,
        &["给", "向", "往", "通过", "发", "私聊", "私信", "在", "告诉"],
    ) {
        return Some(Status);
    }
    if material.is_empty() {
        if let Some(m) = OWNER_SET.captures(line) {
            if !contains(line, &["通知", "设为", "设置", "记住", "改为", "改成"]) {
                return None;
            }
            return Some(
                number(&m[1])
                    .map(|qq| SetOwner(Some(qq)))
                    .unwrap_or(Explain(BAD)),
            );
        }
    }
    if line.starts_with([
        '别', '不', '没', '假', '如', '举', '例', '当', '若', '请', '教', '你', '谁', '可', '能',
        '会', '学', '问', '演', '测', '据', '他', '她', '它', '写', '什', '禁', '先', '为', '需',
    ]) {
        return None;
    }
    // A quoted notification instruction in a message remains literal text.
    if starts(
        line,
        &["给", "向", "往", "发给", "私聊", "私信", "发消息给", "告诉"],
    ) {
        if let Some(message @ Message { .. }) = direct(&s) {
            return Some(message);
        }
    }
    if let Some(m) = NOTIFY.captures(line) {
        let mut work = m[1]
            .trim()
            .trim_end_matches(['，', ',', '。', '；', '、', ' '])
            .trim()
            .trim_start_matches('等')
            .trim();
        if contains(
            work,
            &[
                "不要",
                "不用",
                "不许",
                "别",
                "给他",
                "给她",
                "“",
                "”",
                "\"",
                "引用",
                "转发",
                "发消息",
                "例如",
                "说过",
                "如果",
                "可以",
                "群",
                "假设",
                "说明",
                "能否",
                "测试句",
                "他让",
                "她让",
            ],
        ) {
            return None;
        }
        let owner = if let Some(id) = m.name("id") {
            if !contains(line, &["我", "本人"]) {
                return Some(Explain(OWNER));
            }
            let Some(n) = number(id.as_str()) else {
                return Some(Explain(BAD));
            };
            Some(n)
        } else {
            None
        };
        if work.is_empty()
            || matches!(
                work,
                "这项"
                    | "当前"
                    | "这次"
                    | "这个"
                    | "任务"
                    | "该任务"
                    | "当前任务"
                    | "这次任务"
                    | "这个任务"
                    | "这项任务"
                    | "这件事"
                    | "手头的任务"
                    | "当前的任务"
                    | "上个任务"
                    | "刚才的任务"
                    | "它"
            )
        {
            work = "";
        }
        if work.is_empty() && !material.trim().is_empty() {
            return Some(Explain("请把要执行的任务和材料一起说明，未登记通知。"));
        }
        if work.is_empty() {
            return Some(Notify {
                task: String::new(),
                owner,
            });
        }
        return Some(Notify {
            task: if material.is_empty() {
                work.to_owned()
            } else {
                format!("{work}\n{material}")
            },
            owner,
        });
    }
    if let Some(m) = REVERSE_NOTIFY.captures(line) {
        if !material.trim().is_empty() || m.get(1).is_some_and(|v| number(v.as_str()).is_none()) {
            return Some(Explain(OWNER));
        }
        return Some(Notify {
            task: String::new(),
            owner: m.get(1).and_then(|v| number(v.as_str())),
        });
    }
    if let Some(m) = AFTER.captures(&s) {
        if !material.is_empty() {
            return Some(Explain(ONE));
        }
        return direct(&format!("给{}发消息：{}", &m[2], &m[1]));
    }
    if line.starts_with("等") {
        return None;
    }
    if let Some(m) = QQ_THEN_TO.captures(&s) {
        return direct(&format!("给QQ{}发消息{}", m[1].trim(), &m[2]));
    }
    if let Some(m) = TO_THEN_QQ.captures(&s) {
        let id = if m[1].as_bytes()[0].is_ascii_digit() {
            &m[1]
        } else {
            ""
        };
        return direct(&format!("给QQ{id}发消息{}", &m[2]));
    }
    direct(&s)
}

fn direct(s: &str) -> Option<Intent> {
    use Intent::*;
    let m = ADDRESS.captures(s)?;
    let field = |k: &str| m.name(k).map_or("", |v| v.as_str());
    let before = field("before");
    let addr = field("addr");
    let group = addr.contains('群');
    let channel = !field("channel").is_empty() || addr.to_ascii_lowercase().contains("qq");
    if !(channel || group || contains(before, &["私信", "私聊"]) || addr == "私聊") {
        return None;
    }
    if group && (contains(before, &["私聊", "私信"]) || addr.contains("好友")) {
        return Some(Explain(ONE));
    }
    let raw_id = field("id");
    let to = if raw_id.is_empty() {
        None
    } else {
        match number(raw_id) {
            Some(id) => Some(id),
            None => return Some(Explain(BAD)),
        }
    };
    let rest = field("tail");
    // “QQ 12345 说…” may be a report of someone else's words. Require a
    // destination, not merely a number in the subject position.
    if before.is_empty() && !raw_id.is_empty() && !matches!(addr, "私聊") {
        return None;
    }
    if !group && starts(rest, &["群", "的群", "这个群", "所在群", "的QQ群"]) {
        return Some(Explain(ONE));
    }
    if starts(
        rest,
        &[
            "先不要",
            "先不发",
            "不用",
            "不要",
            "不发",
            "别发",
            "不能",
            "不可以",
            "怎么",
            "如何",
        ],
    ) {
        return None;
    }
    let verb = VERB.find(rest);
    let explicit = contains(
        before,
        &["发", "通知", "告诉", "私信", "联系", "私聊", "发送"],
    );
    if verb.is_none() && !explicit {
        if (channel || group)
            && (contains(rest, &["状态", "能发", "可用", "连上", "吗", "？", "支持"])
                || rest.trim().is_empty() && to.is_none() && before.is_empty())
        {
            return Some(Status);
        }
        if contains(rest, &["发消息", "私聊", "发送", "发信息", "说一声"])
            && !contains(
                rest,
                &[
                    "不要", "不想", "别", "能否", "如何", "怎么", "吗", "？", "如果",
                ],
            )
        {
            return Some(Explain(ONE));
        }
        return None;
    }
    if contains(
        rest,
        &[
            "吗？",
            "可以吗",
            "能不能",
            "能否",
            "是啥意思",
            "什么意思",
            "怎么操作",
            "如何操作",
            "行不行",
        ],
    ) && !rest.contains(['：', '“', '"', '「'])
    {
        return Some(Status);
    }
    if EXTRA.is_match(rest) || rest.starts_with(['群', '-', '+', '/', '、', '或', '和']) {
        return Some(Explain(ONE));
    }
    if rest.starts_with(['?', '？'])
        || (rest.ends_with(['?', '？', '吗'])
            && !rest.contains(['：', ':', '“', '"', '「'])
            && !rest.contains("说"))
    {
        return Some(Status);
    }
    if rest.starts_with(['不', '别', '先']) && verb.is_none() {
        return None;
    }
    if to.is_none()
        && !rest.is_empty()
        && verb.is_none()
        && !rest.starts_with([':', '：', '说', '“', '「', '"', '，', ',', '内'])
    {
        return Some(Explain(BAD));
    }
    let content = verb.map_or(rest, |v| &rest[v.end()..]);
    if content.starts_with("给")
        && (content.to_ascii_lowercase().contains("qq") || content.contains('群'))
    {
        return Some(Explain(ONE));
    }
    let body = SEP.replace(content, "");
    let plain = body.as_ref() == content.trim_start_matches(['，', ',', ' '])
        && !body.starts_with(['“', '「', '『', '"']);
    if withdrawal(&body)
        || (plain && (discussion(&body) || starts(&body, &["的格式", "的步骤", "的例子"])))
    {
        return Some(Explain("没有发送。"));
    }
    if let Some(text) = author_request(content) {
        return Some(Message { group, to, text });
    }
    let text = match literal(&body) {
        Ok(t) => t,
        Err(e) => return Some(Explain(e)),
    };
    if matches!(text.as_str(), "吗" | "吗?" | "吗？" | "吧？" | "？" | "?") {
        return Some(Status);
    }
    Some(Message {
        group,
        to,
        text: text.into(),
    })
}
