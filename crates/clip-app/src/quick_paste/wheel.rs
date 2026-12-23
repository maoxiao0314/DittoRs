use super::QuickPasteWindow;
use gpui_kit::{App, Context, Pixels, ScrollDelta, ScrollEvent, Window, px};
use std::time::{Duration, Instant};

const DURATION: Duration = Duration::from_millis(110);

pub(super) struct Glide {
    from: Pixels,
    to: Pixels,
    start: Instant,
}

impl Glide {
    fn target(&self, current: Pixels, delta: Pixels) -> Pixels {
        // Reversing the wheel must cancel any remaining travel immediately.
        if (self.to - current).signum() == delta.signum() {
            self.to + delta
        } else {
            current + delta
        }
    }

    fn sample(&self, elapsed: Duration) -> Pixels {
        let t = elapsed.div_duration_f32(DURATION).min(1.);
        self.to + (self.from - self.to) * (1. - t).powi(3)
    }
}

impl QuickPasteWindow {
    pub(super) fn wheel_scroll(
        &mut self,
        event: &ScrollEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.hover_task = None;
        self.hovered = None;
        self.pointer = Some(event.position);
        self.regions.list(cx);
        let previous = self.wheel.take();
        // Let GPUI handle precise touch input, fractional notches and horizontal pans directly.
        let ScrollDelta::Lines(lines) = event.delta else {
            return;
        };
        if cx.reduce_motion() || lines.y == 0. || lines.y.fract() != 0. || lines.x != 0. {
            return;
        }
        let list = self.scroll.0.borrow();
        let from = list.base_handle.offset().y;
        let delta = event.delta.pixel_delta(window.line_height()).y;
        let to = previous
            .map_or(from + delta, |motion| motion.target(from, delta))
            .clamp(-list.base_handle.max_offset().y, px(0.));
        if to != from {
            self.wheel = Some(Glide {
                from,
                to,
                start: Instant::now(),
            });
        }
        cx.stop_propagation();
    }

    pub(super) fn advance_wheel(&mut self, window: &Window, cx: &App) {
        let Some(motion) = &self.wheel else { return };
        let elapsed = motion.start.elapsed();
        let list = self.scroll.0.borrow();
        let mut offset = list.base_handle.offset();
        if elapsed >= DURATION || cx.reduce_motion() {
            offset.y = motion.to;
            self.wheel = None;
        } else {
            offset.y = motion.sample(elapsed);
            window.request_animation_frame();
        }
        list.base_handle.set_offset(offset);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notches_accumulate_reverse_and_finish_without_overshooting() {
        let glide = Glide {
            from: px(-100.),
            to: px(-200.),
            start: Instant::now(),
        };
        assert_eq!(glide.sample(Duration::ZERO), px(-100.));
        let mid = glide.sample(DURATION / 2);
        assert!(mid > glide.to && mid < glide.from);
        assert_eq!(glide.target(mid, px(-50.)), px(-250.));
        assert_eq!(glide.target(mid, px(50.)), mid + px(50.));
        assert_eq!(glide.sample(DURATION * 2), glide.to);
    }
}
