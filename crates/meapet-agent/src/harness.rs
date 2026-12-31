//! Transport-neutral boundary for external CLI adapters. No process launch,
//! provider selection or wire format here. Each instance owns one local turn.
use super::AgentTurnEvent;
use meapet_protocol::ErrorCategory;

/// Decoded assistant output only. Never put logs, tool output or reasoning here.
/// Delta is a fresh fragment. Snapshot and Complete carry cumulative text.
pub enum HarnessFrame<'a> {
    Delta(&'a str),
    Snapshot(&'a str),
    Complete(Option<&'a str>),
    Cancel,
    Timeout,
    Closed,
}

pub struct HarnessTurn {
    id: String,
    text: String,
    remaining: usize,
    seq: u64,
    terminal: bool,
}

impl HarnessTurn {
    /// Use the host's parser limit. The transport must also bound raw frame bytes.
    pub fn new(id: &str, max_chars: usize) -> Result<Self, &'static str> {
        if id.trim().is_empty() || id.chars().any(char::is_control) || max_chars == 0 {
            return Err("invalid harness turn");
        }
        Ok(Self {
            id: id.to_owned(),
            text: String::new(),
            remaining: max_chars,
            seq: 0,
            terminal: false,
        })
    }

    /// The adapter binds the turn id when submitting. Never retag late output
    /// with the currently selected conversation. Return at most one terminal event.
    pub fn accept(&mut self, id: &str, frame: HarnessFrame<'_>) -> Option<AgentTurnEvent> {
        if self.terminal || id != self.id {
            return None;
        }
        let (suffix, complete) = match frame {
            HarnessFrame::Cancel => {
                self.terminal = true;
                return Some(AgentTurnEvent::Cancelled);
            }
            HarnessFrame::Timeout => {
                return self.fail(
                    ErrorCategory::Timeout,
                    "harness_timeout",
                    "外部助手响应超时。",
                )
            }
            HarnessFrame::Closed => {
                return self.fail(
                    ErrorCategory::Connection,
                    "harness_closed",
                    "外部助手在回复完成前断开。",
                )
            }
            HarnessFrame::Delta(fragment) => (fragment, false),
            HarnessFrame::Complete(None) => ("", true),
            HarnessFrame::Snapshot(full) | HarnessFrame::Complete(Some(full)) => {
                let final_frame = matches!(frame, HarnessFrame::Complete(_));
                let Some(tail) = full.strip_prefix(&self.text) else {
                    // An older snapshot may arrive late. Never replay already spoken text.
                    if !final_frame && self.text.starts_with(full) {
                        return None;
                    }
                    return self.fail(
                        ErrorCategory::Protocol,
                        "harness_rewrite",
                        "外部助手改写了已输出的内容。",
                    );
                };
                (tail, final_frame)
            }
        };
        let count = suffix.chars().count();
        if count > self.remaining {
            return self.fail(
                ErrorCategory::Protocol,
                "harness_limit",
                "外部助手回复超过长度限制。",
            );
        }
        self.remaining -= count;
        self.text.push_str(suffix);
        if complete {
            if self.text.trim().is_empty() {
                return self.fail(
                    ErrorCategory::Protocol,
                    "harness_empty",
                    "外部助手没有返回正文。",
                );
            }
            self.terminal = true;
            // AppRuntime strips the prefix it already fed to the parser.
            return Some(AgentTurnEvent::Final {
                text: Some(std::mem::take(&mut self.text)),
            });
        }
        if suffix.is_empty() {
            return None;
        }
        self.seq += 1;
        Some(AgentTurnEvent::Delta {
            seq: self.seq,
            text: suffix.to_owned(),
            replace: false,
        })
    }

    fn fail(
        &mut self,
        category: ErrorCategory,
        code: &str,
        message: &str,
    ) -> Option<AgentTurnEvent> {
        self.terminal = true;
        Some(AgentTurnEvent::Error {
            category,
            code: code.into(),
            safe_message: message.into(),
            retryable: false,
        })
    }
}
