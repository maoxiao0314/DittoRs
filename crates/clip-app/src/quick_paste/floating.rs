use super::*;
use crate::overlay::popup_options;

#[derive(Default)]
pub(super) struct Floating {
    requested: bool,
    opening: bool,
    window: Option<(AnyWindowHandle, WeakEntity<Inspector>)>,
}

struct Inspector(WeakEntity<QuickPasteWindow>);

impl Render for Inspector {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let frame = v_flex()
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
            return frame.child(preview.floating(window, cx));
        }
        frame.child(t::loading())
    }
}

impl Floating {
    pub(super) fn dismiss(&mut self, cx: &mut App) {
        self.requested = false;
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
        #[cfg(target_os = "linux")]
        if crate::Host::wayland() {
            return;
        }
        self.floating.requested = self.can_float();
    }

    fn can_float(&self) -> bool {
        self.active && !self.preview_open && self.config.floating_preview && !self.panel_open()
    }

    pub(super) fn floating_requested(&self) -> bool {
        self.floating.requested && self.can_float()
    }

    fn floating_content(&self) -> Option<&crate::preview::Preview> {
        let preview = self.preview.as_deref()?;
        (self.floating_requested() && self.get(self.selected)?.id == preview.id).then_some(preview)
    }

    pub(super) fn sync_floating(&mut self, window: &mut Window, cx: &mut Cx) {
        if !self.floating_requested() || !window.is_window_active() {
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
                    gpui_kit::open_window(popup_options(360., 380.), cx, move |_, cx| {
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
                    if !this.floating_requested() || !parent.is_visible() {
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
