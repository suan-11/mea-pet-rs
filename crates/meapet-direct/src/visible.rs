//! A few OpenAI-compatible backends put private reasoning in the content
//! field. Keep split opening/closing tags private across SSE frame boundaries.
//! Real protocol tags such as <DISPLAY> must still reach the reply parser.
use super::DirectStreamEvent;

#[derive(Default)]
pub(super) struct Visible {
    partial: String,
    until: Option<&'static str>,
}

impl Visible {
    pub(super) fn event(&mut self, event: DirectStreamEvent) -> Option<DirectStreamEvent> {
        match event {
            DirectStreamEvent::TextDelta(s) => {
                let visible = self.push(&s);
                (!visible.is_empty()).then_some(DirectStreamEvent::TextDelta(visible))
            }
            other => Some(other),
        }
    }

    pub(super) fn push(&mut self, s: &str) -> String {
        const TAGS: &[(&str, &str)] = &[
            ("<think>", "</think>"),
            ("<thinking>", "</thinking>"),
            ("<analysis>", "</analysis>"),
            ("<reasoning>", "</reasoning>"),
            ("<tool_call>", "</tool_call>"),
            ("<function_call>", "</function_call>"),
            ("<tool_calls>", "</tool_calls>"),
        ];
        self.partial.push_str(s);
        let mut output = String::new();
        let mut pending = self.partial.as_str();
        while !pending.is_empty() {
            let (before, next) = pending.split_at(pending.find('<').unwrap_or(pending.len()));
            if self.until.is_none() {
                output.push_str(before);
            }
            if next.is_empty() {
                pending = next;
                break;
            }
            let head = next
                .get(..next.len().min(24))
                .unwrap_or_else(|| {
                    let n = next
                        .char_indices()
                        .nth(24)
                        .map(|(i, _)| i)
                        .unwrap_or(next.len());
                    &next[..n]
                })
                .to_ascii_lowercase();
            if let Some(end) = self.until {
                if head.starts_with(end) {
                    self.until = None;
                    pending = &next[end.len()..];
                    continue;
                }
                if end.starts_with(&head) {
                    pending = next;
                    break;
                }
            } else if let Some(&(open, close)) =
                TAGS.iter().find(|(open, _)| head.starts_with(open))
            {
                self.until = Some(close);
                pending = &next[open.len()..];
                continue;
            } else if TAGS.iter().any(|(open, _)| open.starts_with(&head)) {
                pending = next;
                break;
            } else {
                output.push('<');
            }
            pending = &next[1..];
        }
        self.partial = pending.to_owned();
        output
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn private_markup_can_split_at_every_char() {
        let s = "<think>内部思考</think><DISPLAY>一<tool_call>参数</tool_call>二</DISPLAY>，3 < 5";
        let mut f = Visible::default();
        let shown: String = s.chars().map(|c| f.push(&c.to_string())).collect();
        assert_eq!(shown, "<DISPLAY>一二</DISPLAY>，3 < 5");
        assert!(f.push("<analysis>unfinished").is_empty());
    }
}
