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

pub(crate) fn floating_layout(window: &Window) -> Result<()> {
    use clip_core::model::ClipItem;
    let dir = tempfile::tempdir()?;
    let mut store = clip_store::Store::open(dir.path())?;
    let ids = store.insert_batch(&[
        ClipItem::text("短句"),
        ClipItem::text(r#"{"language":"中文 English","total":42}"#),
        ClipItem::text(&"Long text 这是合成内容 ".repeat(90)),
        ClipItem::text(&"全文检索\n".repeat(10_000)),
        ClipItem::text("#D97757"),
    ])?;
    let reader = store.reader()?;
    let theme = SyntaxPalette::default_light();
    let card = |i: usize| super::build(&reader, ids[i], false, &theme, None, &Default::default());
    let room = (800, 640);
    let short = card(0)?.floating_size(window, room);
    let code = card(1)?.floating_size(window, room);
    let text = card(2)?;
    let long = text.floating_size(window, room);
    let huge = card(3)?.floating_size(window, (216, 212));
    let color = card(4)?.floating_size(window, room);
    assert!(short.1 < code.1 && code.1 < long.1);
    assert!(short.0 < long.0 && color.1 < code.1);
    assert!(long.1 <= 380 && huge.0 <= 216 && huge.1 <= 212);
    let mut strip = card(2)?;
    strip.kind = clip_core::model::FormatKind::Image;
    strip.dimensions = Some((4200, 30));
    strip.image = Some(super::render_image(image::RgbaImage::new(4200, 30)));
    for room in [room, (392, 640), (216, 212)] {
        assert_eq!(
            strip.floating_size(window, room),
            text.floating_size(window, room)
        );
    }
    assert!(strip.image.is_some() && strip.has_ocr());
    assert_eq!(strip.ocr_text(), "Long text 这是合成内容 ".repeat(90));
    Ok(())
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
