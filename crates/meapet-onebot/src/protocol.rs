//! Pure OneBot v11 protocol layer (zero I/O): CQ codec, 3-form message normalization,
//! defensive event parsing, API envelope detection, and privacy-safe log summarization.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

/// Escapes plain text for embedding inside a CQ text segment.
pub fn cq_escape_text(raw: &str) -> String {
    raw.replace('&', "&amp;")
        .replace('[', "&#91;")
        .replace(']', "&#93;")
}

/// Escapes a CQ parameter value (additionally escapes `,`).
pub fn cq_escape_param(raw: &str) -> String {
    cq_escape_text(raw).replace(',', "&#44;")
}

/// Unescapes CQ entities in exact order: `&#91;`/`&#93;`/`&#44;` FIRST, `&amp;` LAST
/// so `&amp;#91;` decodes to `&#91;` instead of `[` (`docs/onebot-architecture.md` §3).
pub fn cq_unescape(raw: &str) -> String {
    raw.replace("&#91;", "[")
        .replace("&#93;", "]")
        .replace("&#44;", ",")
        .replace("&amp;", "&")
}

/// Canonical OneBot v11 message segment.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageSegment {
    pub kind: String,
    pub data: BTreeMap<String, String>,
}

impl MessageSegment {
    pub fn text(s: impl Into<String>) -> Self {
        let mut data = BTreeMap::new();
        data.insert("text".to_string(), s.into());
        Self {
            kind: "text".to_string(),
            data,
        }
    }
}

/// Parses a CQ-encoded string into canonical [`MessageSegment`]s (unescaping entities).
pub fn parse_cq_string(raw: &str) -> Vec<MessageSegment> {
    let mut out = Vec::new();
    let bytes = raw.as_bytes();
    let mut i = 0usize;
    let mut text_start = 0usize;

    while i < bytes.len() {
        if raw[i..].starts_with("[CQ:") {
            if let Some(rel_end) = raw[i..].find(']') {
                let end = i + rel_end;
                let inner = &raw[i + 4..end];
                if !inner.is_empty() && !inner.contains('[') {
                    if i > text_start {
                        let t = cq_unescape(&raw[text_start..i]);
                        if !t.is_empty() {
                            out.push(MessageSegment::text(t));
                        }
                    }
                    let mut parts = inner.split(',');
                    let kind = parts.next().unwrap_or("").trim().to_string();
                    let mut data = BTreeMap::new();
                    for kv in parts {
                        if let Some((k, v)) = kv.split_once('=') {
                            data.insert(k.trim().to_string(), cq_unescape(v));
                        }
                    }
                    if !kind.is_empty() {
                        out.push(MessageSegment { kind, data });
                    }
                    i = end + 1;
                    text_start = i;
                    continue;
                }
            }
        }
        // Advance by one UTF-8 char safely
        let ch_len = raw[i..].chars().next().map(char::len_utf8).unwrap_or(1);
        i += ch_len;
    }

    if text_start < raw.len() {
        let t = cq_unescape(&raw[text_start..]);
        if !t.is_empty() {
            out.push(MessageSegment::text(t));
        }
    }
    out
}

fn parse_segment_object(obj: &Map<String, Value>) -> Option<MessageSegment> {
    let kind = obj.get("type").and_then(Value::as_str)?.trim().to_string();
    if kind.is_empty() {
        return None;
    }
    let mut data = BTreeMap::new();
    if let Some(d_obj) = obj.get("data").and_then(Value::as_object) {
        for (k, v) in d_obj {
            let s = match v {
                Value::String(s) => s.clone(),
                Value::Number(n) => n.to_string(),
                Value::Bool(b) => b.to_string(),
                _ => continue,
            };
            data.insert(k.clone(), s);
        }
    }
    Some(MessageSegment { kind, data })
}

/// Normalizes all 3 OneBot v11 `message` wire shapes:
/// - `String`: CQ-parsed and unescaped
/// - `Array`: array of segment objects (NOT unescaped)
/// - `Object`: single segment object (NOT unescaped)
pub fn normalize_message(
    raw_message: Option<&Value>,
    fallback_raw: Option<&str>,
) -> Vec<MessageSegment> {
    match raw_message {
        Some(Value::String(s)) => parse_cq_string(s),
        Some(Value::Array(arr)) => arr
            .iter()
            .filter_map(Value::as_object)
            .filter_map(parse_segment_object)
            .collect(),
        Some(Value::Object(obj)) => parse_segment_object(obj).into_iter().collect(),
        _ => fallback_raw.map(parse_cq_string).unwrap_or_default(),
    }
}

/// Converts normalized segments into safe plain text for LLM consumption (never fetches external
/// URLs for SSRF safety) and extracts mentioned QQ IDs (`@` segments).
pub fn segments_to_plain_text_and_mentions(
    segments: &[MessageSegment],
) -> (String, Vec<i64>, bool) {
    let mut out = String::new();
    let mut mentions = Vec::new();
    let mut mentions_all = false;

    for seg in segments {
        match seg.kind.as_str() {
            "text" => {
                if let Some(t) = seg.data.get("text") {
                    out.push_str(t);
                }
            }
            "at" => {
                if let Some(qq) = seg.data.get("qq") {
                    if qq.eq_ignore_ascii_case("all") {
                        mentions_all = true;
                    } else if let Ok(id) = qq.trim().parse::<i64>() {
                        if !mentions.contains(&id) {
                            mentions.push(id);
                        }
                    }
                }
            }
            "image" => out.push_str("[图片]"),
            "record" => out.push_str("[语音]"),
            "video" => out.push_str("[视频]"),
            "file" => out.push_str("[文件]"),
            "face" => out.push_str("[表情]"),
            "reply" => {}
            _ => {}
        }
    }
    (out.trim().to_string(), mentions, mentions_all)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ConversationTarget {
    Private { user_id: i64 },
    Group { group_id: i64 },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IncomingMessage {
    pub self_id: i64,
    pub message_id: i64,
    pub user_id: i64,
    pub target: ConversationTarget,
    pub sender_name: String,
    pub text: String,
    pub mentioned_ids: Vec<i64>,
    pub mentions_all: bool,
    pub source: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ApiRequest {
    pub action: String,
    #[serde(default)]
    pub params: Map<String, Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub echo: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ApiResponse {
    pub status: String,
    pub retcode: i64,
    #[serde(default)]
    pub data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub echo: Option<String>,
}

impl ApiResponse {
    pub fn ok(data: Value, echo: Option<String>) -> Self {
        Self {
            status: "ok".to_string(),
            retcode: 0,
            data,
            echo,
        }
    }

    pub fn failed(retcode: i64, message: &str, echo: Option<String>) -> Self {
        Self {
            status: "failed".to_string(),
            retcode,
            data: json!({ "message": message }),
            echo,
        }
    }
}

/// Distinguishes a OneBot API response from an event frame (`docs/onebot-architecture.md` §9):
/// has `echo` / `retcode` / `status` AND does NOT have `post_type`.
pub fn is_api_response(val: &Value) -> bool {
    let Some(obj) = val.as_object() else {
        return false;
    };
    if obj.contains_key("post_type") {
        return false;
    }
    obj.contains_key("echo") || obj.contains_key("retcode") || obj.contains_key("status")
}

fn parse_i64_flexible(val: Option<&Value>) -> Option<i64> {
    match val {
        Some(Value::Number(n)) => n.as_i64(),
        Some(Value::String(s)) => s.trim().parse::<i64>().ok(),
        _ => None,
    }
}

/// Defensively parses a OneBot v11 `post_type = "message"` event into an [`IncomingMessage`].
pub fn parse_incoming_message(
    payload: &Value,
    source: impl Into<String>,
) -> Option<IncomingMessage> {
    let obj = payload.as_object()?;
    if obj.get("post_type").and_then(Value::as_str) != Some("message") {
        return None;
    }
    let msg_type = obj.get("message_type").and_then(Value::as_str)?;
    let user_id = parse_i64_flexible(obj.get("user_id"))?;
    let self_id = parse_i64_flexible(obj.get("self_id")).unwrap_or(0);
    let message_id = parse_i64_flexible(obj.get("message_id")).unwrap_or(0);

    let target = match msg_type {
        "private" => ConversationTarget::Private { user_id },
        "group" => {
            let group_id = parse_i64_flexible(obj.get("group_id"))?;
            ConversationTarget::Group { group_id }
        }
        _ => return None,
    };

    let sender_name = obj
        .get("sender")
        .and_then(Value::as_object)
        .and_then(|s| {
            s.get("card")
                .and_then(Value::as_str)
                .filter(|v| !v.trim().is_empty())
                .or_else(|| s.get("nickname").and_then(Value::as_str))
        })
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("用户{user_id}"));

    let fallback_raw = obj.get("raw_message").and_then(Value::as_str);
    let segments = normalize_message(obj.get("message"), fallback_raw);
    let (text, mentioned_ids, mentions_all) = segments_to_plain_text_and_mentions(&segments);

    Some(IncomingMessage {
        self_id,
        message_id,
        user_id,
        target,
        sender_name,
        text,
        mentioned_ids,
        mentions_all,
        source: source.into(),
    })
}

/// Privacy-locked log summary: NEVER includes message body, raw_message, or tokens.
pub fn summarize_event(payload: &Value) -> String {
    let Some(obj) = payload.as_object() else {
        return "invalid_event".to_string();
    };
    let post_type = obj
        .get("post_type")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    if post_type == "message" {
        let mtype = obj
            .get("message_type")
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        let target_id = if mtype == "group" {
            parse_i64_flexible(obj.get("group_id")).unwrap_or(0)
        } else {
            parse_i64_flexible(obj.get("user_id")).unwrap_or(0)
        };
        let msg_id = parse_i64_flexible(obj.get("message_id")).unwrap_or(0);
        let len = obj
            .get("raw_message")
            .and_then(Value::as_str)
            .map(|s| s.chars().count())
            .unwrap_or(0);
        format!("message {mtype}:{target_id} len={len} id={msg_id}")
    } else {
        let sub = obj
            .get("meta_event_type")
            .or_else(|| obj.get("notice_type"))
            .or_else(|| obj.get("request_type"))
            .and_then(Value::as_str)
            .unwrap_or("-");
        format!("{post_type}:{sub}")
    }
}
