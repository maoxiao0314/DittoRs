use super::{Command, Cx, FormatKind, Message, Paste, PasteMode, QuickPasteWindow};
use crate::ui::{ActiveTheme, Icon, IconName, tooltip::Tooltip};
use crate::{design, i18n as t};
use clip_core::{color, model::ClipItem};
use gpui_kit::base::v_flex;
use gpui_kit::{prelude::FluentBuilder as _, *};

impl QuickPasteWindow {
    fn preview_button(
        id: i64,
        label: &'static str,
        cx: &Cx,
        run: impl Fn(&mut Self, &mut Window, &mut Cx) + 'static,
    ) -> Stateful<Div> {
        let theme = cx.theme();
        div()
            .id(label)
            .flex_none()
            .cursor_pointer()
            .rounded(px(design::SMALL))
            .px(px(8.))
            .py(px(4.))
            .bg(theme.popover)
            .text_color(theme.foreground)
            .hover(|s| s.bg(theme.list_active).text_color(theme.primary))
            .active(|s| s.bg(theme.primary.opacity(0.12)))
            .on_click(cx.listener(move |view, _, window, cx| {
                if view.active
                    && view.preview_open
                    && !view.replacing()
                    && view.preview.as_ref().is_some_and(|p| p.id == id)
                    && view.get(view.selected).is_some_and(|row| row.id == id)
                {
                    view.cancel_actions();
                    run(view, window, cx);
                }
            }))
    }

    pub(crate) fn preview_bar(
        id: i64,
        kind: FormatKind,
        original: Option<bool>,
        has_ocr: bool,
        ocr_ready: bool,
        cx: &Cx,
    ) -> Stateful<Div> {
        let caps = crate::capabilities();
        let button = |label, action: Command| {
            Self::preview_button(id, label, cx, move |v, window, cx| {
                v.execute(action, window, cx)
            })
            .child(label)
        };
        div()
            .id(("preview-actions", id as u64))
            .flex()
            .flex_none()
            .flex_wrap()
            .gap(px(design::GRID))
            .line_height(px(20.))
            .when(caps.clipboard_monitoring, |d| {
                d.child(
                    Self::preview_button(id, t::popup::copy(), cx, move |v, _, _| {
                        if let Some(row) = v.get(v.selected) {
                            v.send_selection(Message::CopySelected(row.replay));
                        }
                    })
                    .child(t::popup::copy()),
                )
            })
            .when(kind.is_text() && caps.clipboard_monitoring, |d| {
                d.child(
                    Self::preview_button(id, t::popup::plain(), cx, move |v, _, _| {
                        if let Some(row) = v.get(v.selected) {
                            v.send_selection(Message::Choose(
                                vec![row.replay],
                                Paste::new(PasteMode::PlainText),
                            ));
                        }
                    })
                    .child(t::popup::plain()),
                )
            })
            .when(kind.is_text(), |d| {
                d.child(button(t::editor::edit_text(), Command::EditText))
            })
            .when(kind == FormatKind::Image, |d| {
                d.child(button(t::editor::save_image(), Command::SaveImage))
                    .when(caps.desktop_pin_overlay, |d| {
                        d.child(button(t::popup::overlay(), Command::PinImage))
                    })
                    .child(
                        Self::preview_button(id, t::editor::edit_ocr(), cx, Self::edit_ocr)
                            .child(t::editor::edit_ocr()),
                    )
                    .when(ocr_ready, |d| d.child(button(t::recognize(), Command::Ocr)))
                    .when_some(original, |d, full| {
                        d.child(button(if full { t::fit() } else { "1:1" }, Command::Zoom))
                    })
                    .when(has_ocr && caps.clipboard_monitoring, |d| {
                        d.child(button(t::copy_ocr(), Command::CopyOcr))
                    })
            })
    }

    pub(crate) fn color_actions(id: i64, value: u32, cx: &Cx) -> Stateful<Div> {
        v_flex()
            .id(("copy-color", id as u64))
            .font(design::mono())
            .line_height(px(20.))
            .children(
                [
                    ("HEX", color::hex(value)),
                    ("RGB", color::rgb(value)),
                    ("HSL", color::hsl(value)),
                ]
                .map(|(format, literal)| {
                    let text = SharedString::from(literal);
                    if !crate::capabilities().clipboard_monitoring {
                        return div().child(text).into_any_element();
                    }
                    let display = text.clone();
                    Self::preview_button(id, format, cx, move |v, _, _| {
                        let _ =
                            v.ui.try_send(Message::Copy(Box::new(ClipItem::text(&text)), 0));
                    })
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .tooltip(Tooltip::lazy(move || {
                        format!("{} · {format}", t::popup::copy())
                    }))
                    .child(div().flex_1().min_w_0().child(display))
                    .child(
                        Icon::new(IconName::Copy)
                            .with_size(px(14.))
                            .text_color(cx.theme().muted_foreground),
                    )
                    .into_any_element()
                }),
            )
    }
}
