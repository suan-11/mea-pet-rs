//! Interpret the owner's speech act separately from the literal outgoing text.
//! Only an anchored request can choose a recipient. Neither quoted material nor
//! a model's answer is a source of an address.
use super::{author_request, Goal, Letter};
use super::{contains, literal, starts, Intent, LazyLock, Regex, BAD, ONE, SEP};

const TRY: &str = r"(?:试试看|试一试|试一下|试下|试试|试着|尝试一下|尝试|测试一下|测试下|测试|实测一下|实际试一下|试发一下)";
const PERSON: &str = r"(?:(?:咱们?|我)(?:自己|本人)?|本人)的?";
const QQ: &str = r"(?:qq(?:号码?|上|里)?)";
const SEND: &str = r"(?:(?:试着|试试|测试)?(?:试发|发送|发|私聊|私信|捎|来)(?:一条|一则|一句|一段|一下|一个|条|句|个|下)?)";
const WHAT: &str =
    r"(?:(?:测试|试验|测试用的|测试用)?(?:文字消息|测试消息|消息|信息|私信|文字|讯息|私聊|话))?";

static LEAD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
    r"(?i)^(?:(?:mea(?:pet)?|米娅|麻烦你?|请你?|帮我|帮咱|帮忙|替我|现在|直接|真的|实际|主动|先|再|那就|那么|那|我想让你|我想请你|我想|你|能不能|可不可以|能否|可以|会不会|能|会|{TRY})[，, \t]*)*"
)).unwrap()
});

// The recipient can precede or follow the send verb. Keep the match end
// as a byte offset into the original so the user's punctuation is preserved.
static TO_ME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
    r"(?ix)^(?:
       (?:(?:用|通过|在|从)?\s*{QQ}\s*)?(?:给|往|向|到|对|发给|发到)\s*{PERSON}\s*(?:{QQ}\s*(?P<id>[0-9]+)?)?(?:上|里)?\s*[,，]?\s*(?:再|也)?(?:{TRY})?{SEND}\s*(?:{QQ}\s*)?{WHAT}
      |(?:(?:用|通过|在)?\s*{QQ}\s*)?{SEND}\s*(?:{QQ}\s*)?{WHAT}\s*(?:到|给|至|往)\s*{PERSON}\s*(?:{QQ}\s*(?P<after>[0-9]+)?)?(?:上|里)?
      |(?:(?:用|通过|在)\s*)?{QQ}\s*(?:私聊|私信|通知|告诉)我
    )"
)).unwrap()
});
static TO_NUMBER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
    r"(?i)^(?:给|往|向|到|发给|发到)\s*{QQ}\s*(?:好友|用户)?\s*([0-9]+)\s*(?:上)?(?:{TRY})?{SEND}\s*{WHAT}"
)).unwrap()
});
static GENERIC: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"(?i)^(?:(?:用|通过|在)?\s*{QQ}\s*{SEND}\s*{WHAT}|{SEND}\s*{QQ}\s*{WHAT})$"
    ))
    .unwrap()
});
static TRIAL_END: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
    r"^[，,\s]*(?:(?:来|再|先|那|那就|就|实际|你|请你?|帮我|直接|发一条|发条消息)[，,\s]*)*(?:{TRY}|看看能不能发出去|看能不能收到|看看能不能收到|看看能不能发|看看能不能到|看看能不能发出|试试能不能收到)(?:看|一下|下|吧|呗|嘛|好吗|可以吗|行吗|了|啊)*[。！!？?]*$"
)).unwrap()
});
static NO_CONTENT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^[，,\s]*(?:吗|么|吧|嘛|呗|呢|啊|好吗|可以吗|行吗|好不好|行不行|看看|一下)?[。！!？?]*$",
    )
    .unwrap()
});
static ANSWER_LEAD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r"(?i)^(?:(?:我?刚才(?:说|写|输|打)错了?|不对|搞错了|说错了|错了|换成|换到|改成|改为|改用|还是用|换个号|就是这个号|就这个号码?|就是这个|就这个|就用这个号码?|就用|用这个号码?|是这个号码?|这个号|我的号码?|咱的号码?|咱的|我的是|我的就是|我的qq号?是|号码是|号码为|号是)[，,：:\s]*)+"
).unwrap()
});

pub(in crate::onebot_chat) fn answer_number(s: &str) -> &str {
    let t = s.trim();
    ANSWER_LEAD.find(t).map_or(t, |m| &t[m.end()..])
}

// “换成明天10点见” edits the body. Only an address-shaped correction
// changes the recipient, and an incomplete address must never be sent as text.
pub(in crate::onebot_chat) fn address_correction(s: &str) -> bool {
    let t = answer_number(s);
    if t == s.trim() {
        return false;
    }
    let t = t.trim_end_matches(['。', '！', '!']);
    t.is_empty()
        || t.to_ascii_lowercase().starts_with("qq")
        || starts(t, &["号码", "群号", "群聊", "群 ", "手机号"])
        || (t.chars().any(|c| c.is_ascii_digit())
            && t.chars()
                .all(|c| c.is_ascii_digit() || c.is_whitespace() || matches!(c, '-' | '，' | ',')))
}

pub(in crate::onebot_chat) fn trial_reply(s: &str) -> bool {
    TRIAL_END.is_match(s.trim())
}

pub(in crate::onebot_chat) fn trial() -> Intent {
    Intent::Personal(Letter::Write(Goal::Trial))
}

static REPLY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r"^(?:那就|那么|那|请|你|麻烦你|直接|帮我|就|给我|给咱|还是|再|[，,\s])*(?P<verb>发送|发|就说|内容是|正文是)(?:一句话|一条消息|条消息|个消息|消息|一句|句话|一条|条|个|一段|一下)?[，,：:\s]*(?:就说|内容是|说)?[，,：:\s]*(?P<body>.*)$"
).unwrap()
});

// Optional context after “能不能给我发 QQ 消息”. Nothing here treats a
// plain chat utterance as a message body. It needs an actual send verb.
pub(in crate::onebot_chat) fn continuation(s: &str) -> Option<Intent> {
    let s = s.trim();
    if trial_reply(s) {
        return Some(trial());
    }
    if super::cancelled(s) {
        return Some(Intent::StopMessage);
    }
    let capture = REPLY.captures(s)?;
    let verb = capture.name("verb")?;
    let content = capture.name("body")?;
    let raw = content.as_str().trim();
    let body = raw.strip_suffix('吧').unwrap_or(raw).trim();
    let quoted = body.starts_with(['“', '「', '『', '"']);
    // In a capability follow-up, 发 by itself may be part of a different
    // word (发生, 发烧, 发现...). Require a speech cue or a delimited body.
    if !quoted
        && (super::discussion(s)
            || (verb.as_str() == "发"
                && verb.end() == content.start()
                && !contains(
                    &s[..verb.start()],
                    &["就", "请", "帮我", "给我", "给咱", "直接", "麻烦"],
                ))
            || (verb.end() == content.start()
                && starts(
                    body,
                    &[
                        "生了",
                        "发生",
                        "生什么",
                        "烧",
                        "现",
                        "票",
                        "型",
                        "布",
                        "货",
                        "财",
                        "失败",
                    ],
                ))
            || body.ends_with(['吗', '么', '？', '?']))
    {
        return None;
    }
    if quoted {
        return literal(body).ok().map(|s| Intent::Personal(s.into()));
    }
    if super::withdrawal(body) {
        return Some(Intent::StopMessage);
    }
    if starts(
        body,
        &[
            "给",
            "到",
            "至",
            "群",
            "好友",
            "他",
            "她",
            "对方",
            "消息给",
            "消息到",
            "的",
            "吗",
            "可以吗",
            "能不能",
            "怎么",
            "什么",
            "哪里",
            "哪儿",
            "试试给",
        ],
    ) || body.to_ascii_lowercase().starts_with("qq")
        || super::discussion(body)
        || body.chars().next().is_some_and(|c| c.is_ascii_digit())
    {
        return None;
    }
    let before = s[..content.start()].trim_end();
    if !before.ends_with(['说', '：', ':'])
        && !before.ends_with("内容是")
        && !before.ends_with("正文是")
    {
        if trial_reply(body) {
            return Some(trial());
        }
        if let Some(letter) = author_request(body) {
            return Some(Intent::Personal(letter));
        }
    }
    literal(body).ok().map(|s| Intent::Personal(s.into()))
}

pub(in crate::onebot_chat) fn other_topic(s: &str) -> bool {
    let t = s.trim();
    !t.chars().any(|c| c.is_ascii_digit())
        && (starts(
            t,
            &[
                "换个话题",
                "聊点别的",
                "讲个笑话",
                "不说这个",
                "请问",
                "你在干嘛",
                "你是谁",
                "你叫什么",
                "你觉得",
                "为什么",
                "今天的天气",
                "今天天气",
            ],
        ) || matches!(
            t.trim_end_matches(['！', '。', '!']),
            "你好" | "你好呀" | "早上好" | "晚安"
        ) || t.ends_with(['?', '？', '吗', '呢']))
}

// A bare greeting can be the literal answer to “想发什么内容？”. A new
// question or topic change is ordinary chat unless explicitly marked as data.
pub(in crate::onebot_chat) fn body_topic_change(s: &str) -> bool {
    let t = s.trim();
    !starts(
        t,
        &["内容是", "正文是", "就说", "说：", "“", "「", "『", "\""],
    ) && !matches!(continuation(t), Some(Intent::Personal(_)))
        && (t.ends_with(['?', '？', '吗', '呢'])
            || starts(
                t,
                &[
                    "你今天怎么样",
                    "你在干嘛",
                    "你在忙什么",
                    "发生什么",
                    "发什么",
                    "发哪",
                    "发消息的",
                    "你觉得",
                    "为什么",
                    "怎么发",
                    "怎么用",
                    "怎么回事",
                    "怎么了",
                    "讲个笑话",
                    "不说这个",
                    "不聊这个",
                    "先不聊",
                    "聊点别的",
                    "今天天气",
                    "今天的天气",
                ],
            ))
}

pub(in crate::onebot_chat) fn answer_body(s: &str) -> Result<Letter, &'static str> {
    let t = s.trim();
    if let Some(Intent::Personal(body)) = continuation(t) {
        return Ok(body);
    }
    let rest = ["给他发", "给她发"]
        .into_iter()
        .find_map(|lead| t.strip_prefix(lead))
        .unwrap_or(t);
    if let Some(letter) = author_request(rest) {
        return Ok(letter);
    }
    literal(&SEP.replace(rest, "")).map(Letter::Exact)
}

pub(super) fn parse(raw: &str) -> Option<Intent> {
    let intro = LEAD.find(raw)?.as_str();
    let request = &raw[intro.len()..];
    let modal = contains(intro, &["能", "可以", "会"]);
    let trying = intro.contains('试');
    // A bare question about sending QQ messages is not a test. It can
    // provide context for one explicit “那就试试看” in the same panel.
    if GENERIC.is_match(request.trim_end_matches(['吗', '么', '吧', '？', '?', '。', '!', '！']))
    {
        if trying {
            return Some(trial());
        }
        if modal || request.ends_with(['吗', '?', '？']) {
            return Some(Intent::TrialStatus);
        }
    }
    let (header, id) = if let Some(m) = TO_ME.captures(request) {
        (m.get(0)?.as_str(), m.name("id").or_else(|| m.name("after")))
    } else {
        let m = TO_NUMBER.captures(request)?;
        (m.get(0)?.as_str(), m.get(1))
    };
    if !header.to_ascii_lowercase().contains("qq") && !contains(header, &["私信", "私聊"]) {
        return None;
    }
    let tail = request[header.len()..].trim();
    // “测试消息” can be a noun in a question; an explicit attempt verb
    // (“试试看能不能…”) is what changes a question to an instruction.
    let suffix_trial = trial_reply(tail);
    let attempt =
        trying || contains(header, &["试发", "试着", "试试", "试一试", "试一下"]) || suffix_trial;
    let trial = attempt || header.contains('试');
    let empty = NO_CONTENT.is_match(tail) || suffix_trial;
    // Keep the existing grammar for ordinary explicitly addressed sends.
    if id.is_some() && !trial && !header.contains('我') && !header.contains('咱') {
        return None;
    }
    let question = modal
        || tail.ends_with(['吗', '么', '？', '?'])
        || tail.ends_with("行不行")
        || tail.ends_with("好不好");
    let purpose = tail.trim_end_matches(['吗', '么', '？', '?', '。', ' ']);
    if !attempt && question && (empty || author_request(purpose).is_some()) {
        return Some(if id.is_none() {
            Intent::TrialStatus
        } else {
            Intent::Status
        });
    }
    let tail = tail.trim_start_matches(['，', ',', ' ']);
    let body = if empty {
        if trial {
            Letter::Write(Goal::Trial)
        } else {
            Letter::Exact(String::new())
        }
    } else if let Some(letter) = author_request(tail) {
        letter
    } else {
        // In a trial, don't turn trailing questions, conditions or corrections
        // into a message. A body introduced by 说 / 内容是 / ： remains data.
        let explicit = starts(
            tail,
            &[
                "：", ":", "说", "就说", "内容", "正文", "写", "“", "「", "『", "\"",
            ],
        );
        if !explicit
            && (super::discussion(tail)
                || starts(
                    tail,
                    &[
                        "的",
                        "是啥",
                        "是什么意思",
                        "是什么",
                        "怎么",
                        "能",
                        "会",
                        "可",
                        "行吗",
                        "是否",
                    ],
                ))
        {
            return Some(Intent::Status);
        }
        if !explicit
            && (trial
                || starts(
                    tail,
                    &[
                        "别", "不", "给", "还是", "但", "如果", "去", "等", "先", "和", "以及",
                        "然后", "到", "算了", "换成", "只", "改",
                    ],
                )
                || tail.ends_with(['吗', '?', '？'])
                || tail.to_ascii_lowercase().contains("qq"))
        {
            return Some(Intent::Explain("没有发送。"));
        }
        if !explicit && (tail.starts_with(|c: char| c.is_ascii_digit()) || tail.contains('群')) {
            return Some(Intent::Explain(ONE));
        }
        let content = SEP.replace(tail, "");
        if super::withdrawal(&content) {
            return Some(Intent::Explain("没有发送。"));
        }
        match literal(&content) {
            Ok(body) => Letter::Exact(body),
            Err(e) => return Some(Intent::Explain(e)),
        }
    };
    Some(match id {
        None => Intent::Personal(body),
        Some(n) => match super::number(n.as_str()) {
            Some(to) => Intent::Message {
                group: false,
                to: Some(to),
                text: body,
            },
            None => Intent::Explain(BAD),
        },
    })
}
