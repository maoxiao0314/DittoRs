use super::{ButtonStyle, QuickPasteWindow, action_button};
use crate::i18n::private as t;
use crate::{
    Message, design,
    secrets::{Command, Permit, State},
};
use gpui_kit::{
    component::{
        ActiveTheme, Sizable,
        input::{Input, InputState},
    },
    prelude::FluentBuilder as _,
    *,
};
use zeroize::Zeroizing;

#[derive(Default)]
pub(super) struct Private {
    pub(super) open: bool,
    state: State,
    revealed_text: Option<SharedString>,
    pub(super) password: Option<Entity<InputState>>,
    focus: Option<FocusHandle>,
    cursor: usize,
    scroll: UniformListScrollHandle,
}

impl Private {
    fn clear_revealed(&mut self) {
        self.state.revealed = None;
        self.revealed_text = None;
    }

    fn receive(&mut self, mut state: State) {
        if !state.permit.valid() || state.permit.generation < self.state.permit.generation {
            return;
        }
        let selected = self.state.ids.get(self.cursor);
        self.cursor = selected
            .and_then(|id| state.ids.iter().position(|next| next == id))
            .unwrap_or(0);
        state.unlocked &= self.open;
        if !self.open
            || state.revealed.as_ref().is_some_and(|(id, _)| {
                (*id > 0 && !state.unlocked) || Some(id) != state.ids.get(self.cursor)
            })
        {
            state.revealed = None;
        }
        self.revealed_text = state
            .revealed
            .as_ref()
            .filter(|_| state.permit.valid())
            .map(|(_, text)| SharedString::new(text.as_str()));
        self.state = state;
    }
}

impl QuickPasteWindow {
    fn secret_command(&self, command: Command) {
        let _ = self.ui.try_send(Message::SecretCommand(command));
    }

    fn clear_password(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(password) = self.private.password.take() {
            password.update(cx, |p, cx| p.set_value("", window, cx));
        }
    }

    fn password_field(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.private.password = Some(cx.new(|cx| {
            let input = InputState::new(window, cx)
                .masked(true)
                .placeholder(t::password());
            input.focus(window, cx);
            input
        }));
    }

    pub(super) fn open_private(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.panel = None;
        self.clear_toast();
        self.clear_images(window, cx);
        self.private.open = true;
        self.private.focus = Some(cx.focus_handle());
        self.cancel_actions();
        self.password_field(window, cx);
        self.secret_command(Command::List);
        cx.notify();
    }

    pub(super) fn lock_private(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.clear_images(window, cx);
        self.private.state.permit.revoke();
        self.private.state.permit.generation += 1;
        self.private.clear_revealed();
        self.private.state.unlocked = false;
        self.clear_password(window, cx);
        self.error = None;
        self.secret_command(Command::Lock);
        if self.private.open {
            self.password_field(window, cx);
        }
        cx.notify();
    }

    pub(super) fn close_private(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.private.open {
            self.private.open = false;
            self.lock_private(window, cx);
            self.private.focus = None;
        }
    }

    fn dismiss_private(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_private(window, cx);
        self.focus(window, cx);
    }

    pub fn accepts(&self, permit: &Permit) -> bool {
        self.private.open
            && self.private.state.permit.generation == permit.generation
            && permit.valid()
    }

    #[cfg(target_os = "linux")]
    pub fn hidden_secrets(&mut self, state: State) {
        self.private.receive(state);
    }

    pub fn secrets(&mut self, state: State, window: &mut Window, cx: &mut Context<Self>) {
        let previous = self.private.state.permit.generation;
        self.private.receive(state);
        if self.private.open && !self.private.state.unlocked {
            self.clear_images(window, cx);
        }
        if self.private.open {
            if self.private.state.unlocked || previous != self.private.state.permit.generation {
                self.clear_password(window, cx);
            }
            if self.private.state.unlocked {
                if let Some(focus) = &self.private.focus {
                    window.focus(focus, cx);
                }
            } else if self.private.password.is_none() {
                self.password_field(window, cx);
            }
        }
        cx.notify();
    }

    fn unlock(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(field) = self.private.password.take() else {
            return;
        };
        let password = field.update(cx, |input, cx| {
            let password = Zeroizing::new(input.text().to_string());
            input.set_value("", window, cx);
            password
        });
        if password.is_empty() {
            self.password_field(window, cx);
            self.warn(t::enter_password().into(), cx);
            return;
        }
        self.error = None;
        if let Some(focus) = &self.private.focus {
            window.focus(focus, cx);
        }
        self.secret_command(Command::Unlock(
            self.private.state.permit.generation,
            password,
        ));
        cx.notify();
    }

    fn select_private(&mut self, index: usize, cx: &mut Context<Self>) {
        self.private.cursor = index;
        self.private
            .scroll
            .scroll_to_item(index, ScrollStrategy::Nearest);
        self.private.clear_revealed();
        self.error = None;
        if self.private.state.unlocked {
            self.secret_command(Command::Touch);
        }
        cx.notify();
    }

    fn access_private(&mut self, copy: bool, cx: &mut Context<Self>) {
        let Some(&id) = self.private.state.ids.get(self.private.cursor) else {
            return;
        };
        if id > 0 && !self.private.state.unlocked {
            self.warn(t::unlock_first().into(), cx);
            return;
        }
        self.error = None;
        if copy && !crate::capabilities().clipboard_monitoring {
            return self.warn(crate::i18n::settings::no_data_control().into(), cx);
        }
        if copy {
            self.secret_command(Command::Copy(self.private.state.permit.generation, id));
        } else if self.private.state.revealed.take().is_none() {
            self.private.revealed_text = None;
            self.secret_command(Command::Reveal(self.private.state.permit.generation, id));
        } else {
            self.private.revealed_text = None;
        }
        cx.notify();
    }

    pub(super) fn private_key(
        &mut self,
        key: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let primary = design::primary_modifier(key.modifiers);
        let k = key.key.as_str();
        let lock = primary && k == "l";
        let password = self
            .private
            .password
            .as_ref()
            .map(|field| field.read(cx))
            .filter(|input| {
                !self.private.state.unlocked && input.focus_handle(cx).is_focused(window)
            });
        if let Some(input) = password
            && !lock
            && (input.is_composing() || !matches!(k, "up" | "down" | "enter" | "escape"))
        {
            return;
        }
        let submit = password.is_some_and(|input| input.text().len() > 0);
        cx.stop_propagation();
        window.prevent_default();
        match k {
            "escape" => self.dismiss_private(window, cx),
            "l" if lock => self.lock_private(window, cx),
            "up" | "down" if !self.private.state.ids.is_empty() => {
                let index = self
                    .private
                    .cursor
                    .saturating_add_signed(if k == "up" { -1 } else { 1 })
                    .min(self.private.state.ids.len() - 1);
                self.select_private(index, cx);
            }
            "enter" if primary => self.access_private(true, cx),
            "enter" if submit => self.unlock(window, cx),
            "enter" => self.access_private(false, cx),
            "c" if primary => self.access_private(true, cx),
            _ => {}
        }
    }

    pub(super) fn private_panel(&self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let private = &self.private;
        let state = &private.state;
        let button = |label| action_button(label, ButtonStyle::Normal, cx);
        let list = uniform_list(
            "secrets",
            state.ids.len(),
            cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                let theme = cx.theme();
                range
                    .filter_map(|i| {
                        let id = *this.private.state.ids.get(i)?;
                        let label = if id < 0 {
                            t::temporary(id.unsigned_abs())
                        } else {
                            t::vault(id)
                        };
                        Some(
                            div()
                                .id(("secret", i))
                                .w_full()
                                .flex()
                                .items_center()
                                .justify_between()
                                .rounded(px(design::CORNER))
                                .h(px(design::ROW))
                                .px(px(12.))
                                .gap(px(8.))
                                .cursor_pointer()
                                .when(i == this.private.cursor, |el| {
                                    el.bg(theme.list_active).text_color(theme.primary)
                                })
                                .when(i != this.private.cursor, |el| {
                                    el.hover(|s| s.bg(theme.list_hover))
                                })
                                .on_click(
                                    cx.listener(move |this, _, _, cx| this.select_private(i, cx)),
                                )
                                .active(|s| s.bg(theme.list_active))
                                .child(div().flex_1().min_w_0().truncate().child(label))
                                .child(
                                    div()
                                        .text_size(px(11.))
                                        .text_color(theme.muted_foreground)
                                        .child("••••••"),
                                ),
                        )
                    })
                    .collect()
            }),
        )
        .track_scroll(&private.scroll)
        .w_full()
        .flex_1()
        .min_h_0();
        let emblem = || {
            design::AppIcon::Vault
                .icon()
                .with_size(px(24.))
                .text_color(theme.primary)
        };
        let heading = div()
            .window_control_area(WindowControlArea::Drag)
            .flex()
            .flex_wrap()
            .flex_none()
            .items_center()
            .gap(px(8.))
            .min_h(px(56.))
            .px(px(16.))
            .py(px(8.))
            .border_b_1()
            .border_color(theme.border)
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(17.))
                    .child(t::title()),
            )
            .child(
                div()
                    .rounded_full()
                    .px(px(8.))
                    .py(px(2.))
                    .bg(if state.unlocked {
                        theme.success.opacity(0.12)
                    } else {
                        theme.muted
                    })
                    .text_size(px(12.))
                    .text_color(if state.unlocked {
                        theme.success
                    } else {
                        theme.muted_foreground
                    })
                    .child(if state.unlocked {
                        t::unlocked()
                    } else {
                        t::locked()
                    }),
            )
            .child(div().flex_1())
            .when(state.unlocked, |el| {
                el.child(
                    button(t::lock())
                        .occlude()
                        .on_click(cx.listener(|this, _, w, cx| this.lock_private(w, cx))),
                )
            })
            .child(
                button(t::close())
                    .occlude()
                    .on_click(cx.listener(|this, _, w, cx| this.dismiss_private(w, cx))),
            );
        let unlock = if state.initialized {
            t::unlock()
        } else {
            t::create()
        };
        let prompt = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .when(!state.initialized, |el| {
                el.child(div().text_color(theme.muted_foreground).child(t::warning()))
            })
            .map(|el| match &private.password {
                Some(field) => el.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(div().flex_1().min_w_0().child(Input::new(field)))
                        .child(
                            action_button(unlock, ButtonStyle::Primary, cx)
                                .on_click(cx.listener(|this, _, w, cx| this.unlock(w, cx))),
                        ),
                ),
                None => el.child(t::verifying()),
            });
        let panel = div()
            .absolute()
            .inset_0()
            .occlude()
            .when_some(private.focus.as_ref(), |el, focus| el.track_focus(focus))
            .flex()
            .flex_col()
            .font(design::ui())
            .bg(theme.background)
            .text_color(theme.foreground)
            .text_size(px(13.))
            .child(heading);
        if state.ids.is_empty() {
            return panel
                .child(
                    div()
                        .flex_1()
                        .bg(theme.muted)
                        .flex()
                        .items_center()
                        .justify_center()
                        .p(px(16.))
                        .child(
                            div()
                                .w_full()
                                .max_w(px(416.))
                                .flex()
                                .flex_col()
                                .gap(px(12.))
                                .p(px(24.))
                                .rounded(px(design::CORNER))
                                .bg(theme.popover)
                                .border_1()
                                .border_color(theme.border)
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(12.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_size(px(16.))
                                        .child(emblem())
                                        .child(if state.unlocked {
                                            t::empty()
                                        } else if state.initialized {
                                            t::locked()
                                        } else {
                                            t::create()
                                        }),
                                )
                                .when(!state.unlocked && state.initialized, |el| {
                                    el.child(
                                        div().text_color(theme.muted_foreground).child(t::prompt()),
                                    )
                                })
                                .when(!state.unlocked, |el| el.child(prompt)),
                        ),
                )
                .into_any_element();
        }
        let temporary = state.ids.get(private.cursor).is_some_and(|id| *id < 0);
        let detail = match (&state.revealed, &private.revealed_text) {
            (Some(_), Some(cached)) if state.permit.valid() => cached.clone(),
            (Some((_, text)), None) if state.permit.valid() => SharedString::new(text.as_str()),
            (Some(_), _) => t::expired().into(),
            (None, _) if temporary => t::memory().into(),
            (None, _) if !state.unlocked => t::prompt().into(),
            (None, _) => t::select().into(),
        };
        let show = if state.revealed.is_some() {
            t::hide()
        } else {
            t::show()
        };
        let actions = div()
            .flex()
            .flex_wrap()
            .flex_none()
            .gap(px(8.))
            .justify_end()
            .child(
                button(show).on_click(cx.listener(|this, _, _, cx| this.access_private(false, cx))),
            )
            .when(crate::capabilities().clipboard_monitoring, |el| {
                el.child(
                    button(t::copy())
                        .on_click(cx.listener(|this, _, _, cx| this.access_private(true, cx))),
                )
            });
        let preview = div()
            .id("secret-detail")
            .flex_1()
            .min_h_0()
            .overflow_scroll()
            .rounded(px(design::CORNER))
            .border_1()
            .border_color(theme.border)
            .bg(theme.popover)
            .p(px(16.))
            .map(|el| {
                if state.revealed.is_some() {
                    el.font(design::mono()).child(detail)
                } else {
                    el.flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap(px(12.))
                        .text_color(theme.muted_foreground)
                        .child(emblem())
                        .child(detail)
                }
            });
        let body = div()
            .flex()
            .flex_1()
            .min_h_0()
            .gap(px(12.))
            .child(
                div()
                    .w(px(200.))
                    .max_w(relative(0.38))
                    .flex()
                    .flex_col()
                    .child(list),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .child(preview)
                    .when(state.unlocked || temporary, |el| el.child(actions)),
            );
        panel
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .p(px(16.))
                    .gap(px(12.))
                    .when(!state.unlocked, |el| el.child(prompt))
                    .child(body),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{Private, State, Zeroizing};

    #[test]
    fn stale_reveal_cannot_restore_plaintext_after_lock_or_close() {
        let mut private = Private {
            open: true,
            ..Default::default()
        };
        let revealed = || State {
            initialized: true,
            unlocked: true,
            ids: vec![1],
            permit: Default::default(),
            revealed: Some((1, Zeroizing::new("synthetic".into()))),
        };
        private.receive(revealed());
        assert!(private.state.revealed.is_some());
        private.state = State::default();
        private.state.permit.generation += 1;
        private.receive(revealed());
        assert!(private.state.revealed.is_none() && !private.state.unlocked);
        private.open = false;
        private.state = State::default();
        private.receive(revealed());
        assert!(private.state.revealed.is_none() && !private.state.unlocked);
    }
}
