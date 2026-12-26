use super::*;

impl Field {
    fn paint(
        &mut self,
        bounds: Bounds<Pixels>,
        style: TextStyle,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.options.disabled {
            w.handle_input(
                &self.focus,
                ElementInputHandler::new(bounds, cx.entity()),
                cx,
            );
        }
        let focused = self.focus.is_focused(w) && !self.options.disabled;
        // Continue a selection beyond the field, including past the window edge.
        if focused && self.view.dragging {
            let drag = cx.listener(Self::drag);
            w.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                if phase.capture() && event.dragging() {
                    drag(event, window, cx);
                }
            });
        }
        let theme = cx.theme();
        let (hint_color, selection_color, caret_color) =
            (theme.muted_foreground, theme.selection, theme.primary);
        let doc = &self.doc;
        let view = &mut self.view;
        view.bounds = bounds;
        view.lines.clear();
        let height = style.line_height_in_pixels(w.rem_size()).max(px(1.));
        view.height = height;
        let active = view.row(doc.cursor.head);
        if view.reveal {
            let top = height * active as f32;
            view.offset.y = view
                .offset
                .y
                .min(top)
                .max(top + height - bounds.size.height);
        }
        view.offset.y = view
            .offset
            .y
            .min(height * (view.starts.len() as f32) - bounds.size.height)
            .max(px(0.));
        let first = (view.offset.y / height).floor() as usize;
        view.max_x = px(0.);
        let count = (bounds.size.height / height).ceil() as usize + 1;
        for row in first..(first + count).min(view.starts.len().max(1)) {
            let span = doc.displayed_range(view.range(&doc.text, row), row == active);
            let hint = doc.text.is_empty();
            let text: SharedString = if hint {
                self.placeholder.clone()
            } else {
                doc.visible(span.clone()).into()
            };
            let run = TextRun {
                len: text.len(),
                font: style.font(),
                color: if hint { hint_color } else { style.color },
                ..Default::default()
            };
            let shape = w.text_system().shape_line(
                text,
                style.font_size.to_pixels(w.rem_size()),
                &[run],
                None,
            );
            view.max_x = view.max_x.max(shape.width() + px(2.) - bounds.size.width);
            let y = if self.options.multiline {
                height * row as f32 - view.offset.y
            } else {
                (bounds.size.height - height) * 0.5
            };
            let line = Line {
                start: span.start,
                end: span.end,
                origin: point(bounds.origin.x, bounds.origin.y + y),
                shape,
            };
            if view.reveal && active == row {
                let x = line.x(doc, doc.cursor.head) - bounds.origin.x;
                view.offset.x = view
                    .offset
                    .x
                    .min(x)
                    .max(x + px(2.) - bounds.size.width)
                    .max(px(0.));
            }
            view.lines.push(line);
        }
        // Resolve the caret's horizontal scroll before painting any row.
        view.offset.x = view.offset.x.min(view.max_x);
        let selection = doc.cursor.range();
        for (row, line) in (first..).zip(&mut view.lines) {
            if style.text_align == TextAlign::Right && line.shape.width() < bounds.size.width {
                line.origin.x += bounds.size.width - line.shape.width() - px(1.);
            } else {
                line.origin.x -= view.offset.x;
            }
            if focused
                && !selection.is_empty()
                && selection.start < line.end
                && selection.end > line.start
            {
                w.paint_quad(fill(
                    line.bounds(doc, selection.clone(), height),
                    selection_color,
                ));
            }
            let _ = line
                .shape
                .paint(line.origin, height, TextAlign::Left, None, w, cx);
            if let Some(preedit) = &doc.marked
                && preedit.start < line.end
                && preedit.end > line.start
            {
                let mut rect = line.bounds(doc, preedit.clone(), height);
                rect.origin.y += height - px(1.);
                rect.size.height = px(1.);
                w.paint_quad(fill(rect, caret_color));
            }
            if focused && row == active {
                let x = line.x(doc, doc.cursor.head);
                w.paint_quad(fill(
                    Bounds::new(point(x, line.origin.y), size(px(1.5), height)),
                    caret_color,
                ));
            }
        }
        view.reveal = false;
    }
}

impl Render for Field {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focused = self.focus.is_focused(window);
        let t = cx.theme();
        let entity = cx.entity();
        let mut root = div()
            .size_full()
            .flex()
            .items_center()
            .overflow_hidden()
            .gap(px(4.));
        if self.options.appearance {
            root = root
                .bg(t.popover)
                .rounded(px(6.))
                .px(px(8.))
                .border_1()
                .border_color(if focused { t.ring } else { t.border });
        }
        if self.options.disabled {
            root = root.opacity(0.55);
        }
        let mut row = root.track_focus(&self.focus).child(
            div().flex_1().min_w_0().h_full().overflow_hidden().child(
                canvas(
                    |_, w, _| w.text_style(),
                    move |b, style, w, cx| {
                        w.with_content_mask(Some(ContentMask { bounds: b }), |w| {
                            entity.update(cx, |this, cx| this.paint(b, style, w, cx))
                        });
                    },
                )
                .size_full(),
            ),
        );
        if self.options.disabled {
            return row;
        }
        let end_drag = || cx.listener(|this, _: &MouseUpEvent, _, _| this.view.dragging = false);
        row = row
            .cursor(CursorStyle::IBeam)
            .on_key_down(cx.listener(Self::key))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::down))
            .on_mouse_up(MouseButton::Left, end_drag())
            .on_mouse_up_out(MouseButton::Left, end_drag())
            .on_scroll(cx.listener(Self::scroll));
        if self.options.cleanable && !self.doc.text.is_empty() {
            row = row.child(
                div()
                    .id("clear")
                    .cursor_pointer()
                    .text_color(t.muted_foreground)
                    .size(px(20.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(4.))
                    .hover(|s| s.bg(t.list_active).text_color(t.foreground))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, w, cx| {
                            this.focus(w, cx);
                            this.replace(Some(0..this.doc.text.len()), "", false, None, w, cx);
                            cx.stop_propagation();
                            w.prevent_default();
                        }),
                    )
                    .child("×"),
            );
        }
        row
    }
}

#[derive(IntoElement)]
pub struct FieldView<const M: bool> {
    field: Entity<Field>,
    style: StyleRefinement,
    options: Options,
}
impl<const M: bool> Styled for FieldView<M> {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}
impl<const M: bool> FieldView<M> {
    pub fn new(field: &Entity<Field>) -> Self {
        Self {
            field: field.clone(),
            style: Default::default(),
            options: Options {
                appearance: true,
                multiline: M,
                ..Options::default()
            },
        }
    }
    pub fn cleanable(mut self, v: bool) -> Self {
        self.options.cleanable = v;
        self
    }
    pub fn appearance(mut self, v: bool) -> Self {
        self.options.appearance = v;
        self
    }
    pub fn disabled(mut self, v: bool) -> Self {
        self.options.disabled = v;
        self
    }
    pub fn small(self) -> Self {
        self.text_sm()
    }
    pub fn large(self) -> Self {
        self.text_lg()
    }
}
impl<const M: bool> RenderOnce for FieldView<M> {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        self.field
            .update(cx, |field, _| field.options = self.options);
        let mut root = div().w_full().min_w_0().h(px(32.));
        root.style().refine(&self.style);
        root.child(self.field)
    }
}
