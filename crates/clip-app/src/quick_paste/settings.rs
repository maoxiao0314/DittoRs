#[path = "about.rs"]
mod about;
#[path = "privacy_rules.rs"]
mod privacy_rules;
use super::QuickPasteWindow;
use crate::{Event, Message, design, i18n::settings as t, preferences::Change, settings::Archive};
use clip_core::{i18n::Locale, privacy::SensitivePolicy};
use clip_migrate::ImportKind;
use clip_platform::{
    Anchor, Config, Density, Hotkey, MiddleClick, NumberKeys, PasteKeys, Shortcut, ThemeMode,
    config_fields as fields, normalize_process,
};
use gpui_kit::{
    component::{
        ActiveTheme, Disableable, Icon, IconName, Sizable,
        input::{Input, InputEvent, InputState},
        scroll::ScrollableElement,
        switch::Switch,
    },
    prelude::FluentBuilder as _,
    *,
};

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Tab {
    #[default]
    General,
    Shortcuts,
    Paste,
    Privacy,
    Data,
    About,
}

const TABS: [Tab; 6] = [
    Tab::General,
    Tab::Shortcuts,
    Tab::Paste,
    Tab::Privacy,
    Tab::Data,
    Tab::About,
];

impl Tab {
    fn label(self) -> &'static str {
        match self {
            Self::General => t::general(),
            Self::Shortcuts => t::shortcuts(),
            Self::Paste => t::paste(),
            Self::Privacy => t::privacy(),
            Self::Data => t::data(),
            Self::About => crate::i18n::about::tab(),
        }
    }
}

enum Draft {
    Rule {
        existing: Option<String>,
        keys: PasteKeys,
        fields: [Entity<InputState>; 3],
    },
    Block(Entity<InputState>),
    Shortcut(Shortcut, Entity<InputState>),
    Limits([Entity<InputState>; 4]),
}

fn limits(config: &Config) -> [String; 4] {
    let mib = |n: usize| (n as f64 / (1024. * 1024.)).to_string();
    [
        config.max_items.to_string(),
        config.max_days.to_string(),
        mib(config.policy.max_total_bytes),
        mib(config.policy.max_format_bytes),
    ]
}

fn parse_limits([items, days, total, format]: [&str; 4]) -> Option<Change> {
    let bytes = |v: &str| {
        let n = (v.parse::<f64>().ok()? * (1024. * 1024.)).round();
        (n >= 1. && n < i64::MAX as f64).then_some(n as i64)
    };
    Some(Change::Limits {
        items: items.parse::<u64>().ok()?.try_into().ok()?,
        days: days.parse().ok()?,
        total: bytes(total)?,
        format: bytes(format)?,
    })
}

impl Draft {
    fn inputs(&self) -> &[Entity<InputState>] {
        match self {
            Self::Rule {
                existing, fields, ..
            } => {
                // Existing process names are labels, outside the tab order.
                &fields[usize::from(existing.is_some())..]
            }
            Self::Block(field) | Self::Shortcut(_, field) => std::slice::from_ref(field),
            Self::Limits(fields) => fields,
        }
    }

    fn change(&self, config: &Config, cx: &App) -> clip_platform::Result<Change> {
        use clip_platform::Error;
        let value = |field: &Entity<InputState>| field.read(cx).value().trim().to_owned();
        match self {
            Self::Rule {
                existing,
                fields: [process, delay, debounce],
                keys,
            } => {
                let name = normalize_process(&value(process))?;
                if existing.is_none() && config.app_rules().any(|(n, _)| n == name) {
                    return Err(Error::Invalid(t::duplicate()));
                }
                let ms = |field| {
                    value(field)
                        .parse::<u32>()
                        .map_err(|_| Error::Invalid(t::invalid_delay()))
                };
                Ok(Change::Rule(name, *keys, ms(delay)?, ms(debounce)?))
            }
            Self::Block(field) => Ok(Change::Block(normalize_process(&value(field))?, true)),
            Self::Shortcut(action, field) => {
                let text = value(field);
                let binding = if text.is_empty() && action.optional() {
                    None
                } else {
                    Some(Hotkey::chord(&text)?)
                };
                Ok(Change::Binding(*action, binding))
            }
            Self::Limits(fields) => {
                let strings = fields.each_ref().map(value);
                parse_limits(strings.each_ref().map(String::as_str))
                    .ok_or(Error::Invalid(t::invalid_limit()))
            }
        }
    }
}

#[derive(Default)]
pub(super) struct Preferences {
    pub(super) focus: Option<FocusHandle>,
    tab: Tab,
    edit: Option<Draft>,
    privacy: Option<privacy_rules::Editor>,
    limit_changes: Vec<Subscription>,
    limits_modified: bool,
    pub(super) recording: Option<Shortcut>,
    stale: bool,
    revision: u64,
    saving: Option<u64>,
    startup: Option<bool>,
    confirming: bool,
    busy: Option<Archive>,
}

impl Preferences {
    pub(super) fn close(&mut self) {
        self.focus = None;
        self.privacy = None;
        self.confirming = false;
        self.edit = None;
        self.limit_changes.clear();
        self.recording = None;
        self.stale = false;
        self.saving = None;
    }
}

fn row() -> Div {
    div()
        .flex()
        .items_center()
        .justify_between()
        .flex_wrap()
        .gap_x(px(12.))
        .gap_y(px(4.))
        .min_h(px(32.))
        .flex_none()
}

fn sections() -> Div {
    div().flex().flex_col().flex_none().gap(px(16.))
}

fn group(icon: IconName, title: &'static str, cx: &App) -> Div {
    let t = cx.theme();
    div()
        .flex()
        .flex_col()
        .flex_none()
        .gap(px(8.))
        .bg(t.popover)
        .rounded(px(design::CORNER + design::GRID))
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

fn control_base(id: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .whitespace_nowrap()
        .h(px(28.))
        .rounded(px(design::SMALL))
        .text_size(px(12.))
}

fn control(id: &'static str, cx: &App) -> Stateful<Div> {
    let t = cx.theme();
    control_base(id)
        .px(px(12.))
        .bg(t.foreground.opacity(0.065))
        .text_color(t.foreground)
        .hover(|s| s.bg(t.list_active).text_color(t.primary))
        .active(|s| s.bg(t.border))
}

fn track(cx: &App) -> Div {
    choices()
        .gap(px(2.))
        .p(px(4.))
        .rounded(px(design::CORNER))
        .bg(cx.theme().muted)
}

fn segment(id: &'static str, selected: bool, cx: &App) -> Stateful<Div> {
    let t = cx.theme();
    control_base(id)
        .px(px(8.))
        .font_weight(FontWeight::SEMIBOLD)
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
    pub fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings.focus.is_some() {
            return self.focus(window, cx);
        }
        self.close_private(window, cx);
        self.queue_panel = false;
        self.panel = None;
        self.cancel_actions();
        self.thumbs.retain_rows([], &self.ui, window, cx, false);
        self.settings.focus = Some(cx.focus_handle());
        self.show_tab(self.settings.tab, window, cx);
        if crate::capabilities().login_startup {
            self.startup(None, cx);
        }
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

    pub fn startup_status(&mut self, result: clip_platform::Result<bool>, cx: &mut Context<Self>) {
        match result {
            Ok(value) => self.settings.startup = Some(value),
            Err(e) => self.warn(t::startup_error(e), cx),
        }
        cx.notify();
    }

    pub fn archiving(&mut self, action: Option<Archive>, cx: &mut Context<Self>) {
        self.settings.busy = action;
        self.settings.confirming = false;
        self.clear_toast();
        cx.notify();
    }

    fn archive(&mut self, action: Archive, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings.busy.is_some() {
            return;
        }
        if self.settings.tab != Tab::Data {
            self.show_tab(Tab::Data, window, cx);
        }
        if matches!(action, Archive::Restore) && !self.settings.confirming {
            self.settings.confirming = true;
        } else {
            self.settings.confirming = false;
            let _ = self.ui.try_send(Message::Archive(action));
        }
        cx.notify();
    }

    fn cancel_restore(&mut self, cx: &mut Context<Self>) {
        self.settings.confirming = false;
        cx.notify();
    }

    fn show_tab(&mut self, tab: Tab, window: &mut Window, cx: &mut Context<Self>) {
        self.clear_toast();
        self.settings.tab = tab;
        self.settings.privacy =
            (tab == Tab::Privacy).then(|| privacy_rules::Editor::new(window, cx));
        self.settings.confirming = false;
        self.settings.limit_changes.clear();
        self.settings.limits_modified = false;
        self.settings.edit = match tab {
            Tab::Data => {
                let inputs = limits(&self.config).map(|value| {
                    let field = cx.new(|cx| InputState::new(window, cx).default_value(value));
                    self.settings
                        .limit_changes
                        .push(cx.subscribe(&field, |this, _, event, cx| {
                            if matches!(event, InputEvent::Change) {
                                this.settings.limits_modified = true;
                                cx.notify();
                            }
                        }));
                    field
                });
                Some(Draft::Limits(inputs))
            }
            Tab::Privacy if crate::capabilities().foreground_app_detection => {
                Some(Draft::Block(cx.new(|cx| InputState::new(window, cx))))
            }
            _ => None,
        };
        self.settings.recording = None;
        self.settings.stale = false;
        self.settings.saving = None;
        if let Some(focus) = &self.settings.focus {
            window.focus(focus, cx);
        }
        cx.notify();
    }

    fn edit_preference(&mut self, draft: Draft, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(first) = draft.inputs().first() {
            first.update(cx, |field, cx| {
                field.focus(window, cx);
                field.select_all(window, cx);
            });
        }
        self.settings.recording = None;
        self.settings.edit = Some(draft);
        self.settings.stale = false;
        cx.notify();
    }

    fn edit_rule(&mut self, existing: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let name = existing.as_deref().unwrap_or_default();
        let rule = self.config.rule(name);
        let fields = [
            name.to_owned(),
            rule.delay_ms.to_string(),
            self.config.debounce_ms(name).to_string(),
        ]
        .map(|value| cx.new(|cx| InputState::new(window, cx).default_value(value)));
        let draft = Draft::Rule {
            fields,
            existing,
            keys: rule.keys,
        };
        self.edit_preference(draft, window, cx);
    }

    pub fn external_change(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.retest_privacy(cx);
        self.settings.recording = None;
        let stale = match &self.settings.edit {
            Some(Draft::Limits(_)) if !self.settings.limits_modified => {
                self.show_tab(Tab::Data, window, cx);
                false
            }
            Some(Draft::Block(field)) => !field.read(cx).value().trim().is_empty(),
            edit => edit.is_some(),
        };
        if stale {
            self.settings.stale = true;
            self.warn(t::stale().into(), cx);
        } else {
            self.status(crate::i18n::reloaded().into(), cx);
        }
    }

    pub(super) fn change_preference(&mut self, change: Change) -> u64 {
        self.settings.revision += 1;
        let id = self.settings.revision;
        let _ = self.ui.try_send(Message::Change(id, change));
        id
    }

    pub fn preference_saved(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        self.privacy_saved(id, window, cx);
        if self.settings.focus.is_some() {
            self.status(crate::i18n::about::saved().into(), cx);
        }
        if self.settings.saving == Some(id) {
            self.show_tab(self.settings.tab, window, cx);
        } else {
            cx.notify();
        }
    }

    pub fn preference_failed(&mut self, id: u64, cx: &mut Context<Self>) {
        self.privacy_failed(id);
        if self.settings.saving == Some(id) {
            self.settings.saving = None;
            cx.notify();
        }
    }

    fn submit_preference(&mut self, cx: &mut Context<Self>) {
        if self.settings.saving.is_some() {
            return;
        }
        if self.settings.stale {
            return self.warn(t::stale().into(), cx);
        }
        let Some(edit) = &self.settings.edit else {
            return;
        };
        match edit.change(&self.config, cx) {
            Ok(change) => self.settings.saving = Some(self.change_preference(change)),
            Err(e) => self.warn(e.to_string(), cx),
        }
        cx.notify();
    }

    pub fn recording(&self) -> bool {
        self.settings.recording.is_some()
    }

    pub fn record_registered(&mut self, event: &Event, cx: &mut Context<Self>) {
        let owner = match event {
            Event::Hotkey(_) => Shortcut::History,
            Event::QueueHotkey { .. } => Shortcut::Queue,
            Event::PlainHotkey { .. } => Shortcut::PlainLatest,
            Event::PauseHotkey => Shortcut::Pause,
            Event::ItemHotkey { id, .. } => return self.warn(t::item_uses_key(*id), cx),
            _ => return,
        };
        if Some(owner) == self.settings.recording {
            self.settings.recording = None;
            self.error = None;
            cx.notify();
        } else {
            self.warn(t::conflict(owner.label()), cx);
        }
    }

    pub(super) fn start_recording(
        &mut self,
        action: Shortcut,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.settings.saving.is_some() || !crate::capabilities().supports_shortcut(action) {
            return;
        }
        if let Some(focus) = &self.settings.focus {
            window.focus(focus, cx);
            self.settings.edit = None;
            self.settings.recording = Some(action);
            self.clear_toast();
            cx.notify();
        }
    }

    pub(super) fn type_shortcut(
        &mut self,
        action: Shortcut,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.settings.saving.is_some() || !crate::capabilities().supports_shortcut(action) {
            return;
        }
        let value = self.key_label(action);
        let field = cx.new(|cx| InputState::new(window, cx).default_value(value));
        self.edit_preference(Draft::Shortcut(action, field), window, cx);
    }

    fn record_key(&mut self, action: Shortcut, key: &Keystroke, cx: &mut Context<Self>) {
        if self.settings.saving.is_some() {
            return;
        }
        let binding = match key.key.as_str() {
            "escape" => {
                self.settings.recording = None;
                self.error = None;
                cx.notify();
                return;
            }
            "backspace" if action.optional() => None,
            "backspace" => return self.warn(t::required().into(), cx),
            "control" | "shift" | "alt" | "win" | "cmd" | "option" | "super" => return,
            value => match super::actions::chord(value, key.modifiers) {
                Ok(key) => Some(key),
                Err(e) => return self.warn(e.to_string(), cx),
            },
        };
        if binding.is_some()
            && let Some(other) = Shortcut::ALL
                .iter()
                .find(|&&other| other != action && self.config.shortcut(other) == binding)
        {
            return self.warn(t::conflict(other.label()), cx);
        }
        self.error = None;
        self.settings.saving = Some(self.change_preference(Change::Binding(action, binding)));
        cx.notify();
    }

    pub(super) fn settings_key(
        &mut self,
        key: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let k = key.key.as_str();
        if let Some(action) = self.settings.recording {
            self.record_key(action, key, cx);
        } else if self.settings.confirming && k == "escape" {
            self.cancel_restore(cx);
        } else if self.privacy_input_focused(window, cx) {
            if k != "escape" {
                return;
            }
            self.close_settings(window, cx);
        } else if let Some(fields) = self.settings.edit.as_ref().map(Draft::inputs)
            && let Some(i) = fields
                .iter()
                .position(|field| field.read(cx).focus_handle(cx).is_focused(window))
        {
            if fields.iter().any(|field| field.read(cx).is_composing()) {
                return;
            }
            match k {
                "escape" => self.show_tab(self.settings.tab, window, cx),
                "enter" => self.submit_preference(cx),
                "tab" => {
                    let next = if key.modifiers.shift {
                        i + fields.len() - 1
                    } else {
                        i + 1
                    };
                    fields[next % fields.len()].update(cx, |input, cx| {
                        input.focus(window, cx);
                        input.select_all(window, cx)
                    });
                }
                _ => return,
            }
        } else {
            match k {
                "escape" => self.close_settings(window, cx),
                _ if super::actions::shortcut(&self.config, k, key.modifiers)
                    == Some(super::Command::Settings) =>
                {
                    self.close_settings(window, cx)
                }
                _ if key.modifiers.modified() => return,
                "b" => self.archive(Archive::Export, window, cx),
                "r" if !self.settings.confirming => self.archive(Archive::Restore, window, cx),
                "enter" if self.settings.confirming => self.archive(Archive::Restore, window, cx),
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
        sections()
            .child(
                group(IconName::Palette, t::appearance(), cx)
                    .child(row().child(t::language()).child(self.options(
                        fields::language(),
                        c.language,
                        &[
                            (Locale::Auto, Locale::Auto.as_str(), t::auto()),
                            (Locale::En, Locale::En.as_str(), t::english()),
                            (Locale::ZhCn, Locale::ZhCn.as_str(), t::chinese()),
                        ],
                        cx,
                    )))
                    .child(row().child(t::theme()).child(self.options(
                        fields::theme(),
                        c.theme,
                        &[
                            (ThemeMode::System, "system", t::system()),
                            (ThemeMode::Light, "light", t::light()),
                            (ThemeMode::Dark, "dark", t::dark()),
                        ],
                        cx,
                    )))
                    .when(super::resize::can_position(), |section| {
                        section.child(row().child(t::anchor()).child(self.options(
                            fields::anchor(),
                            c.anchor,
                            &[
                                (Anchor::Caret, "caret", t::caret()),
                                (Anchor::Mouse, "mouse", t::mouse()),
                                (Anchor::Center, "center", t::center()),
                                (Anchor::Last, "last", t::last()),
                            ],
                            cx,
                        )))
                    })
                    .child(self.toggle(t::hide(), fields::hide_on_blur(), c.hide_on_blur, cx))
                    .child(self.toggle(t::preview(), fields::preview(), c.preview, cx))
                    .child(self.toggle(t::remember(), fields::remember_size(), c.remember_size, cx))
                    .child(row().child(t::density()).child(self.options(
                        fields::density(),
                        c.density,
                        &[
                            (Density::Standard, "standard", t::standard()),
                            (Density::Compact, "compact", t::compact()),
                        ],
                        cx,
                    )))
                    .child(self.toggle(t::badges(), fields::show_numbers(), c.show_numbers, cx))
                    .when(crate::capabilities().login_startup, |group| {
                        group.child(
                            row().child(t::startup()).child(
                                Switch::new("startup")
                                    .accessibility_label(t::startup())
                                    .checked(self.settings.startup == Some(true))
                                    .disabled(self.settings.startup.is_none())
                                    .on_change(cx.listener(|this, v: &bool, _, cx| {
                                        this.startup(Some(*v), cx)
                                    })),
                            ),
                        )
                    }),
            )
            .child(
                group(IconName::SquareTerminal, t::interaction(), cx)
                    .child(self.toggle(
                        t::single_click(),
                        fields::single_click(),
                        c.single_click,
                        cx,
                    ))
                    .child(hint(t::clicks(), cx))
                    .child(row().child(t::middle()).child(self.options(
                        fields::middle_click(),
                        c.middle_click,
                        &[
                            (MiddleClick::Off, "off", t::off()),
                            (MiddleClick::PlainText, "plain_text", t::middle_plain()),
                            (MiddleClick::Pin, "pin", t::middle_pin()),
                        ],
                        cx,
                    ))),
            )
    }

    fn change_button(
        &self,
        label: &'static str,
        change: Change,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        button(label, cx).on_click(cx.listener(move |this, _, _, cx| {
            if this.settings.recording.take().is_some() {
                cx.notify();
            }
            this.change_preference(change.clone());
        }))
    }

    fn shortcuts(&self, cx: &Context<Self>) -> Div {
        let caps = crate::capabilities();
        let bindings = |global: bool, title| {
            group(IconName::SquareTerminal, title, cx).children(
                Shortcut::ALL
                    .iter()
                    .copied()
                    .filter(|&action| action.global() == global && caps.supports_shortcut(action))
                    .map(|action| {
                        if let Some(edit @ Draft::Shortcut(current, _)) = &self.settings.edit
                            && *current == action
                        {
                            return div()
                                .id(action.name())
                                .child(self.preference_editor(edit, cx));
                        }
                        let recording = self.settings.recording == Some(action);
                        let label = match (recording, self.settings.saving) {
                            (true, Some(_)) => t::saving().to_owned(),
                            (true, None) => t::record().to_owned(),
                            _ => self
                                .config
                                .shortcut(action)
                                .map_or_else(|| t::not_bound().into(), |key| key.to_string()),
                        };
                        let reset = Change::Binding(action, action.default_binding());
                        row().id(action.name()).child(action.label()).child(
                            choices()
                                .child(
                                    control("record", cx)
                                        .font(design::mono())
                                        .min_w(px(112.))
                                        .border_1()
                                        .border_color(cx.theme().muted)
                                        .when(recording, |el| {
                                            el.border_color(cx.theme().ring)
                                                .bg(cx.theme().list_active)
                                                .text_color(cx.theme().primary)
                                        })
                                        .child(label)
                                        .on_click(cx.listener(move |this, _, w, cx| {
                                            this.start_recording(action, w, cx)
                                        })),
                                )
                                .when(recording, |el| {
                                    el.child(button(t::type_key(), cx).on_click(cx.listener(
                                        move |this, _, w, cx| this.type_shortcut(action, w, cx),
                                    )))
                                })
                                .child(self.change_button(t::reset(), reset, cx)),
                        )
                    }),
            )
        };
        let numbers = self.config.keymap.numbers;
        sections()
            .when(!caps.global_hotkeys, |d| {
                d.child(hint(t::compositor_shortcut(), cx))
            })
            .child(hint(t::record_help(), cx))
            .child(
                row()
                    .child(t::numbers())
                    .child(
                        track(cx).children(
                            [
                                #[cfg(target_os = "macos")]
                                (NumberKeys::Cmd, "⌘ 1–9"),
                                (NumberKeys::Ctrl, "Ctrl 1–9"),
                                (
                                    NumberKeys::Alt,
                                    if cfg!(target_os = "macos") {
                                        "⌥ 1–9"
                                    } else {
                                        "Alt 1–9"
                                    },
                                ),
                                (NumberKeys::Off, t::off()),
                            ]
                            .map(|(value, name)| {
                                segment(value.as_str(), numbers == value, cx)
                                    .child(name)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.settings.recording = None;
                                        this.change_preference(Change::NumberKeys(value));
                                        cx.notify();
                                    }))
                            }),
                        ),
                    )
                    .child(self.change_button(t::reset_keys(), Change::ResetKeys, cx)),
            )
            .when(caps.global_hotkeys, |d| {
                d.child(bindings(true, t::hotkeys()))
            })
            .child(bindings(false, t::local_keys()))
    }

    fn paste_preferences(&self, cx: &Context<Self>) -> Div {
        let c = &self.config;
        let panel = sections();
        #[cfg(target_os = "macos")]
        let panel = panel.child(hint(
            if crate::Host::accessibility_trusted() {
                t::accessibility_on()
            } else {
                t::accessibility_off()
            },
            cx,
        ));
        panel
            .child(
                group(IconName::FileText, t::paste_default(), cx)
                    .child(self.toggle(t::plain(), fields::plain_text(), c.plain_text, cx))
                    .child(hint(
                        t::plain_help(
                            self.key_label(Shortcut::Paste),
                            self.key_label(Shortcut::Plain),
                        ),
                        cx,
                    )),
            )
            .when(crate::capabilities().per_app_paste_rules, |p| {
                p.child(self.paste_rules(cx))
            })
    }

    fn paste_rules(&self, cx: &Context<Self>) -> Div {
        let c = &self.config;
        group(IconName::Settings, t::rules(), cx)
            .child(
                row().child(hint(t::rules_help(), cx)).child(
                    button(t::add_rule(), cx)
                        .on_click(cx.listener(|this, _, w, cx| this.edit_rule(None, w, cx))),
                ),
            )
            .when_some(self.settings.edit.as_ref(), |group, edit| {
                group.when(
                    matches!(edit, Draft::Rule { existing: None, .. }),
                    |group| group.child(self.preference_editor(edit, cx)),
                )
            })
            .children(c.app_rules().map(|(app, rule)| {
                if let Some(
                    edit @ Draft::Rule {
                        existing: Some(name),
                        ..
                    },
                ) = &self.settings.edit
                    && name == app
                {
                    return div()
                        .id(SharedString::from(name.clone()))
                        .child(self.preference_editor(edit, cx));
                }
                let edit = SharedString::from(app.to_owned());
                let builtin = c.builtin_rule_modified(app);
                let debounce = c.debounce_ms(app);
                let remove = if builtin.is_some() {
                    Change::DisableRule(app.into())
                } else {
                    Change::ResetRule(app.into())
                };
                row()
                    .id(edit.clone())
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .child(
                        div()
                            .font(design::mono())
                            .text_size(px(12.))
                            .flex_1()
                            .min_w(px(112.))
                            .id("rule-name")
                            .truncate()
                            .tooltip({
                                let name = edit.clone();
                                move |window, cx| {
                                    gpui_kit::component::tooltip::Tooltip::new(name.clone())
                                        .build(window, cx)
                                }
                            })
                            .child(edit.clone()),
                    )
                    .child(
                        control("edit-rule", cx)
                            .child(t::timings(rule.keys.as_str(), rule.delay_ms, debounce))
                            .on_click(cx.listener(move |this, _, w, cx| {
                                this.edit_rule(Some(edit.to_string()), w, cx)
                            })),
                    )
                    .when(builtin == Some(true), |el| {
                        el.child(self.change_button(t::reset(), Change::ResetRule(app.into()), cx))
                    })
                    .child(self.change_button(t::remove(), remove, cx))
            }))
            .children(c.disabled_rules().map(|app| {
                let name = SharedString::from(app.to_owned());
                row()
                    .id(name.clone())
                    .child(name)
                    .child(hint(t::disabled(), cx))
                    .child(self.change_button(t::reset(), Change::ResetRule(app.into()), cx))
            }))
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
                        fields::sensitive_policy(),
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
            .when_some(self.settings.privacy.as_ref(), |panel, editor| {
                panel.child(self.privacy_rules(editor, cx))
            })
            .when(!crate::capabilities().clipboard_monitoring, |panel| {
                panel.child(hint(t::no_data_control(), cx))
            })
            .when(crate::capabilities().foreground_app_detection, |panel| {
                panel.child(
                    group(IconName::EyeOff, t::blocked(), cx)
                        .child(self.toggle(
                            t::unknown_source(),
                            fields::ignore_unknown_source(),
                            c.policy.ignore_unknown_source,
                            cx,
                        ))
                        .child(hint(t::unknown_help(), cx))
                        .when_some(self.settings.edit.as_ref(), |group, edit| {
                            group.child(self.preference_editor(edit, cx))
                        })
                        .children(c.policy.blocked_apps.iter().map(|app| {
                            let name = SharedString::from(app.clone());
                            row()
                                .id(name.clone())
                                .child(
                                    div()
                                        .font(design::mono())
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .child(name),
                                )
                                .child(self.change_button(
                                    t::remove(),
                                    Change::Block(app.clone(), false),
                                    cx,
                                ))
                        })),
                )
            })
            .when(crate::capabilities().offline_ocr, |panel| {
                panel.child(
                    group(IconName::Frame, t::ocr(), cx)
                        .child(self.toggle(t::ocr_auto(), fields::ocr_enabled(), c.ocr_enabled, cx))
                        .child(hint(t::ocr_help(), cx)),
                )
            })
    }

    fn data_preferences(&self, cx: &Context<Self>) -> Div {
        let p = &self.settings;
        sections()
            .when_some(p.edit.as_ref(), |panel, edit| {
                panel.child(self.preference_editor(edit, cx))
            })
            .child(
                group(IconName::FolderOpen, t::migration(), cx)
                    .when(!self.migration.running, |el| {
                        let files = [
                            (t::ditto_file(), ImportKind::Ditto),
                            (t::jsonl_file(), ImportKind::Jsonl),
                            (t::ecopaste_file(), ImportKind::EcoPaste),
                            (t::clipboardx_file(), ImportKind::ClipboardX),
                            (t::copyq_file(), ImportKind::CopyQ),
                        ];
                        el.child(
                            choices()
                                .children(files.into_iter().map(|(label, kind)| {
                                    button(label, cx).on_click(cx.listener(move |this, _, _, _| {
                                        let _ = this.ui.try_send(Message::Import(kind));
                                    }))
                                }))
                                .child(button(t::copyq_folder(), cx).on_click(cx.listener(
                                    |this, _, _, _| {
                                        let _ = this.ui.try_send(Message::ImportCopyQFolder);
                                    },
                                ))),
                        )
                    })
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
                                    .child(button(t::cancel(), cx).on_click(
                                        cx.listener(|this, _, _, cx| this.cancel_restore(cx)),
                                    ))
                                    .child(button(t::restart(), cx).on_click(cx.listener(
                                        |this, _, w, cx| this.archive(Archive::Restore, w, cx),
                                    ))),
                            ),
                        None => el.child(
                            choices()
                                .child(button(t::export(), cx).on_click(cx.listener(
                                    |this, _, w, cx| this.archive(Archive::Export, w, cx),
                                )))
                                .child(button(t::restore(), cx).on_click(cx.listener(
                                    |this, _, w, cx| this.archive(Archive::Restore, w, cx),
                                ))),
                        ),
                    }),
            )
    }

    fn preference_editor(&self, edit: &Draft, cx: &Context<Self>) -> Div {
        let input = |field: &Entity<InputState>| {
            div().flex_1().min_w_0().font(design::mono()).child(
                Input::new(field)
                    .cleanable(true)
                    .disabled(self.settings.saving.is_some()),
            )
        };
        let body = match edit {
            Draft::Shortcut(action, field) => group(IconName::SquareTerminal, action.label(), cx)
                .child(row().child(t::shortcuts()).child(input(field)))
                .child(hint(t::type_help(), cx)),
            Draft::Block(field) => div()
                .child(row().child(t::process()).child(input(field)))
                .child(hint(t::process_help(), cx)),
            Draft::Limits(fields) => {
                let labels = [
                    (t::items(), t::clips_unit()),
                    (t::days(), t::days_unit()),
                    (t::total_size(), "MiB"),
                    (t::format_size(), "MiB"),
                ];
                let valid = !self.settings.limits_modified || edit.change(&self.config, cx).is_ok();
                group(IconName::HardDrive, t::limits(), cx)
                    .children(labels.into_iter().zip(fields).map(|((name, unit), field)| {
                        row().child(name).child(
                            choices()
                                .gap(px(8.))
                                .child(
                                    div().w(px(152.)).font(design::mono()).child(
                                        Input::new(field)
                                            .text_right()
                                            .small()
                                            .disabled(self.settings.saving.is_some()),
                                    ),
                                )
                                .child(hint(unit, cx).w(px(44.))),
                        )
                    }))
                    .child(if valid {
                        hint(t::limits_help(), cx)
                    } else {
                        hint(t::invalid_limit(), cx).text_color(cx.theme().warning)
                    })
            }
            Draft::Rule {
                existing,
                fields: [process, delay, debounce],
                keys,
            } => group(IconName::Settings, t::rule(), cx)
                .child(row().child(t::process()).map(|r| {
                    match existing {
                        Some(name) => r.child(
                            div()
                                .font(design::mono())
                                .min_w_0()
                                .truncate()
                                .child(name.clone()),
                        ),
                        None => r.child(input(process)),
                    }
                }))
                .child(
                    row().child(t::keys()).child(
                        track(cx).children(
                            [
                                PasteKeys::CtrlV,
                                PasteKeys::CtrlShiftV,
                                PasteKeys::ShiftInsert,
                            ]
                            .map(|value| {
                                segment(value.as_str(), value == *keys, cx)
                                    .font(design::mono())
                                    .child(value.as_str())
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if this.settings.saving.is_none()
                                            && let Some(Draft::Rule { keys, .. }) =
                                                &mut this.settings.edit
                                        {
                                            *keys = value;
                                            cx.notify();
                                        }
                                    }))
                            }),
                        ),
                    ),
                )
                .child(row().child(t::delay()).child(input(delay)).child("ms"))
                .child(
                    row()
                        .child(t::capture_delay())
                        .child(input(debounce))
                        .child("ms"),
                )
                .child(hint(t::process_help(), cx)),
        };
        if matches!(edit, Draft::Limits(_)) {
            body
        } else {
            body.child(self.preference_actions(edit, cx).mt(px(8.)))
        }
    }

    fn preference_actions(&self, edit: &Draft, cx: &Context<Self>) -> Div {
        choices()
            .justify_end()
            .child(
                button(
                    if matches!(edit, Draft::Limits(_)) {
                        t::undo()
                    } else {
                        t::cancel()
                    },
                    cx,
                )
                .on_click(cx.listener(|this, _, w, cx| this.show_tab(this.settings.tab, w, cx))),
            )
            .child(
                control("save-preference", cx)
                    .bg(cx.theme().list_active)
                    .text_color(cx.theme().primary)
                    .child(if self.settings.saving.is_some() {
                        t::saving()
                    } else if matches!(edit, Draft::Block(_)) {
                        t::block()
                    } else {
                        t::save()
                    })
                    .on_click(cx.listener(|this, _, _, cx| this.submit_preference(cx))),
            )
    }

    pub(super) fn settings_panel(&self, cx: &Context<Self>) -> AnyElement {
        let t = cx.theme();
        let p = &self.settings;
        let body = match p.tab {
            Tab::General => self.general(cx),
            Tab::Shortcuts => self.shortcuts(cx),
            Tab::Paste => self.paste_preferences(cx),
            Tab::Privacy => self.privacy_preferences(cx),
            Tab::Data => self.data_preferences(cx),
            Tab::About => self.about(cx),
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
                    .window_control_area(WindowControlArea::Drag)
                    .min_h(px(56.))
                    .gap_x(px(4.))
                    .py(px(8.))
                    .px(px(12.))
                    .border_b_1()
                    .border_color(t.border)
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(15.))
                            .child(t::settings()),
                    )
                    .child(track(cx).occlude().children(TABS.map(|tab| {
                        let label = tab.label();
                        segment(label, p.tab == tab, cx)
                            .px(px(6.))
                            .text_size(px(12.))
                            .child(label)
                            .on_click(cx.listener(move |this, _, w, cx| this.show_tab(tab, w, cx)))
                    })))
                    .child(button(t::back(), cx).occlude().on_click(cx.listener(
                        |this, _, w, cx| {
                            if this.settings.confirming {
                                this.cancel_restore(cx)
                            } else {
                                this.close_settings(w, cx)
                            }
                        },
                    ))),
            )
            .child(
                div()
                    .id(("settings-content", p.tab as usize))
                    .flex_1()
                    .min_h_0()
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
                    )
                    .overflow_y_scrollbar(),
            )
            .child(
                row()
                    .border_t_1()
                    .border_color(t.border)
                    .px(px(16.))
                    .pr(px(24.))
                    .py(px(4.))
                    .min_h(px(design::FOOTER))
                    .when(!matches!(p.edit, Some(Draft::Limits(_))), |row| {
                        row.child(hint(t::tabs(), cx))
                    })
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
                    )
                    .when_some(
                        p.edit.as_ref().filter(|e| matches!(e, Draft::Limits(_))),
                        |row, edit| row.child(self.preference_actions(edit, cx)),
                    ),
            )
            .into_any_element()
    }

    #[cfg(all(test, windows))]
    pub(super) fn exercise_inline_limits(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.exercise_privacy_tester(window, cx);
        self.show_tab(Tab::Paste, window, cx);
        for app in [None, Some("cmd.exe".to_owned())] {
            let expected = if app.is_some() { 2 } else { 3 };
            self.edit_rule(app, window, cx);
            let fields = self.settings.edit.as_ref().unwrap().inputs();
            assert_eq!(fields.len(), expected);
            assert!(fields[0].read(cx).focus_handle(cx).is_focused(window));
        }
        self.show_tab(Tab::Data, window, cx);
        let Some(Draft::Limits(fields)) = &self.settings.edit else {
            panic!("Data must have inline fields without an edit action");
        };
        let fields = fields.clone();
        fields[0].update(cx, |input, cx| input.set_value("-1", window, cx));
        self.submit_preference(cx);
        assert!(self.settings.saving.is_none());
        self.settings.limits_modified = true;
        self.external_change(window, cx);
        assert!(self.settings.stale);
        self.show_tab(Tab::Data, window, cx);
        assert!(!self.settings.stale);
        let Some(Draft::Limits(fields)) = &self.settings.edit else {
            panic!("undo should reset fields");
        };
        assert_eq!(
            fields[0].read(cx).value().as_ref(),
            self.config.max_items.to_string()
        );
        for (field, value) in fields.iter().zip(["250", "30", "25", "5"]) {
            field.update(cx, |input, cx| input.set_value(value, window, cx));
        }
        let fields = fields.clone();
        fields[0].update(cx, |input, cx| input.focus(window, cx));
        self.settings.limits_modified = true;
        for escape in [true, false] {
            self.archive(Archive::Restore, window, cx);
            assert!(self.settings.confirming);
            if escape {
                self.settings_key(&Keystroke::parse("escape").unwrap(), window, cx);
            } else {
                self.cancel_restore(cx);
            }
            assert!(!self.settings.confirming && self.settings.limits_modified);
            let Some(Draft::Limits(after)) = &self.settings.edit else {
                panic!("missing draft")
            };
            assert_eq!(fields, *after);
            for (field, value) in after.iter().zip(["250", "30", "25", "5"]) {
                assert_eq!(field.read(cx).value().as_ref(), value);
            }
        }
        self.settings_key(&Keystroke::parse("enter").unwrap(), window, cx);
        assert!(self.settings.saving.is_some());
        self.show_tab(Tab::General, window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::{Change, parse_limits};

    #[test]
    fn inline_limits_save_all_fields_atomically_and_preserve_comments() -> gpui_kit::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("config.toml");
        let source = "max_days = 0 # keep\n";
        std::fs::write(&path, source)?;
        let (next, text) = parse_limits(["250", "30", "25", "5"]).unwrap().save(
            &path,
            source,
            &clip_platform::Config::parse(source)?,
            &|_| Ok(()),
        )?;
        assert_eq!((next.max_items, next.max_days), (250, 30));
        assert_eq!(
            (next.policy.max_total_bytes, next.policy.max_format_bytes),
            (25 << 20, 5 << 20)
        );
        assert!(text.contains("30 # keep"));
        assert_eq!(std::fs::read_to_string(path)?, text);
        Ok(())
    }

    #[test]
    fn limits_round_trip_non_whole_mebibytes_and_reject_invalid_ranges() {
        assert!(matches!(
            parse_limits(["0", "45", "1.5", "0.25"]),
            Some(Change::Limits {
                items: 0,
                days: 45,
                total: 1572864,
                format: 262144
            })
        ));
        for invalid in [
            ["-1", "0", "1", "1"],
            ["0", "0", "NaN", "4"],
            ["0", "0", "4", "0"],
            ["0", "4294967296", "4", "1"],
        ] {
            assert!(parse_limits(invalid).is_none());
        }
    }
}
