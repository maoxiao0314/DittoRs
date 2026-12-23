use super::{Message, QuickPasteWindow};
use crate::{design, preferences::Change};
use clip_win32::{Config, Popup};
use gpui_kit::{component::ActiveTheme, *};

pub(super) struct Drag {
    start: Point<Pixels>,
    size: Size<Pixels>,
    preferred: (u32, u32),
    limit: (u32, u32),
    preview: bool,
}

impl Drag {
    fn at(&self, position: Point<Pixels>) -> (u32, u32) {
        let (min_w, min_h) = Config::MIN_SIZE;
        let (max_w, max_h) = self.limit;
        let delta = position - self.start;
        let mut size = self.preferred;
        if max_w >= min_w && delta.x.abs() >= px(1.) {
            let extra = if self.preview {
                Popup::PREVIEW_WIDTH
            } else {
                0
            };
            let width = f32::from(self.size.width + delta.x).round() as u32;
            size.0 = width.saturating_sub(extra).clamp(min_w, max_w);
        }
        if max_h >= min_h && delta.y.abs() >= px(1.) {
            let height = f32::from(self.size.height + delta.y).round() as u32;
            size.1 = height.clamp(min_h, max_h);
        }
        size
    }
}

impl QuickPasteWindow {
    pub(super) fn resize_handle(&self, cx: &Context<Self>) -> Div {
        let motion = cx.listener(|this, event: &MouseMoveEvent, _, _| {
            if let Some(drag) = &this.resizing
                && event.dragging()
            {
                let _ = this
                    .ui
                    .try_send(Message::Resize(drag.at(event.position), false));
            }
        });
        div()
            .relative()
            .w(px(20.))
            .h(px(design::FOOTER))
            .flex_none()
            .border_t_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().muted)
            .cursor_nwse_resize()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    let limit = match crate::native_popup(window)
                        .and_then(|popup| Ok(popup.resize_limit(this.preview_open)?))
                    {
                        Ok(limit) => limit,
                        Err(error) => return this.warn(error.to_string(), cx),
                    };
                    let viewport = window.viewport_size();
                    let preferred = if this.config.remember_size {
                        this.config.popup_size()
                    } else {
                        let extra = if this.preview_open {
                            Popup::PREVIEW_WIDTH
                        } else {
                            0
                        };
                        (
                            (f32::from(viewport.width).round() as u32).saturating_sub(extra),
                            f32::from(viewport.height).round() as u32,
                        )
                    };
                    this.resizing = Some(Drag {
                        start: event.position,
                        size: viewport,
                        preferred,
                        limit,
                        preview: this.preview_open,
                    });
                }),
            )
            .on_mouse_up(MouseButton::Left, cx.listener(Self::finish_resize))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::finish_resize))
            // Win32 captures the pointer until mouse-up. A hovered-only handler would
            // stop receiving moves as soon as the pointer crossed the old window edge.
            .child(
                canvas(
                    |_, _, _| (),
                    move |_, _, window, _| {
                        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                            if phase.bubble() && event.dragging() {
                                motion(event, window, cx);
                            }
                        });
                    },
                )
                .absolute()
                .size_full(),
            )
            .children(
                [
                    (6., 6.),
                    (10., 6.),
                    (6., 10.),
                    (14., 6.),
                    (10., 10.),
                    (6., 14.),
                ]
                .map(|(x, y)| {
                    div()
                        .absolute()
                        .right(px(x))
                        .bottom(px(y))
                        .size(px(2.))
                        .rounded_full()
                        .bg(cx.theme().muted_foreground)
                }),
            )
    }

    fn finish_resize(&mut self, event: &MouseUpEvent, _: &mut Window, _: &mut Context<Self>) {
        if let Some(drag) = self.resizing.take() {
            let _ = self
                .ui
                .try_send(Message::Resize(drag.at(event.position), true));
        }
    }

    pub(crate) fn remember_size(&mut self, (width, height): (u32, u32)) {
        if self.config.remember_size && (width, height) != self.config.popup_size() {
            self.change_preference(Change::Size(width, height));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Config, Drag};
    use gpui_kit::{point, px, size};

    #[test]
    fn drag_changes_only_moved_axes_and_never_persists_a_clamped_axis() {
        let drag = Drag {
            start: point(px(800.), px(450.)),
            size: size(px(820.), px(460.)),
            preview: true,
            preferred: (660, 540),
            limit: Config::MAX_SIZE,
        };
        assert_eq!(drag.at(drag.start), (660, 540));
        assert_eq!(drag.at(point(px(800.), px(485.))), (660, 495));
        assert_eq!(drag.at(point(px(918.), px(450.))), (578, 540));
        assert_eq!(drag.at(point(px(-33.), px(-1.))), Config::MIN_SIZE);
        assert_eq!(drag.at(point(px(9000.), px(9000.))), Config::MAX_SIZE);
        let constrained = Drag {
            limit: (450, 600),
            ..drag
        };
        assert_eq!(constrained.at(point(px(1050.), px(680.))), (660, 600));
    }
}
