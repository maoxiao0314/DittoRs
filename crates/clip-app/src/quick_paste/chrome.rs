use super::{ButtonStyle, Command, Cx, Message, Panel, QuickPasteWindow, action_button};
use crate::design::{self, AppIcon, CORNER, GRID, SMALL};
use crate::i18n::popup as tr;
use crate::ui::{ActiveTheme, Icon, IconName, input::Input, tooltip::Tooltip};
use clip_core::{
    model::FormatKind,
    query::{Query, Term},
};
use clip_platform::Shortcut;
use gpui_kit::base::{h_flex, v_flex};
use gpui_kit::{prelude::FluentBuilder as _, *};
use std::collections::HashMap;

#[derive(Default)]
pub(super) struct FooterCache {
    scale_bits: u32,
    widths: HashMap<(bool, String), Pixels>,
}

impl FooterCache {
    fn measure(&mut self, text: &str, mono: bool, window: &Window) -> Pixels {
        let scale_bits = window.scale_factor().to_bits();
        if self.scale_bits != scale_bits {
            self.scale_bits = scale_bits;
            self.widths.clear();
        }
        let key = (mono, text.to_owned());
        if let Some(&width) = self.widths.get(&key) {
            return width;
        }
        let font = if mono { design::mono() } else { design::ui() };
        let run = TextRun {
            len: text.len(),
            font,
            ..Default::default()
        };
        let width = window
            .text_system()
            .shape_line(SharedString::from(text.to_owned()), px(11.), &[run], None)
            .width
            .ceil();
        if self.widths.len() >= 128 {
            self.widths.clear();
        }
        self.widths.insert(key, width);
        width
    }
}

enum HintKey {
    Fixed(&'static str),
    Binding(Shortcut),
}
type Hint = (HintKey, fn() -> &'static str);

fn filter_label(term: &Term) -> Option<String> {
    let (field, value) = match term {
        Term::Kind(kind) => (tr::filter_type(), crate::i18n::kind(*kind)),
        Term::Link => (tr::filter_type(), tr::type_link()),
        Term::Code => (tr::filter_type(), tr::type_code()),
        Term::Group(name) => (tr::filter_group(), name.as_str()),
        Term::Note(note) => (tr::filter_note(), note.as_str()),
        Term::Alias(alias) => (tr::filter_alias(), alias.as_str()),
        Term::Keep(true) => return Some(tr::keep().into()),
        Term::Keep(false) => return Some(tr::allow_cleanup().into()),
        Term::Pin(true) => return Some(tr::filter_pinned().into()),
        Term::Pin(false) => return Some(tr::filter_unpinned().into()),
        Term::App(app) => (tr::filter_app(), app.as_str()),
        Term::File(file) => (tr::filter_file(), file.as_str()),
        Term::Ocr(text) => (tr::filter_ocr(), text.as_str()),
        Term::Text(_) => return None,
    };
    Some(format!("{field} · {value}"))
}

// An empty key selects All. Keep uncommon or multiple types as removable chips.
fn active_type(query: &Query) -> Option<&'static str> {
    let mut names = query.terms.iter().filter_map(Term::type_name);
    match (names.next(), names.next()) {
        (None, _) => Some(""),
        (Some(name @ ("text" | "image" | "files" | "link" | "code")), None) => Some(name),
        _ => None,
    }
}

fn switch_type(value: &str, name: &str) -> Result<String, clip_core::query::QueryError> {
    let mut query = Query::without_types(value)?;
    if !name.is_empty() {
        if !query.is_empty() {
            query.push(' ');
        }
        query.push_str("type:");
        query.push_str(name);
    }
    Ok(query)
}

impl QuickPasteWindow {
    pub(super) fn header(&self, window: &Window, cx: &Cx) -> Div {
        let t = cx.theme();
        let small = self.layout.small;
        let button_size = px(if small { 28. } else { 32. });
        let focused = self.input.read(cx).focus_handle(cx).is_focused(window);
        let tool = |action: Shortcut, icon: Icon, selected: bool| {
            let command = super::actions::command(action, self.config.plain_text);
            let pins = action == Shortcut::PinnedOnly;
            let label = if pins {
                tr::pin_filter()
            } else {
                action.label()
            };
            let tooltip = if pins {
                let state = match self.filter.pin_filter() {
                    Some(true) => tr::filter_pinned_only(),
                    Some(false) => crate::i18n::settings::hide_pinned(),
                    None => tr::show_all_pins(),
                };
                format!("{label} · {state}")
            } else {
                format!("{label}   {}", self.key_label(action))
            };
            h_flex()
                .id(label)
                .occlude()
                .size(button_size)
                .flex_none()
                .justify_center()
                .rounded(px(CORNER))
                .cursor_pointer()
                .text_color(t.muted_foreground)
                .when(selected, |el| el.bg(t.list_active).text_color(t.primary))
                .hover(|s| s.bg(t.list_hover).text_color(t.primary))
                .active(|s| s.bg(t.list_active))
                .when(self.panel.is_none() && !self.queue_panel, |d| {
                    d.tooltip(Tooltip::text(tooltip))
                })
                .on_click(cx.listener(move |this, _, window, cx| {
                    if pins {
                        this.menu(super::MenuKind::Pins, window, cx);
                    } else if let Some(command) = command {
                        this.execute(command, window, cx);
                    }
                }))
                .child(icon.with_size(px(if small { 16. } else { 18. })))
        };
        let queued = self.queue.entries().len();
        div()
            .flex()
            .flex_none()
            .w_full()
            .h(px(self.layout.header))
            .items_center()
            .gap(px(GRID))
            .px(px(if small { 8. } else { 12. }))
            .pt(px(4.))
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .h(px(if small { 32. } else { 40. }))
                    .px(px(if small { 8. } else { 12. }))
                    .rounded(px(CORNER))
                    .bg(t.popover)
                    .border_1()
                    .border_color(if focused {
                        t.ring.opacity(0.82)
                    } else {
                        t.border
                    })
                    .gap(px(if small { 4. } else { 8. }))
                    .child(
                        Icon::new(IconName::Search)
                            .with_size(px(if small { 16. } else { 20. }))
                            .text_color(if focused {
                                t.primary
                            } else {
                                t.muted_foreground
                            }),
                    )
                    .child(
                        div().flex_1().min_w_0().occlude().child(
                            Input::new(&self.input)
                                .when(!small, |input| input.large())
                                .appearance(false)
                                .cleanable(true),
                        ),
                    ),
            )
            .child(
                h_flex()
                    .flex_none()
                    .px(px(if small { 4. } else { 8. }))
                    .h_full()
                    .child(div().w(px(1.)).h(px(22.)).bg(t.border))
                    .window_control_area(WindowControlArea::Drag),
            )
            .when(
                self.filter.scope.alias.is_some() || self.search_error.is_some(),
                |el| el.child(div().flex_none().size(button_size)),
            )
            .when(
                self.filter.scope.alias.is_none() && self.search_error.is_none(),
                |header| {
                    let pins = self.filter.pin_filter();
                    header.child(tool(
                        Shortcut::PinnedOnly,
                        if pins == Some(false) {
                            Icon::new(IconName::EyeOff)
                        } else {
                            AppIcon::Pin.icon()
                        },
                        pins.is_some(),
                    ))
                },
            )
            .child(tool(
                Shortcut::KeepOpen,
                AppIcon::KeepOpen.icon(),
                self.keep_open,
            ))
            .child(tool(
                Shortcut::Groups,
                Icon::new(IconName::Folder),
                self.group.is_some(),
            ))
            .when(
                (!small || queued > 0)
                    && crate::capabilities().supports_shortcut(Shortcut::QueuePanel),
                |d| {
                    d.child(
                        tool(
                            Shortcut::QueuePanel,
                            AppIcon::Queue.icon(),
                            self.queue_panel,
                        )
                        .relative()
                        .when(queued > 0, |d| {
                            d.child(
                                div()
                                    .absolute()
                                    .right(px(3.))
                                    .top(px(3.))
                                    .size(px(6.))
                                    .rounded_full()
                                    .bg(t.primary),
                            )
                        }),
                    )
                },
            )
            .when(!small, |d| {
                d.child(tool(
                    Shortcut::Vault,
                    AppIcon::Vault.icon(),
                    self.private.open,
                ))
            })
            .child(tool(
                Shortcut::Settings,
                Icon::new(IconName::Settings),
                self.settings.focus.is_some(),
            ))
    }

    pub(super) fn type_filters(&self, cx: &Cx) -> Div {
        let small = self.layout.small;
        let selected = active_type(&self.filter.query);
        let t = cx.theme();
        let types = [
            ("", tr::type_all()),
            ("text", tr::type_text()),
            ("image", tr::type_image()),
            ("files", tr::type_files()),
            ("link", tr::type_link()),
            ("code", tr::type_code()),
        ];
        h_flex()
            .flex_none()
            .text_size(px(12.))
            .gap(px(if small { 2. } else { GRID }))
            .children(types.into_iter().enumerate().map(|(index, (name, label))| {
                let active = selected == Some(name);
                h_flex()
                    .id(("quick-type", index))
                    .justify_center()
                    .flex_none()
                    .rounded(px(12.))
                    .px(px(if small { 4. } else { 10. }))
                    .h(px(24.))
                    .text_color(t.muted_foreground)
                    .cursor_pointer()
                    .when(active, |d| {
                        d.bg(t.primary)
                            .text_color(t.primary_foreground)
                            .font_weight(FontWeight::SEMIBOLD)
                    })
                    .when(!active, |d| {
                        d.hover(|s| s.bg(t.list_hover).text_color(t.foreground))
                    })
                    .active(|s| s.bg(t.primary_active).text_color(t.primary_foreground))
                    .child(label)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let field = this.input.read(cx);
                        if field.is_composing() || this.filter.scope.alias.is_some() {
                            return;
                        }
                        let next = if active { "" } else { name };
                        if let Ok(query) = switch_type(field.value(), next) {
                            this.set_query(query, window, cx);
                        }
                    }))
            }))
    }

    pub(super) fn has_filters(&self) -> bool {
        let show_types = self.filter.scope.alias.is_none() && self.search_error.is_none();
        let query = &self.filter.query;
        let quick_type = show_types && active_type(query).is_some();
        (show_types && self.group.is_some())
            || self.filter.typed_terms().iter().any(|term| {
                !matches!(term, Term::Text(_)) && (!quick_type || term.type_name().is_none())
            })
    }

    pub(super) fn filters(&self, cx: &Cx) -> Option<AnyElement> {
        let show_types = self.filter.scope.alias.is_none() && self.search_error.is_none();
        let in_group = show_types && self.group.is_some();
        let quick_type = show_types && active_type(&self.filter.query).is_some();
        let mut terms = self
            .filter
            .typed_terms()
            .iter()
            .enumerate()
            .filter(|(_, term)| !quick_type || term.type_name().is_none())
            .filter_map(|(index, term)| filter_label(term).map(|label| (index, label)))
            .peekable();
        if !in_group {
            terms.peek()?;
        }
        let t = cx.theme();
        let version = self.version;
        Some(
            h_flex()
                .id("active-filters")
                .w_full()
                .flex_none()
                .gap(px(GRID))
                .px(px(12.))
                .h(px(self.layout.filters))
                .pt(px(4.))
                .overflow_x_scroll()
                .when(in_group, |d| d.child(self.type_filters(cx)))
                .children(terms.map(|(index, label)| {
                    div()
                        .id(("filter", index))
                        .tooltip(Tooltip::text(label.clone()))
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(px(GRID))
                        .h(px(22.))
                        .px(px(8.))
                        .rounded_full()
                        .bg(t.list_active)
                        .text_color(t.primary)
                        .hover(|s| s.bg(t.primary.opacity(0.22)))
                        .cursor_pointer()
                        .child(
                            div()
                                .max_w(px(196.))
                                .truncate()
                                .text_size(px(12.))
                                .child(label),
                        )
                        .child(Icon::new(IconName::Close).with_size(px(12.)))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if this.version != version
                                || this.debounce.task.is_some()
                                || this.input.read(cx).is_composing()
                            {
                                return;
                            }
                            let value = this.input.read(cx).value();
                            if let Ok(query) = Query::remove_term(value, index) {
                                this.set_query(query, window, cx);
                            }
                        }))
                }))
                .into_any_element(),
        )
    }

    fn hints(&self) -> &'static [Hint] {
        use HintKey::{Binding, Fixed};
        use Shortcut as S;
        if self.queue_panel {
            &[
                (Fixed("↑↓"), tr::select),
                #[cfg(target_os = "macos")]
                (Fixed("Cmd ↑↓"), tr::reorder),
                #[cfg(not(target_os = "macos"))]
                (Fixed("Ctrl ↑↓"), tr::reorder),
                (Fixed("Del"), tr::clear),
                (Fixed("Esc"), tr::back),
            ]
        } else if let Some(panel) = &self.panel {
            match panel {
                Panel::Menu(_) => &[
                    (Fixed("↑↓"), tr::select_action),
                    (Fixed("Enter"), tr::run),
                    (Fixed("Esc"), tr::back),
                ],
                Panel::Form(_, _) => &[(Fixed("Enter"), tr::confirm), (Fixed("Esc"), tr::cancel)],
            }
        } else if self.total == 0
            && !self.pending.contains(&0)
            && (self.search_error.is_some()
                || !self.filter.query.terms.is_empty()
                || self.filter.scope.alias.is_some())
        {
            &[
                #[cfg(target_os = "macos")]
                (Fixed("Cmd A"), tr::select_query),
                #[cfg(not(target_os = "macos"))]
                (Fixed("Ctrl A"), tr::select_query),
                (Fixed("Esc"), tr::close),
            ]
        } else if self.total == 0 && !self.pending.contains(&0) {
            &[
                (Binding(S::Import), tr::import),
                (Binding(S::Settings), tr::settings),
                (Fixed("Esc"), tr::close),
            ]
        } else if !self.selection.ids.is_empty() {
            &[
                (Binding(S::Paste), tr::combine),
                (Binding(S::Reverse), tr::reverse),
                (Binding(S::QueueAdd), tr::enqueue),
                (Fixed("Esc"), tr::close),
            ]
        } else if self
            .get(self.selected)
            .is_some_and(|r| r.kind == FormatKind::Image)
        {
            &[
                (Binding(S::Paste), tr::paste),
                (Binding(S::PinImage), tr::overlay),
                (Binding(S::Ocr), tr::recognize),
                (Binding(S::Preview), tr::preview),
                (Fixed("Esc"), tr::close),
            ]
        } else if self.get(self.selected).is_some_and(|r| !r.kind.is_text()) {
            &[
                (Fixed("↑↓"), tr::select),
                (Binding(S::Paste), tr::paste),
                (Binding(S::Copy), tr::copy),
                (Fixed("Esc"), tr::close),
            ]
        } else if self.config.plain_text {
            &[
                (Binding(S::Paste), tr::plain),
                (Binding(S::Plain), tr::original),
                (Binding(S::Copy), tr::copy),
                (Fixed("Esc"), tr::close),
            ]
        } else {
            &[
                (Fixed("↑↓"), tr::select),
                (Binding(S::Paste), tr::paste),
                (Binding(S::Plain), tr::plain),
                (Binding(S::Copy), tr::copy),
                (Fixed("Esc"), tr::close),
            ]
        }
    }

    pub(super) fn footer(&self, window: &Window, cx: &Cx) -> Div {
        let t = cx.theme();
        let status: String = if self.paused {
            tr::paused().into()
        } else if self.replacing() {
            tr::searching().into()
        } else if self.selection.waiting {
            tr::selecting().into()
        } else if !self.selection.ids.is_empty() {
            tr::selected(self.selection.ids.len())
        } else if !self.queue.entries().is_empty() {
            tr::queued(self.queue.entries().len())
        } else if self.total == 0 {
            tr::empty_count().into()
        } else if self.exact {
            tr::position(self.selected + 1, self.total)
        } else {
            tr::lower_bound(self.selected + 1, self.total)
        };
        let hints = self.hints();
        let mut cache = self.footer_widths.borrow_mut();
        let status: SharedString = status.into();
        // Outer padding, border, status dot and gap. Each hint reserves its own leading gap.
        let mut available =
            window.viewport_size().width - px(60.) - cache.measure(status.as_ref(), true, window);
        let visible_hints: Vec<(SharedString, &'static str)> = hints
            .iter()
            .filter_map(|(key, label)| {
                let key: SharedString = match key {
                    HintKey::Fixed(s) => (*s).into(),
                    HintKey::Binding(action)
                        if !crate::capabilities().supports_shortcut(*action) =>
                    {
                        return None;
                    }
                    HintKey::Binding(action) => self.key_label(*action).into(),
                };
                Some((key, label()))
            })
            .filter(|(key, label)| {
                let width = px(12. + GRID * 3. + 2.)
                    + cache.measure(key.as_ref(), true, window)
                    + cache.measure(label, false, window);
                if width > available {
                    return false;
                }
                available -= width;
                true
            })
            .collect();
        drop(cache);
        h_flex()
            .flex_none()
            .h(px(self.layout.footer))
            .px(px(12.))
            .gap(px(12.))
            .border_t_1()
            .border_color(t.border)
            .bg(t.muted)
            .text_color(t.muted_foreground)
            .text_size(px(11.))
            .line_height(px(16.))
            .window_control_area(WindowControlArea::Drag)
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(px(8.))
                    .child(
                        div()
                            .size(px(6.))
                            .flex_none()
                            .rounded_full()
                            .bg(if self.paused { t.warning } else { t.success }),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font(design::mono())
                            .child(status),
                    ),
            )
            .children(visible_hints.into_iter().map(|(key, label)| {
                h_flex()
                    .flex_none()
                    .gap(px(GRID))
                    .child(
                        div()
                            .bg(t.foreground.opacity(0.065))
                            .px(px(GRID))
                            .rounded(px(4.))
                            .text_color(t.foreground)
                            .font(design::mono())
                            .child(key),
                    )
                    .child(label)
            }))
    }

    pub(super) fn import_progress(&self, cx: &Cx) -> Option<AnyElement> {
        let summary = self.migration.summary()?;
        let t = cx.theme();
        Some(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(8.))
                .mx(px(12.))
                .my(px(GRID))
                .py(px(8.))
                .px(px(12.))
                .rounded(px(CORNER))
                .bg(t.list_active)
                .text_color(t.foreground)
                .text_size(px(12.))
                .child(
                    Icon::new(if self.migration.running {
                        IconName::HardDrive
                    } else {
                        IconName::CircleCheck
                    })
                    .with_size(px(16.))
                    .text_color(t.primary),
                )
                .child(
                    div()
                        .id("import-status")
                        .flex_1()
                        .min_w_0()
                        .line_height(px(18.))
                        .when(self.layout.small, |d| {
                            d.truncate().tooltip(Tooltip::text(summary.clone()))
                        })
                        .child(summary),
                )
                .when(!self.migration.running, |d| {
                    d.child(
                        div()
                            .id("dismiss-import")
                            .cursor_pointer()
                            .p(px(GRID))
                            .rounded(px(SMALL))
                            .hover(|s| s.bg(t.muted))
                            .child(Icon::new(IconName::Close).with_size(px(14.)))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.migration.progress = None;
                                cx.notify();
                            })),
                    )
                })
                .into_any_element(),
        )
    }

    pub(super) fn empty(&self, cx: &Cx) -> AnyElement {
        let t = cx.theme();
        let small = self.layout.small;
        let shell = v_flex()
            .flex_1()
            .min_h_0()
            .items_center()
            .justify_center()
            .p(px(if small { 8. } else { 20. }))
            .gap(px(12.))
            .text_size(px(13.))
            .text_color(t.muted_foreground);
        let fresh = self.empty_history();
        let candidate = self
            .migration
            .candidate
            .as_ref()
            .filter(|_| fresh && self.migration.progress.is_none());
        if fresh
            && self.welcome
            && !self.paused
            && !self.migration.running
            && self.migration.progress.is_none()
        {
            return shell
                .p(px(12.))
                .child(self.welcome_card(cx))
                .into_any_element();
        }
        let error = self.search_error.as_ref().map(super::SearchError::message);
        let hidden = self.filter.implicit_pin && self.filter.typed_terms().is_empty();
        let (icon, title, detail) = if let Some(error) = error.as_deref() {
            (IconName::CircleAlert, tr::check_search(), error)
        } else if hidden {
            (IconName::EyeOff, tr::pins_hidden(), tr::pins_hidden_hint())
        } else if self.migration.running && fresh {
            (IconName::HardDrive, tr::importing(), tr::importing_hint())
        } else if candidate.is_some() {
            (IconName::HardDrive, tr::detected(), tr::detected_hint())
        } else if self.paused && fresh {
            (IconName::Pause, tr::capture_paused(), tr::resume_hint())
        } else if fresh {
            (IconName::Inbox, tr::first_clip(), tr::first_hint())
        } else if self.filter.scope.alias.is_some() {
            (IconName::Search, tr::no_alias(), tr::alias_hint())
        } else if self.filter.query.terms.is_empty() {
            (IconName::FolderOpen, tr::empty_group(), tr::group_hint())
        } else {
            (IconName::Search, tr::no_results(), tr::search_hint())
        };
        let button = |label| action_button(label, ButtonStyle::Normal, cx);
        shell
            .child(
                v_flex()
                    .items_center()
                    .w_full()
                    .max_w(px(448.))
                    .gap(px(if small { 8. } else { 12. }))
                    .when(candidate.is_some(), |d| {
                        d.p(px(if small { 8. } else { 20. }))
                            .border_1()
                            .border_color(t.border)
                            .rounded(px(12.))
                            .bg(t.popover)
                    })
                    .when(!small, |d| {
                        d.child(
                            h_flex()
                                .size(px(56.))
                                .justify_center()
                                .rounded(px(16.))
                                .bg(t.list_active)
                                .child(Icon::new(icon).with_size(px(27.)).text_color(t.primary)),
                        )
                    })
                    .child(
                        div()
                            .text_size(px(if small { 15. } else { 18. }))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.foreground)
                            .child(title),
                    )
                    .child(
                        div()
                            .max_w(px(360.))
                            .line_height(px(20.))
                            .text_center()
                            .child(detail.to_owned()),
                    )
                    .when_some(candidate, |d, path| {
                        let label = SharedString::from(path.display().to_string());
                        d.child(
                            div()
                                .id("database-location")
                                .max_w_full()
                                .truncate()
                                .text_size(px(12.))
                                .font(design::mono())
                                .tooltip(Tooltip::text(label.clone()))
                                .child(label),
                        )
                    })
                    .when(!self.migration.running || !fresh, |d| {
                        d.child(
                            h_flex()
                                .max_w_full()
                                .flex_wrap()
                                .justify_center()
                                .gap(px(8.))
                                .when_some(candidate, |d, path| {
                                    let path = path.clone();
                                    d.child(
                                        action_button(
                                            tr::readonly_import(),
                                            ButtonStyle::Primary,
                                            cx,
                                        )
                                        .on_click(
                                            cx.listener(move |this, _, _, _| {
                                                let _ = this.ui.try_send(Message::ImportDetected(
                                                    path.clone(),
                                                ));
                                            }),
                                        ),
                                    )
                                })
                                .child(if fresh {
                                    button(if candidate.is_some() {
                                        tr::other_database()
                                    } else {
                                        tr::choose_database()
                                    })
                                    .on_click(cx.listener(
                                        |this, _, window, cx| {
                                            this.execute(Command::Import, window, cx)
                                        },
                                    ))
                                } else if hidden && error.is_none() {
                                    button(tr::show_all_pins()).on_click(cx.listener(
                                        |this, _, window, cx| {
                                            this.execute(Command::PinFilter(None), window, cx)
                                        },
                                    ))
                                } else {
                                    button(tr::clear_filters()).on_click(cx.listener(
                                        |this, _, window, cx| this.switch(None, window, cx),
                                    ))
                                }),
                        )
                    }),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{FormatKind, Query, Term, active_type, filter_label, switch_type, tr};

    #[test]
    fn quick_types_follow_typed_aliases_and_keep_unsupported_or_conflicting_tags_visible() {
        for (input, selected) in [
            ("", Some("")),
            ("type:img", Some("image")),
            ("type:file", Some("files")),
            ("type:url", Some("link")),
            ("type:CODE", Some("code")),
            ("type:html", None),
            ("type:custom", None),
            ("type:image type:text", None),
        ] {
            assert_eq!(active_type(&Query::parse(input).unwrap()), selected);
        }
        let input = r#"type:text "type:link" type:image app:Code"#;
        assert_eq!(
            switch_type(input, "code").unwrap(),
            r#""type:link" app:Code type:code"#
        );
        assert_eq!(switch_type(input, "").unwrap(), r#""type:link" app:Code"#);
    }

    #[test]
    fn chips_keep_search_values_and_source_term_indices() {
        let source = r#"draft group:"工作 Docs" pin:false type:image keep:true"#;
        let query = Query::parse(source).unwrap();
        let chips: Vec<_> = query
            .terms
            .iter()
            .enumerate()
            .filter_map(|(i, term)| filter_label(term).map(|label| (i, label)))
            .collect();
        assert_eq!(chips.len(), 4);
        assert!(chips[0].1.ends_with("工作 Docs"));
        assert_eq!(chips[1].1, tr::filter_unpinned());
        assert!(chips[2].1.ends_with(tr::type_image()));
        assert_eq!(chips[3].1, tr::keep());
        let removed = Query::remove_term(source, chips[1].0).unwrap();
        assert_eq!(
            Query::parse(&removed).unwrap().terms,
            [
                Term::Text("draft".into()),
                Term::Group("工作 Docs".into()),
                Term::Kind(FormatKind::Image),
                Term::Keep(true),
            ]
        );
    }
}
