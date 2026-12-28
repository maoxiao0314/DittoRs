use super::*;
use crate::overlay::popup_options;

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
            .bg(theme.background)
            .text_color(theme.foreground)
            .font(design::ui())
            .text_size(px(13.))
            .p(px(12.))
            .gap(px(8.));
        if let Some(owner) = self.0.upgrade()
            && let Some(preview) = owner.read(cx).floating_content()
        {
            return frame.child(preview.floating(window, cx, self.0.clone()));
        }
        frame.child(t::loading())
    }
}

impl Floating {
    pub(super) fn dismiss(&mut self, cx: &mut App) {
        self.target = None;
        self.closing = None;
        if let Some((handle, _)) = self.window.take() {
            cx.defer(move |cx| {
                let _ = handle.update(cx, |_, window, _| window.remove_window());
            });
        }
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

    pub(super) fn leave_floating(&mut self, cx: &mut Cx) {
        if !matches!(self.floating.target, Some(Target::Hover { .. })) {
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

    pub(super) fn sync_floating(&mut self, window: &mut Window, cx: &mut Cx) {
        if !self.floating_requested()
            || !window.is_window_active()
            || (matches!(self.floating.target, Some(Target::Hover { .. }))
                && self.preview_row().is_none())
        {
            self.floating.dismiss(cx);
            return;
        }
        if self.floating.window.is_some()
            || self.floating.opening
            || self.floating_content().is_none()
        {
            return;
        }
        let Ok(parent) = crate::native_popup(window) else {
            return;
        };
        self.floating.opening = true;
        // Opening may span several selection changes. Only the owning view holds the payload.
        cx.spawn(async move |owner, cx| {
            let weak = owner.clone();
            let opened = cx
                .update(|cx| {
                    gpui_kit::open_window(popup_options(360., 380.), cx, move |window, cx| {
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
            let ready = owner
                .update(cx, |this, cx| {
                    this.floating.opening = false;
                    if this.floating_content().is_none() || !parent.is_visible() {
                        return false;
                    }
                    this.floating.window = Some((handle, inspector.downgrade()));
                    this.floating.refresh(cx);
                    true
                })
                .unwrap_or(false);
            if !ready {
                let _ = handle.update(cx, |_, window, _| window.remove_window());
                return;
            }
            let dark = cx.update(|cx| cx.theme().is_dark());
            if crate::overlay::show(handle, cx, |popup| popup.show_preview(parent, dark)).is_err() {
                let _ = owner.update(cx, |this, cx| this.floating.dismiss(cx));
            }
        })
        .detach();
    }
}
