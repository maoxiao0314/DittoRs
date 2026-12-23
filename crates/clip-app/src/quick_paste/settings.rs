use super::QuickPasteWindow;
use crate::{Message, design, i18n::settings as t, preferences::Change, settings::Archive};
use clip_core::{i18n::Locale, privacy::SensitivePolicy};
use clip_win32::{Anchor, Hotkey, PasteKeys, ThemeMode};
use gpui_kit::{
    component::{
        ActiveTheme, Disableable, Icon, IconName, Sizable,
        input::{Input, InputState},
        switch::Switch,
    },
    prelude::FluentBuilder as _,
    *,
};

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Tab {
    #[default]
    General,
    Paste,
    Privacy,
    Data,
}

const TABS: [Tab; 4] = [Tab::General, Tab::Paste, Tab::Privacy, Tab::Data];

impl Tab {
    fn label(self) -> &'static str {
        match self {
            Self::General => t::general(),
            Self::Paste => t::paste(),
            Self::Privacy => t::privacy(),
            Self::Data => t::data(),
        }
    }
}

const KEYS: [(PasteKeys, &str); 3] = [
    (PasteKeys::CtrlV, "Ctrl+V"),
    (PasteKeys::CtrlShiftV, "Ctrl+Shift+V"),
    (PasteKeys::ShiftInsert, "Shift+Insert"),
];

enum Edit {
    Hotkey(&'static str),
    Rule {
        process: Option<String>,
        keys: PasteKeys,
        delay: Entity<InputState>,
    },
}

#[derive(Default)]
pub(super) struct Preferences {
    pub(super) focus: Option<FocusHandle>,
    tab: Tab,
    edit: Option<Edit>,
    revision: u64,
    saving: Option<u64>,
    startup: Option<bool>,
    confirming: bool,
    busy: Option<Archive>,
}

impl Preferences {
    pub(super) fn close(&mut self) {
        self.focus = None;
        self.confirming = false;
        self.edit = None;
        self.saving = None;
    }
}

fn row() -> Div {
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(12.))
        .min_h(px(28.))
        .flex_none()
}

fn sections() -> Div {
    div().flex().flex_col().flex_none().gap(px(12.))
}

fn group(icon: IconName, title: &'static str, cx: &App) -> Div {
    let t = cx.theme();
    div()
        .flex()
        .flex_col()
        .flex_none()
        .gap(px(design::GRID))
        .bg(t.popover)
        .border_1()
        .border_color(t.border)
        .rounded(px(design::CORNER))
        .px(px(16.))
        .py(px(12.))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .h(px(24.))
                .text_size(px(14.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(Icon::new(icon).with_size(px(16.)).text_color(t.primary))
                .child(title),
        )
}

fn hint(text: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .text_size(px(12.))
        .text_color(cx.theme().muted_foreground)
        .child(text.into())
}

fn control(id: &'static str, cx: &App) -> Stateful<Div> {
    let t = cx.theme();
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .whitespace_nowrap()
        .h(px(28.))
        .px(px(10.))
        .rounded(px(design::SMALL))
        .text_size(px(12.))
        .bg(t.muted)
        .text_color(t.foreground)
        .hover(|s| s.bg(t.list_active).text_color(t.primary))
        .active(|s| s.bg(t.border))
}

fn track(cx: &App) -> Div {
    choices()
        .gap(px(2.))
        .p(px(3.))
        .rounded(px(design::CORNER))
        .bg(cx.theme().muted)
}

fn segment(id: &'static str, selected: bool, cx: &App) -> Stateful<Div> {
    let t = cx.theme();
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .whitespace_nowrap()
        .h(px(26.))
        .px(px(10.))
        .rounded(px(design::SMALL))
        .font_weight(FontWeight::SEMIBOLD)
        .text_size(px(12.))
        .when(selected, |el| {
            el.bg(t.popover).text_color(t.primary).shadow_sm()
        })
        .when(!selected, |el| {
            el.text_color(t.muted_foreground)
                .hover(|s| s.bg(t.popover.opacity(0.6)).text_color(t.foreground))
        })
        .active(|s| s.bg(t.list_active).shadow_none())
}

fn button(text: &'static str, cx: &App) -> Stateful<Div> {
    control(text, cx).child(text)
}

fn choices() -> Div {
    div()
        .flex()
        .flex_wrap()
        .min_w_0()
        .items_center()
        .gap(px(design::GRID))
}

impl QuickPasteWindow {
    pub(super) fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.panel = None;
        self.error = None;
        self.notice = None;
        self.pending_choice = None;
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        self.settings.focus = Some(focus);
        self.startup(None, cx);
    }

    fn close_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings.close();
        self.focus(window, cx);
    }

    fn startup(&mut self, enabled: Option<bool>, cx: &mut Context<Self>) {
        self.settings.startup = None;
        let _ = self.ui.try_send(Message::Startup(enabled));
        cx.notify();
    }

    pub fn startup_status(&mut self, result: clip_win32::Result<bool>, cx: &mut Context<Self>) {
        match result {
            Ok(value) => self.settings.startup = Some(value),
            Err(e) => self.warn(t::startup_error(e), cx),
        }
        cx.notify();
    }

    pub fn archiving(&mut self, action: Option<Archive>, cx: &mut Context<Self>) {
        self.settings.busy = action;
        self.settings.confirming = false;
        self.error = None;
        self.notice = None;
        cx.notify();
    }

    fn archive(&mut self, action: Archive, cx: &mut Context<Self>) {
        if self.settings.busy.is_some() {
            return;
        }
        self.settings.tab = Tab::Data;
        if matches!(action, Archive::Restore) && !self.settings.confirming {
            self.settings.confirming = true;
        } else {
            self.settings.confirming = false;
            let _ = self.ui.try_send(Message::Archive(action));
        }
        cx.notify();
    }

    fn show_tab(&mut self, tab: Tab, window: &mut Window, cx: &mut Context<Self>) {
        self.settings.tab = tab;
        self.settings.confirming = false;
        self.settings.edit = None;
        self.settings.saving = None;
        if let Some(focus) = &self.settings.focus {
            window.focus(focus, cx);
        }
        cx.notify();
    }

    fn edit_preference(
        &mut self,
        edit: Edit,
        initial: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let input = match &edit {
            Edit::Rule {
                process: Some(_),
                delay,
                ..
            } => delay,
            _ => &self.editor,
        };
        input.update(cx, |input, cx| {
            input.set_value(initial, window, cx);
            input.focus(window, cx);
            input.select_all(window, cx);
        });
        self.settings.edit = Some(edit);
        cx.notify();
    }

    fn edit_rule(&mut self, process: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let rule = self.config.rule(process.as_deref().unwrap_or_default());
        let initial = if process.is_some() {
            rule.delay_ms.to_string()
        } else {
            String::new()
        };
        let delay = cx.new(|cx| InputState::new(window, cx).default_value("0"));
        self.edit_preference(
            Edit::Rule {
                process,
                keys: rule.keys,
                delay,
            },
            initial,
            window,
            cx,
        );
    }

    fn change_preference(&mut self, change: Change) -> u64 {
        self.settings.revision += 1;
        let id = self.settings.revision;
        let _ = self.ui.try_send(Message::Change(id, change));
        id
    }

    pub fn preference_saved(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings.saving == Some(id) {
            self.show_tab(self.settings.tab, window, cx);
        } else {
            cx.notify();
        }
    }

    pub fn preference_failed(&mut self, id: u64, cx: &mut Context<Self>) {
        if self.settings.saving == Some(id) {
            self.settings.saving = None;
            cx.notify();
        }
    }

    fn submit_preference(&mut self, cx: &mut Context<Self>) {
        if self.settings.saving.is_some() {
            return;
        }
        let value = self.editor.read(cx).value();
        let value = value.trim();
        let change = match &self.settings.edit {
            Some(Edit::Hotkey(name)) => {
                let Ok(shortcut) = value.parse::<Hotkey>() else {
                    return self.warn(t::invalid_shortcut().into(), cx);
                };
                Change::Text(name, shortcut.to_string())
            }
            Some(Edit::Rule {
                process,
                keys,
                delay,
            }) => {
                let app = process.as_deref().unwrap_or(value);
                if app.is_empty() || app.contains(['/', '\\', ':', '\0']) {
                    return self.warn(t::invalid_app().into(), cx);
                }
                if process.is_none()
                    && self
                        .config
                        .app_rules()
                        .any(|(name, _)| name.eq_ignore_ascii_case(app))
                {
                    return self.warn(t::duplicate().into(), cx);
                }
                let Ok(ms) = delay.read(cx).value().trim().parse::<u32>() else {
                    return self.warn(t::invalid_delay().into(), cx);
                };
                Change::Rule(app.to_owned(), *keys, ms)
            }
            None => return,
        };
        self.settings.saving = Some(self.change_preference(change));
        cx.notify();
    }

    pub(super) fn settings_key(
        &mut self,
        key: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let k = key.key.as_str();
        if let Some(edit) = &self.settings.edit {
            let delay = match edit {
                Edit::Rule { delay, .. } => Some(delay),
                _ => None,
            };
            if self.editor.read(cx).is_composing()
                || delay.is_some_and(|d| d.read(cx).is_composing())
            {
                return;
            }
            match k {
                "escape" => self.show_tab(self.settings.tab, window, cx),
                "enter" => self.submit_preference(cx),
                "tab"
                    if let Edit::Rule {
                        process: None,
                        delay,
                        ..
                    } = edit =>
                {
                    let input = if delay.read(cx).focus_handle(cx).is_focused(window) {
                        &self.editor
                    } else {
                        delay
                    };
                    input.update(cx, |input, cx| {
                        input.focus(window, cx);
                        input.select_all(window, cx)
                    });
                }
                _ => return,
            }
        } else {
            match k {
                "escape" if self.settings.confirming => self.show_tab(Tab::Data, window, cx),
                "escape" => self.close_settings(window, cx),
                "," if key.modifiers.control => self.close_settings(window, cx),
                _ if key.modifiers.modified() => return,
                "b" => self.archive(Archive::Export, cx),
                "r" if !self.settings.confirming => self.archive(Archive::Restore, cx),
                "enter" if self.settings.confirming => self.archive(Archive::Restore, cx),
                "left" | "right" => {
                    let index = self.settings.tab as usize;
                    let next = if k == "left" {
                        index + TABS.len() - 1
                    } else {
                        index + 1
                    };
                    self.show_tab(TABS[next % TABS.len()], window, cx);
                }
                _ => return,
            }
        }
        cx.stop_propagation();
        window.prevent_default();
    }

    fn options<T: Copy + PartialEq>(
        &self,
        key: &'static str,
        current: T,
        options: &[(T, &'static str, &'static str)],
        cx: &Context<Self>,
    ) -> Div {
        track(cx).children(options.iter().map(|&(value, id, label)| {
            segment(id, value == current, cx)
                .min_w(px(if options.len() == 3 { 88. } else { 64. }))
                .child(label)
                .on_click(cx.listener(move |this, _, _, _| {
                    this.change_preference(Change::Text(key, id.into()));
                }))
        }))
    }

    fn toggle(
        &self,
        name: &'static str,
        key: &'static str,
        enabled: bool,
        cx: &Context<Self>,
    ) -> Div {
        row().child(name).child(
            Switch::new(key)
                .accessibility_label(name)
                .checked(enabled)
                .on_change(cx.listener(move |this, v: &bool, _, _| {
                    this.change_preference(Change::Toggle(key, *v));
                })),
        )
    }

    fn general(&self, cx: &Context<Self>) -> Div {
        let c = &self.config;
        let shortcut = |label: &'static str, name: &'static str, value: Hotkey| {
            row().child(label).child(
                control(name, cx)
                    .font(design::mono())
                    .child(value.to_string())
                    .on_click(cx.listener(move |this, _, w, cx| {
                        this.edit_preference(Edit::Hotkey(name), value.to_string(), w, cx)
                    })),
            )
        };
        sections()
            .child(
                group(IconName::Palette, t::appearance(), cx)
                    .child(row().child(t::language()).child(self.options(
                        "language",
                        c.language,
                        &[
                            (Locale::Auto, Locale::Auto.as_str(), t::auto()),
                            (Locale::En, Locale::En.as_str(), t::english()),
                            (Locale::ZhCn, Locale::ZhCn.as_str(), t::chinese()),
                        ],
                        cx,
                    )))
                    .child(row().child(t::theme()).child(self.options(
                        "theme",
                        c.theme,
                        &[
                            (ThemeMode::System, "system", t::system()),
                            (ThemeMode::Light, "light", t::light()),
                            (ThemeMode::Dark, "dark", t::dark()),
                        ],
                        cx,
                    )))
                    .child(row().child(t::anchor()).child(self.options(
                        "anchor",
                        c.anchor,
                        &[
                            (Anchor::Caret, "caret", t::caret()),
                            (Anchor::Mouse, "mouse", t::mouse()),
                            (Anchor::Center, "center", t::center()),
                            (Anchor::Last, "last", t::last()),
                        ],
                        cx,
                    )))
                    .child(self.toggle(t::hide(), "hide_on_blur", c.hide_on_blur, cx))
                    .child(self.toggle(t::preview(), "preview", c.preview, cx))
                    .child(
                        row().child(t::startup()).child(
                            Switch::new("startup")
                                .accessibility_label(t::startup())
                                .checked(self.settings.startup == Some(true))
                                .disabled(self.settings.startup.is_none())
                                .on_change(
                                    cx.listener(|this, v: &bool, _, cx| this.startup(Some(*v), cx)),
                                ),
                        ),
                    ),
            )
            .child(
                group(IconName::SquareTerminal, t::hotkeys(), cx)
                    .child(shortcut(t::history(), "hotkey", c.hotkey))
                    .child(shortcut(t::next(), "queue_hotkey", c.queue_hotkey)),
            )
    }

    fn paste_preferences(&self, cx: &Context<Self>) -> Div {
        let c = &self.config;
        let default = clip_win32::Config::default();
        sections()
            .child(
                group(IconName::FileText, t::paste_default(), cx)
                    .child(self.toggle(t::plain(), "plain_text", c.plain_text, cx))
                    .child(hint(t::plain_help(), cx)),
            )
            .child(
                group(IconName::Settings, t::rules(), cx)
                    .child(
                        row().child(hint(t::rules_help(), cx)).child(
                            button(t::add_rule(), cx).on_click(
                                cx.listener(|this, _, w, cx| this.edit_rule(None, w, cx)),
                            ),
                        ),
                    )
                    .children(c.app_rules().map(|(app, rule)| {
                        let name = app.to_owned();
                        let edit = name.clone();
                        let builtin = default
                            .app_rules()
                            .any(|(key, _)| key.eq_ignore_ascii_case(app));
                        let label = match rule.keys {
                            PasteKeys::CtrlV => "Ctrl+V",
                            PasteKeys::CtrlShiftV => "Ctrl+Shift+V",
                            PasteKeys::ShiftInsert => "Shift+Insert",
                        };
                        row()
                            .id(SharedString::from(name.clone()))
                            .border_t_1()
                            .border_color(cx.theme().border)
                            .child(
                                div()
                                    .font(design::mono())
                                    .text_size(px(12.))
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .child(name.clone()),
                            )
                            .child(
                                control("edit-rule", cx)
                                    .font(design::mono())
                                    .child(format!("{label}  ·  {} ms", rule.delay_ms))
                                    .on_click(cx.listener(move |this, _, w, cx| {
                                        this.edit_rule(Some(edit.clone()), w, cx)
                                    })),
                            )
                            .child(
                                button(if builtin { t::reset() } else { t::remove() }, cx)
                                    .on_click(cx.listener(move |this, _, _, _| {
                                        this.change_preference(Change::ResetRule(name.clone()));
                                    })),
                            )
                    })),
            )
    }

    fn privacy_preferences(&self, cx: &Context<Self>) -> Div {
        let c = &self.config;
        let help = match c.sensitive_policy {
            SensitivePolicy::Skip => t::skip_help().to_owned(),
            SensitivePolicy::Ephemeral => t::memory_help(c.ephemeral_ttl.as_secs()),
            SensitivePolicy::Vault => t::vault_help(c.vault_timeout.as_secs()),
        };
        sections()
            .child(
                group(IconName::EyeOff, t::sensitive(), cx)
                    .child(row().child(t::detected()).child(self.options(
                        "sensitive_policy",
                        c.sensitive_policy,
                        &[
                            (SensitivePolicy::Skip, "skip", t::skip()),
                            (SensitivePolicy::Ephemeral, "ephemeral", t::memory()),
                            (SensitivePolicy::Vault, "vault", t::vault()),
                        ],
                        cx,
                    )))
                    .child(hint(help, cx))
                    .child(hint(t::privacy_help(), cx)),
            )
            .child(
                group(IconName::Frame, t::ocr(), cx)
                    .child(self.toggle(t::ocr_auto(), "ocr_enabled", c.ocr_enabled, cx))
                    .child(hint(t::ocr_help(), cx)),
            )
    }

    fn data_preferences(&self, cx: &Context<Self>) -> Div {
        let p = &self.settings;
        sections()
            .child(
                group(IconName::FolderOpen, t::migration(), cx)
                    .child(row().child(t::choose_db()).map(|el| {
                        if self.migration.running {
                            el.child(hint(t::importing(), cx))
                        } else {
                            el.child(button(t::import(), cx).on_click(cx.listener(
                                |this, _, _, _| {
                                    let _ = this.ui.try_send(Message::Import);
                                },
                            )))
                        }
                    }))
                    .child(hint(
                        self.migration
                            .summary()
                            .unwrap_or_else(|| t::import_help().into()),
                        cx,
                    )),
            )
            .child(
                group(IconName::HardDrive, t::backups(), cx)
                    .child(hint(t::backup_help(), cx))
                    .map(|el| match p.busy {
                        Some(Archive::Export) => el.child(t::exporting()),
                        Some(Archive::Restore) => el.child(t::restoring()),
                        None if p.confirming => el
                            .child(div().text_color(cx.theme().warning).child(t::confirm()))
                            .child(
                                choices()
                                    .child(button(t::cancel(), cx).on_click(cx.listener(
                                        |this, _, w, cx| this.show_tab(Tab::Data, w, cx),
                                    )))
                                    .child(button(t::restart(), cx).on_click(cx.listener(
                                        |this, _, _, cx| this.archive(Archive::Restore, cx),
                                    ))),
                            ),
                        None => el.child(
                            choices()
                                .child(button(t::export(), cx).on_click(
                                    cx.listener(|this, _, _, cx| this.archive(Archive::Export, cx)),
                                ))
                                .child(button(t::restore(), cx).on_click(cx.listener(
                                    |this, _, _, cx| this.archive(Archive::Restore, cx),
                                ))),
                        ),
                    }),
            )
    }

    fn preference_editor(&self, edit: &Edit, cx: &Context<Self>) -> Div {
        let input = |field: &Entity<InputState>| {
            div().flex_1().min_w_0().font(design::mono()).child(
                Input::new(field)
                    .cleanable(true)
                    .disabled(self.settings.saving.is_some()),
            )
        };
        let body = match edit {
            Edit::Hotkey(name) => group(
                IconName::SquareTerminal,
                if *name == "hotkey" {
                    t::history()
                } else {
                    t::next()
                },
                cx,
            )
            .child(row().child(t::shortcut()).child(input(&self.editor)))
            .child(hint(t::shortcut_help(), cx)),
            Edit::Rule {
                process,
                keys,
                delay,
            } => group(IconName::Settings, t::rule(), cx)
                .child(row().child(t::process()).map(|row| {
                    match process {
                        Some(name) => row.child(
                            div()
                                .font(design::mono())
                                .min_w_0()
                                .truncate()
                                .child(name.clone()),
                        ),
                        None => row.child(input(&self.editor)),
                    }
                }))
                .child(row().child(t::keys()).child(track(cx).children(KEYS.map(
                    |(value, label)| {
                        segment(label, value == *keys, cx)
                            .font(design::mono())
                            .child(label)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if this.settings.saving.is_none()
                                    && let Some(Edit::Rule { keys, .. }) = &mut this.settings.edit
                                {
                                    *keys = value;
                                    cx.notify();
                                }
                            }))
                    },
                ))))
                .child(row().child(t::delay()).child(input(delay)).child("ms"))
                .child(hint(t::process_help(), cx)),
        };
        body.child(
            choices()
                .mt(px(8.))
                .justify_end()
                .child(button(t::cancel(), cx).on_click(
                    cx.listener(|this, _, w, cx| this.show_tab(this.settings.tab, w, cx)),
                ))
                .child(
                    control("save-preference", cx)
                        .bg(cx.theme().list_active)
                        .text_color(cx.theme().primary)
                        .child(if self.settings.saving.is_some() {
                            t::saving()
                        } else {
                            t::save()
                        })
                        .on_click(cx.listener(|this, _, _, cx| this.submit_preference(cx))),
                ),
        )
    }

    pub(super) fn settings_panel(&self, cx: &Context<Self>) -> AnyElement {
        let t = cx.theme();
        let p = &self.settings;
        let body = if let Some(edit) = &p.edit {
            self.preference_editor(edit, cx)
        } else {
            match p.tab {
                Tab::General => self.general(cx),
                Tab::Paste => self.paste_preferences(cx),
                Tab::Privacy => self.privacy_preferences(cx),
                Tab::Data => self.data_preferences(cx),
            }
        };
        div()
            .id("preferences")
            .absolute()
            .inset_0()
            .occlude()
            .overflow_hidden()
            .when_some(p.focus.as_ref(), |el, f| el.track_focus(f))
            .font(design::ui())
            .flex()
            .flex_col()
            .bg(t.background)
            .text_color(t.foreground)
            .text_size(px(13.))
            .child(
                row()
                    .min_h(px(56.))
                    .py(px(8.))
                    .flex_wrap()
                    .px(px(16.))
                    .border_b_1()
                    .border_color(t.border)
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(17.))
                            .child(t::settings()),
                    )
                    .when(p.edit.is_none(), |el| {
                        el.child(track(cx).children(TABS.map(|tab| {
                            let label = tab.label();
                            segment(label, p.tab == tab, cx).child(label).on_click(
                                cx.listener(move |this, _, w, cx| this.show_tab(tab, w, cx)),
                            )
                        })))
                    })
                    .child(
                        button(t::back(), cx).on_click(cx.listener(|this, _, w, cx| {
                            if this.settings.edit.is_some() || this.settings.confirming {
                                this.show_tab(this.settings.tab, w, cx)
                            } else {
                                this.close_settings(w, cx)
                            }
                        })),
                    ),
            )
            .child(
                div()
                    .id((
                        "settings-content",
                        if p.edit.is_some() {
                            TABS.len()
                        } else {
                            p.tab as usize
                        },
                    ))
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .bg(t.muted)
                    .child(
                        div().flex().justify_center().w_full().child(
                            div()
                                .w_full()
                                .max_w(px(800.))
                                .px(px(16.))
                                .py(px(12.))
                                .child(body)
                                .with_animation(
                                    "preferences-body",
                                    design::transition(),
                                    |d, progress| d.opacity(0.65 + 0.35 * progress),
                                ),
                        ),
                    ),
            )
            .when(p.edit.is_none(), |el| {
                el.child(
                    row()
                        .border_t_1()
                        .border_color(t.border)
                        .px(px(16.))
                        .h(px(design::FOOTER))
                        .min_h(px(design::FOOTER))
                        .child(hint(t::tabs(), cx))
                        .child(
                            div()
                                .id("show-config")
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .cursor_pointer()
                                .text_size(px(12.))
                                .text_color(t.muted_foreground)
                                .hover(|s| s.text_color(t.primary))
                                .active(|s| s.text_color(t.foreground))
                                .child(Icon::new(IconName::FolderOpen).with_size(px(14.)))
                                .child(t::reveal_config())
                                .on_click(cx.listener(|this, _, _, _| {
                                    let _ = this.ui.try_send(Message::RevealConfig);
                                })),
                        ),
                )
            })
            .into_any_element()
    }
}
