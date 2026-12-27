use super::{Body, SyntaxPalette, contain_wheel};
use gpui_kit::{
    AppContext, AsyncApp, Context, InteractiveElement, IntoElement, ParentElement, PlatformInput,
    Render, Result, ScrollDelta, ScrollEvent, ScrollHandle, StatefulInteractiveElement, Styled,
    UniformListScrollHandle, Window, div, point, px,
};
use std::sync::Arc;

struct Nested {
    outer: ScrollHandle,
    inner: UniformListScrollHandle,
    body: Arc<Body>,
}

impl Render for Nested {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .id("metadata")
            .overflow_y_scroll()
            .track_scroll(&self.outer)
            .child(
                contain_wheel(div().w_full())
                    .child(self.body.render(1, false, true).track_scroll(&self.inner)),
            )
            .child(div().h(px(1000.)))
    }
}

pub(crate) async fn nested_ocr_wheel(cx: &mut AsyncApp) -> Result<()> {
    let (handle, view) = cx
        .update(|cx| {
            gpui_kit::open_window(crate::overlay::popup_options(320., 240.), cx, |_, cx| {
                cx.new(|_| Nested {
                    inner: UniformListScrollHandle::new(),
                    outer: ScrollHandle::new(),
                    body: Arc::new(Body::new(
                        "Synthetic OCR\n".repeat(100),
                        &SyntaxPalette::default_light(),
                    )),
                })
            })
        })
        .await?;
    handle.update(cx, |_, window, cx| {
        window.draw(cx).clear(cx);
        let outer = view.read(cx).outer.clone();
        let inner = view.read(cx).inner.0.borrow().base_handle.clone();
        let mut wheel = |position, dy| {
            window.dispatch_event(
                PlatformInput::Scroll(ScrollEvent {
                    position,
                    delta: ScrollDelta::Pixels(point(px(0.), px(dy))),
                    ..Default::default()
                }),
                cx,
            );
            window.draw(cx).clear(cx);
        };
        wheel(inner.bounds().center(), -40.);
        assert!(inner.offset().y < px(0.));
        assert_eq!(outer.offset().y, px(0.));
        wheel(inner.bounds().center(), 40.);
        assert_eq!(inner.offset().y, px(0.));
        assert_eq!(outer.offset().y, px(0.));
        wheel(point(px(60.), px(160.)), -40.);
        assert!(outer.offset().y < px(0.));
        window.remove_window();
    })
}
