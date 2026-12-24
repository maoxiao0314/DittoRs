use super::ActiveTheme;
use gpui_kit::*;

pub struct Tooltip(SharedString);

impl Tooltip {
    pub fn text(value: impl Into<SharedString>) -> impl Fn(&mut Window, &mut App) -> AnyView {
        let text = value.into();
        Self::lazy(move || text.clone())
    }

    pub fn lazy<T: Into<SharedString>>(
        text: impl Fn() -> T,
    ) -> impl Fn(&mut Window, &mut App) -> AnyView {
        move |_, cx| cx.new(|_| Self(text().into())).into()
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
