pub use gpui_kit::base::{Scrollbar, ScrollbarMode};
use gpui_kit::*;

pub trait ScrollableElement {
    fn overflow_scrollbar(self) -> Stateful<Div>;
    fn overflow_y_scrollbar(self) -> Stateful<Div>;
}

impl ScrollableElement for Stateful<Div> {
    fn overflow_scrollbar(self) -> Stateful<Div> {
        viewport(self, true)
    }
    fn overflow_y_scrollbar(self) -> Stateful<Div> {
        viewport(self, false)
    }
}

// Keep each preview or settings tab's layout constraints on the viewport.
// The inner content must be free to grow beyond it on the scrolling axes.
fn viewport(mut content: Stateful<Div>, horizontal: bool) -> Stateful<Div> {
    let id = Element::id(&content).unwrap_or_else(|| "scroll".into());
    let mut frame = div().id((id, "viewport")).relative().overflow_hidden();
    let layout = content.style();
    let root = frame.style();
    root.size = std::mem::take(&mut layout.size);
    root.min_size = std::mem::take(&mut layout.min_size);
    root.max_size = std::mem::take(&mut layout.max_size);
    root.flex_basis = layout.flex_basis.take();
    root.flex_shrink = layout.flex_shrink.take();
    root.flex_grow = layout.flex_grow.take();
    frame.child(Area {
        content,
        horizontal,
    })
}

#[derive(IntoElement)]
struct Area {
    content: Stateful<Div>,
    horizontal: bool,
}

impl RenderOnce for Area {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let state = window.use_keyed_state("offset", cx, |_, _| ScrollHandle::new());
        let handle = state.read(cx);
        let area = div().id("area").size_full().flex().track_scroll(handle);
        let content = self.content.flex_none().min_size_full();
        let (area, bar) = if self.horizontal {
            (area.items_start().overflow_scroll(), Scrollbar::new(handle))
        } else {
            (
                area.flex_col().overflow_y_scroll(),
                Scrollbar::vertical(handle),
            )
        };
        div()
            .relative()
            .size_full()
            .child(area.child(content))
            .child(div().absolute().inset_0().child(bar))
    }
}
