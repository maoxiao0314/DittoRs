use super::ActiveTheme;
use gpui_kit::*;
use std::{
    cell::Cell,
    rc::Rc,
    time::{Duration, Instant},
};

pub trait ScrollableElement {
    fn overflow_scrollbar(self) -> Stateful<Div>;
    fn overflow_y_scrollbar(self) -> Stateful<Div>;
}

impl ScrollableElement for Stateful<Div> {
    fn overflow_scrollbar(self) -> Stateful<Div> {
        viewport(self, true)
    }
    fn overflow_y_scrollbar(self) -> Stateful<Div> {
        viewport(self, false)
    }
}

// Keep each preview or settings tab's layout constraints on the viewport.
// The inner content must be free to grow beyond it on the scrolling axes.
fn viewport(mut content: Stateful<Div>, horizontal: bool) -> Stateful<Div> {
    let id = Element::id(&content).unwrap_or_else(|| "scroll".into());
    let mut frame = div().id((id, "viewport")).relative().overflow_hidden();
    let layout = content.style();
    let root = frame.style();
    root.size = std::mem::take(&mut layout.size);
    root.min_size = std::mem::take(&mut layout.min_size);
    root.max_size = std::mem::take(&mut layout.max_size);
    root.flex_basis = layout.flex_basis.take();
    root.flex_shrink = layout.flex_shrink.take();
    root.flex_grow = layout.flex_grow.take();
    frame.child(Area {
        content,
        horizontal,
    })
}

#[derive(IntoElement)]
struct Area {
    content: Stateful<Div>,
    horizontal: bool,
}

impl RenderOnce for Area {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let state = window.use_keyed_state("offset", cx, |_, _| ScrollHandle::new());
        let handle = state.read(cx);
        let area = div().id("area").size_full().flex().track_scroll(handle);
        let content = self.content.flex_none().min_size_full();
        let area = if self.horizontal {
            area.items_start().overflow_scroll()
        } else {
            area.flex_col().overflow_y_scroll()
        };
        div()
            .relative()
            .size_full()
            .child(area.child(content))
            .child(Scrollbar {
                handle: handle.clone(),
                horizontal: self.horizontal,
            })
    }
}

#[derive(IntoElement)]
pub struct Scrollbar {
    handle: ScrollHandle,
    horizontal: bool,
}

impl Scrollbar {
    pub fn vertical(list: &UniformListScrollHandle) -> Self {
        Self {
            handle: list.0.borrow().base_handle.clone(),
            horizontal: false,
        }
    }
}

const WIDTH: Pixels = px(16.);
const INSET: Pixels = px(4.);
const IDLE: Duration = Duration::from_secs(2);

#[derive(Default)]
struct State {
    offset: Cell<Point<Pixels>>,
    last: Cell<Option<Instant>>,
    timer: Cell<bool>,
    hover: Cell<Option<Axis>>,
    drag: Cell<Option<(Axis, Pixels)>>,
}

impl State {
    fn visible(self: &Rc<Self>, offset: Point<Pixels>, window: &Window, cx: &App) -> bool {
        if self.offset.replace(offset) != offset {
            self.last.set(Some(Instant::now()));
        }
        if self.drag.get().is_some() || self.hover.get().is_some() {
            return true;
        }
        let Some(delay) = self
            .last
            .get()
            .and_then(|time| IDLE.checked_sub(time.elapsed()))
        else {
            return false;
        };
        // A single deadline wakes this region. Continued scrolling re-arms the
        // timer on that wakeup without repainting an idle window every frame.
        if !self.timer.replace(true) {
            let state = self.clone();
            let view = window.current_view();
            window
                .spawn(cx, async move |cx| {
                    cx.background_executor().timer(delay).await;
                    state.timer.set(false);
                    let _ = cx.update(|_, cx| cx.notify(view));
                })
                .detach();
        }
        true
    }
}

#[derive(Clone, Copy)]
struct Track {
    axis: Axis,
    bounds: Bounds<Pixels>,
    thumb: Bounds<Pixels>,
    travel: Pixels,
    max: Pixels,
}

impl Track {
    fn new(
        axis: Axis,
        viewport: Bounds<Pixels>,
        limit: Point<Pixels>,
        offset: Point<Pixels>,
        active: bool,
    ) -> Option<Self> {
        let max = limit.along(axis);
        let extent = viewport.size.along(axis);
        let cross = axis.invert();
        let margin = if axis == Axis::Horizontal && limit.y > px(0.) {
            WIDTH
        } else {
            px(0.)
        };
        let length = extent - margin;
        if max <= px(0.) || length <= INSET * 2. || viewport.size.along(cross) < WIDTH {
            return None;
        }
        let bounds = Bounds::new(
            viewport
                .origin
                .apply_along(cross, |n| n + viewport.size.along(cross) - WIDTH),
            viewport
                .size
                .apply_along(axis, |_| length)
                .apply_along(cross, |_| WIDTH),
        );
        let thumb_length = (length * (extent / (extent + max))).clamp(px(48.).min(length), length);
        let travel = length - thumb_length;
        let start = travel * (-offset.along(axis) / max).clamp(0., 1.);
        let width = if active { px(8.) } else { px(6.) };
        let thumb = Bounds::new(
            bounds
                .origin
                .apply_along(axis, |n| n + start + INSET)
                .apply_along(cross, |n| n + WIDTH - INSET - width),
            bounds
                .size
                .apply_along(axis, |_| thumb_length - INSET * 2.)
                .apply_along(cross, |_| width),
        );
        Some(Self {
            axis,
            bounds,
            thumb,
            travel,
            max,
        })
    }

    fn offset(self, current: Point<Pixels>, pointer: Point<Pixels>, grab: Pixels) -> Point<Pixels> {
        if self.travel <= px(0.) {
            return current;
        }
        let delta = (pointer - self.bounds.origin).along(self.axis) - INSET - grab;
        current.apply_along(self.axis, |_| {
            -self.max * (delta / self.travel).clamp(0., 1.)
        })
    }
}

impl RenderOnce for Scrollbar {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let state = window
            .use_state(cx, |_, _| Rc::new(State::default()))
            .read(cx)
            .clone();
        let handle = self.handle;
        canvas(
            move |_, window, cx| {
                let offset = handle.offset();
                let visible = state.visible(offset, window, cx);
                let tracks = [Axis::Vertical, Axis::Horizontal].map(|axis| {
                    if axis == Axis::Horizontal && !self.horizontal {
                        return None;
                    }
                    let active = state.hover.get() == Some(axis)
                        || state.drag.get().is_some_and(|(a, _)| a == axis);
                    let track =
                        Track::new(axis, handle.bounds(), handle.max_offset(), offset, active)?;
                    let behavior = if visible {
                        HitboxBehavior::BlockMouseExceptScroll
                    } else {
                        HitboxBehavior::Normal
                    };
                    let hitbox = window.insert_hitbox(track.bounds, behavior);
                    Some((track, hitbox))
                });
                if let Some(axis) = state.hover.get()
                    && !tracks.iter().flatten().any(|(t, _)| t.axis == axis)
                {
                    state.hover.set(None);
                }
                if let Some((axis, _)) = state.drag.get()
                    && !tracks.iter().flatten().any(|(t, _)| t.axis == axis)
                {
                    state.drag.set(None);
                }
                Some((tracks, visible, state, handle))
            },
            |_, paint, window, cx| {
                if let Some((tracks, visible, state, handle)) = paint {
                    for (track, hitbox) in tracks.into_iter().flatten() {
                        track.paint(hitbox, visible, state.clone(), handle.clone(), window, cx);
                    }
                }
            },
        )
        .absolute()
        .size_full()
    }
}

impl Track {
    fn paint(
        self,
        hitbox: Hitbox,
        visible: bool,
        state: Rc<State>,
        handle: ScrollHandle,
        window: &mut Window,
        cx: &App,
    ) {
        let axis = self.axis;
        let view = window.current_view();
        if !visible {
            // Keep the track hoverable when auto-hidden without blocking clicks underneath.
            window.on_mouse_event(move |_: &MouseMoveEvent, phase, window, cx| {
                if phase.bubble() && hitbox.is_hovered(window) {
                    state.hover.set(Some(axis));
                    state.last.set(Some(Instant::now()));
                    cx.notify(view);
                }
            });
            return;
        }
        let color = if state.drag.get().is_some_and(|(a, _)| a == axis) {
            cx.theme().primary
        } else if state.hover.get() == Some(axis) {
            cx.theme().scrollbar_thumb_hover
        } else {
            cx.theme().scrollbar_thumb
        };
        window.paint_quad(fill(self.thumb, color));
        window.set_cursor_style(CursorStyle::Arrow, &hitbox);
        let drag = {
            let state = state.clone();
            move |position, grab, cx: &mut App| {
                handle.set_offset(self.offset(handle.offset(), position, grab));
                state.last.set(Some(Instant::now()));
                cx.stop_propagation();
                cx.notify(view);
            }
        };
        window.on_mouse_event({
            let state = state.clone();
            let hitbox = hitbox.clone();
            let drag = drag.clone();
            move |event: &MouseDownEvent, phase, window, cx| {
                if phase.bubble() && event.button == MouseButton::Left && hitbox.is_hovered(window)
                {
                    let grab = if self.thumb.contains(&event.position) {
                        let grab = (event.position - self.thumb.origin).along(axis);
                        state.drag.set(Some((axis, grab)));
                        grab
                    } else {
                        self.thumb.size.along(axis) / 2.
                    };
                    drag(event.position, grab, cx);
                }
            }
        });
        // Window listeners keep dragging after leaving the thumb or the window.
        window.on_mouse_event({
            let state = state.clone();
            let drag = drag.clone();
            let hitbox = hitbox.clone();
            move |event: &MouseMoveEvent, phase, window, cx| {
                if !phase.bubble() {
                    return;
                }
                let hovered = hitbox.is_hovered(window);
                if hovered != (state.hover.get() == Some(axis)) {
                    state.hover.set(hovered.then_some(axis));
                    state.last.set(Some(Instant::now()));
                    cx.notify(view);
                }
                if let Some((a, grab)) = state.drag.get()
                    && a == axis
                    && event.dragging()
                {
                    drag(event.position, grab, cx);
                }
            }
        });
        window.on_mouse_event({
            let state = state.clone();
            let drag = drag.clone();
            move |event: &MouseUpEvent, phase, _, cx| {
                if phase.bubble()
                    && event.button == MouseButton::Left
                    && let Some((a, grab)) = state.drag.get()
                    && a == axis
                {
                    state.drag.set(None);
                    drag(event.position, grab, cx);
                }
            }
        });
        window.on_mouse_event(move |event: &TouchDragEvent, phase, window, cx| {
            if !phase.bubble() {
                return;
            }
            if event.phase == TouchPhase::Started
                && !window.default_prevented()
                && self.thumb.contains(&event.start_position)
                && hitbox.is_hovered_at(event.start_position, window)
            {
                state.drag.set(Some((
                    axis,
                    (event.start_position - self.thumb.origin).along(axis),
                )));
            }
            if let Some((a, grab)) = state.drag.get()
                && a == axis
            {
                if matches!(event.phase, TouchPhase::Ended | TouchPhase::Cancelled) {
                    state.drag.set(None);
                }
                if event.phase != TouchPhase::Cancelled {
                    drag(event.position, grab, cx);
                } else {
                    cx.notify(view);
                    cx.stop_propagation();
                }
                window.prevent_default();
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::{Track, WIDTH};
    use gpui_kit::{Along, Axis, Bounds, Point, point, px, size};

    #[test]
    fn thumb_tracks_offsets_on_each_axis_and_clamps_outside_drags() {
        let viewport = Bounds::new(point(px(32.), px(96.)), size(px(400.), px(320.)));
        let limit = point(px(1200.), px(640.));
        let middle = point(px(-600.), px(-320.));
        for axis in [Axis::Horizontal, Axis::Vertical] {
            let track = Track::new(axis, viewport, limit, middle, true).unwrap();
            let grab = px(7.);
            let pointer = track.thumb.origin.apply_along(axis, |n| n + grab);
            let restored = track.offset(middle, pointer, grab);
            assert!((restored.along(axis) - middle.along(axis)).abs() < px(0.001));
            let low = track.offset(middle, point(px(-500.), px(-500.)), grab);
            let high = track.offset(middle, point(px(3000.), px(3000.)), grab);
            assert_eq!(low, middle.apply_along(axis, |_| px(0.)));
            assert_eq!(high, middle.apply_along(axis, |_| -limit.along(axis)));
            if axis == Axis::Horizontal {
                assert_eq!(track.bounds.right(), viewport.right() - WIDTH);
            }
        }
    }

    #[test]
    fn tiny_tracks_and_non_overflowing_content_are_safe() {
        let viewport = Bounds::new(Point::default(), size(px(40.), px(40.)));
        let current = point(px(0.), px(-110.));
        assert!(Track::new(Axis::Vertical, viewport, Point::default(), current, false).is_none());
        let limit = point(px(0.), px(500.));
        let track = Track::new(Axis::Vertical, viewport, limit, current, false).unwrap();
        assert_eq!(track.offset(current, Point::default(), px(6.)), current);
        assert!(track.thumb.top() >= viewport.top());
        assert!(track.thumb.bottom() <= viewport.bottom());
    }
}
