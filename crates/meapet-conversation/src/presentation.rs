//! Headless presentation state machine converting turn/parser/TTS events into immutable UI & audio actions.
//!
//! Direct Rust port of `meapet/agent/presentation.py` implementing `docs/backend-and-control.md` §5:
//! - TTS off: `BeginBubble` → `UpdateBubble` → `FinalizeBubble` → `FinishTurn`
//! - TTS on: `SegmentCompleted` → `SubmitTTS` → `tts_ready` → `FinalizeBubble` + `PlayAudio`
//!   with `duration_ms = max(min_bubble_ms, audio_duration_ms + 500)` → `audio_finished` → next segment
//! - TTS failure / skip immediately falls back to text-only bubble without blocking subsequent segments!

use std::collections::{HashMap, HashSet};

use meapet_audio::bubble_duration_ms;
use meapet_protocol::{ErrorCategory, ReplySegment};

use crate::parser::{ParseResult, StreamParseEvent};
use crate::sentence_splitter::first_utterance;

/// Input events consumed by [`TurnPresentation`].
#[derive(Clone, Debug)]
pub enum PresentationInput {
    ToolStatus {
        state: String,
        safe_text: String,
    },
    Stream(StreamParseEvent),
    FormatRepairRequired {
        result: ParseResult,
    },
    TurnCompleted {
        turn_id: String,
        result: ParseResult,
    },
    TurnFailed {
        turn_id: String,
        category: ErrorCategory,
        safe_message: String,
    },
    TurnCancelled {
        turn_id: String,
    },
}

/// Immutable actions emitted by [`TurnPresentation`] for the runtime / UI / audio layers to execute.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PresentationAction {
    BeginBubble {
        index: usize,
    },
    UpdateBubble {
        index: usize,
        text: String,
    },
    FinalizeBubble {
        segment: ReplySegment,
        duration_ms: u64,
        has_audio: bool,
        bubble_index: Option<usize>,
    },
    CancelTts {
        indices: Vec<usize>,
    },
    SetMood {
        mood: String,
    },
    SubmitTts {
        segment: ReplySegment,
    },
    PlayAudio {
        index: usize,
        duration_ms: u64,
    },
    ShowStatus {
        state: String,
        safe_text: String,
    },
    RequestFormatRepair {
        result: ParseResult,
    },
    FinishTurn {
        turn_id: String,
    },
    FailTurn {
        turn_id: String,
        category: ErrorCategory,
        safe_message: String,
    },
    CancelTurn {
        turn_id: String,
    },
}

/// Maintains strict presentation ordering for one conversation turn.
pub struct TurnPresentation {
    tts_enabled: bool,
    sentence_streaming: bool,
    reply_min_duration_ms: u64,
    supported_moods: HashSet<String>,

    texts: HashMap<usize, String>,
    begun: HashSet<usize>,
    segments: HashMap<usize, ReplySegment>,
    /// `index -> (has_audio, audio_duration_ms)`
    tts_results: HashMap<usize, (bool, u64)>,
    next_present_index: usize,
    playing_index: Option<usize>,
    turn_id: String,
    expected_segments: Option<usize>,
    finished: bool,

    // Start of the next confirmed utterance in each segment's voice_text.
    // The original segment stays intact for the single final bubble.
    sentence_cursor: HashMap<usize, usize>,
}

impl TurnPresentation {
    pub fn new(
        tts_enabled: bool,
        reply_min_duration_ms: u64,
        supported_moods: &[String],
        sentence_streaming: bool,
    ) -> Self {
        let moods = supported_moods
            .iter()
            .map(|m| m.trim().to_ascii_lowercase())
            .filter(|m| !m.is_empty())
            .collect();
        Self {
            tts_enabled,
            sentence_streaming: sentence_streaming && tts_enabled,
            reply_min_duration_ms,
            supported_moods: moods,
            texts: HashMap::new(),
            begun: HashSet::new(),
            segments: HashMap::new(),
            tts_results: HashMap::new(),
            next_present_index: 0,
            playing_index: None,
            turn_id: String::new(),
            expected_segments: None,
            finished: false,
            sentence_cursor: HashMap::new(),
        }
    }

    pub fn is_finished(&self) -> bool {
        self.finished
    }

    /// Consumes a parser/backend event and returns ordered [`PresentationAction`]s.
    pub fn consume(&mut self, input: PresentationInput) -> Vec<PresentationAction> {
        if self.finished {
            return Vec::new();
        }
        match input {
            PresentationInput::ToolStatus { state, safe_text } => {
                vec![PresentationAction::ShowStatus { state, safe_text }]
            }
            PresentationInput::Stream(StreamParseEvent::SegmentStarted { index }) => {
                self.begun.insert(index);
                self.texts.entry(index).or_default();
                if self.tts_enabled {
                    Vec::new()
                } else {
                    vec![PresentationAction::BeginBubble { index }]
                }
            }
            PresentationInput::Stream(StreamParseEvent::SegmentTextDelta { index, delta }) => {
                // Text can be read while the model is still writing. Audio
                // remains gated on a completed segment and its VOICE metadata.
                let entry = self.texts.entry(index).or_default();
                entry.push_str(&delta);
                let current = entry.clone();
                let mut actions = Vec::new();
                if self.begun.insert(index) {
                    actions.push(PresentationAction::BeginBubble { index });
                }
                actions.push(PresentationAction::UpdateBubble {
                    index,
                    text: current,
                });
                actions
            }
            PresentationInput::Stream(StreamParseEvent::SegmentCompleted { mut segment }) => {
                if !self.supported_moods.is_empty() && !self.supported_moods.contains(&segment.mood)
                {
                    segment = segment.with_mood("neutral");
                }
                let seg_idx = segment.index;
                self.texts.insert(seg_idx, segment.display_text.clone());
                if !self.tts_enabled {
                    self.segments.insert(seg_idx, segment.clone());
                    return vec![PresentationAction::FinalizeBubble {
                        segment,
                        duration_ms: self.reply_min_duration_ms,
                        has_audio: false,
                        bubble_index: None,
                    }];
                }
                let missing = segment.missing_required_fields();
                self.segments.insert(seg_idx, segment);
                if missing.contains(&"voice_text") || missing.contains(&"voice_language") {
                    self.tts_results.insert(seg_idx, (false, 0));
                    return self.drain_ready();
                }
                vec![self.submit_utterance(seg_idx)]
            }
            PresentationInput::Stream(StreamParseEvent::ProtocolCompleted) => Vec::new(),
            PresentationInput::FormatRepairRequired { result } => {
                vec![PresentationAction::RequestFormatRepair { result }]
            }
            PresentationInput::TurnCompleted { turn_id, result } => {
                self.turn_id = turn_id;
                self.expected_segments = Some(result.segments.len());
                if !self.tts_enabled {
                    return self.finish_if_ready(true);
                }
                self.finish_if_ready(false)
            }
            PresentationInput::TurnFailed {
                turn_id,
                category,
                safe_message,
            } => {
                self.finished = true;
                vec![PresentationAction::FailTurn {
                    turn_id,
                    category,
                    safe_message,
                }]
            }
            PresentationInput::TurnCancelled { turn_id } => {
                self.finished = true;
                vec![PresentationAction::CancelTurn { turn_id }]
            }
        }
    }

    /// Notifies the state machine that TTS synthesis finished for `index`.
    /// Passing `has_audio = false` (or `audio_duration_ms = 0`) triggers immediate text-only fallback!
    pub fn tts_ready(
        &mut self,
        index: usize,
        has_audio: bool,
        audio_duration_ms: u64,
    ) -> Vec<PresentationAction> {
        if self.finished || !self.segments.contains_key(&index) {
            return Vec::new();
        }
        self.tts_results.insert(
            index,
            (has_audio && audio_duration_ms > 0, audio_duration_ms),
        );
        self.drain_ready()
    }

    /// Notifies the state machine that audio playback finished for `index`.
    pub fn audio_finished(&mut self, index: usize) -> Vec<PresentationAction> {
        if self.finished || self.playing_index != Some(index) {
            return Vec::new();
        }
        self.playing_index = None;
        if self.sentence_cursor.contains_key(&index) {
            return vec![self.submit_utterance(index)];
        }
        self.next_present_index = index + 1;
        self.drain_ready()
    }

    fn drain_ready(&mut self) -> Vec<PresentationAction> {
        let mut actions = Vec::new();
        while self.playing_index.is_none() {
            let idx = self.next_present_index;
            if !self.tts_results.contains_key(&idx) || !self.segments.contains_key(&idx) {
                break;
            }
            let (has_audio, audio_ms) = self.tts_results.remove(&idx).unwrap();
            let segment = self.segments.get(&idx).unwrap().clone();
            let duration_ms = if has_audio && audio_ms > 0 {
                bubble_duration_ms(audio_ms, self.reply_min_duration_ms)
            } else {
                self.reply_min_duration_ms
            };
            if has_audio && self.sentence_cursor.contains_key(&idx) {
                actions.push(PresentationAction::SetMood { mood: segment.mood });
                actions.push(PresentationAction::UpdateBubble {
                    index: idx,
                    text: segment.display_text,
                });
            } else {
                self.sentence_cursor.remove(&idx);
                actions.push(PresentationAction::FinalizeBubble {
                    segment,
                    duration_ms,
                    has_audio,
                    bubble_index: self.sentence_streaming.then_some(idx),
                });
            }
            if has_audio {
                self.playing_index = Some(idx);
                actions.push(PresentationAction::PlayAudio {
                    index: idx,
                    duration_ms: audio_ms,
                });
                break;
            }
            self.next_present_index += 1;
        }
        actions.extend(self.finish_if_ready(false));
        actions
    }

    fn finish_if_ready(&mut self, force: bool) -> Vec<PresentationAction> {
        if self.finished || self.turn_id.is_empty() {
            return Vec::new();
        }
        if !force {
            let Some(expected) = self.expected_segments else {
                return Vec::new();
            };
            if self.playing_index.is_some() {
                return Vec::new();
            }
            if self.next_present_index < expected {
                return Vec::new();
            }
        }
        self.finished = true;
        vec![PresentationAction::FinishTurn {
            turn_id: self.turn_id.clone(),
        }]
    }
    fn submit_utterance(&mut self, index: usize) -> PresentationAction {
        let mut segment = self.segments[&index].clone();
        if self.sentence_streaming {
            let start = self.sentence_cursor.remove(&index).unwrap_or_default();
            let remaining = &segment.voice_text[start..];
            let phrase = first_utterance(remaining);
            if phrase.len() < remaining.len() {
                self.sentence_cursor.insert(index, start + phrase.len());
            }
            segment.voice_text = phrase.trim().to_owned();
        }
        PresentationAction::SubmitTts { segment }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sentence_audio_uses_confirmed_words_once_and_keeps_the_parent_bubble() {
        let mut p = TurnPresentation::new(true, 3000, &[], true);
        let display = "你好呀，这是语音试听测试。屏幕上还有一行说明。";
        let tts = "你好呀，这是语音试听测试。快看，快看，窗外下雪了！";
        let seg = ReplySegment::new(display, tts, "zh-CN", "shy", "轻声", 0);
        let mut prefix = String::new();
        for part in ["你好呀，这是语音试听测试。", "屏幕上还有一行说明。"] {
            prefix.push_str(part);
            let actions = p.consume(PresentationInput::Stream(
                StreamParseEvent::SegmentTextDelta {
                    index: 0,
                    delta: part.to_owned(),
                },
            ));
            assert!(actions.iter().any(
                |a| matches!(a, PresentationAction::UpdateBubble{index:0,text} if text==&prefix)
            ));
            assert!(!actions.iter().any(|a| matches!(
                a,
                PresentationAction::SubmitTts { .. } | PresentationAction::PlayAudio { .. }
            )));
        }
        let first = p.consume(PresentationInput::Stream(
            StreamParseEvent::SegmentCompleted {
                segment: seg.clone(),
            },
        ));
        let spoken = |requests: &[PresentationAction]| {
            let [PresentationAction::SubmitTts { segment }] = requests else {
                panic!("{requests:?}")
            };
            assert_eq!(segment.voice_language, seg.voice_language);
            assert_eq!(segment.mood, seg.mood);
            assert_eq!(segment.tts_style, seg.tts_style);
            segment.voice_text.clone()
        };
        assert_eq!(spoken(&first), "你好呀，这是语音试听测试。");
        let part = p.tts_ready(0, true, 2840);
        assert!(part
            .iter()
            .any(|a| matches!(a, PresentationAction::PlayAudio { index: 0, .. })));
        assert!(!part
            .iter()
            .any(|a| matches!(a, PresentationAction::FinalizeBubble { .. })));
        assert!(p
            .consume(PresentationInput::TurnCompleted {
                turn_id: "stream".into(),
                result: ParseResult {
                    segments: vec![seg.clone()],
                    issues: vec![],
                    done: true,
                    source_format: "meapet".into()
                },
            })
            .is_empty());
        let next = p.audio_finished(0);
        assert_eq!(spoken(&next), "快看，快看，窗外下雪了！");
        let last = p.tts_ready(0, true, 3440);
        assert!(matches!(last.as_slice(), [
            PresentationAction::FinalizeBubble {segment, has_audio:true, duration_ms:3940, ..},
            PresentationAction::PlayAudio {index:0,..}
        ] if segment == &seg));
        assert!(matches!(
            p.audio_finished(0).as_slice(),
            [PresentationAction::FinishTurn { .. }]
        ));
        assert!(p.audio_finished(0).is_empty());
    }

    #[test]
    fn sentence_failure_stops_the_segment_and_keeps_the_next_one() {
        let mut p = TurnPresentation::new(true, 3000, &[], true);
        let input = |i| {
            PresentationInput::Stream(StreamParseEvent::SegmentCompleted {
                segment: ReplySegment::new(
                    "完整的文字。",
                    "这一段要读两句。还有第二句。",
                    "zh-CN",
                    "happy",
                    "",
                    i,
                ),
            })
        };
        assert!(matches!(
            p.consume(input(0)).as_slice(),
            [PresentationAction::SubmitTts { .. }]
        ));
        let fallback = p.tts_ready(0, false, 0);
        assert!(
            matches!(fallback.as_slice(), [PresentationAction::FinalizeBubble {segment,has_audio:false,..}] if segment.display_text=="完整的文字。")
        );
        assert!(p.audio_finished(0).is_empty());
        assert!(
            matches!(p.consume(input(1)).as_slice(), [PresentationAction::SubmitTts{segment}] if segment.index==1)
        );
        assert!(p
            .tts_ready(1, true, 1000)
            .iter()
            .any(|a| matches!(a, PresentationAction::PlayAudio { index: 1, .. })));
    }

    #[test]
    fn tts_off_streams_bubbles_and_normalizes_unknown_mood() {
        let mut p = TurnPresentation::new(
            false,
            3000,
            &["neutral".to_string(), "happy".to_string()],
            false,
        );
        assert_eq!(
            p.consume(PresentationInput::Stream(
                StreamParseEvent::SegmentStarted { index: 0 }
            )),
            vec![PresentationAction::BeginBubble { index: 0 }]
        );
        assert_eq!(
            p.consume(PresentationInput::Stream(
                StreamParseEvent::SegmentTextDelta {
                    index: 0,
                    delta: "你好".to_string()
                }
            )),
            vec![PresentationAction::UpdateBubble {
                index: 0,
                text: "你好".to_string()
            }]
        );
        let seg = ReplySegment::new("你好", "你好", "zh-CN", "unknown_mood", "", 0);
        let acts = p.consume(PresentationInput::Stream(
            StreamParseEvent::SegmentCompleted { segment: seg },
        ));
        assert_eq!(acts.len(), 1);
        match &acts[0] {
            PresentationAction::FinalizeBubble {
                segment,
                duration_ms,
                has_audio,
                ..
            } => {
                assert_eq!(segment.mood, "neutral");
                assert_eq!(*duration_ms, 3000);
                assert!(!has_audio);
            }
            other => panic!("unexpected action: {other:?}"),
        }
    }

    #[test]
    fn tts_on_waits_for_audio_applies_500ms_cushion_and_falls_back_on_tts_failure() {
        let mut p = TurnPresentation::new(true, 3000, &[], false);
        let seg0 = ReplySegment::new("第一段", "第一段", "zh-CN", "happy", "", 0);
        let seg1 = ReplySegment::new("第二段", "第二段", "zh-CN", "neutral", "", 1);

        // Segment 0 submitted for TTS; no bubble shown yet
        let a0 = p.consume(PresentationInput::Stream(
            StreamParseEvent::SegmentCompleted {
                segment: seg0.clone(),
            },
        ));
        assert!(matches!(
            a0.as_slice(),
            [PresentationAction::SubmitTts { .. }]
        ));

        let a1 = p.consume(PresentationInput::Stream(
            StreamParseEvent::SegmentCompleted {
                segment: seg1.clone(),
            },
        ));
        assert!(matches!(
            a1.as_slice(),
            [PresentationAction::SubmitTts { .. }]
        ));

        // Segment 1 TTS fails -> falls back to text, but must wait behind segment 0!
        assert!(p.tts_ready(1, false, 0).is_empty());

        // Segment 0 TTS succeeds with 4000ms audio -> bubble duration = max(3000, 4000 + 500) = 4500ms
        let ready0 = p.tts_ready(0, true, 4000);
        assert_eq!(ready0.len(), 2);
        assert!(matches!(
            &ready0[0],
            PresentationAction::FinalizeBubble {
                duration_ms: 4500,
                has_audio: true,
                ..
            }
        ));
        assert_eq!(
            ready0[1],
            PresentationAction::PlayAudio {
                index: 0,
                duration_ms: 4000
            }
        );

        // TurnCompleted arrives while audio 0 is still playing -> not finished yet
        let tc = p.consume(PresentationInput::TurnCompleted {
            turn_id: "t-1".to_string(),
            result: ParseResult {
                segments: vec![seg0, seg1],
                issues: vec![],
                done: true,
                source_format: "meapet".to_string(),
            },
        });
        assert!(tc.is_empty());
        assert!(!p.is_finished());

        // Audio 0 finishes -> segment 1 immediately presents as text-only fallback + FinishTurn!
        let after0 = p.audio_finished(0);
        assert_eq!(after0.len(), 2);
        assert!(matches!(
            &after0[0],
            PresentationAction::FinalizeBubble {
                duration_ms: 3000,
                has_audio: false,
                ..
            }
        ));
        assert_eq!(
            after0[1],
            PresentationAction::FinishTurn {
                turn_id: "t-1".to_string()
            }
        );
        assert!(p.is_finished());
    }
}
