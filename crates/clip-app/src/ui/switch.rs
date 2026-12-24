use super::ActiveTheme;
use gpui_kit::{prelude::FluentBuilder as _, *};

/// Keep GPUI Base's focus traversal, keyboard activation and Switch accessibility role.
#[derive(IntoElement)]
pub struct Switch {
    control: base::Switch,
    checked: bool,
    disabled: bool,
}

impl Switch {
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            control: base::Switch::new(id),
            checked: false,
            disabled: false,
        }
    }

    pub fn checked(mut self, value: bool) -> Self {
        self.checked = value;
        self
    }

    pub fn disabled(mut self, value: bool) -> Self {
        self.disabled = value;
        self
    }

    pub fn accessibility_label(mut self, value: impl Into<SharedString>) -> Self {
        self.control = self.control.accessibility_label(value);
        self
    }

    pub fn on_change(mut self, change: impl Fn(&bool, &mut Window, &mut App) + 'static) -> Self {
        self.control = self
            .control
            .on_change(move |value, _, window, cx| change(&value, window, cx));
        self
    }
}

impl RenderOnce for Switch {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = cx.theme();
        let track = if self.checked { t.primary } else { t.switch };
        let thumb = if self.checked {
            t.primary_foreground
        } else {
            t.switch_thumb
        };
        let ring = t.ring;
        self.control
            .checked(self.checked)
            .disabled(self.disabled)
            .w(px(46.))
            .h(px(30.))
            .rounded_full()
            .border_1()
            .border_color(transparent_black())
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .when(self.disabled, |s| s.opacity(0.5))
            .when(!self.disabled, |s| {
                s.cursor_pointer()
                    .hover(move |s| s.bg(ring.opacity(0.1)))
                    .focus_visible(move |s| s.border_color(ring))
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .w(px(38.))
                    .h(px(22.))
                    .p(px(3.))
                    .rounded_full()
                    .bg(track)
                    .when(self.checked, |s| s.justify_end())
                    .child(div().size(px(16.)).rounded_full().bg(thumb)),
            )
    }
}
