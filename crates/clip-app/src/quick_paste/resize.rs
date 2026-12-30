use super::{Cx, Message, QuickPasteWindow};
use crate::preferences::Change;
use clip_platform::{
    NativeResize, PopupWindow as _, ResizeFrame,
    geometry::{Edge, RESIZE_BAND},
};
use gpui_kit::*;

const BAND: f32 = RESIZE_BAND as f32;

pub(super) fn can_position() -> bool {
    #[cfg(target_os = "linux")]
    {
        !crate::Host::wayland()
    }
    #[cfg(not(target_os = "linux"))]
    true
}

pub(super) fn in_grip(event: &MouseDownEvent, window: &Window) -> bool {
    let size = window.viewport_size();
    event.position.x < px(BAND)
        || event.position.y < px(BAND)
        || event.position.x >= size.width - px(BAND)
        || event.position.y >= size.height - px(BAND)
}

pub(super) struct Drag {
    pub(super) edge: Edge,
    start: Point<Pixels>,
    size: Size<Pixels>,
    scale: f32,
    frame: ResizeFrame,
    last: NativeResize,
    pending: Option<NativeResize>,
}

impl Drag {
    fn at(&self, position: Point<Pixels>, size: Size<Pixels>, released: bool) -> NativeResize {
        let mut delta = position - self.start;
        // GPUI reports local positions. For a moving origin, reconstruct the
        // pointer displacement from the fixed opposite edge of the viewport.
        let (x, y) = self.edge.axes();
        if x < 0 {
            delta.x += self.size.width - size.width;
        }
        if y < 0 {
            delta.y += self.size.height - size.height;
        }
        let physical = |d: Pixels| (f32::from(d) * self.scale).round() as i32;
        self.frame
            .drag(self.edge, physical(delta.x), physical(delta.y), released)
    }
}

fn band(edge: Edge) -> Div {
    let (x, y) = edge.axes();
    let el = div().absolute().occlude();
    let el = match x {
        -1 => el.left_0().w(px(BAND)),
        1 => el.right_0().w(px(BAND)),
        _ => el.left(px(BAND)).right(px(BAND)),
    };
    let el = match y {
        -1 => el.top_0().h(px(BAND)),
        1 => el.bottom_0().h(px(BAND)),
        _ => el.top(px(BAND)).bottom(px(BAND)),
    };
    match (x, y) {
        (0, _) => el.cursor_ns_resize(),
        (_, 0) => el.cursor_ew_resize(),
        _ if x == y => el.cursor_nwse_resize(),
        _ => el.cursor_nesw_resize(),
    }
}

impl QuickPasteWindow {
    pub(super) fn flush_resize(&mut self) {
        if let Some(drag) = &mut self.resizing
            && let Some(next) = drag.pending.take()
            && next != drag.last
            && self.ui.try_send(Message::Resize(next, false)).is_ok()
        {
            drag.last = next;
        }
    }

    pub(super) fn resize_edges(&self, root: Div, cx: &Cx) -> Div {
        let motion = cx.listener(|this, event: &MouseMoveEvent, window, cx| {
            let Some(drag) = &mut this.resizing else {
                // A captured pointer can leave the popup before crossing the row drag threshold.
                return this.track_drag(event, None);
            };
            if !event.dragging() {
                return;
            }
            // Compute against the viewport that received the event. Only resize the
            // swap chain once per frame, even if the pointer crosses many pixels.
            let next = drag.at(event.position, window.viewport_size(), false);
            if drag.pending.is_none() && next == drag.last {
                return;
            }
            if drag.pending.replace(next).is_none() {
                cx.on_next_frame(window, |this, _, _| this.flush_resize());
            }
        });
        let finish = cx.listener(|this, event: &MouseUpEvent, window, _| {
            if event.button != MouseButton::Left {
                return;
            }
            this.cancel_drag();
            if let Some(drag) = this.resizing.take() {
                let _ = this.ui.try_send(Message::Resize(
                    drag.at(event.position, window.viewport_size(), true),
                    true,
                ));
            }
        });
        root.children(Edge::ALL.map(|edge| {
            band(edge).on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    #[cfg(target_os = "linux")]
                    if crate::Host::wayland() {
                        this.compositor_resize(edge, window, cx);
                        return;
                    }
                    let preferred = this.config.remember_size.then(|| this.config.popup_size());
                    let frame = match crate::native_popup(window)
                        .and_then(|popup| Ok(popup.resize_frame(this.preview_open, preferred)?))
                    {
                        Ok(frame) => frame,
                        Err(error) => return this.warn(error.to_string(), cx),
                    };
                    this.resizing = Some(Drag {
                        edge,
                        start: event.position,
                        size: window.viewport_size(),
                        scale: window.scale_factor(),
                        last: frame.drag(edge, 0, 0, false),
                        frame,
                        pending: None,
                    });
                }),
            )
        }))
        .child(pointer_capture(motion, finish))
    }

    #[cfg(target_os = "linux")]
    fn compositor_resize(&mut self, edge: Edge, window: &mut Window, cx: &mut Cx) {
        use clip_platform::{Config, geometry::PREVIEW_WIDTH};
        use std::time::Duration;
        // Wayland gives the compositor the pointer grab. Persist the last
        // configure event after it settles, never a synthetic global position.
        let mut pending = None;
        self.configure = Some(cx.observe_window_bounds(window, move |this, window, cx| {
            if !this.active
                || !this.config.remember_size
                || window.is_maximized()
                || window.is_fullscreen()
            {
                return;
            }
            let size = window.viewport_size();
            let extra = if this.preview_open { PREVIEW_WIDTH } else { 0 };
            let width = (f32::from(size.width).round() as u32)
                .saturating_sub(extra)
                .clamp(Config::MIN_SIZE.0, Config::MAX_SIZE.0);
            let height = (f32::from(size.height).round() as u32)
                .clamp(Config::MIN_SIZE.1, Config::MAX_SIZE.1);
            let timer = cx.background_executor().timer(Duration::from_millis(180));
            drop(pending.replace(cx.spawn(async move |this, cx| {
                timer.await;
                let _ = this.update(cx, |this, _| this.remember_size((width, height)));
            })));
        }));
        window.start_window_resize(match edge {
            Edge::TopLeft => ResizeEdge::TopLeft,
            Edge::Top => ResizeEdge::Top,
            Edge::TopRight => ResizeEdge::TopRight,
            Edge::Left => ResizeEdge::Left,
            Edge::Right => ResizeEdge::Right,
            Edge::BottomLeft => ResizeEdge::BottomLeft,
            Edge::Bottom => ResizeEdge::Bottom,
            Edge::BottomRight => ResizeEdge::BottomRight,
        });
    }

    pub(crate) fn remember_size(&mut self, (width, height): (u32, u32)) {
        if self.config.remember_size && (width, height) != self.config.popup_size() {
            self.change_preference(Change::Size(width, height));
        }
    }
}

/// Track a captured mouse even when a fast movement leaves the originating window.
pub(super) fn pointer_capture(
    motion: impl Fn(&MouseMoveEvent, &mut Window, &mut App) + 'static,
    finish: impl Fn(&MouseUpEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |_, _, window, _| {
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                if phase.capture() {
                    motion(event, window, cx);
                }
            });
            window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                if phase.capture() {
                    finish(event, window, cx);
                }
            });
        },
    )
    .absolute()
    .size_full()
}

#[cfg(test)]
mod tests {
    use super::{Drag, Edge, ResizeFrame};
    use clip_platform::{
        Config,
        geometry::{Rect, scaled},
    };
    use gpui_kit::{point, px, size};

    #[test]
    fn rapid_left_resize_from_minimum_keeps_the_opposite_edge_fixed() {
        for dpi in [96, 120, 144] {
            let scale = dpi as f32 / 96.;
            let width = scaled(Config::MIN_SIZE.0, dpi);
            let rect = Rect {
                left: -1200,
                top: 0,
                right: -1200 + width,
                bottom: 480,
            };
            let work = Rect {
                left: -1920,
                top: 0,
                right: 0,
                bottom: 1080,
            };
            let frame = ResizeFrame::new(rect, work, dpi, false, None);
            let mut viewport = size(px(width as f32 / scale), px(480. / scale));
            let drag = Drag {
                edge: Edge::Left,
                start: point(px(3.), px(100.)),
                size: viewport,
                scale,
                last: frame.drag(Edge::Left, 0, 0, false),
                frame,
                pending: None,
            };
            // Many pointer packets can arrive between two presented frames.
            let mut displayed = 0;
            for distance in 1..=580 {
                let local = drag.start - point(px((distance - displayed) as f32 / scale), px(0.));
                let next = drag.at(local, viewport, false).outer;
                assert_eq!(
                    (next.x, next.width),
                    (rect.left - distance, width + distance)
                );
                assert_eq!(next.x + next.width, rect.right);
                if distance % 29 == 0 {
                    displayed = distance;
                    viewport.width = px(next.width as f32 / scale);
                }
            }
        }
    }
}
