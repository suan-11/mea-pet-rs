//! Bounded transformations over plain strings. Paths are never opened or resolved.
use crate::{Result, MAX_BATCH};
use regex::{Regex, RegexBuilder};
use serde_json::{json, Value};
use std::collections::BTreeMap;

pub(crate) fn filter_pattern(pattern: &str) -> Result<Regex> {
    if pattern.len() > 240
        || !pattern.starts_with('^')
        || !pattern.ends_with('$')
        || pattern.contains("(?i")
        || pattern.chars().any(char::is_control)
    {
        return Err("筛选规则需要首尾锚点且不包含捕获组".into());
    }
    let re = RegexBuilder::new(pattern)
        .size_limit(128 * 1024)
        .dfa_size_limit(256 * 1024)
        .nest_limit(12)
        .build()
        .map_err(|_| "筛选规则格式或复杂度超限")?;
    if re.captures_len() != 1 {
        return Err("筛选规则需要首尾锚点且不包含捕获组".into());
    }
    Ok(re)
}
pub(crate) fn capture_pattern(pattern: &str) -> Result<Regex> {
    if pattern.len() > 240
        || !pattern.starts_with('^')
        || !pattern.ends_with('$')
        || pattern.contains("(?i")
        || pattern.chars().any(char::is_control)
    {
        return Err("提取规则需要首尾锚点和一个捕获组".into());
    }
    let re = RegexBuilder::new(pattern)
        .size_limit(128 * 1024)
        .dfa_size_limit(256 * 1024)
        .nest_limit(12)
        .build()
        .map_err(|_| "提取规则格式或复杂度超限")?;
    if re.captures_len() != 2 {
        return Err("提取规则需要首尾锚点和一个捕获组".into());
    }
    Ok(re)
}
pub(crate) fn validate_template(format: &str) -> Result<()> {
    if format.len() > 120
        || format.matches("{key}").count() != 1
        || format.matches("{count}").count() != 1
        || format
            .replace("{key}", "")
            .replace("{count}", "")
            .contains(['{', '}'])
        || format
            .chars()
            .any(|c| c.is_control() || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
    {
        return Err("计数模板需要各一个 {key} 和 {count}".into());
    }
    Ok(())
}
pub(crate) fn relative(rows: &[Value]) -> Value {
    let normalized = rows
        .iter()
        .filter_map(|v| {
            let path = v.as_str()?.trim().replace('\\', "/");
            let path = path.trim_start_matches("./");
            if path.contains(':')
                || path.chars().any(char::is_control)
                || path.split('/').any(|part| {
                    matches!(part, "" | "." | ".." | ".git" | "target" | "node_modules")
                })
            {
                return None;
            }
            Some(path.to_owned())
        })
        .collect::<Vec<_>>();
    json!(normalized)
}
pub(crate) fn filter(rows: &[Value], pattern: &str) -> Result<Value> {
    let re = filter_pattern(pattern)?;
    Ok(json!(rows
        .iter()
        .filter_map(|item| {
            let s = item.as_str()?;
            let m = re.find(s)?;
            (m.as_str() == s).then_some(s)
        })
        .collect::<Vec<_>>()))
}
pub(crate) fn capture(rows: &[Value], pattern: &str) -> Result<Value> {
    let re = capture_pattern(pattern)?;
    Ok(json!(rows
        .iter()
        .filter_map(|item| {
            let s = item.as_str()?;
            let m = re.captures(s)?;
            if m.get(0)?.as_str() != s {
                return None;
            }
            let key = m.get(1)?.as_str();
            (!key.is_empty()).then_some(key)
        })
        .collect::<Vec<_>>()))
}
pub(crate) fn tally(rows: &[Value], template: &str) -> Result<Value> {
    validate_template(template)?;
    let mut seen = BTreeMap::new();
    let mut order = Vec::new();
    for row in rows {
        let key = row.as_str().ok_or("type")?;
        let count = seen.entry(key).or_insert(0usize);
        if *count == 0 {
            order.push(key);
        }
        *count += 1;
    }
    let mut total = 0;
    let mut out = Vec::new();
    for key in order {
        // Substituting the key last keeps arbitrary input literal.
        let s = template
            .replace("{count}", &seen[key].to_string())
            .replace("{key}", key);
        total += s.len();
        if total > MAX_BATCH {
            return Err("limit".into());
        }
        out.push(s);
    }
    Ok(json!(out))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn row_operators_are_bounded_and_never_interpret_values() {
        for re in ["(.+)", "^(.+)(.*)$", "^(.*$", "^(a{9999999})$", "^[a-z]+$"] {
            assert!(capture_pattern(re).is_err());
        }
        assert_eq!(
            capture(&[json!("a/x"), json!("b")], "^([a-z]+)/x$").unwrap(),
            json!(["a"])
        );
        for bad in ["ERROR", "^(ERROR)$", "^(?i)ERROR$", "^(a{9999999})$"] {
            assert!(filter_pattern(bad).is_err(), "{bad}");
        }
        assert_eq!(
            filter(
                &[
                    json!("INFO ok"),
                    json!("2026 ERROR boom"),
                    json!("WARN low")
                ],
                "^.*(?:ERROR|WARN).*$"
            )
            .unwrap(),
            json!(["2026 ERROR boom", "WARN low"])
        );
        assert_eq!(
            relative(&[
                json!("./x\\y"),
                json!("../file"),
                json!("C:/a"),
                json!("x/target/y"),
                json!(" /tmp/q ")
            ]),
            json!(["x/y"])
        );
        assert!(validate_template("{key}{key}").is_err());
        assert_eq!(
            tally(
                &[json!("{count}"), json!("乙"), json!("{count}")],
                "{key}/{count}"
            )
            .unwrap(),
            json!(["{count}/2", "乙/1"])
        );
        let rows = (0..1000).map(|i| json!(i.to_string())).collect::<Vec<_>>();
        assert!(tally(&rows, &format!("{}{{key}}{{count}}", "X".repeat(64))).is_err());
    }
}
