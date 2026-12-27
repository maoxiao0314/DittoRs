use super::{ButtonStyle, Cx, Edit, FormatKind, Message, QuickPasteWindow, action_button};
use crate::ui::{
    ActiveTheme,
    input::{Textarea, TextareaState},
};
use crate::{
    design,
    i18n::{self as t, editor as tr},
};
use gpui_kit::base::{h_flex, v_flex};
use gpui_kit::{prelude::FluentBuilder as _, *};
use zeroize::Zeroizing;

pub(super) struct TextEdit {
    id: i64,
    ocr: Option<clip_store::ReplayKey>,
    pub(super) input: Option<Entity<TextareaState>>,
    original: String,
    pub(super) confirm: Option<Subscription>,
    // Closing the editor drops the receiver, so a late reply cannot reopen a stale draft.
    pending: Option<Task<()>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Save,
    SaveAs,
    Cancel,
}

fn edit_key(key: &Keystroke, composing: bool) -> Option<Action> {
    let m = key.modifiers;
    if composing || (m.platform && (!cfg!(target_os = "macos") || m.control)) || m.function || m.alt
    {
        return None;
    }
    match (key.key.as_str(), m.control || m.platform, m.shift) {
        ("escape", false, false) => Some(Action::Cancel),
        ("s", true, false) => Some(Action::Save),
        ("s", true, true) => Some(Action::SaveAs),
        _ => None,
    }
}

impl QuickPasteWindow {
    pub(super) fn save_image(&mut self, cx: &mut Cx) {
        if let Some(row) = self
            .get(self.selected)
            .filter(|r| r.kind == FormatKind::Image)
        {
            let _ = self.ui.try_send(Message::SaveImage(row.id));
        } else {
            self.warn(t::select_image().into(), cx);
        }
    }

    pub(super) fn edit_ocr(&mut self, window: &mut Window, cx: &mut Cx) {
        let Some(row) = self
            .get(self.selected)
            .filter(|r| r.kind == FormatKind::Image)
        else {
            return;
        };
        let Some(preview) = self.preview.as_ref().filter(|p| p.id == row.id) else {
            return;
        };
        let original = preview.ocr_text().to_owned();
        let input = cx.new(|cx| TextareaState::new(window, cx).default_value(original.clone()));
        self.text_edit = Some(TextEdit {
            id: row.id,
            ocr: Some(row.replay),
            input: Some(input),
            original,
            confirm: None,
            pending: None,
        });
        self.clear_toast();
        self.thumbs.retain_rows([], &self.ui, window, cx, false);
        self.selection.clear(self.selected);
        self.focus_text_edit(window, cx);
    }

    pub(super) fn edit_text(&mut self, window: &mut Window, cx: &mut Cx) {
        let Some(id) = self
            .get(self.selected)
            .filter(|r| self.selection.ids.len() < 2 && r.kind.is_text())
            .map(|r| r.id)
        else {
            self.warn(tr::select_text().into(), cx);
            return;
        };
        let (reply, result) = async_channel::bounded(1);
        let _ = self.ui.try_send(Message::Edit(Edit::ReadText(id, reply)));
        let pending = cx.spawn_in(window, async move |view, cx| {
            let response = receive(result).await;
            let _ = view.update_in(cx, |this, window, cx| match response {
                Ok(text) => {
                    let Some(edit) = &mut this.text_edit else {
                        return;
                    };
                    let input = cx.new(|cx| TextareaState::new(window, cx).default_value(text));
                    edit.original = input.read(cx).text().to_owned();
                    edit.input = Some(input);
                    edit.pending = None;
                    if this.active {
                        this.focus(window, cx);
                    }
                }
                Err(error) => {
                    this.text_edit = None;
                    if this.active {
                        this.focus(window, cx);
                    }
                    this.warn(error, cx);
                }
            });
        });
        self.clear_toast();
        self.thumbs.retain_rows([], &self.ui, window, cx, false);
        self.text_edit = Some(TextEdit {
            id,
            ocr: None,
            input: None,
            original: String::new(),
            confirm: None,
            pending: Some(pending),
        });
        self.selection.clear(self.selected);
        self.focus_text_edit(window, cx);
    }

    #[cfg(target_os = "linux")]
    pub(super) fn unmount_text_edit(&mut self) {
        if let Some(edit) = &mut self.text_edit {
            // Wayland destroys the window handle on hide; cancel any window-bound
            // async task so the editor cannot stay permanently stuck in "saving".
            edit.pending = None;
            edit.confirm = None;
            if edit.input.is_none() {
                self.text_edit = None;
            }
        }
    }

    #[cfg(target_os = "linux")]
    pub(super) fn remount_text_edit(&mut self, window: &mut Window, cx: &mut Cx) {
        if let Some(edit) = &mut self.text_edit
            && let Some(old) = &edit.input
        {
            let text = old.read(cx).text().to_string();
            let input = cx.new(|cx| TextareaState::new(window, cx).default_value(text));
            edit.input = Some(input);
            edit.confirm = None;
            edit.pending = None;
        }
    }

    pub(super) fn focus_text_edit(&self, window: &mut Window, cx: &mut Cx) {
        if let Some(input) = self.text_edit.as_ref().and_then(|edit| edit.input.as_ref()) {
            input.update(cx, |state, cx| state.focus(window, cx));
        } else {
            window.focus(&self.modal, cx);
        }
        cx.notify();
    }

    pub(super) fn text_edit_key(&mut self, key: &Keystroke, window: &mut Window, cx: &mut Cx) {
        let composing = self
            .text_edit
            .as_ref()
            .and_then(|e| e.input.as_ref())
            .is_some_and(|input| input.read(cx).is_composing());
        if let Some(action) = edit_key(key, composing) {
            cx.stop_propagation();
            window.prevent_default();
            self.finish_edit(action, window, cx);
        }
    }

    fn finish_edit(&mut self, action: Action, window: &mut Window, cx: &mut Cx) {
        let Some(edit) = &mut self.text_edit else {
            return;
        };
        if edit.pending.is_some() && edit.input.is_some() {
            return;
        }
        if action == Action::Cancel {
            if edit.confirm.is_none()
                && let Some(input) = &edit.input
                && input.read(cx).text() != edit.original
            {
                edit.confirm = Some(cx.subscribe(input, |this, _, event, cx| {
                    if matches!(event, super::InputEvent::Change)
                        && let Some(edit) = &mut this.text_edit
                    {
                        edit.confirm = None;
                        cx.notify();
                    }
                }));
                cx.notify();
                return;
            }
            self.text_edit = None;
            self.focus(window, cx);
            return;
        }
        let Some(input) = &edit.input else { return };
        edit.confirm = None;
        let text = Zeroizing::new(input.read(cx).text().to_string());
        let (reply, result) = async_channel::bounded(1);
        let command = if let Some(key) = edit.ocr {
            if action == Action::SaveAs {
                return;
            }
            Edit::CorrectOcr(key, edit.original.clone(), text, reply)
        } else {
            Edit::SaveText(edit.id, text, action == Action::SaveAs, reply)
        };
        let _ = self.ui.try_send(Message::Edit(command));
        edit.pending = Some(cx.spawn_in(window, async move |view, cx| {
            let response = receive(result).await;
            let _ = view.update_in(cx, |this, window, cx| {
                if let Err(error) = response {
                    if let Some(edit) = &mut this.text_edit {
                        edit.pending = None;
                        if this.active {
                            this.focus(window, cx);
                        }
                        this.warn(error, cx);
                    }
                } else {
                    this.text_edit = None;
                    if this.active {
                        this.focus(window, cx);
                    }
                    this.status(tr::saved().into(), cx);
                }
            });
        }));
        cx.notify();
    }

    pub(super) fn text_edit_panel(&self, edit: &TextEdit, window: &Window, cx: &Cx) -> AnyElement {
        let inset = if self.layout.small { 8. } else { 16. };
        let button = |label, style, action| {
            action_button(label, style, cx)
                .when(self.layout.small, |d| d.px(px(8.)).text_size(px(12.)))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.finish_edit(action, window, cx);
                }))
        };
        let busy = edit.pending.is_some();
        let mut footer = h_flex().flex_none().justify_end().gap(px(8.)).flex_wrap();
        if busy && edit.input.is_some() {
            footer = footer.child(tr::saving());
        } else {
            let (cancel, style) = if edit.confirm.is_some() {
                (tr::discard(), ButtonStyle::Danger)
            } else {
                (t::popup::cancel(), ButtonStyle::Normal)
            };
            footer = footer.child(button(cancel, style, Action::Cancel));
            if !busy {
                if edit.ocr.is_none() {
                    footer =
                        footer.child(button(tr::save_as(), ButtonStyle::Normal, Action::SaveAs));
                }
                footer = footer.child(button(t::popup::save(), ButtonStyle::Primary, Action::Save));
            }
        }
        let body = div()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .w_full()
            .overflow_hidden()
            .font(design::mono());
        v_flex()
            .size_full()
            .px(px(inset))
            .pb(px(inset))
            .gap(px(if self.layout.small { 8. } else { 12. }))
            .track_focus(&self.modal)
            .child(
                div()
                    .flex_none()
                    .pt(px(inset))
                    .w_full()
                    .window_control_area(WindowControlArea::Drag)
                    .text_size(px(16.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(if edit.ocr.is_some() {
                        tr::edit_ocr()
                    } else {
                        tr::edit_text()
                    }),
            )
            .child(
                div()
                    .flex_none()
                    .w_full()
                    .line_height(px(16.))
                    .text_size(px(12.))
                    .text_color(cx.theme().muted_foreground)
                    .child(if edit.confirm.is_some() {
                        tr::confirm()
                    } else if edit.ocr.is_some() {
                        tr::index_only()
                    } else {
                        tr::text_only()
                    }),
            )
            .child(match &edit.input {
                None => body.child(t::loading()),
                Some(input) => body
                    .bg(cx.theme().popover)
                    .rounded(px(design::CORNER))
                    .border_1()
                    .border_color(if input.read(cx).focus_handle(cx).is_focused(window) {
                        cx.theme().ring
                    } else {
                        cx.theme().border
                    })
                    .p(px(8.))
                    .child(
                        Textarea::new(input)
                            .appearance(false)
                            .h(relative(1.))
                            .disabled(busy),
                    ),
            })
            .child(footer)
            .into_any_element()
    }
}

async fn receive<T>(
    reply: async_channel::Receiver<clip_store::Result<T>>,
) -> std::result::Result<T, String> {
    reply
        .recv()
        .await
        .map_err(|_| tr::unavailable().to_owned())?
        .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::{Action, Keystroke, edit_key};

    #[test]
    fn editor_leaves_multiline_input_and_ime_commands_alone() {
        let key = |s| Keystroke::parse(s).expect("valid keystroke");
        assert_eq!(edit_key(&key("enter"), false), None);
        assert_eq!(edit_key(&key("ctrl-s"), false), Some(Action::Save));
        assert_eq!(edit_key(&key("ctrl-shift-s"), false), Some(Action::SaveAs));
        assert_eq!(edit_key(&key("escape"), false), Some(Action::Cancel));
        assert_eq!(edit_key(&key("escape"), true), None);
        assert_eq!(edit_key(&key("ctrl-s"), true), None);
        assert_eq!(edit_key(&key("ctrl-alt-s"), false), None);
        assert_eq!(
            edit_key(&key("cmd-s"), false),
            cfg!(target_os = "macos").then_some(Action::Save)
        );
        assert_eq!(edit_key(&key("cmd-ctrl-s"), false), None);
    }
}
