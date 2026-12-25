use super::{
    panel::{button, choices, group, hint, row, sections, segment, track},
    *,
};
use crate::i18n::privacy_rules as tr;
use crate::{
    design,
    ui::{IconName, Switch, input::Input},
};
use clip_core::policy::RuleResult;
use gpui_kit::prelude::FluentBuilder as _;

pub(super) struct Editor {
    sample: Entity<InputState>,
    expression: Entity<InputState>,
    _changes: Subscription,
    check: Option<Task<()>>,
    result: Option<RuleResult>,
    allow: bool,
    regex: bool,
    saving: Option<u64>,
}

impl Editor {
    pub(super) fn new(window: &mut Window, cx: &mut Cx) -> Self {
        let sample = cx.new(|cx| InputState::new(window, cx).masked(true));
        let changes = cx.subscribe(&sample, |this, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                this.retest_privacy(cx);
            }
        });
        Self {
            sample,
            expression: cx.new(|cx| InputState::new(window, cx)),
            _changes: changes,
            result: None,
            check: None,
            allow: false,
            regex: false,
            saving: None,
        }
    }

    fn key(&self) -> &'static str {
        match (self.allow, self.regex) {
            (false, false) => "keywords",
            (false, true) => "regex",
            (true, false) => "allow_keywords",
            (true, true) => "allow_regex",
        }
    }
}

impl QuickPasteWindow {
    pub(super) fn retest_privacy(&mut self, cx: &mut Cx) {
        let Some(editor) = &mut self.settings.privacy else {
            return;
        };
        editor.check = None;
        editor.result = None;
        let sample = editor.sample.read(cx).value();
        if !sample.is_empty() {
            let sample = zeroize::Zeroizing::new(sample.to_string());
            let rules = self.config.policy.privacy.clone();
            let result = cx.background_spawn(async move { rules.test(&sample) });
            editor.check = Some(cx.spawn(async move |view, cx| {
                let hit = result.await;
                let _ = view.update(cx, |this, cx| {
                    if let Some(editor) = &mut this.settings.privacy {
                        editor.result = Some(hit);
                        cx.notify();
                    }
                });
            }));
        }
        cx.notify();
    }

    #[cfg(all(test, windows))]
    pub(super) fn exercise_privacy_tester(&mut self, window: &mut Window, cx: &mut Cx) {
        use gpui_kit::EntityInputHandler as _;
        self.show_tab(Tab::Privacy, window, cx);
        let sample = self.settings.privacy.as_ref().unwrap().sample.clone();
        let expression = self.settings.privacy.as_ref().unwrap().expression.clone();
        for field in [&expression, &sample] {
            field.update(cx, |input, cx| {
                input.focus(window, cx);
                input.replace_and_mark_text_in_range(None, "zhong", Some(5..5), window, cx);
            });
            self.settings_key(&Keystroke::parse("escape").unwrap(), window, cx);
            assert!(self.settings.privacy.is_some());
            assert!(field.read(cx).is_composing());
            field.update(cx, |input, cx| {
                input.replace_text_in_range(None, "", window, cx)
            });
        }
        sample.update(cx, |field, cx| {
            field.set_value("password=synthetic", window, cx);
            field.focus(window, cx);
        });
        let revision = self.settings.revision;
        self.retest_privacy(cx);
        self.settings_key(&Keystroke::parse("r").unwrap(), window, cx);
        self.settings_key(&Keystroke::parse("enter").unwrap(), window, cx);
        assert_eq!(self.settings.revision, revision);
        assert!(!self.settings.confirming);
        let editor = self.settings.privacy.as_ref().unwrap();
        assert!(editor.check.is_some() && editor.expression.read(cx).value().is_empty());
        self.show_tab(Tab::General, window, cx);
        assert!(self.settings.privacy.is_none());
    }

    pub(super) fn focused_privacy_input<'a>(
        &self,
        window: &Window,
        cx: &'a App,
    ) -> Option<&'a InputState> {
        let editor = self.settings.privacy.as_ref()?;
        [&editor.expression, &editor.sample]
            .into_iter()
            .map(|field| field.read(cx))
            .find(|field| field.focus_handle(cx).is_focused(window))
    }

    pub(super) fn privacy_saved(&mut self, id: u64, window: &mut Window, cx: &mut Cx) {
        if let Some(editor) = &mut self.settings.privacy
            && editor.saving == Some(id)
        {
            editor.saving = None;
            editor
                .expression
                .update(cx, |input, cx| input.set_value("", window, cx));
        }
        self.retest_privacy(cx);
    }

    pub(super) fn privacy_failed(&mut self, id: u64) {
        if let Some(editor) = &mut self.settings.privacy
            && editor.saving == Some(id)
        {
            editor.saving = None;
        }
    }

    fn add_privacy_rule(&mut self, cx: &mut Cx) {
        let Some(editor) = &self.settings.privacy else {
            return;
        };
        if editor.saving.is_some() {
            return;
        }
        let expression = editor.expression.read(cx).value().to_string();
        let revision = self.change_preference(Change::PrivacyRule(editor.key(), expression, true));
        if let Some(editor) = &mut self.settings.privacy {
            editor.saving = Some(revision);
        }
        cx.notify();
    }

    pub(super) fn privacy_rules(&self, editor: &Editor, cx: &Cx) -> Div {
        let options = self.config.policy.privacy.options();
        let toggle = |key: &'static str, name: &'static str, enabled| {
            row().child(name).child(
                Switch::new(key)
                    .accessibility_label(name)
                    .checked(enabled)
                    .on_change(cx.listener(move |this, v: &bool, _, _| {
                        this.change_preference(Change::PrivacyToggle(key, *v));
                    })),
            )
        };
        let rules = [
            (
                "system_markers",
                tr::markers(),
                tr::marker_help(),
                options.system_markers,
            ),
            (
                "private_keys",
                tr::private_keys(),
                tr::key_help(),
                options.private_keys,
            ),
            ("api_keys", tr::api_keys(), tr::api_help(), options.api_keys),
            (
                "passwords",
                tr::passwords(),
                tr::password_help(),
                options.passwords,
            ),
            ("tokens", tr::tokens(), tr::token_help(), options.tokens),
            (
                "high_entropy",
                tr::entropy(),
                tr::entropy_help(),
                options.high_entropy,
            ),
        ];
        let choice = |label: &'static str, selected: bool, allow: bool, regex: bool| {
            segment(label, selected, cx)
                .child(label)
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(editor) = &mut this.settings.privacy {
                        editor.allow = allow;
                        editor.regex = regex;
                        cx.notify();
                    }
                }))
        };
        let (allow, regex) = (editor.allow, editor.regex);
        let lists = [
            ("keywords", tr::protect(), tr::keyword(), &options.keywords),
            ("regex", tr::protect(), tr::regex(), &options.regex),
            (
                "allow_keywords",
                tr::allow(),
                tr::keyword(),
                &options.allow_keywords,
            ),
            (
                "allow_regex",
                tr::allow(),
                tr::regex(),
                &options.allow_regex,
            ),
        ];
        sections()
            .child(
                group(IconName::EyeOff, tr::builtin(), cx)
                    .children(rules.into_iter().map(|(key, name, help, value)| {
                        div()
                            .flex_none()
                            .child(toggle(key, name, value))
                            .child(hint(help, cx))
                    }))
                    .child(toggle("notify_skips", tr::notify(), options.notify_skips)),
            )
            .child(
                group(IconName::EyeOff, tr::custom(), cx)
                    .child(hint(tr::custom_help(), cx))
                    .child(
                        choices()
                            .child(
                                track(cx)
                                    .child(choice(tr::protect(), !allow, false, regex))
                                    .child(choice(tr::allow(), allow, true, regex)),
                            )
                            .child(
                                track(cx)
                                    .child(choice(tr::keyword(), !regex, allow, false))
                                    .child(choice(tr::regex(), regex, allow, true)),
                            ),
                    )
                    .child(
                        row()
                            .child(
                                div().flex_1().min_w_0().font(design::mono()).child(
                                    Input::new(&editor.expression)
                                        .cleanable(true)
                                        .disabled(editor.saving.is_some()),
                                ),
                            )
                            .child(
                                button(t::add_rule(), cx).on_click(
                                    cx.listener(|this, _, _, cx| this.add_privacy_rule(cx)),
                                ),
                            ),
                    )
                    .children(lists.into_iter().filter(|l| !l.3.is_empty()).map(
                        |(key, mode, kind, values)| {
                            div()
                                .id(key)
                                .flex_none()
                                .child(hint(format!("{mode} · {kind}"), cx))
                                .children(values.iter().enumerate().map(|(index, value)| {
                                    row()
                                        .id(index)
                                        .child(hint(format!("#{}", index + 1), cx))
                                        .child(
                                            div()
                                                .font(design::mono())
                                                .flex_1()
                                                .min_w_0()
                                                .truncate()
                                                .child(value.clone()),
                                        )
                                        .child(self.change_button(
                                            t::remove(),
                                            Change::PrivacyRule(key, value.clone(), false),
                                            cx,
                                        ))
                                }))
                        },
                    )),
            )
            .child(
                group(IconName::EyeOff, tr::tester(), cx)
                    .child(hint(tr::tester_help(), cx))
                    .child(Input::new(&editor.sample).cleanable(true))
                    .when(editor.check.is_some(), |d| {
                        d.child(hint(
                            editor
                                .result
                                .map_or_else(|| tr::testing().into(), tr::result),
                            cx,
                        ))
                    }),
            )
    }
}
