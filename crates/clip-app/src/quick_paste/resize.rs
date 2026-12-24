use super::{Message, QuickPasteWindow};
use crate::preferences::Change;
use crate::ui::ActiveTheme;
use clip_platform::PopupWindow as _;
use clip_platform::{NativeResize, ResizeFrame};
use gpui_kit::*;

const GRIP: f32 = 16.;

pub(super) fn supported() -> bool {
    #[cfg(target_os = "linux")]
    {
        !crate::Host::wayland()
    }
    #[cfg(not(target_os = "linux"))]
    true
}

pub(super) fn in_grip(event: &MouseDownEvent, window: &Window) -> bool {
    let bounds = window.viewport_size();
    supported()
        && event.position.x >= bounds.width - px(GRIP)
        && event.position.y >= bounds.height - px(GRIP)
}

pub(super) struct Drag {
    start: Point<Pixels>,
    scale: f32,
    frame: ResizeFrame,
    last: Option<NativeResize>,
}

impl Drag {
    fn at(&self, position: Point<Pixels>) -> NativeResize {
        let delta = position - self.start;
        let physical = |d: Pixels| (f32::from(d) * self.scale).round() as i32;
        self.frame.drag(physical(delta.x), physical(delta.y))
    }
}

impl QuickPasteWindow {
    pub(super) fn resize_handle(&self, cx: &Context<Self>) -> Div {
        let motion = cx.listener(|this, event: &MouseMoveEvent, _, _| {
            if let Some(drag) = &mut this.resizing
                && event.dragging()
            {
                let next = drag.at(event.position);
                if drag.last != Some(next) {
                    drag.last = Some(next);
                    let _ = this.ui.try_send(Message::Resize(next, false));
                }
            }
        });
        div()
            .absolute()
            .right_0()
            .bottom_0()
            .size(px(GRIP))
            .occlude()
            .cursor_nwse_resize()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    let preferred = this.config.remember_size.then(|| this.config.popup_size());
                    let frame = match crate::native_popup(window)
                        .and_then(|popup| Ok(popup.resize_frame(this.preview_open, preferred)?))
                    {
                        Ok(frame) => frame,
                        Err(error) => return this.warn(error.to_string(), cx),
                    };
                    this.resizing = Some(Drag {
                        start: event.position,
                        scale: window.scale_factor(),
                        frame,
                        last: None,
                    });
                    cx.stop_propagation();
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
