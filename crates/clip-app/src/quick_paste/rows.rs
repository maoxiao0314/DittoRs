use super::*;
use crate::ui::{scroll::ScrollableElement as _, tooltip::Tooltip};
use crate::{
    design::AppIcon,
    history::{RowMeta, TextMark, classify_text},
    i18n::popup as tr,
};
use gpui_kit::base::{h_flex, v_flex};

struct FileTooltip(SharedString);

impl Render for FileTooltip {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        div()
            .max_w((window.viewport_size().width - px(32.)).min(px(560.)))
            .max_h((window.viewport_size().height * 0.6).min(px(320.)))
            .p(px(8.))
            .rounded(px(design::CORNER))
            .shadow_sm()
            .border_1()
            .border_color(theme.border)
            .bg(theme.popover)
            .text_color(theme.foreground)
            .text_size(px(12.))
            .line_height(px(18.))
            .font(design::mono())
            .id("file-paths")
            .overflow_scroll()
            .whitespace_nowrap()
            .child(self.0.clone())
    }
}

pub(crate) fn clip_icon_for_mark(kind: FormatKind, mark: TextMark, t: &AppTheme) -> (Icon, Hsla) {
    match kind {
        FormatKind::Text => match mark {
            TextMark::Text => (AppIcon::Text.icon(), t.primary),
            TextMark::Url => (AppIcon::Link.icon(), t.cyan),
            TextMark::Json => (AppIcon::Braces.icon(), t.magenta),
            TextMark::Code => (AppIcon::Code.icon(), t.magenta),
            TextMark::Sql => (AppIcon::Database.icon(), t.cyan),
            TextMark::Color => (Icon::new(IconName::Palette), t.primary),
            TextMark::Console => (Icon::new(IconName::SquareTerminal), t.success),
        },
        FormatKind::Html => (Icon::new(IconName::Globe), t.cyan),
        FormatKind::Rtf => (Icon::new(IconName::CaseSensitive), t.magenta),
        FormatKind::Files => (Icon::new(IconName::Folder), t.warning),
        FormatKind::Image => (Icon::new(IconName::GalleryVerticalEnd), t.success),
        FormatKind::Custom => (Icon::new(IconName::Frame), t.muted_foreground),
    }
}

pub(crate) fn clip_icon(kind: FormatKind, summary: &str, t: &AppTheme) -> (Icon, Hsla) {
    let mark = if kind == FormatKind::Text {
        classify_text(summary).0
    } else {
        TextMark::Text
    };
    clip_icon_for_mark(kind, mark, t)
}

fn can_crop_thumbnail((width, height): (u32, u32)) -> bool {
    // A square crop of an extreme strip often shows only a transparent gap.
    width.max(height) <= width.min(height).saturating_mul(8)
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
    fn row_tools(&self, index: usize, row: &HistoryRow, cx: &Cx) -> impl IntoElement + use<> {
        use RowTool::*;
        let theme = cx.theme();
        let id = row.id;
        let key = row.replay;
        let tool = |action, label: &'static str, icon: Icon| {
            h_flex()
                .id(label)
                .size(px(28.))
                .flex_none()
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
                .tooltip(Tooltip::text(label))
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
        h_flex()
            .flex_none()
            .child(tool(
                Pin,
                if row.sticky { tr::unpin() } else { tr::pin() },
                AppIcon::Pin.icon(),
            ))
            .when(crate::capabilities().clipboard_monitoring, |d| {
                d.child(tool(Copy, tr::copy(), Icon::new(IconName::Copy)))
            })
            .when(row.kind.is_text(), |d| {
                d.child(tool(Edit, t::editor::edit_text(), AppIcon::Edit.icon()))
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
            .child(tool(Remove, tr::remove_clip(), AppIcon::Trash.icon()))
            .with_animation(("row-tools", id as u64), design::transition(), |el, k| {
                el.opacity(0.4 + 0.6 * k)
            })
    }

    fn row(&self, index: usize, now: i64, compact: bool, cx: &Cx) -> AnyElement {
        let theme = cx.theme();
        let small = self.layout.small;
        let pad = px(if small { 8. } else { 12. });
        let size = if small {
            24.
        } else if self.config.density == Density::Compact {
            28.
        } else {
            32.
        };
        let base = div()
            .w_full()
            .h(px(self.row_height()))
            .px(pad)
            .py(px(2.))
            .on_scroll(cx.listener(Self::wheel_scroll));
        let Some(row) = self.display_row(index) else {
            let ghost = theme.muted_foreground.opacity(0.105);
            return base
                .flex()
                .gap(pad)
                .pl(pad * 2.)
                .items_center()
                .child(div().size(px(size)).rounded(px(design::CORNER)).bg(ghost))
                .child(
                    v_flex()
                        .gap(px(8.))
                        .flex_1()
                        .child(
                            div()
                                .h(px(10.))
                                .rounded(px(4.))
                                .w(relative([0.62, 0.4, 0.51][index % 3]))
                                .bg(ghost),
                        )
                        .when(!small, |d| {
                            d.child(div().h(px(7.)).rounded(px(3.)).w(px(96.)).bg(ghost))
                        }),
                )
                .into_any_element();
        };
        let order = self.selection.order(row.id);
        let selected = order.is_some() || self.selected == index && self.selection.ids.is_empty();
        let id = row.id;
        let replay = row.replay;
        let page = self.page(index);
        let slot = index % PAGE;
        let (summary, count): (SharedString, _) = match &row.preview {
            clip_core::model::ClipLabel::Files { first, count } => {
                (first.clone().into(), t::file_count(*count))
            }
            _ => (t::label(&row.preview).into(), None),
        };
        let RowMeta {
            mark,
            color: swatch,
        } = page
            .and_then(|p| p.meta.get(slot).copied())
            .unwrap_or_else(|| {
                let (mark, color) = if row.kind.is_text() {
                    classify_text(&summary)
                } else {
                    (TextMark::Text, None)
                };
                RowMeta { mark, color }
            });
        let (icon, color) = clip_icon_for_mark(row.kind, mark, theme);
        let spans = page.and_then(|p| p.highlights.get(slot));
        let highlight = HighlightStyle {
            background_color: Some(theme.primary.opacity(0.18)),
            ..Default::default()
        };
        let text = match spans {
            Some(hits) if !hits.is_empty() => StyledText::new(summary)
                .with_highlights(hits.iter().cloned().map(|range| (range, highlight)))
                .into_any_element(),
            _ => summary.into_any_element(),
        };
        let hovered = self.hovered == Some(id) && !self.replacing();
        let thumbnail = self.thumbs.row(id);
        let line = div()
            .id(("clip", id as u64))
            .when(row.kind == FormatKind::Files && !self.can_float(), |line| {
                let ui = self.ui.clone();
                line.hoverable_tooltip(move |_, cx| {
                    let (reply, rx) = async_channel::bounded(1);
                    let _ = ui.try_send(Message::Inspect(crate::media::Request::FilePaths(
                        replay, reply,
                    )));
                    cx.new(|cx: &mut Context<FileTooltip>| {
                        cx.spawn(async move |tooltip, cx| {
                            if let Ok(paths) = rx.recv().await {
                                let _ = tooltip.update(cx, |tip, cx| {
                                    tip.0 = paths.into();
                                    cx.notify();
                                });
                            }
                        })
                        .detach();
                        FileTooltip(t::popup::type_files().into())
                    })
                    .into()
                })
            })
            .flex()
            .h_full()
            .w_full()
            .items_center()
            .relative()
            .rounded(px(design::CORNER))
            .px(pad)
            .gap(pad)
            .cursor_pointer()
            .when(selected, |el| {
                el.bg(theme.list_active).child(
                    div()
                        .absolute()
                        .left(px(2.))
                        .w(px(3.))
                        .rounded_full()
                        .bg(theme.ring)
                        .with_animation("selection", design::transition(), |stripe, progress| {
                            let inset = px(8. + 6. * (1. - progress));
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
                        if !design::primary_modifier(event.modifiers) && !event.modifiers.shift {
                            this.hover_row(index, id, cx);
                        }
                    }
                }),
            )
            .on_hover(cx.listener(move |this, inside: &bool, _, cx| {
                if !*inside && this.hovered == Some(id) {
                    this.hovered = None;
                    this.hover_task = None;
                    this.leave_floating(cx);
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
                h_flex()
                    .flex_none()
                    .size(px(size))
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
                    } else if let Some(thumbnail) =
                        thumbnail.filter(|image| can_crop_thumbnail(image.dimensions))
                    {
                        crate::ui::picture(
                            thumbnail.image.clone(),
                            ObjectFit::Cover,
                            px(design::CORNER),
                        )
                        .with_animation(
                            ("thumbnail", id as u64),
                            design::transition(),
                            |image, k| image.opacity(0.5 + k * 0.5),
                        )
                        .into_any_element()
                    } else {
                        icon.with_size(px(if small { 16. } else { 18. }))
                            .text_color(color)
                            .into_any_element()
                    }),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .justify_center()
                    .gap(px(1.))
                    .child(
                        h_flex()
                            .w_full()
                            .gap(px(4.))
                            .overflow_hidden()
                            .text_size(px(14.))
                            .line_height(px(20.))
                            .when(row.kind == FormatKind::Files, |d| {
                                d.font(design::mono()).text_size(px(13.))
                            })
                            .child(div().min_w_0().truncate().child(text))
                            .when_some(count, |d, suffix| {
                                d.child(
                                    div()
                                        .flex_none()
                                        .text_color(theme.muted_foreground)
                                        .child(suffix),
                                )
                            }),
                    )
                    .children((!small).then(|| {
                        h_flex()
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
                                        .text_color(theme.success)
                                        .child(t::keep()),
                                )
                            })
                    })),
            )
            .when(small && !hovered, |el| {
                el.child(
                    div()
                        .flex_none()
                        .font(design::mono())
                        .text_size(px(11.))
                        .text_color(theme.muted_foreground)
                        .child(relative_time(now, row.last_used_at_ms)),
                )
            })
            .when(hovered, |el| el.child(self.row_tools(index, row, cx)))
            .when(!hovered && row.sticky, |el| {
                el.child(
                    AppIcon::Pin
                        .icon()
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
                            .px(px(4.))
                            .text_color(theme.muted_foreground.opacity(0.88))
                            .child(format!(
                                "{} {}",
                                self.config.keymap.numbers.label(),
                                index + 1
                            )),
                    )
                },
            );
        base.child(line).into_any_element()
    }

    pub(super) fn list(&mut self, window: &mut Window, cx: &mut Cx) -> AnyElement {
        if self.total == 0 {
            self.thumbs.retain_rows([], &self.ui, window, cx, false);
            if self.pending.contains(&0) {
                return div()
                    .size_full()
                    .overflow_hidden()
                    .children((0..6).map(|index| self.row(index, 0, true, cx)))
                    .into_any_element();
            }
            let empty = self.empty(cx);
            return if self.layout.small {
                div()
                    .id("mini-empty")
                    .size_full()
                    .child(empty)
                    .overflow_y_scrollbar()
                    .into_any_element()
            } else {
                empty
            };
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
                let compact =
                    this.layout.small || width < px(if this.preview_open { 848. } else { 528. });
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
        v_flex()
            .relative()
            .size_full()
            .min_h_0()
            .capture_any_mouse_down(cx.listener(|this, _, _, _| {
                this.wheel = None;
                this.hover_task = None;
            }))
            .child(list)
            .child(Scrollbar::vertical(&self.scroll))
            .into_any_element()
    }
}

pub(crate) fn app_name(app: &str) -> &str {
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
    use super::{
        Extent, PAGE, Page, TextMark, VecDeque, can_crop_thumbnail, classify_text, relative_time, t,
    };

    #[test]
    fn extreme_strips_keep_the_image_icon_instead_of_a_blank_square() {
        assert!(!can_crop_thumbnail((4200, 30)));
        assert!(!can_crop_thumbnail((40, 800)));
        assert!(can_crop_thumbnail((640, 480)));
        assert!(can_crop_thumbnail((480, 960)));
    }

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
            assert_eq!(classify_text(summary).0, expected, "{summary}");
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
                    restored: None,
                    extent: Extent::Exact(12 * PAGE),
                    rows: vec![],
                    highlights: vec![],
                    meta: vec![],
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
