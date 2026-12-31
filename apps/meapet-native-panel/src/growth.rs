//! Affection belongs to the host. Opening or refreshing never grants points.
use crate::ui::{Ctx, Event, Page, Ui};
use meapet_protocol::PanelCommand;
use serde_json::Value;

#[derive(Default)]
pub struct Screen {
    affection: Option<i64>,
    next: u64,
    pending: Option<String>,
    failed: bool,
}

fn score(value: &Value) -> Option<i64> {
    value["affection"]
        .as_i64()
        .filter(|n| (0..=100).contains(n))
}

impl Screen {
    fn refresh(&mut self, cx: &mut Ctx) {
        self.next += 1;
        let tag = format!("growth.{}", self.next);
        cx.request(&tag, PanelCommand::GetGrowth);
        self.pending = Some(tag);
        self.failed = false;
    }

    fn update(&mut self, value: i64) {
        self.affection = Some(value);
        self.failed = false;
        self.pending = None;
    }
}

impl Page for Screen {
    fn render(&self, ui: &mut Ui) {
        let score = self
            .affection
            .map(|v| format!("{v} / 100"))
            .unwrap_or_default();
        if self.pending.is_some() {
            if self.affection.is_some() {
                ui.entry("好感度", "", &score, &[]);
            }
            ui.progress("正在读取好感度…");
        } else {
            let action = if self.failed { "重试" } else { "刷新" };
            ui.entry("好感度", "", &score, &[("refresh", action)]);
            if self.failed {
                ui.warn(if self.affection.is_some() {
                    "刷新失败，显示上次读取的好感度。"
                } else {
                    "暂时无法读取好感度，请确认桌宠已连接。"
                });
            }
        }
    }

    fn on(&mut self, event: &Event, cx: &mut Ctx) {
        match event {
            Event::Open(_) => self.refresh(cx),
            Event::Action(key) if key == "refresh" && self.pending.is_none() => self.refresh(cx),
            Event::Reply(tag, result) if self.pending.as_ref() == Some(tag) => {
                if let Some(value) = result.as_ref().ok().and_then(score) {
                    self.update(value);
                } else {
                    self.pending = None;
                    self.failed = true;
                }
            }
            Event::Push(kind, payload) if kind == "affection_changed" => {
                let Some(value) = score(payload) else { return };
                // A live update supersedes an older in-flight snapshot.
                self.update(value);
            }
            _ => return,
        }
        cx.redraw();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn native_growth_ignores_late_snapshot_after_affection_change() {
        let mut page = Screen::default();
        let mut cx = Ctx::default();
        page.on(&Event::Open("".into()), &mut cx);
        assert!(matches!(
            cx.effects.as_slice(),
            [crate::ui::Effect::Request(_, PanelCommand::GetGrowth)]
        ));
        page.on(
            &Event::Push("affection_changed".into(), json!({"affection":31})),
            &mut cx,
        );
        page.on(
            &Event::Reply("growth.1".into(), Ok(json!({"affection":28}))),
            &mut cx,
        );
        assert_eq!(page.affection, Some(31));
        assert_eq!(cx.effects.len(), 1);
    }

    #[test]
    fn no_score_is_not_zero_and_a_push_supersedes_a_snapshot() {
        assert_eq!(score(&json!({})), None);
        assert_eq!(score(&json!({"affection":0})), Some(0));
        assert_eq!(score(&json!({"affection":101})), None);
        let mut page = Screen {
            pending: Some("growth.1".into()),
            ..Screen::default()
        };
        page.update(42);
        assert_eq!(page.affection, Some(42));
        assert!(page.pending.is_none());
    }
}
