use super::{
    panel::{button, choices, group, hint, row, sections, toggle},
    *,
};
use crate::{
    design,
    ui::{ActiveTheme, IconName},
};
use crate::{i18n::about as a, updates};
use clip_core::model::ClipItem;
use clip_migrate::ImportKind;
use clip_platform::config_fields as fields;
use gpui_kit::prelude::FluentBuilder as _;

#[cfg(windows)]
const UPGRADE: &[(&str, &str)] = &[
    ("Scoop", "scoop update dittors"),
    ("WinGet", "winget upgrade --id maoxiao0314.DittoRs --exact"),
];
#[cfg(target_os = "macos")]
const UPGRADE: &[(&str, &str)] = &[(
    "Homebrew",
    "brew upgrade --cask maoxiao0314/dittors/dittors",
)];
#[cfg(target_os = "linux")]
const UPGRADE: &[(&str, &str)] = &[];

impl QuickPasteWindow {
    pub fn update_changed(&self, cx: &mut Cx) {
        self.regions.secondary(cx);
        cx.notify();
    }

    pub fn offer_update(&mut self, release: updates::Release, cx: &mut Cx) {
        #[cfg(windows)]
        {
            self.can_update = !self.portable && updates::installer::available();
        }
        self.update_available = Some(release);
        self.settings.installed_notes = false;
        self.update_status = None;
        self.update_changed(cx);
    }

    #[cfg(windows)]
    pub fn ready_to_restart(&self) -> bool {
        self.text_edit.is_none()
            && self.queue.entries().is_empty()
            && self.panel.is_none()
            && !self.private.open
            && self.settings.saving.is_none()
            && (self.settings.focus.is_none() || self.settings.tab == Tab::About)
    }

    fn jump(&mut self, tab: Tab, window: &mut Window, cx: &mut Cx) {
        self.welcome = false;
        self.settings.tab = tab;
        self.open_settings(window, cx);
    }

    pub(in crate::quick_paste) fn guidance(&self, cx: &Cx) -> Option<Div> {
        let bar = || {
            row()
                .w_full()
                .px(px(16.))
                .py(px(4.))
                .bg(cx.theme().list_active)
                .text_size(px(13.))
        };
        if let Some(conflict) = &self.hotkey_conflict {
            return Some(
                bar()
                    .child(
                        div()
                            .id("hotkey-warning")
                            .flex_1()
                            .min_w_0()
                            .when(self.layout.small, |d| {
                                d.truncate()
                                    .tooltip(crate::ui::tooltip::Tooltip::text(conflict.clone()))
                            })
                            .child(conflict.clone()),
                    )
                    .child(
                        button(a::manage_keys(), cx).on_click(cx.listener(|v, _, w, cx| {
                            v.hotkey_conflict = None;
                            v.jump(Tab::Shortcuts, w, cx);
                        })),
                    )
                    .child(
                        button(a::dismiss(), cx).on_click(cx.listener(|v, _, _, cx| {
                            v.hotkey_conflict = None;
                            cx.notify();
                        })),
                    ),
            );
        }
        self.update_available
            .as_ref()
            .map(|release| bar().child(self.update_actions(&release.version, true, cx)))
    }

    fn update_actions(&self, version: &str, banner: bool, cx: &Cx) -> Div {
        let url = format!("https://github.com/maoxiao0314/DittoRs/releases/tag/v{version}");
        let label = if banner && self.layout.small {
            format!("v{version}")
        } else {
            format!("{} · {version}", a::available())
        };
        let actions = choices().when(banner, |d| {
            d.child(label)
                .child(button(a::notes(), cx).px(px(6.)).on_click(cx.listener(
                    |v, _, window, cx| {
                        v.jump(Tab::About, window, cx);
                    },
                )))
        });
        #[cfg(windows)]
        let actions = if self.updating {
            return actions.child(hint(a::downloading(), cx));
        } else {
            actions.when(self.can_update, |d| {
                d.child(
                    button(a::install(), cx)
                        .when(banner && self.layout.small, |d| d.px(px(6.)))
                        .text_color(cx.theme().primary)
                        .on_click(cx.listener(|v, _, _, _| {
                            let _ = v.ui.try_send(Message::InstallUpdate);
                        })),
                )
            })
        };
        actions
            .when(!banner || !self.layout.small || !self.can_update, |d| {
                d.child(button(a::release(), cx).on_click(move |_, _, cx| cx.open_url(&url)))
            })
            .when(banner, |d| {
                d.child(
                    super::super::close_button("dismiss-update", a::dismiss(), cx).on_click(
                        cx.listener(|v, _, _, cx| {
                            v.update_available = None;
                            v.update_changed(cx);
                        }),
                    ),
                )
            })
    }

    pub(crate) fn copy_notice(tag: u8) -> String {
        match tag.checked_sub(1).and_then(|i| UPGRADE.get(usize::from(i))) {
            Some((label, _)) => a::command_copied(label),
            None => crate::i18n::copied().into(),
        }
    }

    pub(in crate::quick_paste) fn about_notice(&self) -> Option<&str> {
        if self.settings.focus.is_some()
            && self.settings.tab == Tab::About
            && self.toast_kind == crate::overlay::Toast::Success
        {
            self.notice.as_deref()
        } else {
            None
        }
    }

    fn commands(&self, cx: &Cx) -> Vec<Stateful<Div>> {
        UPGRADE
            .iter()
            .enumerate()
            .map(|(index, &(label, command))| {
                button(label, cx).on_click(cx.listener(move |v, _, _, _| {
                    let _ = v.ui.try_send(Message::Copy(
                        Box::new(ClipItem::text(command)),
                        index as u8 + 1,
                    ));
                }))
            })
            .collect()
    }

    fn change_list(&self, body: &str, cx: &Cx) -> Div {
        let notes = updates::notes(body, clip_core::i18n::language());
        div()
            .w_full()
            .min_w_0()
            .text_size(px(13.))
            .line_height(px(20.))
            .text_color(cx.theme().foreground)
            .child(if notes.is_empty() {
                a::no_notes().to_owned()
            } else {
                notes
            })
    }

    pub(super) fn about(&self, cx: &Cx) -> Div {
        let build = format!("{} · {}", updates::CURRENT, std::env::consts::ARCH);
        let platform = format!("{} · {}", std::env::consts::OS, updates::backend());
        let info = |key: &'static str, value: String| {
            row()
                .child(key)
                .child(div().font(design::mono()).child(value))
        };
        let copy = crate::capabilities().clipboard_monitoring;
        sections()
            .when_some(self.update_available.as_ref(), |d, release| {
                d.child(
                    group(IconName::Settings, a::notes(), cx)
                        .child(
                            div()
                                .text_color(cx.theme().primary)
                                .child(format!("v{}", release.version)),
                        )
                        .child(self.change_list(&release.body, cx))
                        .child(self.update_actions(&release.version, false, cx)),
                )
            })
            .child(
                group(IconName::SquareTerminal, a::title(), cx)
                    .child(info(a::build(), build))
                    .when(!updates::INSTALLED_NOTES.is_empty(), |d| {
                        let label = if self.settings.installed_notes {
                            a::hide_notes()
                        } else {
                            a::notes()
                        };
                        d.child(choices().child(button(label, cx).on_click(cx.listener(
                            |v, _, _, cx| {
                                v.settings.installed_notes = !v.settings.installed_notes;
                                v.update_changed(cx);
                            },
                        ))))
                        .when(self.settings.installed_notes, |d| {
                            d.child(self.change_list(updates::INSTALLED_NOTES, cx))
                        })
                    })
                    .child(info(a::backend(), platform))
                    .child(info(a::license(), env!("CARGO_PKG_LICENSE").into()))
                    .when(copy, |d| {
                        d.child(hint(a::sanitized(), cx)).child(row().child(
                            button(a::diagnostics(), cx).on_click(cx.listener(|v, _, w, cx| {
                                v.status(a::diagnosing().into(), cx);
                                let _ = v.ui.try_send(Message::Diagnostics(
                                    (w.scale_factor() * 96.).round() as u32,
                                ));
                            })),
                        ))
                    }),
            )
            .child(
                group(IconName::Settings, a::updates(), cx)
                    .child(toggle(
                        cx,
                        a::automatic(),
                        fields::check_for_updates(),
                        self.config.check_for_updates,
                    ))
                    .child(hint(a::network(), cx))
                    .when(!self.updating, |d| {
                        d.child(row().child(match self.update_status {
                            Some(updates::Status::Checking) => {
                                hint(a::checking(), cx).into_any_element()
                            }
                            status => {
                                let label = if status == Some(updates::Status::Failed) {
                                    a::retry_check()
                                } else {
                                    a::check()
                                };
                                button(label, cx)
                                    .on_click(cx.listener(|v, _, _, _| {
                                        let _ = v.ui.try_send(Message::System(Event::CheckUpdates));
                                    }))
                                    .into_any_element()
                            }
                        }))
                    })
                    .when(self.portable && self.update_available.is_none(), |d| {
                        d.child(hint(a::portable(), cx)).child(row().child(
                            button(a::release(), cx).on_click(|_, _, cx| {
                                cx.open_url(
                                    "https://github.com/maoxiao0314/DittoRs/releases/latest",
                                );
                            }),
                        ))
                    })
                    .when(copy && !UPGRADE.is_empty(), |d| {
                        d.child(
                            row()
                                .child(a::command())
                                .child(choices().children(self.commands(cx))),
                        )
                    }),
            )
    }

    pub(in crate::quick_paste) fn welcome_card(&self, cx: &Cx) -> Div {
        let shortcut = if crate::capabilities().global_hotkeys {
            self.key_label(Shortcut::History)
        } else {
            "dittors --toggle".to_owned()
        };
        let imports = [
            (
                if self.migration.candidate.is_some() {
                    crate::i18n::popup::readonly_import()
                } else {
                    "Ditto"
                },
                ImportKind::Ditto,
            ),
            ("CopyQ", ImportKind::CopyQ),
            ("EcoPaste", ImportKind::EcoPaste),
            ("ClipboardX", ImportKind::ClipboardX),
        ];
        let jump = |tab: Tab| {
            button(TABS[tab as usize].1(), cx)
                .on_click(cx.listener(move |v, _, w, cx| v.jump(tab, w, cx)))
        };
        div()
            .w_full()
            .max_w(px(456.))
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                row()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(17.))
                            .text_color(cx.theme().foreground)
                            .child(a::welcome()),
                    )
                    .child(button(a::skip(), cx).on_click(cx.listener(|v, _, _, cx| {
                        v.welcome = false;
                        v.regions.list(cx);
                        cx.notify();
                    }))),
            )
            .child(
                row().child(a::guide()).child(
                    div()
                        .font(design::mono())
                        .text_color(cx.theme().primary)
                        .child(shortcut),
                ),
            )
            .child(hint(t::migration(), cx))
            .child(choices().children(imports.into_iter().map(|(label, kind)| {
                button(label, cx).on_click(cx.listener(move |v, _, _, _| {
                    let request = match (kind, &v.migration.candidate) {
                        (ImportKind::Ditto, Some(path)) => Message::ImportDetected(path.clone()),
                        _ => Message::Import(kind),
                    };
                    let _ = v.ui.try_send(request);
                }))
            })))
            .child(
                choices()
                    .child(jump(Tab::Shortcuts))
                    .child(jump(Tab::Privacy))
                    .child(
                        button(a::updates(), cx)
                            .on_click(cx.listener(|v, _, w, cx| v.jump(Tab::About, w, cx))),
                    ),
            )
    }
}
