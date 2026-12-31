//! Only discrete wheel notches on a transcript glide. A trackpad already
//! supplies intermediate positions, and direct manipulation wins immediately.
use super::*;

pub(super) const TICK: usize = 0x6d73;
const DURATION: f64 = 0.086;
#[derive(Clone, Copy)]
struct Glide {
    from: i32,
    to: i32,
    at: Instant,
}
impl Glide {
    fn at(self, now: Instant) -> i32 {
        let t = (now.saturating_duration_since(self.at).as_secs_f64() / DURATION).min(1.);
        let remaining = (1. - t).powi(3);
        self.to - ((self.to - self.from) as f64 * remaining).round() as i32
    }
}

#[derive(Default)]
pub(super) struct Wheel {
    motion: Option<Glide>,
    rest: i64,
}
impl Wheel {
    fn distance(&mut self, delta: i32, pixels: i32) -> i32 {
        if self.rest.signum() != delta.signum() as i64 {
            self.rest = 0;
        }
        let units = self.rest + i64::from(delta) * i64::from(pixels);
        self.rest = units % 120;
        (units / 120).clamp(i32::MIN as i64, i32::MAX as i64) as i32
    }

    fn goal(&self, here: i32, dy: i32, limit: i32) -> i32 {
        let start = self
            .motion
            .filter(|m| (m.to - here).signum() == -dy.signum())
            .map_or(here, |m| m.to);
        start.saturating_sub(dy).clamp(0, limit)
    }
}

impl Window {
    pub(super) unsafe fn stop_wheel(&mut self) {
        if self.wheel.motion.take().is_some() {
            KillTimer(self.root, TICK);
        }
        self.wheel.rest = 0;
    }
    pub(super) unsafe fn scroll(&mut self, target: i32) {
        self.stop_wheel();
        self.move_page(target);
    }
    pub(super) unsafe fn wheel_input(&mut self, delta: i32) {
        if self.screen != "chat" {
            self.scroll(self.offset - (delta * scale(80, self.dpi)) / 120);
            return;
        }
        if self.dragging_scroll || self.extent <= 0 || delta == 0 {
            return;
        }
        let mut lines = 3u32;
        SystemParametersInfoW(
            SPI_GETWHEELSCROLLLINES,
            0,
            (&mut lines as *mut u32).cast(),
            0,
        );
        let page = (self.view - scale(32, self.dpi)).max(1);
        let pixels = if lines == u32::MAX {
            page
        } else {
            scale(25, self.dpi)
                .saturating_mul(lines.min(1000) as i32)
                .min(page)
        };
        let dy = self.wheel.distance(delta, pixels);
        if dy == 0 {
            // A small trackpad reversal must arrest a wheel glide even
            // before a whole pixel accumulates. Keep the fractional input.
            if self
                .wheel
                .motion
                .is_some_and(|m| (m.to - self.offset).signum() == delta.signum())
            {
                self.wheel.motion = None;
                KillTimer(self.root, TICK);
            }
            return;
        }
        let mut animate = 1i32;
        let discrete = delta % 120 == 0;
        if discrete {
            SystemParametersInfoW(
                SPI_GETCLIENTAREAANIMATION,
                0,
                (&mut animate as *mut i32).cast(),
                0,
            );
        }
        if !discrete || animate == 0 {
            if self.wheel.motion.take().is_some() {
                KillTimer(self.root, TICK);
            }
            self.move_page(self.offset.saturating_sub(dy));
            return;
        }
        let to = self.wheel.goal(self.offset, dy, self.extent);
        if to == self.offset {
            self.stop_wheel();
            return;
        }
        // Move on this event. Don't wait for a WM_TIMER before responding
        // or let a streaming reply take the reader back to the bottom.
        let now = Instant::now();
        let glide = Glide {
            from: self.offset,
            to,
            at: now - Duration::from_millis(8),
        };
        if self.wheel.motion.is_none() && SetTimer(self.root, TICK, 12, None) == 0 {
            self.move_page(to);
            return;
        }
        self.wheel.motion = Some(glide);
        self.advance_wheel();
    }
    pub(super) unsafe fn advance_wheel(&mut self) {
        let Some(glide) = self.wheel.motion else {
            return;
        };
        if self.screen != "chat" || IsWindowVisible(self.root) == 0 || IsIconic(self.root) != 0 {
            self.stop_wheel();
            return;
        }
        let next = glide.at(Instant::now()).clamp(0, self.extent);
        self.move_page(next);
        if next == glide.to.clamp(0, self.extent) {
            self.stop_wheel();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fractional_trackpad_steps_are_not_discarded_or_reversed() {
        let mut w = Wheel::default();
        assert_eq!((0..120).map(|_| w.distance(1, 75)).sum::<i32>(), 75);
        assert_eq!(w.distance(1, 75), 0);
        assert_eq!(w.distance(-2, 75), -1);
        assert_eq!(w.distance(-120, 0), 0);
    }
    #[test]
    fn wheel_reversal_takes_effect_now_and_ends_at_the_requested_position() {
        let t = Instant::now();
        let motion = Glide {
            from: 500,
            to: 425,
            at: t,
        };
        let w = Wheel {
            motion: Some(motion),
            rest: 0,
        };
        let steps: Vec<_> = (0..=12)
            .map(|n| motion.at(t + Duration::from_millis(n * 8)))
            .collect();
        assert_eq!(steps[0], 500);
        assert!(steps[1] < 500 && steps[1] > 425);
        assert!(steps.windows(2).all(|p| p[1] <= p[0]));
        assert_eq!(steps.last(), Some(&425));
        assert_eq!(w.goal(477, 75, 500), 350);
        assert_eq!(w.goal(477, -75, 500), 500);
        assert_eq!(w.goal(477, -10, 500), 487);
    }
}
