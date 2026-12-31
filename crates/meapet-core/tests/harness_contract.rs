//! No external executable, credentials, network access or audio devices.
use meapet_agent::{
    harness::{HarnessFrame::*, HarnessTurn},
    AgentTurnEvent,
};
use meapet_conversation::{MeaPetOutputStreamParser, StreamParseEvent, MAX_RAW_CHARS};
use meapet_protocol::ErrorCategory;

#[test]
fn mixed_stream_reaches_the_real_parser_once_including_the_final_suffix() {
    let mut turn = HarnessTurn::new("a", MAX_RAW_CHARS).unwrap();
    let prefix = "<MEAPET_SEGMENT><DISPLAY>嗯";
    let draft = format!("{prefix}嗯，");
    let full = format!(
        r#"{draft}晚安。</DISPLAY><META>{{"voice_text":"嗯嗯，晚安。","voice_language":"zh-CN","mood":"happy","tts_style":""}}</META></MEAPET_SEGMENT><MEAPET_DONE />"#
    );
    let mut parser = MeaPetOutputStreamParser::new();
    let mut replies = Vec::new();
    let mut seq = 0;
    for frame in [
        Delta(prefix),
        Delta("嗯"),
        Snapshot(&draft),
        Snapshot(&draft),
        Snapshot(prefix),
        Complete(Some(&full)),
    ] {
        let Some(event) = turn.accept("a", frame) else {
            continue;
        };
        let chunk = match event {
            AgentTurnEvent::Delta {
                seq: n,
                text,
                replace: false,
            } => {
                seq += 1;
                assert_eq!(seq, n);
                text
            }
            AgentTurnEvent::Final { text: Some(text) } => {
                text.strip_prefix(parser.raw_text()).unwrap().to_owned()
            }
            other => panic!("unexpected event {other:?}"),
        };
        for event in parser.feed(&chunk).unwrap() {
            if let StreamParseEvent::SegmentCompleted { segment } = event {
                replies.push(segment);
            }
        }
    }
    assert_eq!(seq, 3);
    assert_eq!(parser.raw_text(), full);
    assert_eq!(replies.len(), 1);
    assert_eq!(replies[0].display_text, "嗯嗯，晚安。");
    assert!(turn.accept("a", Closed).is_none());
}

#[test]
fn cancellation_and_interleaved_turns_cannot_leak_output() {
    let mut a = HarnessTurn::new("a", 50).unwrap();
    let mut b = HarnessTurn::new("b", 50).unwrap();
    assert!(b.accept("a", Cancel).is_none());
    assert_eq!(a.accept("a", Cancel), Some(AgentTurnEvent::Cancelled));
    assert!(a.accept("a", Complete(Some("late"))).is_none());
    assert!(b.accept("a", Delta("late")).is_none());
    assert_eq!(
        b.accept("b", Complete(Some("second"))),
        Some(AgentTurnEvent::Final {
            text: Some("second".into())
        })
    );
    assert!(b.accept("b", Cancel).is_none());
}

#[test]
fn failure_is_terminal_and_diagnostics_do_not_include_raw_output() {
    for (frame, category) in [
        (Closed, ErrorCategory::Connection),
        (Timeout, ErrorCategory::Timeout),
        (Snapshot("conflict"), ErrorCategory::Protocol),
        (Complete(Some("x")), ErrorCategory::Protocol),
        (Delta("多"), ErrorCategory::Protocol),
    ] {
        let mut t = HarnessTurn::new("t", 2).unwrap();
        assert!(t.accept("t", Delta("你好")).is_some());
        let Some(AgentTurnEvent::Error {
            category: got,
            safe_message,
            retryable: false,
            ..
        }) = t.accept("t", frame)
        else {
            panic!("expected failure")
        };
        assert_eq!(got, category);
        assert!(!safe_message.contains("你好") && !safe_message.contains("conflict"));
        assert!(t.accept("t", Complete(None)).is_none());
    }
}

#[test]
fn requires_explicit_completion_and_nonempty_text() {
    let mut t = HarnessTurn::new("t", 2).unwrap();
    assert!(matches!(
        t.accept("t", Complete(None)),
        Some(AgentTurnEvent::Error {
            category: ErrorCategory::Protocol,
            ..
        })
    ));
    let mut t = HarnessTurn::new("t", 2).unwrap();
    t.accept("t", Delta("好呀"));
    assert_eq!(
        t.accept("t", Complete(None)),
        Some(AgentTurnEvent::Final {
            text: Some("好呀".into())
        })
    );
}
