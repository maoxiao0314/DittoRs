#[path = "about.rs"]
mod about;
mod ocr;
mod panel;
#[path = "privacy_rules.rs"]
mod privacy_rules;

use super::{Cx, QuickPasteWindow};
use crate::ui::input::{InputEvent, InputState};
use crate::{Event, Message, i18n::settings as t, preferences::Change, settings::Archive};
use clip_platform::{Config, Hotkey, PasteKeys, Shortcut, normalize_process};
use gpui_kit::*;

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

type Label = fn() -> &'static str;
type RenderTab = fn(&QuickPasteWindow, &Cx) -> Div;
const TABS: [(Tab, Label, RenderTab); 6] = [
    (Tab::General, t::general, QuickPasteWindow::general),
    (Tab::Shortcuts, t::shortcuts, QuickPasteWindow::shortcuts),
    (Tab::Paste, t::paste, QuickPasteWindow::paste_preferences),
    (
        Tab::Privacy,
        t::privacy,
        QuickPasteWindow::privacy_preferences,
    ),
    (Tab::Data, t::data, QuickPasteWindow::data_preferences),
    (Tab::About, crate::i18n::about::tab, QuickPasteWindow::about),
];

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
enum HistorySize {
    #[default]
    Unavailable,
    Measuring,
    RefreshQueued,
    Ready(u64),
}

#[derive(Default)]
pub(super) struct Preferences {
    pub(super) focus: Option<FocusHandle>,
    tab: Tab,
    edit: Option<Draft>,
    privacy: Option<privacy_rules::Editor>,
    model_task: Option<ocr::ModelTask>,
    limit_changes: Vec<Subscription>,
    limits_modified: bool,
    pub(super) recording: Option<Shortcut>,
    stale: bool,
    revision: u64,
    saving: Option<u64>,
    startup: Option<bool>,
    confirming: bool,
    busy: Option<Archive>,
    history_size: HistorySize,
    installed_notes: bool,
    compression: Option<clip_store::RecompressProgress>,
    compressing: bool,
    stopping: bool,
}

impl Preferences {
    pub(super) fn history_size_label(&self) -> String {
        match self.history_size {
            HistorySize::Unavailable => t::size_unavailable().into(),
            HistorySize::Measuring | HistorySize::RefreshQueued => t::measuring().into(),
            HistorySize::Ready(bytes) => crate::onboarding::bytes(bytes),
        }
    }

    fn can_bind(&self, action: Shortcut) -> bool {
        self.saving.is_none() && crate::capabilities().supports_shortcut(action)
    }

    pub(super) fn cancel_model(&mut self) {
        self.model_task = None;
    }

    pub(super) fn close(&mut self) {
        self.focus = None;
        self.privacy = None;
        self.cancel_model();
        self.confirming = false;
        self.edit = None;
        self.limit_changes.clear();
        self.recording = None;
        self.stale = false;
        self.saving = None;
    }
}

fn focus_input(field: &Entity<InputState>, window: &mut Window, cx: &mut Cx) {
    field.update(cx, |input, cx| {
        input.focus(window, cx);
        input.select_all(window, cx);
    })
}

fn cycle(index: usize, len: usize, back: bool) -> usize {
    (index + if back { len - 1 } else { 1 }) % len
}

impl QuickPasteWindow {
    pub fn open_settings(&mut self, window: &mut Window, cx: &mut Cx) {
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

    fn close_settings(&mut self, window: &mut Window, cx: &mut Cx) {
        self.settings.close();
        self.focus(window, cx);
    }

    fn startup(&mut self, enabled: Option<bool>, cx: &mut Cx) {
        self.settings.startup = None;
        let _ = self.ui.try_send(Message::Startup(enabled));
        cx.notify();
    }

    pub fn startup_status(&mut self, result: clip_platform::Result<bool>, cx: &mut Cx) {
        match result {
            Ok(value) => self.settings.startup = Some(value),
            Err(e) => self.warn(t::startup_error(e), cx),
        }
        cx.notify();
    }

    pub fn archiving(&mut self, action: Option<Archive>, cx: &mut Cx) {
        self.settings.busy = action;
        self.settings.confirming = false;
        self.clear_toast();
        cx.notify();
    }

    pub fn refresh_history_size(&mut self) {
        if self.settings.focus.is_none() || self.settings.tab != Tab::Data {
            return;
        }
        // A slow legacy CAS scan must not overwrite a newer post-compression result.
        self.settings.history_size = match self.settings.history_size {
            HistorySize::Measuring | HistorySize::RefreshQueued => HistorySize::RefreshQueued,
            _ if self.ui.try_send(Message::MeasureHistory).is_ok() => HistorySize::Measuring,
            _ => HistorySize::Unavailable,
        };
    }

    pub fn history_measured(&mut self, bytes: Option<u64>, cx: &mut Cx) {
        let queued = matches!(self.settings.history_size, HistorySize::RefreshQueued);
        self.settings.history_size = bytes.map_or(HistorySize::Unavailable, HistorySize::Ready);
        if queued {
            self.refresh_history_size();
        }
        if self.settings.focus.is_some() && self.settings.tab == Tab::Data {
            self.regions.secondary(cx);
        }
    }

    pub fn compression(
        &mut self,
        progress: Option<clip_store::RecompressProgress>,
        running: bool,
        cx: &mut Cx,
    ) {
        self.settings.compression = progress;
        self.settings.compressing = running;
        self.settings.stopping &= running;
        if !running {
            self.refresh_history_size();
        }
        if self.settings.focus.is_some() && self.settings.tab == Tab::Data {
            self.regions.secondary(cx);
        }
    }

    pub(in crate::quick_paste) fn toggle_compression(&mut self, cx: &mut Cx) {
        let command = if self.settings.compressing {
            self.settings.stopping = true;
            self.regions.secondary(cx);
            Message::StopRecompression
        } else {
            Message::StartRecompression
        };
        let _ = self.ui.try_send(command);
    }

    fn archive(&mut self, action: Archive, window: &mut Window, cx: &mut Cx) {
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

    fn cancel_restore(&mut self, cx: &mut Cx) {
        self.settings.confirming = false;
        cx.notify();
    }

    fn show_tab(&mut self, tab: Tab, window: &mut Window, cx: &mut Cx) {
        self.clear_toast();
        if tab != Tab::Privacy {
            self.settings.cancel_model();
        }
        self.settings.tab = tab;
        self.settings.installed_notes = false;
        self.settings.privacy =
            (tab == Tab::Privacy).then(|| privacy_rules::Editor::new(window, cx));
        self.settings.confirming = false;
        self.settings.limit_changes.clear();
        self.settings.limits_modified = false;
        self.settings.edit = match tab {
            Tab::Data => {
                self.refresh_history_size();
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

    fn edit_preference(&mut self, draft: Draft, window: &mut Window, cx: &mut Cx) {
        if let Some(first) = draft.inputs().first() {
            focus_input(first, window, cx);
        }
        self.settings.recording = None;
        self.settings.edit = Some(draft);
        self.settings.stale = false;
        cx.notify();
    }

    fn edit_rule(&mut self, existing: Option<String>, window: &mut Window, cx: &mut Cx) {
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

    pub fn external_change(&mut self, window: &mut Window, cx: &mut Cx) {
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

    pub fn preference_saved(&mut self, id: u64, window: &mut Window, cx: &mut Cx) {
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

    pub fn preference_failed(&mut self, id: u64, cx: &mut Cx) {
        self.privacy_failed(id);
        if self.settings.saving == Some(id) {
            self.settings.saving = None;
            cx.notify();
        }
    }

    fn submit_preference(&mut self, cx: &mut Cx) {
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

    pub fn record_registered(&mut self, event: &Event, cx: &mut Cx) {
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

    pub(super) fn start_recording(&mut self, action: Shortcut, window: &mut Window, cx: &mut Cx) {
        if !self.settings.can_bind(action) {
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

    pub(super) fn type_shortcut(&mut self, action: Shortcut, window: &mut Window, cx: &mut Cx) {
        if !self.settings.can_bind(action) {
            return;
        }
        let value = self.key_label(action);
        let field = cx.new(|cx| InputState::new(window, cx).default_value(value));
        self.edit_preference(Draft::Shortcut(action, field), window, cx);
    }

    fn record_key(&mut self, action: Shortcut, key: &Keystroke, cx: &mut Cx) {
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

    pub(super) fn settings_key(&mut self, key: &Keystroke, window: &mut Window, cx: &mut Cx) {
        let k = key.key.as_str();
        if let Some(action) = self.settings.recording {
            self.record_key(action, key, cx);
        } else if self.settings.confirming && k == "escape" {
            self.cancel_restore(cx);
        } else if let Some(field) = self.focused_privacy_input(window, cx) {
            if k != "escape" || field.is_composing() {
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
                    focus_input(
                        &fields[cycle(i, fields.len(), key.modifiers.shift)],
                        window,
                        cx,
                    );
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
                    let next = cycle(self.settings.tab as usize, TABS.len(), k == "left");
                    self.show_tab(TABS[next].0, window, cx);
                }
                _ => return,
            }
        }
        cx.stop_propagation();
        window.prevent_default();
    }

    #[cfg(all(test, windows))]
    pub(super) fn exercise_inline_limits(&mut self, window: &mut Window, cx: &mut Cx) {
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
            fields[0].read(cx).value(),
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
                assert_eq!(field.read(cx).value(), value);
            }
        }
        self.settings_key(&Keystroke::parse("enter").unwrap(), window, cx);
        assert!(self.settings.saving.is_some());
        self.show_tab(Tab::General, window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::{Change, TABS, cycle, parse_limits};

    #[test]
    fn settings_tabs_and_draft_fields_cycle_in_both_directions() {
        for (index, (tab, _, _)) in TABS.iter().enumerate() {
            assert_eq!(*tab as usize, index);
        }
        for len in 1..=TABS.len() {
            assert_eq!(cycle(0, len, true), len - 1);
            assert_eq!(cycle(len - 1, len, false), 0);
            for index in 0..len {
                assert_eq!(cycle(cycle(index, len, false), len, true), index);
            }
        }
    }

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
