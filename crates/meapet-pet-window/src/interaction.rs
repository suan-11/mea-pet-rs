//! Pure, headless gesture state machine distinguishing pat/click, double-click,
//! drag, and right-click on opaque pet pixels.

use std::time::{Duration, Instant};

use serde::Serialize;

use crate::hit_mask::InteractionZone;

/// Integer point in global physical screen coordinates.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct ScreenPoint {
    pub x: i32,
    pub y: i32,
}

/// Integer point in window client coordinates.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct ClientPoint {
    pub x: i32,
    pub y: i32,
}

/// Mouse button relevant to desktop pet interaction.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PointerButton {
    Left,
    Right,
    Middle,
}

/// High-level semantic events emitted by [`InteractionStateMachine`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PetEvent {
    Click {
        button: PointerButton,
        client: ClientPoint,
        screen: ScreenPoint,
        zone: InteractionZone,
    },
    DoubleClick {
        client: ClientPoint,
        screen: ScreenPoint,
        zone: InteractionZone,
    },
    RightClick {
        client: ClientPoint,
        screen: ScreenPoint,
        zone: InteractionZone,
    },
    /// A single horizontal stroke per drag that began in the head region.
    HeadPat,
    DragStart {
        window_origin: ScreenPoint,
        grab_screen: ScreenPoint,
    },
    DragMove {
        new_window_origin: ScreenPoint,
    },
    DragEnd {
        final_window_origin: ScreenPoint,
    },
}

/// Configurable thresholds for gesture disambiguation.
#[derive(Clone, Copy, Debug)]
pub struct InteractionConfig {
    /// Minimum cursor travel in pixels before a left-button press becomes a drag.
    pub drag_threshold_px: f32,
    /// Maximum interval between two left clicks to emit [`PetEvent::DoubleClick`].
    pub double_click_window: Duration,
    /// Maximum pixel distance between two left clicks to count as a double-click.
    pub double_click_radius_px: f32,
}

impl Default for InteractionConfig {
    fn default() -> Self {
        Self {
            drag_threshold_px: 5.0,
            double_click_window: Duration::from_millis(350),
            double_click_radius_px: 8.0,
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum LeftGestureState {
    Idle,
    Pressed {
        press_screen: ScreenPoint,
        press_client: ClientPoint,
        window_origin: ScreenPoint,
        zone: InteractionZone,
        head: bool,
    },
    Dragging {
        press_screen: ScreenPoint,
        window_origin: ScreenPoint,
        last_origin: ScreenPoint,
        head_pat_pending: bool,
    },
}

#[derive(Clone, Copy, Debug)]
struct RightPressRecord {
    press_client: ClientPoint,
    zone: InteractionZone,
}

/// Platform-independent pointer gesture state machine.
#[derive(Debug)]
pub struct InteractionStateMachine {
    config: InteractionConfig,
    left: LeftGestureState,
    right: Option<RightPressRecord>,
    last_left_click: Option<(Instant, ClientPoint)>,
}

impl InteractionStateMachine {
    pub fn new(config: InteractionConfig) -> Self {
        Self {
            config,
            left: LeftGestureState::Idle,
            right: None,
            last_left_click: None,
        }
    }

    pub fn is_dragging(&self) -> bool {
        matches!(self.left, LeftGestureState::Dragging { .. })
    }

    pub fn is_left_active(&self) -> bool {
        !matches!(self.left, LeftGestureState::Idle)
    }

    /// Handles a mouse button press. Presses on transparent pixels (`!is_opaque`) are ignored.
    pub fn on_button_down(
        &mut self,
        button: PointerButton,
        client: ClientPoint,
        screen: ScreenPoint,
        window_origin: ScreenPoint,
        is_opaque: bool,
        zone: InteractionZone,
    ) -> Vec<PetEvent> {
        self.begin_press(
            button,
            client,
            screen,
            window_origin,
            is_opaque.then_some(zone),
            zone == InteractionZone::Upper,
        )
    }

    /// The original stroke gesture uses the visible window height. The click
    /// zones instead follow the current opaque part of the animated model.
    pub(crate) fn on_window_button_down(
        &mut self,
        button: PointerButton,
        client: ClientPoint,
        screen: ScreenPoint,
        window_origin: ScreenPoint,
        window_height: u32,
        hit: Option<InteractionZone>,
    ) -> Vec<PetEvent> {
        let head = client.y >= 0 && client.y < (window_height as f64 * 0.35) as i32;
        self.begin_press(button, client, screen, window_origin, hit, head)
    }

    fn begin_press(
        &mut self,
        button: PointerButton,
        client: ClientPoint,
        screen: ScreenPoint,
        window_origin: ScreenPoint,
        hit: Option<InteractionZone>,
        head: bool,
    ) -> Vec<PetEvent> {
        let Some(zone) = hit else { return Vec::new() };
        match button {
            PointerButton::Left => {
                self.left = LeftGestureState::Pressed {
                    press_screen: screen,
                    press_client: client,
                    window_origin,
                    zone,
                    head,
                };
            }
            PointerButton::Right => {
                self.right = Some(RightPressRecord {
                    press_client: client,
                    zone,
                });
            }
            PointerButton::Middle => {}
        }
        Vec::new()
    }

    /// Handles global cursor motion while buttons may be held.
    pub fn on_pointer_move(&mut self, screen: ScreenPoint) -> Vec<PetEvent> {
        const HEAD_STROKE_PX: u32 = 40;
        let (press_screen, window_origin, mut head_pat_pending, start) = match self.left {
            LeftGestureState::Idle => return Vec::new(),
            LeftGestureState::Pressed {
                press_screen,
                window_origin,
                head,
                ..
            } => {
                let dx = screen.x.abs_diff(press_screen.x) as f32;
                let dy = screen.y.abs_diff(press_screen.y) as f32;
                if dx.hypot(dy) < self.config.drag_threshold_px {
                    return Vec::new();
                }
                (press_screen, window_origin, head, true)
            }
            LeftGestureState::Dragging {
                press_screen,
                window_origin,
                last_origin,
                head_pat_pending,
            } => {
                if last_origin.x - window_origin.x == screen.x - press_screen.x
                    && last_origin.y - window_origin.y == screen.y - press_screen.y
                {
                    return Vec::new();
                }
                (press_screen, window_origin, head_pat_pending, false)
            }
        };
        let mut events = Vec::with_capacity(if start { 3 } else { 1 });
        if start {
            events.push(PetEvent::DragStart {
                window_origin,
                grab_screen: press_screen,
            });
        }
        // The window moves under the cursor. Measure total horizontal travel
        // in screen coordinates, independent of frame rate and move coalescing.
        if head_pat_pending && screen.x.abs_diff(press_screen.x) > HEAD_STROKE_PX {
            head_pat_pending = false;
            events.push(PetEvent::HeadPat);
        }
        let new_origin = ScreenPoint {
            x: window_origin.x + (screen.x - press_screen.x),
            y: window_origin.y + (screen.y - press_screen.y),
        };
        self.left = LeftGestureState::Dragging {
            press_screen,
            window_origin,
            last_origin: new_origin,
            head_pat_pending,
        };
        events.push(PetEvent::DragMove {
            new_window_origin: new_origin,
        });
        events
    }

    /// Handles mouse button release, emitting Click / DoubleClick / DragEnd / RightClick.
    pub fn on_button_up(
        &mut self,
        button: PointerButton,
        _client: ClientPoint,
        screen: ScreenPoint,
        now: Instant,
    ) -> Vec<PetEvent> {
        match button {
            PointerButton::Left => {
                let prev = std::mem::replace(&mut self.left, LeftGestureState::Idle);
                match prev {
                    LeftGestureState::Idle => Vec::new(),
                    LeftGestureState::Dragging { last_origin, .. } => {
                        self.last_left_click = None;
                        vec![PetEvent::DragEnd {
                            final_window_origin: last_origin,
                        }]
                    }
                    LeftGestureState::Pressed {
                        press_client, zone, ..
                    } => {
                        let is_double = if let Some((prev_time, prev_pt)) = self.last_left_click {
                            let within_time = now.saturating_duration_since(prev_time)
                                <= self.config.double_click_window;
                            let dx = (press_client.x - prev_pt.x) as f32;
                            let dy = (press_client.y - prev_pt.y) as f32;
                            let dist = (dx * dx + dy * dy).sqrt();
                            within_time && dist <= self.config.double_click_radius_px
                        } else {
                            false
                        };

                        if is_double {
                            self.last_left_click = None;
                            vec![PetEvent::DoubleClick {
                                client: press_client,
                                screen,
                                zone,
                            }]
                        } else {
                            self.last_left_click = Some((now, press_client));
                            vec![PetEvent::Click {
                                button: PointerButton::Left,
                                client: press_client,
                                screen,
                                zone,
                            }]
                        }
                    }
                }
            }
            PointerButton::Right => {
                if let Some(record) = self.right.take() {
                    vec![PetEvent::RightClick {
                        client: record.press_client,
                        screen,
                        zone: record.zone,
                    }]
                } else {
                    Vec::new()
                }
            }
            PointerButton::Middle => Vec::new(),
        }
    }

    /// Cancels any active drag/press if window focus or mouse capture is lost externally.
    pub fn on_capture_lost(&mut self) -> Vec<PetEvent> {
        self.right = None;
        let prev = std::mem::replace(&mut self.left, LeftGestureState::Idle);
        match prev {
            LeftGestureState::Dragging { last_origin, .. } => {
                vec![PetEvent::DragEnd {
                    final_window_origin: last_origin,
                }]
            }
            LeftGestureState::Idle | LeftGestureState::Pressed { .. } => Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_movement_emits_pat_click_not_drag() {
        let mut sm = InteractionStateMachine::new(InteractionConfig::default());
        let t0 = Instant::now();
        let origin = ScreenPoint { x: 100, y: 200 };

        assert!(sm
            .on_button_down(
                PointerButton::Left,
                ClientPoint { x: 40, y: 20 },
                ScreenPoint { x: 140, y: 220 },
                origin,
                true,
                InteractionZone::Upper,
            )
            .is_empty());

        // 3px jitter < 5px drag threshold
        assert!(sm
            .on_pointer_move(ScreenPoint { x: 143, y: 220 })
            .is_empty());
        assert!(!sm.is_dragging());

        let events = sm.on_button_up(
            PointerButton::Left,
            ClientPoint { x: 43, y: 20 },
            ScreenPoint { x: 143, y: 220 },
            t0,
        );
        assert_eq!(
            events,
            vec![PetEvent::Click {
                button: PointerButton::Left,
                client: ClientPoint { x: 40, y: 20 },
                screen: ScreenPoint { x: 143, y: 220 },
                zone: InteractionZone::Upper,
            }]
        );
    }

    #[test]
    fn movement_beyond_threshold_transitions_into_smooth_drag() {
        let mut sm = InteractionStateMachine::new(InteractionConfig::default());
        let t0 = Instant::now();
        let origin = ScreenPoint { x: 300, y: 400 };

        sm.on_button_down(
            PointerButton::Left,
            ClientPoint { x: 50, y: 80 },
            ScreenPoint { x: 350, y: 480 },
            origin,
            true,
            InteractionZone::LowerLeft,
        );

        let ev1 = sm.on_pointer_move(ScreenPoint { x: 360, y: 495 });
        assert!(sm.is_dragging());
        assert_eq!(
            ev1,
            vec![
                PetEvent::DragStart {
                    window_origin: origin,
                    grab_screen: ScreenPoint { x: 350, y: 480 },
                },
                PetEvent::DragMove {
                    new_window_origin: ScreenPoint { x: 310, y: 415 },
                },
            ]
        );

        let ev2 = sm.on_pointer_move(ScreenPoint { x: 400, y: 500 });
        assert_eq!(
            ev2,
            vec![PetEvent::DragMove {
                new_window_origin: ScreenPoint { x: 350, y: 420 },
            }]
        );

        let ev3 = sm.on_button_up(
            PointerButton::Left,
            ClientPoint { x: 50, y: 80 },
            ScreenPoint { x: 400, y: 500 },
            t0,
        );
        assert!(!sm.is_dragging());
        assert_eq!(
            ev3,
            vec![PetEvent::DragEnd {
                final_window_origin: ScreenPoint { x: 350, y: 420 },
            }]
        );
    }

    #[test]
    fn stroke_uses_visible_window_height_independently_of_click_zone() {
        for (y, zone, expect) in [
            (69, Some(InteractionZone::LowerRight), true),
            (70, Some(InteractionZone::Upper), false),
            (85, Some(InteractionZone::Upper), false),
            (15, None, false),
        ] {
            let mut sm = InteractionStateMachine::new(InteractionConfig::default());
            sm.on_window_button_down(
                PointerButton::Left,
                ClientPoint { x: 8, y },
                ScreenPoint { x: 100, y: 100 },
                ScreenPoint { x: 92, y: 100 - y },
                200,
                zone,
            );
            let events = sm.on_pointer_move(ScreenPoint { x: 141, y: 100 });
            assert_eq!(events.contains(&PetEvent::HeadPat), expect);
            assert_eq!(sm.is_dragging(), zone.is_some());
        }
    }

    #[test]
    fn horizontal_head_stroke_fires_once_without_losing_the_drag() {
        for zone in [InteractionZone::Upper, InteractionZone::LowerRight] {
            let mut sm = InteractionStateMachine::new(InteractionConfig::default());
            for delta in [41, -60] {
                sm.on_button_down(
                    PointerButton::Left,
                    ClientPoint { x: 10, y: 10 },
                    ScreenPoint { x: 150, y: 150 },
                    ScreenPoint { x: 140, y: 140 },
                    true,
                    zone,
                );
                if delta > 0 {
                    let events = sm.on_pointer_move(ScreenPoint { x: 190, y: 240 });
                    assert!(!events.contains(&PetEvent::HeadPat));
                }
                let events = sm.on_pointer_move(ScreenPoint {
                    x: 150 + delta,
                    y: 150,
                });
                assert_eq!(
                    events.contains(&PetEvent::HeadPat),
                    zone == InteractionZone::Upper
                );
                assert!(matches!(events.last(), Some(PetEvent::DragMove { .. })));
                let next = sm.on_pointer_move(ScreenPoint { x: 250, y: 150 });
                assert_eq!(next.len(), 1);
                assert!(matches!(next[0], PetEvent::DragMove { .. }));
                assert!(matches!(
                    sm.on_capture_lost().as_slice(),
                    [PetEvent::DragEnd { .. }]
                ));
            }
        }
    }

    #[test]
    fn right_click_on_opaque_area_is_reliably_emitted_and_transparent_ignored() {
        let mut sm = InteractionStateMachine::new(InteractionConfig::default());
        let t0 = Instant::now();

        // Transparent pixel press must be ignored
        sm.on_button_down(
            PointerButton::Right,
            ClientPoint { x: 0, y: 0 },
            ScreenPoint { x: 100, y: 100 },
            ScreenPoint { x: 100, y: 100 },
            false,
            InteractionZone::Upper,
        );
        assert!(sm
            .on_button_up(
                PointerButton::Right,
                ClientPoint { x: 0, y: 0 },
                ScreenPoint { x: 100, y: 100 },
                t0,
            )
            .is_empty());

        // Opaque pixel right-click must emit RightClick cleanly
        sm.on_button_down(
            PointerButton::Right,
            ClientPoint { x: 80, y: 120 },
            ScreenPoint { x: 180, y: 220 },
            ScreenPoint { x: 100, y: 100 },
            true,
            InteractionZone::LowerRight,
        );
        let events = sm.on_button_up(
            PointerButton::Right,
            ClientPoint { x: 81, y: 120 },
            ScreenPoint { x: 181, y: 220 },
            t0,
        );
        assert_eq!(
            events,
            vec![PetEvent::RightClick {
                client: ClientPoint { x: 80, y: 120 },
                screen: ScreenPoint { x: 181, y: 220 },
                zone: InteractionZone::LowerRight,
            }]
        );
    }

    #[test]
    fn rapid_double_click_is_detected_and_capture_loss_aborts_drag() {
        let mut sm = InteractionStateMachine::new(InteractionConfig::default());
        let t0 = Instant::now();
        let origin = ScreenPoint { x: 0, y: 0 };

        sm.on_button_down(
            PointerButton::Left,
            ClientPoint { x: 30, y: 30 },
            ScreenPoint { x: 30, y: 30 },
            origin,
            true,
            InteractionZone::Upper,
        );
        let first = sm.on_button_up(
            PointerButton::Left,
            ClientPoint { x: 30, y: 30 },
            ScreenPoint { x: 30, y: 30 },
            t0,
        );
        assert!(matches!(first.as_slice(), [PetEvent::Click { .. }]));

        sm.on_button_down(
            PointerButton::Left,
            ClientPoint { x: 31, y: 31 },
            ScreenPoint { x: 31, y: 31 },
            origin,
            true,
            InteractionZone::Upper,
        );
        let second = sm.on_button_up(
            PointerButton::Left,
            ClientPoint { x: 31, y: 31 },
            ScreenPoint { x: 31, y: 31 },
            t0 + Duration::from_millis(120),
        );
        assert!(matches!(second.as_slice(), [PetEvent::DoubleClick { .. }]));

        // Start a drag then lose capture
        sm.on_button_down(
            PointerButton::Left,
            ClientPoint { x: 30, y: 30 },
            ScreenPoint { x: 30, y: 30 },
            origin,
            true,
            InteractionZone::Upper,
        );
        sm.on_pointer_move(ScreenPoint { x: 60, y: 70 });
        assert!(sm.is_dragging());
        let lost = sm.on_capture_lost();
        assert!(!sm.is_dragging());
        assert_eq!(
            lost,
            vec![PetEvent::DragEnd {
                final_window_origin: ScreenPoint { x: 30, y: 40 },
            }]
        );
    }
}
