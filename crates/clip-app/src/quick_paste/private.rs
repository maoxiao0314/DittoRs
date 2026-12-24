use super::{ButtonStyle, QuickPasteWindow, action_button};
use crate::i18n::private as t;
use crate::ui::{
    ActiveTheme,
    input::{Input, InputState, PrivateText},
};
use crate::{
    Message, design,
    secrets::{Command, Permit, State},
};
use gpui_kit::{prelude::FluentBuilder as _, *};

#[derive(Default)]
pub(super) struct Private {
    pub(super) open: bool,
    state: State,
    extent: Size<Pixels>,
    pub(super) password: Option<Entity<InputState>>,
    focus: Option<FocusHandle>,
    cursor: usize,
    scroll: UniformListScrollHandle,
}

impl Private {
    fn clear_revealed(&mut self) {
        self.state.revealed = None;
        self.extent = Size::default();
    }

    fn visible(&self, generation: u64, id: i64) -> Option<&str> {
        let (current, text) = self.state.revealed.as_ref()?;
        (self.open
            && (self.state.unlocked || id < 0)
            && self.state.permit.generation == generation
            && self.state.permit.valid()
            && id == *current
            && self.state.ids.get(self.cursor) == Some(&id))
        .then_some(text.as_str())
    }

    fn receive(&mut self, mut state: State) {
        if !self.state.permit.valid() {
            self.clear_revealed();
            self.state.unlocked = false;
        }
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
        self.extent = state
            .revealed
            .as_ref()
            .map_or_else(Size::default, |(_, text)| extent(text));
        self.state = state;
    }
}

const LINE_HEIGHT: f32 = 20.;

// Keep platform shaping bounded for unbroken tokens. Each slice borrows the
// single Zeroizing<String> owned by State, including blank lines in a PEM key.
fn rows(text: &str) -> impl Iterator<Item = &str> {
    text.split('\n').flat_map(|line| {
        let mut rest = Some(line.strip_suffix('\r').unwrap_or(line));
        std::iter::from_fn(move || {
            let line = rest.take()?;
            let (row, tail) = line.split_at(line.floor_char_boundary(4096));
            rest = (!tail.is_empty()).then_some(tail);
            Some(row)
        })
    })
}

// The scroll container needs dimensions before paint. Reserve space for wide
// fallback glyphs and tab stops without shaping or caching offscreen content.
fn extent(text: &str) -> Size<Pixels> {
    let mut width = 0usize;
    let mut height = 0usize;
    for row in rows(text) {
        let columns: usize = row
            .chars()
            .map(|ch| match ch {
                '\t' => 4,
                ch if ch.is_ascii() => 1,
                _ => 2,
            })
            .sum();
        width = width.max(columns);
        height += 1;
    }
    size(px(9. * width as f32 + 2.), px(LINE_HEIGHT * height as f32))
}

fn paint_secret(
    text: &str,
    permit: &Permit,
    bounds: Bounds<Pixels>,
    platform: &PrivateText,
    window: &mut Window,
    color: Hsla,
) {
    let clip = window.content_mask().bounds;
    let height = px(LINE_HEIGHT);
    let first = ((clip.top() - bounds.top()) / height).floor() as usize;
    let count = (clip.size.height / height).ceil() as usize + 1;
    let font_id = window.text_system().resolve_font(&design::mono());
    window.with_content_mask(Some(ContentMask { bounds }), |window| {
        for (row, line) in rows(text).enumerate().skip(first).take(count) {
            if !permit.valid() {
                break;
            }
            if line.is_empty() {
                continue;
            }
            // WindowTextSystem::layout_line copies even borrowed strings into
            // its frame cache. The platform API returns glyphs and metrics only.
            let layout = platform.0.layout_line(
                line,
                px(13.),
                &[FontRun {
                    font_id,
                    len: line.len(),
                }],
            );
            if !permit.valid() {
                break;
            }
            let baseline =
                bounds.top() + height * row as f32 + (height + layout.ascent - layout.descent) / 2.;
            for run in layout.runs {
                for glyph in run.glyphs.iter() {
                    let origin = point(bounds.left(), baseline) + glyph.position;
                    if origin.x + height < clip.left() || origin.x > clip.right() {
                        continue;
                    }
                    let _ = if glyph.is_emoji {
                        window.paint_emoji(origin, run.font_id, glyph.id, layout.font_size)
                    } else {
                        window.paint_glyph(origin, run.font_id, glyph.id, layout.font_size, color)
                    };
                }
            }
        }
    });
}

impl QuickPasteWindow {
    fn secret_command(&self, command: Command) {
        let _ = self.ui.try_send(Message::SecretCommand(command));
    }

    fn clear_password(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(password) = self.private.password.take() {
            password.update(cx, |p, cx| p.clear_secret(window, cx));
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
        let password = field.update(cx, |input, cx| input.take_secret(window, cx));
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
        } else if self.private.state.revealed.is_none() {
            self.secret_command(Command::Reveal(self.private.state.permit.generation, id));
        } else {
            self.private.clear_revealed();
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
        let submit = password.is_some_and(|input| !input.text().is_empty());
        cx.stop_propagation();
        window.prevent_default();
        match k {
            "escape" => self.dismiss_private(window, cx),
            "l" if lock => self.lock_private(window, cx),
            "up" | "down" if !self.private.state.ids.is_empty() => {
                let index = super::step_cursor(
                    self.private.cursor,
                    self.private.state.ids.len(),
                    if k == "up" { -1 } else { 1 },
                );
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
                                // Keep the field focused until the click can move its buffer.
                                .on_mouse_down(MouseButton::Left, |_, w, _| w.prevent_default())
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
        let detail = match &state.revealed {
            Some((id, _)) if state.permit.valid() => {
                let owner = cx.weak_entity();
                let generation = state.permit.generation;
                let id = *id;
                // A frame owns no secret. Re-read the current state only during paint.
                canvas(
                    |_, _, _| (),
                    move |bounds, (), window, cx| {
                        let _ = owner.read_with(cx, |view, cx| {
                            if let Some(text) = view.private.visible(generation, id)
                                && let Some(platform) = cx.try_global::<PrivateText>()
                            {
                                paint_secret(
                                    text,
                                    &view.private.state.permit,
                                    bounds,
                                    platform,
                                    window,
                                    cx.theme().foreground,
                                );
                            }
                        });
                    },
                )
                .flex_none()
                .w(private.extent.width)
                .h(private.extent.height)
                .into_any_element()
            }
            _ => div()
                .child(if state.revealed.is_some() {
                    t::expired()
                } else if temporary {
                    t::memory()
                } else if !state.unlocked {
                    t::prompt()
                } else {
                    t::select()
                })
                .into_any_element(),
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
                    el.child(detail)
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
    use super::{LINE_HEIGHT, Private, Size, State, extent, px, rows};
    use zeroize::Zeroizing;

    #[test]
    fn secret_rows_preserve_blank_lines_and_split_large_scalars_safely() {
        assert_eq!(
            rows("中\r\n\r\n😀\n").collect::<Vec<_>>(),
            ["中", "", "😀", ""]
        );
        let long = format!("{}😀e\u{301}", "x".repeat(4095));
        let parts = rows(&long).collect::<Vec<_>>();
        assert_eq!(parts[0].len(), 4095);
        assert_eq!(parts[1], "😀e\u{301}");
        assert_eq!(parts.concat(), long);
        assert_eq!(extent("a\tb\n中文").height, px(2. * LINE_HEIGHT));
    }

    #[test]
    fn queued_paint_rechecks_revocation_selection_and_generation() {
        let mut private = Private {
            open: true,
            ..Default::default()
        };
        private.receive(State {
            unlocked: true,
            ids: vec![1, 2],
            revealed: Some((1, Zeroizing::new("synthetic".into()))),
            ..Default::default()
        });
        assert_eq!(private.visible(0, 1), Some("synthetic"));
        assert_eq!(private.visible(1, 1), None);
        private.cursor = 1;
        assert_eq!(private.visible(0, 1), None);
        private.cursor = 0;
        private.state.permit.revoke();
        assert_eq!(private.visible(0, 1), None);
        let stale = State::default();
        stale.permit.revoke();
        private.receive(stale);
        assert!(!private.state.unlocked);
        assert!(private.state.revealed.is_none());
        assert_eq!(private.extent, Size::default());
    }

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
