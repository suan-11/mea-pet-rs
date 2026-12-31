//! Segmented reply output protocol parser (full & arbitrary-chunk streaming).
//!
//! Supports BOTH `<MEAPET_SEGMENT>` / `<MEAPET_DONE />` (documented in `agent-link-v1.md`)
//! AND legacy `<MEA_PET_SEGMENT>` / `<MEA_PET_DONE />` (used by legacy Python prompts),
//! plus legacy `[mood]` + `<TTS>{...}</TTS>` and plain-text fallback.

use std::collections::HashMap;
use std::sync::OnceLock;

use meapet_protocol::ReplySegment;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Upper bound on raw streamed characters to protect memory against runaway backends.
pub const MAX_RAW_CHARS: usize = 4_000_000;
const BOUNDARY_WINDOW_BYTES: usize = 64;

fn re_segment_start() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)<MEA_?PET_SEGMENT\s*>").unwrap())
}

fn re_segment_close() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)</MEA_?PET_SEGMENT\s*>").unwrap())
}

fn re_segment_block() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?is)<MEA_?PET_SEGMENT\s*>(.*?)</MEA_?PET_SEGMENT\s*>").unwrap())
}

fn re_display_open() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)<DISPLAY\s*>").unwrap())
}

fn re_display_close() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)</DISPLAY\s*>").unwrap())
}

fn re_display_block() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?is)<DISPLAY\s*>(.*?)</DISPLAY\s*>").unwrap())
}

fn re_meta_block() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?is)<META\s*>(.*?)</META\s*>").unwrap())
}

fn re_done() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)<MEA_?PET_DONE\s*/\s*>").unwrap())
}

fn re_legacy_tts() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)<TTS>\s*(\{[^\r\n]*\})\s*</TTS>").unwrap())
}

fn re_legacy_mood() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^\s*\[([^\]\r\n]+)\]\s*").unwrap())
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProtocolIssue {
    pub code: String,
    pub segment_index: Option<usize>,
    pub fields: Vec<String>,
}

impl ProtocolIssue {
    fn new(code: &str, segment_index: Option<usize>, fields: Vec<String>) -> Self {
        Self {
            code: code.to_string(),
            segment_index,
            fields,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParseResult {
    pub segments: Vec<ReplySegment>,
    pub issues: Vec<ProtocolIssue>,
    pub done: bool,
    pub source_format: String,
}

impl ParseResult {
    /// Returns `true` when the output is severely missing required fields and needs repair.
    pub fn requires_repair(&self, tts_enabled: bool) -> bool {
        if self.segments.is_empty() {
            return true;
        }
        let mut missing_total = 0usize;
        for seg in &self.segments {
            for field in seg.missing_required_fields() {
                missing_total += 1;
                if field == "display_text" {
                    return true;
                }
                if tts_enabled && (field == "voice_text" || field == "voice_language") {
                    return true;
                }
            }
        }
        missing_total >= 2
    }
}

/// Incremental events emitted by [`MeaPetOutputStreamParser::feed`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StreamParseEvent {
    SegmentStarted { index: usize },
    SegmentTextDelta { index: usize, delta: String },
    SegmentCompleted { segment: ReplySegment },
    ProtocolCompleted,
}

fn looks_like_japanese(text: &str) -> bool {
    text.chars().any(|ch| {
        ('\u{3040}'..='\u{30ff}').contains(&ch) || ('\u{31f0}'..='\u{31ff}').contains(&ch)
    })
}

fn legacy_tts_style(raw_json: &str) -> String {
    let Ok(Value::Object(map)) = serde_json::from_str::<Value>(raw_json) else {
        return String::new();
    };
    let mut labels = Vec::new();
    for key in ["emotion", "pace", "energy", "volume"] {
        if let Some(val) = map.get(key).and_then(Value::as_str) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                labels.push(format!("{key}={trimmed}"));
            }
        }
    }
    if let Some(delivery) = map.get("delivery").and_then(Value::as_str) {
        let trimmed: String = delivery.trim().chars().take(60).collect();
        if !trimmed.is_empty() {
            labels.push(trimmed);
        }
    }
    labels.join("；")
}

fn segment_from_block(block: &str, index: usize) -> (ReplySegment, Vec<ProtocolIssue>) {
    let mut issues = Vec::new();
    let mut provided: Vec<&'static str> = Vec::new();

    let display = if let Some(cap) = re_display_block().captures(block) {
        provided.push("display_text");
        cap.get(1)
            .map(|m| m.as_str().trim())
            .unwrap_or("")
            .to_string()
    } else {
        issues.push(ProtocolIssue::new(
            "missing_display",
            Some(index),
            vec!["display_text".to_string()],
        ));
        String::new()
    };

    let mut metadata_map = serde_json::Map::new();
    if let Some(cap) = re_meta_block().captures(block) {
        let meta_raw = cap.get(1).map(|m| m.as_str().trim()).unwrap_or("");
        match serde_json::from_str::<Value>(meta_raw) {
            Ok(Value::Object(map)) => metadata_map = map,
            _ => issues.push(ProtocolIssue::new(
                "invalid_metadata",
                Some(index),
                Vec::new(),
            )),
        }
    } else {
        issues.push(ProtocolIssue::new(
            "missing_metadata",
            Some(index),
            Vec::new(),
        ));
    }

    for field in ["voice_text", "voice_language", "mood", "tts_style"] {
        if metadata_map.contains_key(field) {
            provided.push(field);
        }
    }

    let str_val = |k: &str, fallback: &str| -> String {
        metadata_map
            .get(k)
            .map(|v| match v {
                Value::String(s) => s.clone(),
                Value::Null => String::new(),
                other => other.to_string(),
            })
            .unwrap_or_else(|| fallback.to_string())
    };

    let segment = ReplySegment::with_provided_fields(
        display,
        str_val("voice_text", ""),
        str_val("voice_language", ""),
        str_val("mood", "neutral"),
        str_val("tts_style", ""),
        index,
        provided,
    );

    let missing = segment.missing_required_fields();
    if !missing.is_empty() {
        issues.push(ProtocolIssue::new(
            "missing_required_fields",
            Some(index),
            missing.into_iter().map(String::from).collect(),
        ));
    }
    (segment, issues)
}

fn parse_meapet(source: &str) -> ParseResult {
    let mut segments = Vec::new();
    let mut issues = Vec::new();
    for (index, cap) in re_segment_block().captures_iter(source).enumerate() {
        let block = cap.get(1).map(|m| m.as_str()).unwrap_or("");
        let (seg, seg_issues) = segment_from_block(block, index);
        segments.push(seg);
        issues.extend(seg_issues);
    }
    let done = re_done().is_match(source);
    if !done {
        issues.push(ProtocolIssue::new("missing_done", None, Vec::new()));
    }
    if segments.is_empty() {
        issues.push(ProtocolIssue::new("missing_segment", None, Vec::new()));
    }
    ParseResult {
        segments,
        issues,
        done,
        source_format: "meapet".to_string(),
    }
}

fn parse_legacy(mut source: &str) -> ParseResult {
    let mut provided = vec!["mood"];
    let mut mood = "neutral".to_string();
    if let Some(cap) = re_legacy_mood().captures(source) {
        let m = cap
            .get(1)
            .map(|m| m.as_str().trim().to_ascii_lowercase())
            .unwrap_or_default();
        if !m.is_empty() {
            mood = m;
        }
        source = &source[cap.get(0).unwrap().end()..];
    }

    let mut tts_style = String::new();
    let owned_without_tts;
    let body = if let Some(cap) = re_legacy_tts().captures(source) {
        provided.push("tts_style");
        tts_style = legacy_tts_style(cap.get(1).map(|m| m.as_str()).unwrap_or(""));
        owned_without_tts = re_legacy_tts().replace_all(source, "").into_owned();
        owned_without_tts.as_str()
    } else {
        source
    };

    let lines: Vec<&str> = body
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let display = lines.first().copied().unwrap_or("").to_string();
    if !display.is_empty() {
        provided.push("display_text");
    }

    let mut voice = String::new();
    let mut language = String::new();
    if lines.len() > 1 && looks_like_japanese(lines[1]) {
        voice = lines[1].to_string();
        language = "ja".to_string();
        provided.push("voice_text");
        provided.push("voice_language");
    } else if !display.is_empty() && looks_like_japanese(&display) {
        voice = display.clone();
        language = "ja".to_string();
        provided.push("voice_text");
        provided.push("voice_language");
    }

    let segment =
        ReplySegment::with_provided_fields(display, voice, language, mood, tts_style, 0, provided);
    let mut issues = Vec::new();
    let missing = segment.missing_required_fields();
    if !missing.is_empty() {
        issues.push(ProtocolIssue::new(
            "missing_required_fields",
            Some(0),
            missing.into_iter().map(String::from).collect(),
        ));
    }
    ParseResult {
        segments: vec![segment],
        issues,
        done: true,
        source_format: "legacy".to_string(),
    }
}

fn parse_plain(source: &str) -> ParseResult {
    let display = source.trim();
    if display.is_empty() {
        return ParseResult {
            segments: Vec::new(),
            issues: vec![ProtocolIssue::new("empty_output", None, Vec::new())],
            done: true,
            source_format: "plain".to_string(),
        };
    }
    let segment =
        ReplySegment::with_provided_fields(display, "", "", "neutral", "", 0, ["display_text"]);
    let missing = segment
        .missing_required_fields()
        .into_iter()
        .map(String::from)
        .collect();
    ParseResult {
        segments: vec![segment],
        issues: vec![
            ProtocolIssue::new("missing_metadata", Some(0), Vec::new()),
            ProtocolIssue::new("missing_required_fields", Some(0), missing),
        ],
        done: true,
        source_format: "plain".to_string(),
    }
}

/// Parses a complete reply output tolerantly while retaining protocol validation issues.
pub fn parse_reply_output(source: &str) -> ParseResult {
    let trimmed = source.trim();
    if re_segment_start().is_match(trimmed) {
        return parse_meapet(trimmed);
    }
    if re_legacy_tts().is_match(trimmed)
        || (re_legacy_mood().is_match(trimmed) && trimmed.contains('\n'))
    {
        return parse_legacy(trimmed);
    }
    parse_plain(trimmed)
}

/// Strips any trailing suffix that could be a partial prefix of `close_tag` (e.g. `</DIS`),
/// ensuring zero partial XML tags leak into streaming bubbles.
fn without_partial_close_tag<'a>(text: &'a str, close_tag: &str) -> &'a str {
    let Some(start) = text.rfind('<') else {
        return text;
    };
    let suffix = &text[start..];
    if close_tag
        .to_ascii_lowercase()
        .starts_with(&suffix.to_ascii_lowercase())
    {
        &text[..start]
    } else {
        text
    }
}

/// Streaming incremental parser that tolerates arbitrary UTF-8 chunk boundaries.
#[derive(Debug, Default)]
pub struct MeaPetOutputStreamParser {
    raw: String,
    raw_chars: usize,
    started_count: usize,
    plain_bytes: usize,
    completed_count: usize,
    display_byte_lens: HashMap<usize, usize>,
    done_emitted: bool,
    closed: bool,
    starts: Vec<(usize, usize)>,
    last_scan_byte: usize,
    last_close_count: usize,
    overflowed: bool,
}

impl MeaPetOutputStreamParser {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn overflowed(&self) -> bool {
        self.overflowed
    }

    pub fn raw_text(&self) -> &str {
        &self.raw
    }

    /// Feeds the next text chunk and emits incremental [`StreamParseEvent`]s.
    pub fn feed(&mut self, chunk: &str) -> Result<Vec<StreamParseEvent>, String> {
        if self.closed {
            return Err("output parser is already closed".to_string());
        }
        if chunk.is_empty() || self.overflowed {
            return Ok(Vec::new());
        }

        let remaining = MAX_RAW_CHARS.saturating_sub(self.raw_chars);
        if remaining == 0 {
            self.overflowed = true;
            return Ok(Vec::new());
        }

        let chunk_chars = chunk.chars().count();
        if chunk_chars > remaining {
            let truncated: String = chunk.chars().take(remaining).collect();
            self.raw.push_str(&truncated);
            self.raw_chars += remaining;
            self.overflowed = true;
        } else {
            self.raw.push_str(chunk);
            self.raw_chars += chunk_chars;
        }

        let mut events = Vec::new();

        // Incremental scan for <MEAPET_SEGMENT> / <MEA_PET_SEGMENT> across chunk boundaries
        let mut scan_from = self.last_scan_byte.saturating_sub(BOUNDARY_WINDOW_BYTES);
        while scan_from > 0 && !self.raw.is_char_boundary(scan_from) {
            scan_from -= 1;
        }
        for m in re_segment_start().find_iter(&self.raw[scan_from..]) {
            let abs_start = scan_from + m.start();
            let abs_end = scan_from + m.end();
            if self
                .starts
                .last()
                .map(|&(_, prev_end)| abs_end > prev_end)
                .unwrap_or(true)
            {
                self.starts.push((abs_start, abs_end));
            }
        }
        self.last_scan_byte = self.raw.len();

        // A provider may answer in ordinary text instead of the structured
        // format. Preview only visible prose; never stream a partial protocol,
        // legacy mood/TTS header, tool payload, or metadata after a tag.
        if self.starts.is_empty() {
            let raw = self.raw.trim_start();
            let visible = raw.split('<').next().unwrap_or_default();
            if !raw.starts_with(['[', '{']) && visible.len() > self.plain_bytes {
                if self.plain_bytes == 0 {
                    events.push(StreamParseEvent::SegmentStarted { index: 0 });
                }
                events.push(StreamParseEvent::SegmentTextDelta {
                    index: 0,
                    delta: visible[self.plain_bytes..].to_owned(),
                });
                self.plain_bytes = visible.len();
            }
        }

        while self.started_count < self.starts.len() {
            events.push(StreamParseEvent::SegmentStarted {
                index: self.started_count,
            });
            self.started_count += 1;
        }

        // Emit display deltas without leaking partial </DISPLAY> tags
        for (index, &(_, end_pos)) in self.starts.iter().enumerate() {
            let next_start = self
                .starts
                .get(index + 1)
                .map(|&(s, _)| s)
                .unwrap_or(self.raw.len());
            let body = &self.raw[end_pos..next_start];
            let Some(open_m) = re_display_open().find(body) else {
                continue;
            };
            let after_open = &body[open_m.end()..];
            let visible = if let Some(close_m) = re_display_close().find(after_open) {
                &after_open[..close_m.start()]
            } else {
                without_partial_close_tag(after_open, "</DISPLAY>")
            };
            let prev = self.display_byte_lens.get(&index).copied().unwrap_or(0);
            if visible.len() > prev {
                events.push(StreamParseEvent::SegmentTextDelta {
                    index,
                    delta: visible[prev..].to_string(),
                });
                self.display_byte_lens.insert(index, visible.len());
            }
        }

        // Emit completed segments
        let close_count = re_segment_close().find_iter(&self.raw).count();
        if close_count > self.last_close_count {
            self.last_close_count = close_count;
            let blocks: Vec<_> = re_segment_block().captures_iter(&self.raw).collect();
            while self.completed_count < blocks.len() {
                let idx = self.completed_count;
                let block = blocks[idx].get(1).map(|m| m.as_str()).unwrap_or("");
                let (segment, _issues) = segment_from_block(block, idx);
                events.push(StreamParseEvent::SegmentCompleted { segment });
                self.completed_count += 1;
            }
        }

        if !self.done_emitted && re_done().is_match(&self.raw) {
            events.push(StreamParseEvent::ProtocolCompleted);
            self.done_emitted = true;
        }

        Ok(events)
    }

    /// Finalizes parsing and returns the complete [`ParseResult`].
    pub fn close(&mut self, tts_enabled: bool) -> ParseResult {
        self.closed = true;
        let result = parse_reply_output(&self.raw);
        let _ = result.requires_repair(tts_enabled);
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn streams_both_meapet_and_legacy_tags_without_partial_tag_leaks() {
        let wire = concat!(
            "<MEAPET_SEGMENT><DISPLAY>你好，世界！</DISPLAY>",
            "<META>{\"voice_text\":\"你好，世界！\",\"voice_language\":\"zh_cn\",\"mood\":\"Happy\",\"tts_style\":\"\"}</META>",
            "</MEAPET_SEGMENT>",
            "<MEA_PET_SEGMENT><DISPLAY>第二段来啦</DISPLAY>",
            "<META>{\"voice_text\":\"第二段来啦\",\"voice_language\":\"jp\",\"mood\":\"curious\",\"tts_style\":\"轻声\"}</META>",
            "</MEA_PET_SEGMENT><MEAPET_DONE />"
        );

        // Feed 1 char at a time to stress arbitrary UTF-8 chunk boundaries
        let mut parser = MeaPetOutputStreamParser::new();
        let mut deltas = HashMap::<usize, String>::new();
        let mut completed = Vec::new();
        let mut saw_done = false;

        for ch in wire.chars() {
            let s = ch.to_string();
            for ev in parser.feed(&s).unwrap() {
                match ev {
                    StreamParseEvent::SegmentTextDelta { index, delta } => {
                        assert!(!delta.contains('<'), "partial tag leaked: {delta:?}");
                        deltas.entry(index).or_default().push_str(&delta);
                    }
                    StreamParseEvent::SegmentCompleted { segment } => completed.push(segment),
                    StreamParseEvent::ProtocolCompleted => saw_done = true,
                    StreamParseEvent::SegmentStarted { .. } => {}
                }
            }
        }

        assert!(saw_done);
        assert_eq!(deltas.get(&0).map(String::as_str), Some("你好，世界！"));
        assert_eq!(deltas.get(&1).map(String::as_str), Some("第二段来啦"));
        assert_eq!(completed.len(), 2);
        assert_eq!(completed[0].voice_language, "zh-CN");
        assert_eq!(completed[0].mood, "happy");
        assert!(completed[0].missing_required_fields().is_empty());
        assert_eq!(completed[1].voice_language, "ja");
        assert_eq!(completed[1].tts_style, "轻声");

        let final_res = parser.close(true);
        assert!(final_res.done);
        assert!(!final_res.requires_repair(true));
        assert_eq!(final_res.segments.len(), 2);
    }

    #[test]
    fn plain_text_streams_before_closing_without_metadata() {
        let mut parser = MeaPetOutputStreamParser::new();
        let mut text = String::new();
        for (piece, visible) in [
            ("  慢", "慢"),
            ("慢说", "慢慢说"),
            ("<TT", "慢慢说"),
            ("S>{}</TTS>", "慢慢说"),
        ] {
            for event in parser.feed(piece).unwrap() {
                if let StreamParseEvent::SegmentTextDelta { index: 0, delta } = event {
                    text.push_str(&delta);
                }
            }
            assert_eq!(text, visible);
        }
    }

    #[test]
    fn plain_text_fallback_parses_display_and_flags_repair_when_tts_enabled() {
        let res = parse_reply_output("这是一段纯文本回复");
        assert_eq!(res.source_format, "plain");
        assert_eq!(res.segments.len(), 1);
        assert_eq!(res.segments[0].display_text, "这是一段纯文本回复");
        assert!(res.requires_repair(true));
    }
}
