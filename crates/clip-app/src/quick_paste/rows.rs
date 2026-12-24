use super::*;
use crate::i18n::popup as tr;
use gpui_kit::component::tooltip::Tooltip;

#[derive(Debug, PartialEq)]
enum TextMark {
    Text,
    Url,
    Color,
    Json,
    Sql,
    Code,
    Console,
}

fn text_mark(summary: &str) -> TextMark {
    let text = summary.trim();
    if clip_core::query::is_link(text) {
        return TextMark::Url;
    }
    if text.starts_with('{') || text.starts_with("[{") {
        return TextMark::Json;
    }
    if text.len() <= 96
        && (text.starts_with('#') || text.ends_with(')'))
        && clip_core::color::parse(text).is_some()
    {
        return TextMark::Color;
    }
    if clip_core::query::is_command(text) {
        return TextMark::Console;
    }
    match crate::preview::snippet_language(text) {
        Some("sql") => TextMark::Sql,
        Some(_) => TextMark::Code,
        None => TextMark::Text,
    }
}

pub(crate) fn clip_icon(kind: FormatKind, summary: &str, t: &Theme) -> (Icon, Hsla) {
    let svg = |data: &'static [u8]| Icon::empty().data(data);
    match kind {
        FormatKind::Text => match text_mark(summary) {
            TextMark::Text => (
                svg(include_bytes!("../../../../assets/icons/text.svg")),
                t.blue,
            ),
            TextMark::Url => (
                svg(include_bytes!("../../../../assets/icons/link.svg")),
                t.cyan,
            ),
            TextMark::Json => (
                svg(include_bytes!("../../../../assets/icons/braces.svg")),
                t.magenta,
            ),
            TextMark::Code => (
                svg(include_bytes!("../../../../assets/icons/code.svg")),
                t.magenta,
            ),
            TextMark::Sql => (
                svg(include_bytes!("../../../../assets/icons/database.svg")),
                t.cyan,
            ),
            TextMark::Color => (Icon::new(IconName::Palette), t.blue),
            TextMark::Console => (Icon::new(IconName::SquareTerminal), t.green),
        },
        FormatKind::Html => (Icon::new(IconName::Globe), t.cyan),
        FormatKind::Rtf => (Icon::new(IconName::CaseSensitive), t.magenta),
        FormatKind::Files => (Icon::new(IconName::Folder), t.warning),
        FormatKind::Image => (Icon::new(IconName::GalleryVerticalEnd), t.green),
        FormatKind::Custom => (Icon::new(IconName::Frame), t.muted_foreground),
    }
}

#[derive(Clone, Copy)]
enum RowTool {
    Pin,
    Copy,
    Edit,
    Float,
    Remove,
}

impl QuickPasteWindow {
    fn row_tools(
        &self,
        index: usize,
        row: &HistoryRow,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        use RowTool::*;
        let theme = cx.theme();
        let id = row.id;
        let key = row.replay;
        let tool = |action, label: &'static str, icon: Icon| {
            div()
                .id(label)
                .size(px(28.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(design::SMALL))
                .text_color(theme.muted_foreground)
                .hover(|s| {
                    s.bg(theme.popover).text_color(if matches!(action, Remove) {
                        theme.danger
                    } else {
                        theme.primary
                    })
                })
                .tooltip(move |w, cx| Tooltip::new(label).build(w, cx))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    if this.get(index).is_none_or(|row| row.replay != key) {
                        return;
                    }
                    this.cancel_selection();
                    this.cancel_actions();
                    this.hover_task = None;
                    this.drag_source = None;
                    this.selected = index;
                    this.selection.clear(index);
                    this.regions.selection(cx);
                    match action {
                        Pin => this.execute(Command::Pin, window, cx),
                        Copy => {
                            this.send_selection(Message::CopySelected(key));
                        }
                        Edit => this.execute(Command::EditText, window, cx),
                        Float => this.execute(Command::PinImage, window, cx),
                        Remove => this.prompt(Field::Remove(id), String::new(), window, cx),
                    }
                }))
                .child(icon.with_size(px(16.)))
        };
        div()
            .flex()
            .items_center()
            .flex_none()
            .child(tool(
                Pin,
                if row.sticky { tr::unpin() } else { tr::pin() },
                Icon::empty().data(include_bytes!("../../../../assets/icons/pin.svg")),
            ))
            .when(crate::capabilities().clipboard_monitoring, |d| {
                d.child(tool(Copy, tr::copy(), Icon::new(IconName::Copy)))
            })
            .when(row.kind.is_text(), |d| {
                d.child(tool(
                    Edit,
                    t::editor::edit_text(),
                    Icon::empty().data(include_bytes!("../../../../assets/icons/edit.svg")),
                ))
            })
            .when(
                crate::capabilities().desktop_pin_overlay && row.kind == FormatKind::Image,
                |d| {
                    d.child(tool(
                        Float,
                        tr::pin_desktop(),
                        Icon::new(IconName::GalleryVerticalEnd),
                    ))
                },
            )
            .child(tool(
                Remove,
                tr::remove_clip(),
                Icon::empty().data(include_bytes!("../../../../assets/icons/trash.svg")),
            ))
            .with_animation(("row-tools", id as u64), design::transition(), |el, k| {
                el.opacity(0.4 + 0.6 * k)
            })
    }

    fn row(&self, index: usize, now: i64, compact: bool, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let base = div()
            .w_full()
            .h(px(self.row_height()))
            .pl(px(8.))
            .pr(px(12.))
            .py(px(1.))
            .on_scroll(cx.listener(Self::wheel_scroll));
        let Some(row) = self.display_row(index) else {
            let ghost = theme.muted_foreground.opacity(0.105);
            return base
                .flex()
                .gap(px(12.))
                .pl(px(20.))
                .items_center()
                .child(div().size(px(32.)).rounded(px(design::CORNER)).bg(ghost))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(8.))
                        .flex_1()
                        .child(
                            div()
                                .h(px(10.))
                                .rounded(px(4.))
                                .w(relative([0.62, 0.4, 0.51][index % 3]))
                                .bg(ghost),
                        )
                        .child(div().h(px(7.)).rounded(px(3.)).w(px(96.)).bg(ghost)),
                )
                .into_any_element();
        };
        let order = self.selection.order(row.id);
        let selected = order.is_some() || self.selected == index && self.selection.ids.is_empty();
        let id = row.id;
        let replay = row.replay;
        let summary: SharedString = t::label(&row.preview).into();
        let (icon, color) = clip_icon(row.kind, &summary, theme);
        let spans = self
            .page(index)
            .and_then(|p| p.highlights.get(index % PAGE));
        let highlight = HighlightStyle {
            background_color: Some(theme.primary.opacity(0.18)),
            ..Default::default()
        };
        let swatch = (row.kind.is_text() && (summary.starts_with('#') || summary.ends_with(')')))
            .then(|| clip_core::color::parse(&summary))
            .flatten();
        let text = match spans {
            Some(hits) if !hits.is_empty() => StyledText::new(summary)
                .with_highlights(hits.iter().cloned().map(|range| (range, highlight)))
                .into_any_element(),
            _ => summary.into_any_element(),
        };
        let hovered = self.hovered == Some(id) && !self.replacing();
        let thumbnail = self.thumbs.row(id);
        let size = if self.config.density == Density::Compact {
            28.
        } else {
            32.
        };
        let line = div()
            .id(("clip", id as u64))
            .flex()
            .h_full()
            .w_full()
            .items_center()
            .relative()
            .rounded(px(design::CORNER))
            .pl(px(12.))
            .pr(px(12.))
            .gap(px(12.))
            .cursor_pointer()
            .when(selected, |el| {
                el.bg(theme.list_active).child(
                    div()
                        .absolute()
                        .left(px(0.))
                        .w(px(3.))
                        .rounded_full()
                        .bg(theme.list_active_border)
                        .with_animation("selection", design::transition(), |stripe, progress| {
                            let inset = px(10. + 6. * (1. - progress));
                            stripe.top(inset).bottom(inset)
                        }),
                )
            })
            .when(!selected && self.selected == index, |d| {
                d.bg(theme.list_hover)
            })
            .when(!selected, |el| el.hover(|s| s.bg(theme.list_hover)))
            .on_mouse_move(
                cx.listener(move |this, event: &MouseMoveEvent, window, cx| {
                    if this.pointer.replace(event.position) != Some(event.position)
                        && window.is_window_active()
                        && !event.dragging()
                        && this.burst.is_none()
                        && this.get(index).is_some_and(|row| row.id == id)
                    {
                        if this.hovered.replace(id) != Some(id) {
                            this.regions.list(cx);
                        }
                        if !event.modifiers.control && !event.modifiers.shift {
                            this.hover_row(index, id, cx);
                        }
                    }
                }),
            )
            .on_hover(cx.listener(move |this, inside: &bool, _, cx| {
                if !*inside && this.hovered == Some(id) {
                    this.hovered = None;
                    this.hover_task = None;
                    this.regions.list(cx);
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, _, _| {
                    if this.get(index).is_none_or(|row| row.replay != replay) {
                        return;
                    }
                    this.hover_task = None;
                    this.drag_source = Some((replay, event.position));
                }),
            )
            .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                if this.drag_source.take().is_some_and(|(from, _)| {
                    from == replay && this.get(index).is_some_and(|row| row.replay == from)
                }) {
                    this.click(index, id, event.modifiers(), event.click_count(), cx);
                }
            }))
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(move |this, _, _, _| {
                    if this.get(index).is_some_and(|row| row.replay == replay) {
                        this.middle_click(index, id);
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, _, window, cx| {
                    if this.get(index).is_none_or(|row| row.replay != replay) {
                        return;
                    }
                    this.hover_task = None;
                    this.cancel_selection();
                    if this.selection.order(id).is_none() {
                        this.selection.clear(index);
                    }
                    this.selected = index;
                    this.regions.selection(cx);
                    this.menu(MenuKind::Actions, window, cx);
                }),
            )
            .child(
                div()
                    .flex_none()
                    .size(px(size))
                    .flex()
                    .items_center()
                    .justify_center()
                    .overflow_hidden()
                    .rounded(px(design::CORNER))
                    .bg(if order.is_some() {
                        theme.primary
                    } else {
                        color.opacity(0.095)
                    })
                    .child(if let Some(n) = order {
                        div()
                            .text_color(theme.primary_foreground)
                            .font(design::mono())
                            .text_size(px(if n < 999 { 12. } else { 10. }))
                            .child((n + 1).to_string())
                            .into_any_element()
                    } else if let Some(rgba) = swatch {
                        crate::preview::swatch(rgba, size, cx).into_any_element()
                    } else if let Some(thumbnail) = thumbnail {
                        img(thumbnail.image.clone())
                            .size_full()
                            .rounded(px(design::CORNER))
                            .object_fit(ObjectFit::Cover)
                            .with_animation(
                                ("thumbnail", id as u64),
                                design::transition(),
                                |image, k| image.opacity(0.5 + k * 0.5),
                            )
                            .into_any_element()
                    } else {
                        icon.with_size(px(18.)).text_color(color).into_any_element()
                    }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .justify_center()
                    .gap(px(1.))
                    .child(
                        div()
                            .w_full()
                            .truncate()
                            .text_size(px(14.))
                            .line_height(px(20.))
                            .when(row.kind == FormatKind::Files, |d| {
                                d.font(design::mono()).text_size(px(13.))
                            })
                            .child(text),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(7.))
                            .w_full()
                            .overflow_hidden()
                            .text_color(theme.muted_foreground)
                            .text_size(px(12.))
                            .line_height(px(16.))
                            .when_some(
                                row.source_app.as_deref().filter(|s| !s.is_empty()),
                                |el, app| {
                                    el.child(
                                        div()
                                            .max_w(px(124.))
                                            .truncate()
                                            .child(app_name(app).to_owned()),
                                    )
                                    .child(
                                        div()
                                            .flex_none()
                                            .size(px(3.))
                                            .rounded_full()
                                            .bg(theme.muted_foreground.opacity(0.6)),
                                    )
                                },
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .whitespace_nowrap()
                                    .font(design::mono())
                                    .text_size(px(11.))
                                    .child(relative_time(now, row.last_used_at_ms)),
                            )
                            .when_some(
                                thumbnail.filter(|_| {
                                    !matches!(row.preview, clip_core::model::ClipLabel::Image(..))
                                }),
                                |d, image| {
                                    let (width, height) = image.dimensions;
                                    d.child(
                                        div()
                                            .font(design::mono())
                                            .text_size(px(11.))
                                            .whitespace_nowrap()
                                            .child(format!("{width} × {height}")),
                                    )
                                },
                            )
                            .when_some(row.quick_paste_key.as_deref(), |el, key| {
                                el.child(
                                    div()
                                        .max_w(px(120.))
                                        .truncate()
                                        .font(design::mono())
                                        .text_color(theme.primary)
                                        .text_size(px(11.))
                                        .child(format!("/{key}")),
                                )
                            })
                            .when_some(
                                row.custom_hotkey.as_ref().filter(|key| {
                                    !compact
                                        && crate::capabilities().global_hotkeys
                                        && key.contains('+')
                                }),
                                |el, key| {
                                    el.child(
                                        div()
                                            .max_w(px(128.))
                                            .truncate()
                                            .font(design::mono())
                                            .text_size(px(11.))
                                            .child(key.clone()),
                                    )
                                },
                            )
                            .when(row.dont_auto_delete && !compact, |el| {
                                el.child(
                                    div()
                                        .whitespace_nowrap()
                                        .text_color(theme.green)
                                        .child(t::keep()),
                                )
                            }),
                    ),
            )
            .when(hovered, |el| el.child(self.row_tools(index, row, cx)))
            .when(!hovered && row.sticky, |el| {
                el.child(
                    Icon::empty()
                        .data(include_bytes!("../../../../assets/icons/pin.svg"))
                        .with_size(px(16.))
                        .text_color(theme.warning),
                )
            })
            .when(
                !hovered
                    && !compact
                    && index < 9
                    && self.config.show_numbers
                    && self.config.keymap.numbers != NumberKeys::Off,
                |d| {
                    d.child(
                        div()
                            .flex_none()
                            .font(design::mono())
                            .text_size(px(11.))
                            .line_height(px(18.))
                            .px(px(6.))
                            .text_color(theme.muted_foreground)
                            .child(format!(
                                "{} {}",
                                if self.config.keymap.numbers == NumberKeys::Ctrl {
                                    "Ctrl"
                                } else {
                                    "Alt"
                                },
                                index + 1
                            )),
                    )
                },
            );
        base.child(line).into_any_element()
    }

    pub(super) fn list(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        if self.total == 0 {
            self.thumbs.retain_rows([], &self.ui, window, cx, false);
            if self.pending.contains(&0) {
                return div()
                    .size_full()
                    .overflow_hidden()
                    .children((0..6).map(|index| self.row(index, 0, true, cx)))
                    .into_any_element();
            }
            return self.empty(cx);
        }
        let list = uniform_list(
            "history",
            self.total,
            cx.processor(|this, range: std::ops::Range<usize>, window, cx| {
                // uniform_list probes the first item twice for geometry. A fixed
                // height avoids shaping the first summary for every scroll frame.
                if range == (0..1) && this.total > 1 && window.viewport_size().height >= px(320.) {
                    return vec![div().h(px(this.row_height())).into_any_element()];
                }
                if !range.is_empty() {
                    let first = range.start / PAGE;
                    // Load visible pages first, then look ahead on either side.
                    let ahead = (range.end.saturating_add(32).min(this.total)).div_ceil(PAGE);
                    let behind = range.start.saturating_sub(32) / PAGE;
                    for page in (first..ahead).chain(behind..first) {
                        if this.pending.len() >= 3 {
                            break;
                        }
                        if page != 0 {
                            this.request(page * PAGE);
                        }
                    }
                }
                let now = Timestamp::now().as_millisecond();
                let width = window.viewport_size().width;
                let compact = width < px(if this.preview_open { 848. } else { 528. });
                if this.active && !this.replacing() {
                    let images: Vec<_> = range
                        .clone()
                        .filter_map(|index| this.get(index))
                        .filter(|row| row.kind == FormatKind::Image)
                        .map(|row| row.id)
                        .collect();
                    this.thumbs
                        .retain_rows(images, &this.ui, window, cx, this.burst.is_none());
                }
                range.map(|i| this.row(i, now, compact, cx)).collect()
            }),
        )
        .track_scroll(&self.scroll)
        .flex_1()
        .min_h_0()
        .w_full();
        div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .min_h_0()
            .capture_any_mouse_down(cx.listener(|this, _, _, _| {
                this.wheel = None;
                this.hover_task = None;
            }))
            .child(list)
            .child(Scrollbar::vertical(&self.scroll).mode(ScrollbarMode::Scrolling))
            .into_any_element()
    }
}

fn app_name(app: &str) -> &str {
    let Some((stem, ext)) = app.rsplit_once('.') else {
        return app;
    };
    if ext.eq_ignore_ascii_case("exe") {
        stem
    } else {
        app
    }
}

fn relative_time(now: i64, at: i64) -> String {
    let seconds = now.saturating_sub(at) / 1000;
    match seconds {
        ..60 => t::now().into(),
        60..3600 => t::minutes(seconds / 60),
        3600..86400 => t::hours(seconds / 3600),
        _ => t::days(seconds / 86400),
    }
}

#[cfg(test)]
mod tests {
    use super::super::search::cache_page;
    use super::{Extent, PAGE, Page, TextMark, VecDeque, relative_time, t, text_mark};

    #[test]
    fn content_marks_use_the_summary_without_parsing_full_documents() {
        for (summary, expected) in [
            ("  https://example.org", TextMark::Url),
            ("#305ECA", TextMark::Color),
            ("hsl(210 40% 50%)", TextMark::Color),
            ("# 会议记录", TextMark::Text),
            ("[周五] 10:30", TextMark::Text),
            ("fn double(n: u32) -> u32 { n * 2 }", TextMark::Code),
            (r#"{"config": …"#, TextMark::Json),
            ("cargo test", TextMark::Console),
            ("SELECT * FROM clips", TextMark::Sql),
        ] {
            assert_eq!(text_mark(summary), expected, "{summary}");
        }
    }

    #[test]
    fn scrolling_keeps_the_measurement_page_and_the_active_preview() {
        let mut pages = VecDeque::new();
        for i in 0..12 {
            cache_page(
                &mut pages,
                PAGE + 6,
                Page {
                    offset: i * PAGE,
                    first: i == 0,
                    extent: Extent::Exact(12 * PAGE),
                    rows: vec![],
                    highlights: vec![],
                },
            );
        }
        assert_eq!(
            pages.iter().map(|p| p.offset / PAGE).collect::<Vec<_>>(),
            [0, 1, 9, 10, 11]
        );
    }

    #[test]
    fn relative_age_handles_future_clocks_and_unit_boundaries() {
        assert_eq!(relative_time(0, 12000), t::now());
        assert_eq!(relative_time(59999, 0), t::now());
        assert_eq!(relative_time(60000, 0), t::minutes(1));
        assert_eq!(relative_time(3600000, 0), t::hours(1));
        assert_eq!(relative_time(86400000, 0), t::days(1));
    }
}
