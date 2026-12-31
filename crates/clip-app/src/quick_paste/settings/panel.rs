//! Control definitions live beside their labels and the TOML fields they edit.
use super::super::OcrProbe;
use super::*;
use crate::{
    design,
    ui::{ActiveTheme, Icon, IconName, Switch, input::Input, scroll::ScrollableElement},
};
use clip_core::{i18n::Locale, privacy::SensitivePolicy};
use clip_migrate::ImportKind;
use clip_platform::{Anchor, Density, MiddleClick, NumberKeys, ThemeMode, config_fields as fields};
use gpui_kit::base::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;

pub(super) fn row() -> Div {
    h_flex()
        .justify_between()
        .flex_wrap()
        .gap_x(px(12.))
        .gap_y(px(4.))
        .min_h(px(32.))
        .flex_none()
}

pub(super) fn sections() -> Div {
    v_flex().flex_none().gap(px(16.))
}

pub(super) fn group(icon: IconName, title: &'static str, cx: &App) -> Div {
    let t = cx.theme();
    v_flex()
        .flex_none()
        .gap(px(8.))
        .bg(t.popover)
        .rounded(px(design::CORNER + design::GRID))
        .px(px(16.))
        .py(px(12.))
        .child(
            h_flex()
                .gap(px(8.))
                .h(px(24.))
                .text_size(px(14.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(Icon::new(icon).with_size(px(16.)).text_color(t.primary))
                .child(title),
        )
}

pub(super) fn hint(text: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .text_size(px(12.))
        .text_color(cx.theme().muted_foreground)
        .child(text.into())
}

fn control_base(id: impl Into<ElementId>) -> Stateful<Div> {
    h_flex()
        .id(id)
        .flex_none()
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

pub(super) fn track(cx: &App) -> Div {
    choices()
        .gap(px(2.))
        .p(px(4.))
        .rounded(px(design::CORNER))
        .bg(cx.theme().muted)
}

pub(super) fn segment(id: impl Into<ElementId>, selected: bool, cx: &App) -> Stateful<Div> {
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

pub(super) fn button(text: &'static str, cx: &App) -> Stateful<Div> {
    control(text, cx).child(text)
}

pub(super) fn choices() -> Div {
    h_flex().flex_wrap().min_w_0().gap(px(design::GRID))
}

// A selector ties its typed config field to the key that receives the update.
// Store label functions in the table so switching language updates every segment.
macro_rules! setting {
    ($cx:expr, $config:expr, $title:ident, $field:ident) => {
        toggle($cx, t::$title(), fields::$field(), $config.$field)
    };
    ($cx:expr, $config:expr, $title:ident, $field:ident, $kind:ident;
        $($variant:ident => ($key:expr, $label:ident)),+ $(,)?) => {
        selection($cx, t::$title(), fields::$field(), $config.$field,
            &[$(($kind::$variant, $key, t::$label)),+])
    };
}

fn selection<T: Copy + PartialEq>(
    cx: &Cx,
    name: &'static str,
    key: &'static str,
    current: T,
    options: &[(T, &'static str, Label)],
) -> Div {
    let width = px(if options.len() == 3 { 88. } else { 64. });
    let buttons = options.iter().map(|&(value, id, label)| {
        segment(id, value == current, cx)
            .min_w(width)
            .child(label())
            .on_click(cx.listener(move |this, _, _, _| {
                this.change_preference(Change::Text(key, id.into()));
            }))
    });
    row().child(name).child(track(cx).children(buttons))
}

pub(super) fn toggle(cx: &Cx, name: &'static str, key: &'static str, enabled: bool) -> Div {
    row().child(name).child(
        Switch::new(key)
            .accessibility_label(name)
            .checked(enabled)
            .on_change(cx.listener(move |this, v: &bool, _, _| {
                this.change_preference(Change::Toggle(key, *v));
            })),
    )
}

impl QuickPasteWindow {
    pub(super) fn general(&self, cx: &Cx) -> Div {
        let c = &self.config;
        let appearance = [
            Some(setting!(cx, c, language, language, Locale;
                Auto => (Locale::Auto.as_str(), auto),
                En => (Locale::En.as_str(), english),
                ZhCn => (Locale::ZhCn.as_str(), chinese))),
            Some(setting!(cx, c, theme, theme, ThemeMode;
                System => ("system", system), Light => ("light", light), Dark => ("dark", dark))),
            super::super::resize::can_position().then(|| {
                setting!(cx, c, anchor, anchor, Anchor;
                Caret => ("caret", caret), Mouse => ("mouse", mouse),
                Center => ("center", center), Last => ("last", last))
            }),
            Some(setting!(cx, c, hide, hide_on_blur)),
            super::super::resize::can_position()
                .then(|| setting!(cx, c, floating_capsule, floating_capsule)),
            (c.floating_capsule && super::super::resize::can_position())
                .then(|| hint(t::floating_capsule_help(), cx)),
            Some(setting!(cx, c, preview, preview)),
            super::super::resize::can_position()
                .then(|| setting!(cx, c, floating_preview, floating_preview)),
            (c.floating_preview && super::super::resize::can_position())
                .then(|| hint(t::floating_preview_help(), cx)),
            Some(setting!(cx, c, remember_history, remember_history_position)),
            Some(setting!(cx, c, hide_pinned, hide_pinned)),
            Some(setting!(cx, c, remember, remember_size)),
            Some(setting!(cx, c, density, density, Density;
                Standard => ("standard", standard), Compact => ("compact", compact))),
            Some(setting!(cx, c, badges, show_numbers)),
            crate::capabilities().login_startup.then(|| {
                let startup = self.settings.startup;
                let switch = Switch::new("startup")
                    .accessibility_label(t::startup())
                    .checked(startup == Some(true))
                    .disabled(startup.is_none())
                    .on_change(cx.listener(|this, v: &bool, _, cx| this.startup(Some(*v), cx)));
                row().child(t::startup()).child(switch)
            }),
        ];
        let interaction = [
            setting!(cx, c, single_click, single_click),
            hint(t::clicks(), cx),
            setting!(cx, c, middle, middle_click, MiddleClick;
                Off => ("off", off), PlainText => ("plain_text", middle_plain), Pin => ("pin", middle_pin)),
        ];
        sections().children([
            group(IconName::Palette, t::appearance(), cx)
                .children(appearance.into_iter().flatten()),
            group(IconName::SquareTerminal, t::interaction(), cx).children(interaction),
        ])
    }

    pub(super) fn change_button(
        &self,
        label: &'static str,
        change: Change,
        cx: &Cx,
    ) -> Stateful<Div> {
        button(label, cx).on_click(cx.listener(move |this, _, _, cx| {
            if this.settings.recording.take().is_some() {
                cx.notify();
            }
            this.change_preference(change.clone());
        }))
    }

    fn binding(&self, action: Shortcut, cx: &Cx) -> Stateful<Div> {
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
        let theme = cx.theme();
        let record = control("record", cx)
            .font(design::mono())
            .min_w(px(112.))
            .border_1()
            .border_color(theme.muted)
            .when(recording, |el| {
                el.border_color(theme.ring)
                    .bg(theme.list_active)
                    .text_color(theme.primary)
            })
            .child(label)
            .on_click(cx.listener(move |this, _, w, cx| this.start_recording(action, w, cx)));
        let reset = Change::Binding(action, action.default_binding());
        let controls =
            choices()
                .child(record)
                .when(recording, |el| {
                    el.child(button(t::type_key(), cx).on_click(
                        cx.listener(move |this, _, w, cx| this.type_shortcut(action, w, cx)),
                    ))
                })
                .child(self.change_button(t::reset(), reset, cx));
        row()
            .id(action.name())
            .child(action.label())
            .child(controls)
    }

    pub(super) fn shortcuts(&self, cx: &Cx) -> Div {
        let caps = crate::capabilities();
        let bindings = |global: bool, title| {
            let actions = Shortcut::ALL
                .iter()
                .copied()
                .filter(|&a| a.global() == global && caps.supports_shortcut(a));
            group(IconName::SquareTerminal, title, cx)
                .children(actions.map(|a| self.binding(a, cx)))
        };
        let numbers = [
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
            segment(value.as_str(), self.config.keymap.numbers == value, cx)
                .child(name)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.settings.recording = None;
                    this.change_preference(Change::NumberKeys(value));
                    cx.notify();
                }))
        });
        let reset = self.change_button(t::reset_keys(), Change::ResetKeys, cx);
        sections()
            .when(!caps.global_hotkeys, |d| {
                d.child(hint(t::compositor_shortcut(), cx))
            })
            .child(hint(t::record_help(), cx))
            .child(
                row()
                    .child(t::numbers())
                    .child(track(cx).children(numbers))
                    .child(reset),
            )
            .when(caps.global_hotkeys, |d| {
                d.child(bindings(true, t::hotkeys()))
            })
            .child(bindings(false, t::local_keys()))
    }

    pub(super) fn paste_preferences(&self, cx: &Cx) -> Div {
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
                    .child(setting!(cx, c, plain, plain_text))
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

    fn paste_rules(&self, cx: &Cx) -> Div {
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
                            .tooltip(crate::ui::tooltip::Tooltip::text(edit.clone()))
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

    pub(super) fn privacy_preferences(&self, cx: &Cx) -> Div {
        let c = &self.config;
        let help = match c.sensitive_policy {
            SensitivePolicy::Skip => t::skip_help().to_owned(),
            SensitivePolicy::Ephemeral => t::memory_help(c.ephemeral_ttl.as_secs()),
            SensitivePolicy::Vault => t::vault_help(c.vault_timeout.as_secs()),
        };
        sections()
            .child(
                group(IconName::EyeOff, t::sensitive(), cx)
                    .child(setting!(cx, c, detected, sensitive_policy, SensitivePolicy;
                        Skip => ("skip", skip), Ephemeral => ("ephemeral", memory), Vault => ("vault", vault)))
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
                        .child(setting!(cx, c.policy, unknown_source, ignore_unknown_source))
                        .child(hint(t::unknown_help(), cx))
                        .when_some(self.settings.edit.as_ref(), |group, edit| {
                            group.child(self.preference_editor(edit, cx))
                        })
                        .children(c.policy.blocked_apps.iter().map(|app| {
                            let name = SharedString::from(app.clone());
                            row()
                                .id(name.clone())
                                .child(
                                    super::super::truncated_label().font(design::mono()).child(name),
                                )
                                .child(self.change_button(
                                    t::remove(),
                                    Change::Block(app.clone(), false),
                                    cx,
                                ))
                        })),
                )
            })
            .child(self.ocr_preferences(cx))
    }

    fn choose_ocr_model(&mut self, cx: &mut Cx) {
        let pick = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(t::ocr_model_pick().into()),
        });
        self.settings.ocr_picker = Some(cx.spawn(async move |view, cx| {
            let selection = match pick.await {
                Ok(Ok(paths)) => match paths.and_then(|mut paths| paths.pop()) {
                    Some(path) => {
                        cx.background_executor()
                            .spawn(async move {
                                OcrProbe::check_model(&path).map_err(|reason| reason())?;
                                path.into_os_string()
                                    .into_string()
                                    .map(Some)
                                    .map_err(|_| t::ocr_model_invalid())
                            })
                            .await
                    }
                    None => Ok(None),
                },
                _ => Err(t::ocr_model_invalid()),
            };
            let _ = view.update(cx, |view, cx| {
                view.settings.ocr_picker = None;
                match selection {
                    Ok(Some(path)) => view.use_validated_model(path, cx),
                    Ok(None) => {}
                    Err(reason) => view.warn(reason.into(), cx),
                }
                view.regions.secondary(cx);
                cx.notify();
            });
        }));
        self.regions.secondary(cx);
        cx.notify();
    }

    pub(in crate::quick_paste) fn use_validated_model(&mut self, path: String, cx: &mut Cx) {
        // Replacing a damaged file in place does not trigger a config change.
        if self.config.ocr_model == path {
            self.ocr_probe_task = None;
            self.ocr_probe = OcrProbe::Ready(vec![OcrProbe::model_name(&path).to_owned()]);
            self.regions.preview(cx);
        } else {
            self.change_preference(Change::Text(fields::ocr_model(), path));
        }
    }

    fn ocr_preferences(&self, cx: &Cx) -> Div {
        let c = &self.config;
        let card =
            group(IconName::Frame, t::ocr(), cx).child(setting!(cx, c, ocr_auto, ocr_enabled));
        let custom = !c.ocr_model.is_empty();
        let card = if self.settings.ocr_picker.is_some() {
            card.child(hint(t::ocr_model_check(), cx))
        } else {
            card.child(
                choices()
                    .child(
                        button(t::ocr_model_pick(), cx)
                            .on_click(cx.listener(|this, _, _, cx| this.choose_ocr_model(cx))),
                    )
                    .when(custom, |d| {
                        d.child(self.change_button(
                            t::ocr_model_reset(),
                            Change::Text(fields::ocr_model(), String::new()),
                            cx,
                        ))
                    }),
            )
        }
        .child(hint(t::ocr_model_help(), cx));
        if custom {
            let status = self
                .active_ocr_language()
                .map_or_else(|err| err, |_| t::ocr_model_ready());
            return card
                .child(
                    v_flex()
                        .min_w_0()
                        .gap(px(4.))
                        .child(hint(status, cx))
                        .child(
                            div()
                                .w_full()
                                .truncate()
                                .font(design::mono())
                                .child(OcrProbe::model_name(&c.ocr_model).to_owned()),
                        ),
                )
                .child(hint(t::ocr_help(), cx));
        }
        let installed = match self.ocr_probe.languages() {
            Ok(tags) => tags,
            Err(reason) => return card.child(hint(reason, cx)),
        };
        let languages = std::iter::once("auto").chain(installed.iter().map(String::as_str));
        let choices = languages.enumerate().map(|(i, tag)| {
            let selected = self.config.ocr_language.eq_ignore_ascii_case(tag);
            let choice = tag.to_owned();
            segment(("ocr-language", i), selected, cx)
                .child(if tag == "auto" { t::auto() } else { tag }.to_owned())
                .on_click(cx.listener(move |this, _, _, _| {
                    this.change_preference(Change::Text(fields::ocr_language(), choice.clone()));
                }))
        });
        card.child(
            row()
                .child(t::ocr_language())
                .child(track(cx).children(choices)),
        )
        .when(self.active_ocr_language().is_err(), |d| {
            d.child(hint(t::ocr_unavailable(), cx))
        })
        .child(hint(t::ocr_help(), cx))
    }

    pub(super) fn data_preferences(&self, cx: &Cx) -> Div {
        let p = &self.settings;
        let migration = group(IconName::FolderOpen, t::migration(), cx)
            .when(!self.migration.running, |el| {
                let sources = [
                    (t::ditto_file(), Some(ImportKind::Ditto)),
                    (t::jsonl_file(), Some(ImportKind::Jsonl)),
                    (t::ecopaste_file(), Some(ImportKind::EcoPaste)),
                    (t::clipboardx_file(), Some(ImportKind::ClipboardX)),
                    (t::copyq_file(), Some(ImportKind::CopyQ)),
                    (t::copyq_folder(), None),
                ];
                el.child(choices().children(sources.map(|(label, kind)| {
                    button(label, cx).on_click(cx.listener(move |this, _, _, _| {
                        let _ = this
                            .ui
                            .try_send(kind.map_or(Message::ImportCopyQFolder, Message::Import));
                    }))
                })))
            })
            .child(hint(
                self.migration
                    .summary()
                    .unwrap_or_else(|| t::import_help().into()),
                cx,
            ));
        let archive = |label, action| {
            button(label, cx)
                .on_click(cx.listener(move |this, _, w, cx| this.archive(action, w, cx)))
        };
        let backups =
            group(IconName::HardDrive, t::backups(), cx).child(hint(t::backup_help(), cx));
        let backups = match p.busy {
            Some(Archive::Export) => backups.child(t::exporting()),
            Some(Archive::Restore) => backups.child(t::restoring()),
            None if p.confirming => {
                let cancel = button(t::cancel(), cx)
                    .on_click(cx.listener(|this, _, _, cx| this.cancel_restore(cx)));
                backups
                    .child(div().text_color(cx.theme().warning).child(t::confirm()))
                    .child(
                        choices()
                            .child(cancel)
                            .child(archive(t::restart(), Archive::Restore)),
                    )
            }
            None => backups.child(choices().children([
                archive(t::export(), Archive::Export),
                archive(t::restore(), Archive::Restore),
            ])),
        };
        let mut compression = group(IconName::HardDrive, t::compression(), cx)
            .child(
                row()
                    .id("history-size")
                    .tooltip(crate::ui::tooltip::Tooltip::text(t::history_size_help()))
                    .child(t::history_size())
                    .child(div().font(design::mono()).child(p.history_size_label())),
            )
            .child(hint(t::compression_help(), cx));
        if let Some(progress) = p.compression {
            let state = match (p.compressing, p.stopping, progress.cancelled) {
                (true, true, _) => t::stopping(),
                (true, false, _) => t::compressing(),
                (false, _, true) => t::stopped(),
                _ => t::finished(),
            };
            compression = compression.child(hint(
                t::compression_progress(
                    state,
                    progress.scanned,
                    progress.total,
                    progress.improved,
                    progress.deferred,
                    crate::onboarding::bytes(progress.reclaimed_bytes),
                ),
                cx,
            ));
        }
        if !p.stopping && p.busy.is_none() && !p.confirming && !self.migration.running {
            let label = if p.compressing {
                t::stop_compression()
            } else {
                t::start_compression()
            };
            compression = compression.child(choices().child(
                button(label, cx).on_click(cx.listener(|v, _, _, cx| v.toggle_compression(cx))),
            ));
        }
        sections()
            .when_some(p.edit.as_ref(), |panel, edit| {
                panel.child(self.preference_editor(edit, cx))
            })
            .child(compression)
            .child(migration)
            .child(backups)
    }

    fn preference_editor(&self, edit: &Draft, cx: &Cx) -> Div {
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
            } => {
                let process = match existing {
                    Some(name) => div()
                        .font(design::mono())
                        .min_w_0()
                        .truncate()
                        .child(name.clone()),
                    None => input(process),
                };
                let options = [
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
                                && let Some(Draft::Rule { keys, .. }) = &mut this.settings.edit
                            {
                                *keys = value;
                                cx.notify();
                            }
                        }))
                });
                let timing =
                    |name: &'static str, field| row().child(name).child(input(field)).child("ms");
                group(IconName::Settings, t::rule(), cx)
                    .child(row().child(t::process()).child(process))
                    .child(row().child(t::keys()).child(track(cx).children(options)))
                    .child(timing(t::delay(), delay))
                    .child(timing(t::capture_delay(), debounce))
                    .child(hint(t::process_help(), cx))
            }
        };
        if matches!(edit, Draft::Limits(_)) {
            body
        } else {
            body.child(self.preference_actions(edit, cx).mt(px(8.)))
        }
    }

    fn preference_actions(&self, edit: &Draft, cx: &Cx) -> Div {
        let cancel = if matches!(edit, Draft::Limits(_)) {
            t::undo()
        } else {
            t::cancel()
        };
        let save = match edit {
            _ if self.settings.saving.is_some() => t::saving(),
            Draft::Block(_) => t::block(),
            _ => t::save(),
        };
        let reset = button(cancel, cx)
            .on_click(cx.listener(|this, _, w, cx| this.show_tab(this.settings.tab, w, cx)));
        let submit = control("save-preference", cx)
            .bg(cx.theme().list_active)
            .text_color(cx.theme().primary)
            .child(save)
            .on_click(cx.listener(|this, _, _, cx| this.submit_preference(cx)));
        choices().justify_end().children([reset, submit])
    }

    pub(in crate::quick_paste) fn settings_panel(&self, cx: &Cx) -> AnyElement {
        let t = cx.theme();
        let p = &self.settings;
        let small = self.layout.small;
        let tabs = TABS.map(|(tab, label, _)| {
            let label = label();
            segment(label, p.tab == tab, cx)
                .px(px(if small { 4. } else { 6. }))
                .text_size(px(if small { 11. } else { 12. }))
                .child(label)
                .on_click(cx.listener(move |this, _, w, cx| this.show_tab(tab, w, cx)))
        });
        let back = if small {
            super::super::close_button("back-from-settings", t::back(), cx)
        } else {
            button(t::back(), cx).occlude()
        }
        .on_click(cx.listener(|this, _, w, cx| {
            if this.settings.confirming {
                this.cancel_restore(cx)
            } else {
                this.close_settings(w, cx)
            }
        }));
        let title = div()
            .font_weight(FontWeight::SEMIBOLD)
            .text_size(px(15.))
            .child(t::settings());
        let bar = || row().px(px(16.)).border_color(t.border);
        let header = bar()
            .window_control_area(WindowControlArea::Drag)
            .min_h(px(self.layout.header))
            .gap_x(px(4.))
            .py(px(if small { 4. } else { 8. }))
            .px(px(if small { 8. } else { 12. }))
            .border_b_1()
            .when(!small, |d| d.child(title))
            .child(track(cx).occlude().children(tabs))
            .child(back);
        let body = div()
            .w_full()
            .max_w(px(800.))
            .px(px(if small { 8. } else { 16. }))
            .py(px(if small { 8. } else { 12. }))
            .child(TABS[p.tab as usize].2(self, cx))
            .with_animation("preferences-body", design::transition(), |d, progress| {
                d.opacity(0.65 + 0.35 * progress)
            });
        // A check may finish while the user is scrolled to the bottom of About.
        let id = if p.tab == Tab::About && self.update_available.is_some() {
            "release-details"
        } else {
            "settings-content"
        };
        let content = div()
            .id((id, p.tab as usize))
            .flex_1()
            .min_h_0()
            .bg(t.muted)
            .child(div().flex().justify_center().w_full().child(body))
            .overflow_y_scrollbar();
        let reveal = h_flex()
            .id("show-config")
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
            }));
        let limits = p.edit.as_ref().filter(|e| matches!(e, Draft::Limits(_)));
        let footer = bar()
            .border_t_1()
            .pr(px(24.))
            .py(px(4.))
            .min_h(px(self.layout.footer))
            .when(small, |d| d.px(px(12.)).gap_x(px(4.)))
            .when(
                limits.is_none() && (!small || self.about_notice().is_some()),
                |row| {
                    row.child(match self.about_notice() {
                        Some(text) => hint(text.to_owned(), cx)
                            .text_color(t.success)
                            .min_w_0()
                            .truncate(),
                        None => hint(t::tabs(), cx),
                    })
                },
            )
            .when(!small || self.about_notice().is_none(), |d| d.child(reveal))
            .when_some(limits, |row, edit| {
                row.child(self.preference_actions(edit, cx))
            });
        v_flex()
            .id("preferences")
            .absolute()
            .inset_0()
            .occlude()
            .overflow_hidden()
            .when_some(p.focus.as_ref(), |el, f| el.track_focus(f))
            .font(design::ui())
            .bg(t.background)
            .text_color(t.foreground)
            .text_size(px(13.))
            .child(header)
            .child(content)
            .child(footer)
            .into_any_element()
    }
}
