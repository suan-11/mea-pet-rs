//! Closed choices on the currently visible owner turn only. A subsequent
//! message isn't an index unless it identifies exactly one displayed option.
#![allow(dead_code)]
pub(crate) fn short_reply(raw: &str) -> &str {
    raw.trim()
        .trim_end_matches(['。', '！', '!', '吧', '啦', '啊', '呗'])
        .trim()
}

pub(crate) fn cancelled(raw: &str) -> bool {
    matches!(
        short_reply(raw),
        "取消"
            | "取消这次"
            | "算了"
            | "先算了"
            | "不发了"
            | "先不发"
            | "别发了"
            | "不要发"
            | "先别发"
            | "不用了"
            | "别用"
            | "这次不用"
            | "先不做"
            | "先不查了"
    )
}

pub(crate) fn correction(raw: &str) -> &str {
    let mut s = raw.trim();
    for prefix in [
        "刚才说错了",
        "我说错了",
        "说错了",
        "不对",
        "还是",
        "换成",
        "改成",
        "改为",
        "换到",
    ] {
        if let Some(rest) = s.strip_prefix(prefix) {
            s = rest.trim_start_matches(['，', ',', '：', ':', ' ']);
        }
    }
    s
}

pub(crate) fn choice<'a>(raw: &str, names: impl Iterator<Item = &'a str>) -> Option<usize> {
    let raw = correction(short_reply(raw));
    if raw.is_empty()
        || raw.len() > 256
        || raw.contains(['\n', '\r', '“', '”', '"', '?', '？'])
        || ["不要", "不用", "别", "取消", "不是"]
            .iter()
            .any(|p| raw.starts_with(p))
    {
        return None;
    }
    let key = [
        "麻烦用",
        "交给",
        "就交给",
        "就选",
        "就用",
        "请用",
        "选择",
        "选",
        "用",
        "让",
        "要",
    ]
    .into_iter()
    .find_map(|v| raw.strip_prefix(v))
    .unwrap_or(raw)
    .trim();
    let key = ["来处理", "来做", "处理", "那个", "这个"]
        .into_iter()
        .find_map(|v| key.strip_suffix(v))
        .unwrap_or(key)
        .trim();
    let values: Vec<_> = names.collect();
    let n = key
        .trim_start_matches('第')
        .trim_end_matches(['个', '项', '家', '种'])
        .trim();
    let number = match n {
        "一" => Some(1),
        "二" | "两" => Some(2),
        "三" => Some(3),
        "四" => Some(4),
        "五" => Some(5),
        "六" => Some(6),
        "七" => Some(7),
        "八" => Some(8),
        "九" => Some(9),
        "十" => Some(10),
        _ => n.parse::<usize>().ok(),
    };
    if let Some(i) = number {
        return i.checked_sub(1).filter(|i| *i < values.len());
    }
    let canonical = |s: &str| {
        s.split_whitespace()
            .collect::<String>()
            .to_ascii_lowercase()
    };
    let needle = canonical(key);
    if needle.is_empty() {
        return None;
    }
    let mut matches = values
        .iter()
        .enumerate()
        .filter(|(_, name)| canonical(name) == needle);
    let first = matches.next()?.0;
    matches.next().is_none().then_some(first)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn spoken_selection_never_guesses_or_interprets_a_quote() {
        let choose = |s: &str| choice(s, ["甲", "Claude Code", "重名", "重名"].into_iter());
        for s in [
            "用第二个吧",
            "刚才说错了，换成 Claude Code",
            "就用claudecode",
            "让第二个来做",
        ] {
            assert_eq!(choose(s), Some(1), "{s}");
        }
        for s in [
            "选重名",
            "不要选第一个",
            "“用第二个”",
            "先说下怎么选",
            "用第二个？",
            "第五个",
            "第一个或第二个",
        ] {
            assert_eq!(choose(s), None, "{s}");
        }
    }
}
