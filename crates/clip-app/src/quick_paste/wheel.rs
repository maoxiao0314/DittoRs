use super::{Cx, QuickPasteWindow};
use gpui_kit::{App, Pixels, ScrollDelta, ScrollEvent, Task, Window, px};
use std::time::{Duration, Instant};

const DURATION: Duration = Duration::from_millis(110);
const QUIET: Duration = Duration::from_millis(72);

pub(super) struct Burst {
    last: Instant,
    _resume: Task<()>,
}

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
    // One sleeper per gesture, independent of the device report rate.
    fn track_burst(&mut self, now: Instant, cx: &mut Cx) {
        if let Some(burst) = &mut self.burst {
            burst.last = now;
            return;
        }
        let resume = cx.spawn(async move |view, cx| {
            let mut delay = QUIET;
            loop {
                cx.background_executor().timer(delay).await;
                let Ok(Some(remaining)) = view.update(cx, |v, cx| {
                    let elapsed = v.burst.as_ref()?.last.elapsed();
                    if elapsed < QUIET {
                        return Some(QUIET - elapsed);
                    }
                    v.burst = None;
                    v.regions.list(cx);
                    None
                }) else {
                    return;
                };
                delay = remaining;
            }
        });
        self.burst = Some(Burst {
            last: now,
            _resume: resume,
        });
    }

    pub(super) fn wheel_scroll(&mut self, event: &ScrollEvent, window: &mut Window, cx: &mut Cx) {
        self.hover_task = None;
        self.hovered = None;
        if self.floating_requested() {
            self.floating.dismiss(cx);
            cx.notify();
        }
        self.pointer = Some(event.position);
        self.regions.list(cx);
        let now = Instant::now();
        let previous = self.wheel.take();
        let lines = match event.delta {
            ScrollDelta::Lines(lines) if lines.y != 0. && lines.x == 0. => lines.y,
            _ => {
                // GPUI applies pixel deltas directly, including touchpad momentum.
                self.track_burst(now, cx);
                return;
            }
        };
        if cx.reduce_motion() || lines.fract() != 0. {
            self.track_burst(now, cx);
            return;
        }
        let handle = self.scroll.0.borrow().base_handle.clone();
        let mut offset = handle.offset();
        let from = offset.y;
        let delta = event.delta.pixel_delta(window.line_height()).y;
        let to = previous
            .as_ref()
            .map_or(from + delta, |motion| motion.target(from, delta))
            .clamp(-handle.max_offset().y, px(0.));
        // Retargeting a fresh ease-out before every paint starves high-rate wheels.
        // Consume the remaining same-direction distance on the second rapid notch.
        if self.burst.is_some()
            || lines.abs() > 3.
            || previous.is_some_and(|motion| now.duration_since(motion.start) < QUIET)
        {
            offset.y = to;
            handle.set_offset(offset);
            self.track_burst(now, cx);
        } else if to != from {
            self.wheel = Some(Glide {
                from,
                to,
                start: now,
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
