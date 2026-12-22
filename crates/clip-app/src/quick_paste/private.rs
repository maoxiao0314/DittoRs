use super::QuickPasteWindow;
use crate::{
    Message, design,
    secrets::{Command, Permit, State},
};
use gpui_kit::{
    component::{
        ActiveTheme,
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
    password: Option<Entity<InputState>>,
    focus: Option<FocusHandle>,
    cursor: usize,
    scroll: UniformListScrollHandle,
}

impl Private {
    fn receive(&mut self, mut state: State) {
        if !state.permit.valid() || state.permit.generation < self.state.permit.generation {
            return;
        }
        let selected = self.state.ids.get(self.cursor);
        self.cursor = selected
            .and_then(|id| state.ids.iter().position(|next| next == id))
            .unwrap_or(0);
        if !self.open
            || state.revealed.as_ref().is_some_and(|(id, _)| {
                (*id > 0 && !state.unlocked) || Some(id) != state.ids.get(self.cursor)
            })
        {
            state.revealed = None;
        }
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
                .placeholder("主口令");
            input.focus(window, cx);
            input
        }));
    }

    pub(super) fn open_private(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.panel = None;
        self.error = None;
        self.private.open = true;
        self.private.focus = Some(cx.focus_handle());
        self.pending_choice = None;
        self.password_field(window, cx);
        self.secret_command(Command::List);
        cx.notify();
    }

    fn lock_private(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.private.state.permit.revoke();
        self.private.state.permit.generation += 1;
        self.private.state.revealed = None;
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

    pub fn secrets(&mut self, state: State, window: &mut Window, cx: &mut Context<Self>) {
        let previous = self.private.state.permit.generation;
        self.private.receive(state);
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
            self.warn("请输入主口令".into(), cx);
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
        self.private.state.revealed = None;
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
            self.warn("请先输入主口令解锁".into(), cx);
            return;
        }
        self.error = None;
        if copy {
            self.secret_command(Command::Copy(self.private.state.permit.generation, id));
        } else if self.private.state.revealed.take().is_none() {
            self.secret_command(Command::Reveal(self.private.state.permit.generation, id));
        }
        cx.notify();
    }

    pub(super) fn private_key(
        &mut self,
        key: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ctrl = key.modifiers.control;
        let k = key.key.as_str();
        let lock = ctrl && k == "l";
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
            "enter" if ctrl => self.access_private(true, cx),
            "enter" if submit => self.unlock(window, cx),
            "enter" => self.access_private(false, cx),
            "c" if ctrl => self.access_private(true, cx),
            _ => {}
        }
    }

    pub(super) fn private_panel(&self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let private = &self.private;
        let state = &private.state;
        let base_button = |label: &'static str| {
            div()
                .id(label)
                .flex_none()
                .px(px(12.))
                .py(px(4.))
                .rounded(px(design::CORNER))
                .cursor_pointer()
                .child(label)
        };
        let button = |label| {
            base_button(label)
                .bg(theme.muted)
                .hover(|s| s.bg(theme.list_active).text_color(theme.primary))
        };
        let list = uniform_list(
            "secrets",
            state.ids.len(),
            cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                let theme = cx.theme();
                range
                    .filter_map(|i| {
                        let id = *this.private.state.ids.get(i)?;
                        let label = if id < 0 {
                            format!("临时  #{}", id.unsigned_abs())
                        } else {
                            format!("保险库  #{id}")
                        };
                        Some(
                            div()
                                .id(("secret", i))
                                .flex()
                                .items_center()
                                .justify_between()
                                .rounded(px(design::CORNER))
                                .h(px(36.))
                                .px(px(12.))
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
                                .child(label)
                                .child("••••••"),
                        )
                    })
                    .collect()
            }),
        )
        .track_scroll(&private.scroll)
        .flex_1()
        .min_h_0();
        let detail = match &state.revealed {
            Some((_, text)) if state.permit.valid() => SharedString::new(text.as_str()),
            Some(_) => "内容已过期".into(),
            None if state.ids.is_empty() => "暂无敏感内容".into(),
            None if state.ids.get(private.cursor).is_some_and(|id| *id < 0) => {
                "仅保留在内存中，到期后自动清除。".into()
            }
            None if !state.unlocked => "保险库已锁定。输入主口令后可查看和复制。".into(),
            None => "选择一条记录，按 Enter 查看。".into(),
        };
        let heading = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(16.))
                    .child("隐私与保险库"),
            )
            .child(
                div()
                    .rounded_full()
                    .px(px(8.))
                    .py(px(2.))
                    .bg(theme.muted)
                    .text_size(px(12.))
                    .text_color(if state.unlocked {
                        theme.success
                    } else {
                        theme.muted_foreground
                    })
                    .child(if state.unlocked {
                        "已解锁"
                    } else {
                        "已锁定"
                    }),
            )
            .child(div().flex_1())
            .when(state.unlocked, |el| {
                el.child(
                    button("锁定  Ctrl+L")
                        .on_click(cx.listener(|this, _, w, cx| this.lock_private(w, cx))),
                )
            })
            .child(
                button("关闭  Esc")
                    .on_click(cx.listener(|this, _, w, cx| this.dismiss_private(w, cx))),
            );
        let unlock = if state.initialized {
            "解锁"
        } else {
            "创建保险库"
        };
        let prompt = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .when_some(private.password.as_ref(), |el, field| {
                el.child(div().flex_1().child(Input::new(field)))
            })
            .child(
                base_button(unlock)
                    .bg(theme.primary)
                    .text_color(theme.primary_foreground)
                    .hover(|s| {
                        s.bg(theme.primary_hover)
                            .text_color(theme.primary_foreground)
                    })
                    .on_click(cx.listener(|this, _, w, cx| this.unlock(w, cx))),
            );
        let show = if state.revealed.is_some() {
            "隐藏  Enter"
        } else {
            "查看  Enter"
        };
        let actions = div()
            .flex()
            .gap(px(8.))
            .justify_end()
            .child(
                button(show).on_click(cx.listener(|this, _, _, cx| this.access_private(false, cx))),
            )
            .child(
                button("复制  Ctrl+Enter")
                    .on_click(cx.listener(|this, _, _, cx| this.access_private(true, cx))),
            );
        let preview = div()
            .id("secret-detail")
            .flex_1()
            .min_h_0()
            .overflow_scroll()
            .rounded(px(design::CORNER))
            .border_1()
            .border_color(theme.border)
            .bg(theme.popover)
            .p(px(12.))
            .when(state.revealed.is_some(), |el| el.font(design::mono()))
            .child(detail);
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
                    .child(actions),
            );
        div()
            .absolute()
            .inset_0()
            .occlude()
            .when_some(private.focus.as_ref(), |el, focus| el.track_focus(focus))
            .flex()
            .flex_col()
            .p(px(16.))
            .gap(px(12.))
            .bg(theme.background)
            .text_color(theme.foreground)
            .text_size(px(13.))
            .child(heading)
            .when(!state.unlocked && private.password.is_some(), |el| {
                el.child(prompt)
            })
            .when(!state.unlocked && private.password.is_none(), |el| {
                el.child("正在验证主口令…")
            })
            .when(!state.initialized, |el| {
                el.child(
                    div()
                        .text_color(theme.muted_foreground)
                        .child("首次创建请牢记主口令。丢失后无法恢复，创建前不会保存保险库条目。"),
                )
            })
            .child(body)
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
        assert!(private.state.revealed.is_none());
    }
}
