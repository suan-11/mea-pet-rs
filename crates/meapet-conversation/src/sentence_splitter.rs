//! Pure sentence-level streaming splitter matching legacy `meapet/tts/sentence_splitter.py`.
//!
//! Splits on Chinese/ASCII sentence boundaries (`。！？…；!?\n;`), deliberately NOT splitting
//! on ASCII decimal `.` or commas, coalesces consecutive boundaries, and merges fragments
//! shorter than `min_chars` into the next sentence.

pub const DEFAULT_MIN_CHARS: usize = 6;

pub fn is_sentence_boundary(ch: char) -> bool {
    matches!(ch, '。' | '！' | '？' | '…' | '；' | '!' | '?' | ';' | '\n')
}

/// Select a prefix of confirmed speech without discarding the punctuation
/// that controls GPT-SoVITS prosody. Preserve repeated clauses and merge
/// a short greeting into the sentence following it.
pub(crate) fn first_utterance(text: &str) -> &str {
    let mut spoken = 0;
    let mut after_stop = false;
    for (i, c) in text.char_indices() {
        if is_sentence_boundary(c) {
            after_stop = spoken >= DEFAULT_MIN_CHARS;
        } else if !c.is_whitespace() && !"\u{201d}\u{2019}」』\"".contains(c) {
            if after_stop {
                return &text[..i];
            }
            spoken += usize::from(c.is_alphanumeric());
        }
    }
    text
}

/// Incremental sentence buffer for low-latency sentence-level TTS streaming.
#[derive(Clone, Debug)]
pub struct SentenceBuffer {
    min_chars: usize,
    pending: String,
}

impl Default for SentenceBuffer {
    fn default() -> Self {
        Self::new(DEFAULT_MIN_CHARS)
    }
}

impl SentenceBuffer {
    pub fn new(min_chars: usize) -> Self {
        Self {
            min_chars: min_chars.max(1),
            pending: String::new(),
        }
    }

    /// Appends `delta` and returns any complete sentences that meet `min_chars`.
    pub fn feed(&mut self, delta: &str) -> Vec<String> {
        self.pending.push_str(delta);
        let mut out = Vec::new();
        let mut search_from = 0usize;

        loop {
            let mut cut_byte: Option<usize> = None;
            for (offset, ch) in self.pending[search_from..].char_indices() {
                if is_sentence_boundary(ch) {
                    cut_byte = Some(search_from + offset);
                    break;
                }
            }
            let Some(cut) = cut_byte else {
                break;
            };

            let mut end = cut;
            for (offset, ch) in self.pending[cut..].char_indices() {
                if is_sentence_boundary(ch) {
                    end = cut + offset + ch.len_utf8();
                } else {
                    break;
                }
            }

            let candidate = self.pending[..cut].trim();
            if candidate.chars().count() < self.min_chars {
                search_from = end;
                continue;
            }
            out.push(candidate.to_string());
            self.pending.drain(..end);
            search_from = 0;
        }
        out
    }

    /// Flushes any remaining tail text at end-of-segment.
    pub fn flush(&mut self) -> String {
        let tail = self.pending.trim().to_string();
        self.pending.clear();
        tail
    }
}

/// Normalizes text for comparing streamed sentence text against final `voice_text`.
pub fn normalize_for_voice_match(text: &str) -> String {
    text.chars()
        .filter(|ch| !ch.is_whitespace() && !is_sentence_boundary(*ch))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verified_utterances_keep_punctuation_decimals_and_intended_repeats() {
        let text = "你好！今天气温是 23.5 度。快看，快看，窗外下雪了？！";
        let head = first_utterance(text);
        assert_eq!(head, "你好！今天气温是 23.5 度。");
        assert_eq!(
            first_utterance(&text[head.len()..]),
            "快看，快看，窗外下雪了？！"
        );
        assert_eq!(
            first_utterance("快看，快看，下雪啦！  \u{201d}明天见。"),
            "快看，快看，下雪啦！  \u{201d}"
        );
        assert_eq!(first_utterance("等等，我在这里。"), "等等，我在这里。");
    }

    #[test]
    fn splits_chinese_sentences_preserves_decimals_and_merges_short_fragments() {
        let mut buf = SentenceBuffer::default();
        // Short fragment "好。" (<6 chars) merges with the following sentence.
        assert!(buf.feed("好。").is_empty());
        let got = buf.feed("圆周率大约是3.14159呢！下一句还没说完");
        assert_eq!(got, vec!["好。圆周率大约是3.14159呢"]);
        assert_eq!(buf.flush(), "下一句还没说完");
    }

    #[test]
    fn coalesces_repeated_punctuation_and_newlines() {
        let mut buf = SentenceBuffer::new(3);
        let got = buf.feed("真的吗……！？\n\n太棒啦！");
        assert_eq!(got, vec!["真的吗", "太棒啦"]);
        assert_eq!(buf.flush(), "");
    }
}
