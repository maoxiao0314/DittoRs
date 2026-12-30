use super::*;
use crate::overlay::popup_at;

#[derive(Clone, Copy)]
enum Target {
    Selection,
    Hover { index: usize, id: i64 },
}

#[derive(Default)]
pub(super) struct Floating {
    target: Option<Target>,
    closing: Option<Task<()>>,
    opening: bool,
    inside: bool,
    pub(super) no_room: bool,
    placed: Option<(u64, u32, bool)>,
    window: Option<(AnyWindowHandle, WeakEntity<Inspector>)>,
}

struct Inspector(WeakEntity<QuickPasteWindow>);

impl Render for Inspector {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let frame = v_flex()
            .id("floating-inspector")
            .on_hover(cx.listener(|this, inside: &bool, _, cx| {
                let _ = this.0.update(cx, |view, cx| {
                    view.floating.inside = *inside;
                    if *inside {
                        view.floating.closing = None;
                        view.hover_task = None;
                    } else if view.hovered.is_none() {
                        // A newly shown window reports an initial outside state
                        // while the pointer is still over the source row.
                        view.leave_floating(cx);
                    }
                });
            }))
            .size_full()
            .overflow_hidden()
            .bg(theme.popover)
            .text_color(theme.foreground)
            .font(design::ui())
            .text_size(px(13.));
        if let Some(owner) = self.0.upgrade()
            && let Some(preview) = owner.read(cx).floating_content()
        {
            let frame = if preview.image.is_some() && crate::capabilities().drag_out {
                let motion = cx.listener(|this, event: &MouseMoveEvent, window, cx| {
                    let _ = this.0.update(cx, |view, _| {
                        if view.drag_source.is_some()
                            && let Ok(popup) = crate::native_popup(window)
                        {
                            view.track_drag(event, Some(popup));
                        }
                    });
                });
                let finish = cx.listener(|this, event: &MouseUpEvent, _, cx| {
                    if event.button == MouseButton::Left {
                        let _ = this.0.update(cx, |view, cx| {
                            view.cancel_drag();
                            view.finish_drag(cx);
                        });
                    }
                });
                frame
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, event: &MouseDownEvent, _, cx| {
                            let _ = this.0.update(cx, |view, _| {
                                view.cancel_drag();
                                view.drag_source =
                                    view.preview_row().map(|row| (row.replay, event.position));
                                view.floating.closing = None;
                            });
                        }),
                    )
                    .child(resize::pointer_capture(motion, finish))
            } else {
                frame
            };
            return frame.child(preview.floating(window, cx, self.0.clone()));
        }
        frame.justify_center().items_center().child(t::loading())
    }
}

impl Floating {
    pub(super) fn dismiss(&mut self, cx: &mut App) {
        self.target = None;
        self.inside = false;
        self.placed = None;
        self.closing = None;
        if let Some((handle, _)) = self.window.take() {
            cx.defer(move |cx| {
                let _ = handle.update(cx, |_, window, _| window.remove_window());
            });
        }
    }

    pub(super) fn remeasure(&mut self) {
        self.placed = None;
    }

    pub(super) fn mounted(&self) -> bool {
        self.window.is_some()
    }

    pub(super) fn refresh(&self, cx: &mut App) {
        if let Some((_, view)) = &self.window {
            cx.notify(view.entity_id());
        }
    }
}

impl QuickPasteWindow {
    pub(super) fn request_floating(&mut self) {
        self.floating.closing = None;
        self.floating.target = self.can_float().then_some(Target::Selection);
    }

    pub(super) fn float_hover(&mut self, index: usize, id: i64) {
        self.floating.closing = None;
        self.floating.target = Some(Target::Hover { index, id });
    }

    pub fn finish_drag(&mut self, cx: &mut Cx) {
        self.drag_dispatched = false;
        self.drag_source = None;
        if !self.floating.inside && self.hovered.is_none() {
            self.leave_floating(cx);
        }
    }

    pub(super) fn leave_floating(&mut self, cx: &mut Cx) {
        if self.drag_source.is_some()
            || self.drag_dispatched
            || !matches!(self.floating.target, Some(Target::Hover { .. }))
        {
            return;
        }
        if self.floating.window.is_none() {
            self.floating.dismiss(cx);
            cx.notify();
            return;
        }
        // Keep the inspector alive while crossing the gap between native windows.
        self.floating.closing = Some(cx.spawn(async move |owner, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(350))
                .await;
            let _ = owner.update(cx, |view, cx| {
                view.floating.dismiss(cx);
                cx.notify();
            });
        }));
    }

    pub(super) fn can_float(&self) -> bool {
        self.active
            && !self.preview_open
            && self.config.floating_preview
            && !self.floating.no_room
            && !self.panel_open()
            && resize::can_position()
    }

    pub(super) fn floating_requested(&self) -> bool {
        self.floating.target.is_some() && self.can_float()
    }

    pub(super) fn preview_row(&self) -> Option<&HistoryRow> {
        if !self.preview_open
            && let Some(Target::Hover { index, id }) = self.floating.target
        {
            return self.get(index).filter(|row| row.id == id);
        }
        self.get(self.selected)
    }

    fn floating_content(&self) -> Option<&crate::preview::Preview> {
        let preview = self.preview.as_deref()?;
        (!preview.sensitive && self.floating_requested() && self.preview_id()? == preview.id)
            .then_some(preview)
    }

    fn floating_anchor(&self) -> u32 {
        let index = match self.floating.target {
            Some(Target::Hover { index, .. }) => index,
            _ => self.selected,
        };
        let list = &self.scroll.0.borrow().base_handle;
        let bounds = list.bounds();
        let offset = f32::from(list.offset().y) + (index as f32 + 0.5) * self.row_height();
        (f32::from(bounds.origin.y) + offset.clamp(0., bounds.size.height.into())).round() as u32
    }

    pub(super) fn sync_floating(&mut self, window: &mut Window, cx: &mut Cx) {
        if !self.floating_requested()
            || !window.is_window_active()
            || (matches!(self.floating.target, Some(Target::Hover { .. }))
                && self.preview_row().is_none())
        {
            self.floating.dismiss(cx);
            return;
        }
        let Some(preview) = self.floating_content() else {
            return;
        };
        let dark = cx.theme().is_dark();
        let row_y = self.floating_anchor();
        let key = (self.preview_ticket, row_y, dark);
        if self.floating.opening || self.floating.placed == Some(key) {
            return;
        }
        let Ok(parent) = crate::native_popup(window) else {
            return;
        };
        let Ok(frame) = parent
            .resize_frame(false, None)
            .and_then(|region| region.preview(row_y, |room| preview.floating_size(window, room)))
        else {
            self.floating.dismiss(cx);
            self.floating.no_room = true;
            self.regions.list(cx);
            return;
        };
        let existing = self.floating.window.clone();
        let scale = window.scale_factor();
        self.floating.opening = true;
        // Native placement can synchronously re-enter GPUI. Reuse the same
        // inspector, and never publish an older request after the next hover.
        cx.spawn(async move |owner, cx| {
            let new = existing.is_none();
            let (handle, inspector) = if let Some(window) = existing {
                window
            } else {
                let weak = owner.clone();
                let (w, h) = frame.logical;
                // X11 maps the window during creation. Starting at (0, 0) can
                // cover the hovered row and cancel the preview before placement.
                let origin = point(
                    px(frame.outer.x as f32 / scale),
                    px(frame.outer.y as f32 / scale),
                );
                let bounds = Bounds::new(origin, size(px(w as f32), px(h as f32)));
                let opened = cx
                    .update(|cx| {
                        gpui_kit::open_window(popup_at(bounds), cx, move |window, cx| {
                            window.set_window_title(t::settings::floating_preview());
                            cx.new(|_| Inspector(weak))
                        })
                    })
                    .await;
                let Ok((handle, inspector)) = opened else {
                    let _ = owner.update(cx, |this, cx| {
                        this.floating.opening = false;
                        this.floating.dismiss(cx);
                    });
                    return;
                };
                (handle, inspector.downgrade())
            };
            let ready = owner
                .update(cx, |this, cx| {
                    this.floating.opening = false;
                    if !parent.is_visible()
                        || this.floating_content().is_none()
                        || this.preview_ticket != key.0
                        || (!new && !this.floating.mounted())
                    {
                        cx.notify();
                        return false;
                    }
                    this.floating.window = Some((handle, inspector));
                    this.floating.placed = Some(key);
                    this.floating.refresh(cx);
                    true
                })
                .unwrap_or(false);
            if !ready {
                if new {
                    let _ = handle.update(cx, |_, window, _| window.remove_window());
                }
                return;
            }
            if crate::overlay::show(handle, cx, |popup| popup.show_preview(frame, dark)).is_err() {
                let _ = owner.update(cx, |this, cx| this.floating.dismiss(cx));
            }
        })
        .detach();
    }
}
