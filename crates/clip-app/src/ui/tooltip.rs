use super::ActiveTheme;
use gpui_kit::*;

pub struct Tooltip(SharedString);

impl Tooltip {
    pub fn new(value: impl Into<SharedString>) -> Self {
        Self(value.into())
    }

    pub fn build(self, _: &mut Window, cx: &mut App) -> AnyView {
        cx.new(|_| self).into()
    }
}

impl Render for Tooltip {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme();
        div()
            .max_w(px(360.))
            .py(px(5.))
            .px(px(9.))
            .rounded(px(6.))
            .shadow_sm()
            .border_1()
            .border_color(t.border)
            .bg(t.popover)
            .text_color(t.foreground)
            .text_size(px(12.))
            .font(font(t.font_family.clone()))
            .line_height(px(18.))
            .child(self.0.clone())
    }
}
