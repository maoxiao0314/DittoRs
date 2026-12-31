use super::{
    ButtonStyle, Command, Cx, Edit, Message, Paste, PasteMode, QuickPasteWindow, Sticky,
    action_button,
    actions::{TRANSFORMS, special},
};
use crate::ui::{ActiveTheme, Icon, IconName, input::Input, scroll::Scrollbar, tooltip::Tooltip};
use crate::{design::AppIcon, i18n::popup as tr};
use gpui_kit::base::{h_flex, v_flex};
use gpui_kit::{prelude::FluentBuilder as _, *};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum MenuKind {
    Pins,
    Browse,
    MoveItems,
    MoveGroup,
    Actions,
    Special,
}

pub(super) enum Panel {
    Menu(Menu),
    Form(Field, String),
}

pub(super) struct Menu {
    kind: MenuKind,
    choices: Vec<Choice>,
    cursor: usize,
    scroll: UniformListScrollHandle,
}

enum Label {
    Message(fn() -> &'static str),
    Group(String),
}

impl Label {
    fn text(&self) -> &str {
        match self {
            Self::Message(get) => get(),
            Self::Group(name) => name,
        }
    }
}

struct Choice {
    label: Label,
    key: String,
    command: Command,
    depth: usize,
}

fn command_icon(command: Command) -> Icon {
    use Command::*;
    let icon = match command {
        Open(None) => return AppIcon::History.icon(),
        Special => return AppIcon::Special.icon(),
        QueuePanel | QueueAdd => return AppIcon::Queue.icon(),
        Vault => return AppIcon::Vault.icon(),
        Pin | PinImage | PinFilter(Some(true)) => return AppIcon::Pin.icon(),
        PinFilter(Some(false)) => IconName::EyeOff,
        PinFilter(None) => return AppIcon::History.icon(),
        KeepOpen | Preview => IconName::PanelRight,
        Menu => IconName::Ellipsis,
        Groups | Open(Some(_)) | MoveItems | MoveGroup => IconName::Folder,
        ShiftPin(Sticky::Up) => IconName::ArrowUp,
        ShiftPin(_) => IconName::ArrowDown,
        New => IconName::Plus,
        Delete => IconName::Delete,
        Zoom => IconName::Maximize,
        Settings => IconName::Settings,
        Import => IconName::HardDrive,
        Keep => IconName::Heart,
        Hotkey => IconName::Asterisk,
        CopyOcr
        | Choose(
            _,
            Paste {
                mode: PasteMode::CopyOnly,
                ..
            },
        ) => IconName::Copy,
        Choose(_, _) => IconName::FileText,
        _ => IconName::CaseSensitive,
    };
    Icon::new(icon)
}

impl Choice {
    fn new(label: fn() -> &'static str, key: &str, command: Command) -> Self {
        Self {
            label: Label::Message(label),
            key: key.into(),
            command,
            depth: 0,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum Field {
    New(Option<i64>),
    Rename(i64),
    Delete(i64),
    Remove(i64),
    Alias(i64),
    Hotkey(i64),
}

impl Field {
    fn deleting(self) -> bool {
        matches!(self, Self::Delete(_) | Self::Remove(_))
    }

    fn title(self) -> &'static str {
        match self {
            Self::New(_) => tr::new_child(),
            Self::Rename(_) => tr::rename_title(),
            Self::Delete(_) => tr::delete_title(),
            Self::Remove(_) => tr::remove_title(),
            Self::Alias(_) => tr::alias_title(),
            Self::Hotkey(_) => tr::hotkey_title(),
        }
    }

    fn edit(self, value: &str) -> Edit {
        let value = value.trim();
        let optional = || (!value.is_empty()).then(|| value.to_owned());
        match self {
            Self::New(parent) => Edit::Create(parent, value.into()),
            Self::Rename(id) => Edit::Rename(id, value.into()),
            Self::Delete(id) => Edit::Delete(id),
            Self::Remove(id) => Edit::Remove(id),
            Self::Alias(id) => Edit::Alias(id, optional()),
            Self::Hotkey(id) => Edit::Bind(id, optional()),
        }
    }
}

pub(super) fn list_entry(
    id: (&'static str, usize),
    height: f32,
    selected: bool,
    cx: &App,
) -> Stateful<Div> {
    let theme = cx.theme();
    h_flex()
        .id(id)
        .w_full()
        .h(px(height))
        .gap(px(8.))
        .rounded(px(crate::design::CORNER))
        .cursor_pointer()
        .when(selected, |d| d.bg(theme.list_active))
        .when(!selected, |d| d.hover(|s| s.bg(theme.list_hover)))
}

impl QuickPasteWindow {
    fn choices(&self, kind: MenuKind) -> Vec<Choice> {
        use Command::*;
        use MenuKind as M;
        let entry = Choice::new;
        let mut rows = vec![];
        match kind {
            M::Pins => {
                rows.push(entry(tr::show_all_pins, "", PinFilter(None)));
                rows.push(entry(
                    crate::i18n::settings::hide_pinned,
                    "",
                    PinFilter(Some(false)),
                ));
                rows.push(entry(
                    tr::filter_pinned_only,
                    &self.key_label(clip_platform::Shortcut::PinnedOnly),
                    PinFilter(Some(true)),
                ));
            }
            M::Browse | M::MoveItems | M::MoveGroup => {
                let root: fn() -> &'static str = if kind == M::Browse {
                    tr::all_history
                } else {
                    tr::root
                };
                rows.push(entry(root, "", Open(None)));
                for (index, (group, depth)) in self.tree.rows.iter().enumerate() {
                    let key = if kind == M::Browse && index < 9 {
                        format!("Ctrl+Alt+{}", index + 1)
                    } else {
                        String::new()
                    };
                    rows.push(Choice {
                        label: Label::Group(format!("{}  #{}", group.name, group.id)),
                        key,
                        command: Open(Some(group.id)),
                        depth: *depth + 1,
                    });
                }
                rows.push(entry(
                    tr::new_group,
                    &self.key_label(clip_platform::Shortcut::New),
                    New,
                ));
            }
            M::Special => {
                for (index, (label, step)) in TRANSFORMS.into_iter().enumerate() {
                    rows.push(entry(label, &(index + 1).to_string(), special(step)));
                }
            }
            M::Actions => {
                use clip_platform::Shortcut as S;
                let mut add = |label, action| {
                    if let Some(command) = super::actions::command(action, self.config.plain_text) {
                        rows.push(entry(label, &self.key_label(action), command));
                    }
                };
                if let Some(row) = self.get(self.selected) {
                    let caps = crate::capabilities();
                    if caps.clipboard_monitoring {
                        if self.selection.ids.len() > 1 {
                            add(tr::combine_paste, S::Paste);
                            add(tr::reverse_paste, S::Reverse);
                        } else {
                            add(tr::full_paste, S::AllFormats);
                        }
                        add(tr::special_menu, S::Special);
                        add(tr::add_queue, S::QueueAdd);
                    }
                    if row.kind == super::FormatKind::Image {
                        add(tr::pin_desktop, S::PinImage);
                        add(tr::zoom, S::Zoom);
                        let can_recognize = self.active_ocr_language().is_ok();
                        if can_recognize {
                            add(tr::rerun_ocr, S::Ocr);
                        }
                        if caps.clipboard_monitoring
                            && (can_recognize
                                || self
                                    .preview
                                    .as_ref()
                                    .is_some_and(|p| p.id == row.id && p.has_ocr()))
                        {
                            add(tr::copy_ocr, S::CopyOcr);
                        }
                    } else if row.kind.is_text() && self.selection.ids.len() < 2 {
                        add(crate::i18n::editor::edit_text, S::Edit);
                    }
                    if caps.clipboard_monitoring {
                        add(tr::copy_only, S::Copy);
                    }
                    add(tr::move_to, S::MoveItems);
                    add(if row.sticky { tr::unpin } else { tr::pin }, S::Pin);
                    if row.sticky {
                        add(tr::pin_up, S::PinUp);
                        add(tr::pin_down, S::PinDown);
                    }
                    add(
                        if row.dont_auto_delete {
                            tr::allow_cleanup
                        } else {
                            tr::keep
                        },
                        S::Keep,
                    );
                    add(tr::set_alias, S::Alias);
                    add(tr::set_hotkey, S::Hotkey);
                }
                add(tr::sidebar, S::Preview);
                add(tr::queue, S::QueuePanel);
                add(tr::private, S::Vault);
                add(tr::backups, S::Settings);
                add(tr::switch_menu, S::Groups);
                add(tr::new_child, S::New);
                if self.group.is_some() {
                    add(tr::rename, S::Rename);
                    add(tr::move_group, S::MoveGroup);
                    add(tr::delete_group, S::Delete);
                }
                add(tr::import_ditto, S::Import);
                if let Some(pos) = rows.iter().position(|c| c.command == Zoom) {
                    rows.insert(pos, entry(crate::i18n::editor::save_image, "", SaveImage));
                }
            }
        }
        rows
    }

    pub(super) fn menu(&mut self, kind: MenuKind, window: &mut Window, cx: &mut Cx) {
        let choices = self.choices(kind);
        let current = match kind {
            MenuKind::Browse => Some(Command::Open(self.group)),
            MenuKind::Pins => Some(Command::PinFilter(self.filter.pin_filter())),
            _ => None,
        };
        let cursor = current
            .and_then(|c| choices.iter().position(|e| e.command == c))
            .unwrap_or(0);
        let scroll = UniformListScrollHandle::new();
        scroll.scroll_to_item(cursor, ScrollStrategy::Nearest);
        self.cancel_actions();
        self.regions.chrome(cx);
        self.panel = Some(Panel::Menu(Menu {
            kind,
            choices,
            cursor,
            scroll,
        }));
        window.focus(&self.modal, cx);
        cx.notify();
    }

    pub(super) fn prompt(
        &mut self,
        field: Field,
        initial: String,
        window: &mut Window,
        cx: &mut Cx,
    ) {
        self.cancel_actions();
        if field.deleting() {
            window.focus(&self.modal, cx);
        } else {
            self.editor.update(cx, |input, cx| {
                input.set_value(initial.clone(), window, cx);
                input.focus(window, cx);
                input.select_all(window, cx);
            });
        }
        self.regions.chrome(cx);
        self.panel = Some(Panel::Form(field, initial));
        cx.notify();
    }

    fn close_panel(&mut self, window: &mut Window, cx: &mut Cx) {
        self.panel = None;
        self.focus(window, cx);
    }

    fn submit(&mut self, index: Option<usize>, window: &mut Window, cx: &mut Cx) {
        let Some(panel) = self.panel.take() else {
            return;
        };
        self.focus(window, cx);
        let edit = match panel {
            Panel::Form(field, _) if field.deleting() => field.edit(""),
            Panel::Form(field, _) => field.edit(self.editor.read(cx).value()),
            Panel::Menu(menu) => {
                let Some(choice) = menu.choices.get(index.unwrap_or(menu.cursor)) else {
                    return;
                };
                match (menu.kind, choice.command) {
                    (MenuKind::MoveGroup, Command::Open(parent)) => {
                        let Some(id) = self.group else { return };
                        Edit::MoveGroup(id, parent)
                    }
                    (MenuKind::MoveItems, Command::Open(parent)) => {
                        let ids = self.ids().into_iter().map(|key| key.id).collect();
                        self.selection.clear(self.selected);
                        Edit::MoveClips(ids, parent)
                    }
                    (_, command) => return self.execute(command, window, cx),
                }
            }
        };
        let _ = self.ui.try_send(Message::Edit(edit));
    }

    pub(super) fn panel_key(&mut self, key: &Keystroke, window: &mut Window, cx: &mut Cx) {
        if matches!(&self.panel, Some(Panel::Menu(menu)) if matches!(menu.kind, MenuKind::Browse | MenuKind::MoveItems | MenuKind::MoveGroup))
            && super::shortcut(&self.config, &key.key, key.modifiers) == Some(Command::New)
        {
            cx.stop_propagation();
            window.prevent_default();
            return self.execute(Command::New, window, cx);
        }
        let key = key.key.as_str();
        if let Some(Panel::Form(field, _)) = &self.panel
            && !field.deleting()
            && (self.editor.read(cx).is_composing() || !matches!(key, "enter" | "escape"))
        {
            return;
        }
        cx.stop_propagation();
        window.prevent_default();
        match key {
            "escape" => self.close_panel(window, cx),
            "enter" => self.submit(None, window, cx),
            _ => {
                let Some(Panel::Menu(menu)) = &mut self.panel else {
                    return;
                };
                match key {
                    "up" | "down" => {
                        menu.cursor = super::step_cursor(
                            menu.cursor,
                            menu.choices.len(),
                            if key == "up" { -1 } else { 1 },
                        );
                        menu.scroll
                            .scroll_to_item(menu.cursor, ScrollStrategy::Nearest);
                        cx.notify();
                    }
                    "left" if menu.kind == MenuKind::Special => {
                        self.menu(MenuKind::Actions, window, cx)
                    }
                    "right"
                        if menu
                            .choices
                            .get(menu.cursor)
                            .is_some_and(|c| c.command == Command::Special) =>
                    {
                        self.menu(MenuKind::Special, window, cx);
                    }
                    _ if menu.kind == MenuKind::Special => {
                        if let [digit @ b'1'..=b'9'] = key.as_bytes() {
                            self.submit(Some(usize::from(digit - b'1')), window, cx);
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    fn button(&self, label: &'static str, command: Command, cx: &Cx) -> impl IntoElement + use<> {
        let icon_only = matches!(
            command,
            Command::Menu | Command::Groups | Command::Special | Command::Preview | Command::New
        );
        let t = cx.theme();
        h_flex()
            .id(label)
            .cursor_pointer()
            .flex_none()
            .gap(px(6.))
            .h(px(28.))
            .px(px(8.))
            .rounded(px(crate::design::SMALL))
            .when(
                command == Command::Open(None) && self.group.is_none(),
                |d| {
                    d.font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.foreground)
                        .text_size(px(13.))
                },
            )
            .when(command == Command::Preview && self.preview_open, |d| {
                d.bg(t.list_active).text_color(t.primary)
            })
            .hover(|s| s.bg(t.list_hover).text_color(t.foreground))
            .active(|s| s.bg(t.list_active))
            .when(
                self.panel.is_none() && !self.queue_panel && icon_only,
                |d| d.tooltip(Tooltip::text(label)),
            )
            .on_click(cx.listener(move |this, _, window, cx| this.execute(command, window, cx)))
            .child(command_icon(command).with_size(px(16.)))
            .when(!icon_only, |d| d.child(label))
    }

    pub(super) fn breadcrumbs(&self, cx: &Cx) -> impl IntoElement + use<> {
        let trail = self.tree.trail(self.group);
        let show_types = self.group.is_none()
            && self.filter.scope.alias.is_none()
            && self.search_error.is_none();
        let theme = cx.theme();
        h_flex()
            .w_full()
            .h(px(self.layout.scope))
            .flex_none()
            .px(px(if self.layout.small { 8. } else { 12. }))
            .gap(px(4.))
            .text_size(px(12.))
            .text_color(theme.muted_foreground)
            .when(show_types, |d| d.child(self.type_filters(cx)))
            .when(!show_types, |d| {
                d.child(self.button(tr::all_history(), Command::Open(None), cx))
            })
            .when(trail[0].is_some_and(|g| g.parent_id.is_some()), |el| {
                el.child(self.button("…", Command::Groups, cx))
            })
            .children(trail.into_iter().flatten().map(|g| {
                let id = g.id;
                div()
                    .id(("crumb", id as u64))
                    .min_w_0()
                    .max_w(px(116.))
                    .truncate()
                    .px(px(4.))
                    .cursor_pointer()
                    .text_color(if Some(id) == self.group {
                        theme.primary
                    } else {
                        theme.muted_foreground
                    })
                    .on_click(
                        cx.listener(move |this, _, window, cx| this.switch(Some(id), window, cx)),
                    )
                    .child(format!("›  {}", g.name))
            }))
            .child(
                div()
                    .flex_1()
                    .h_full()
                    .window_control_area(WindowControlArea::Drag),
            )
            .when(
                !self.layout.small && (self.total > 0 || self.pending.contains(&0)),
                |el| el.child(self.button(tr::special(), Command::Special, cx)),
            )
            .when(
                !self.layout.small && self.total == 0 && !self.pending.contains(&0),
                |el| el.child(self.button(tr::new_group(), Command::New, cx)),
            )
            .child(self.button(
                if self.preview_open {
                    tr::hide_preview()
                } else {
                    tr::preview()
                },
                Command::Preview,
                cx,
            ))
            .child(self.button(tr::actions_menu(), Command::Menu, cx))
    }

    fn menu_content(&self, menu: &Menu, cx: &Cx) -> AnyElement {
        let title = match menu.kind {
            MenuKind::Pins => tr::pin_filter(),
            MenuKind::Browse => tr::switch_group(),
            MenuKind::MoveItems => tr::move_selection(),
            MenuKind::MoveGroup => tr::choose_parent(),
            MenuKind::Actions => tr::actions(),
            MenuKind::Special => tr::special(),
        };
        let theme = cx.theme();
        let list = uniform_list(
            "choices",
            menu.choices.len(),
            cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                let Some(Panel::Menu(menu)) = &this.panel else {
                    return Vec::new();
                };
                let theme = cx.theme();
                range
                    .filter_map(|i| {
                        let choice = menu.choices.get(i)?;
                        let prefix = if choice.depth > 8 {
                            format!("{} ›  ", choice.depth)
                        } else {
                            String::new()
                        };
                        Some(
                            list_entry(("choice", i), 36., i == menu.cursor, cx)
                                .pl(px(12. + 12. * choice.depth.min(8) as f32))
                                .pr(px(20.))
                                .when(i == menu.cursor, |el| el.text_color(theme.primary))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.submit(Some(i), window, cx)
                                }))
                                .when(menu.kind != MenuKind::Special, |d| {
                                    d.child(
                                        command_icon(choice.command).with_size(px(16.)).text_color(
                                            if i == menu.cursor {
                                                theme.primary
                                            } else {
                                                theme.muted_foreground
                                            },
                                        ),
                                    )
                                })
                                .child(
                                    super::truncated_label()
                                        .child(format!("{prefix}{}", choice.label.text())),
                                )
                                .child(
                                    div()
                                        .flex_none()
                                        .text_size(px(11.))
                                        .text_color(theme.muted_foreground)
                                        .font(crate::design::mono())
                                        .child(choice.key.clone()),
                                ),
                        )
                    })
                    .collect()
            }),
        )
        .track_scroll(&menu.scroll)
        .w_full()
        .h(px((menu
            .choices
            .len()
            .min(if self.layout.small { 5 } else { 9 })
            * 36) as f32));
        v_flex()
            .gap(px(4.))
            .child(
                h_flex()
                    .justify_between()
                    .window_control_area(WindowControlArea::Drag)
                    .gap(px(8.))
                    .px(px(12.))
                    .py(px(8.))
                    .mb(px(4.))
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .text_size(px(15.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(title),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(theme.muted_foreground)
                            .min_w_0()
                            .truncate()
                            .child(tr::menu_keys(menu.cursor + 1, menu.choices.len())),
                    ),
            )
            .child(
                div()
                    .relative()
                    .child(list)
                    .child(Scrollbar::vertical(&menu.scroll)),
            )
            .into_any_element()
    }

    fn form_content(&self, field: Field, initial: &str, cx: &Cx) -> AnyElement {
        let theme = cx.theme();
        let deleting = field.deleting();
        let hint = match field {
            Field::Delete(_) => tr::delete_hint(initial),
            Field::Remove(_) => tr::remove_hint().into(),
            Field::New(_) | Field::Rename(_) => tr::duplicate_names().into(),
            Field::Alias(_) => tr::alias_help().into(),
            Field::Hotkey(_) => tr::hotkey_help().into(),
        };
        v_flex()
            .gap(px(12.))
            .p(px(8.))
            .child(
                div()
                    .w_full()
                    .window_control_area(WindowControlArea::Drag)
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(field.title()),
            )
            .when(!deleting, |el| {
                el.child(Input::new(&self.editor).cleanable(true))
            })
            .child(
                div()
                    .text_color(theme.muted_foreground)
                    .text_size(px(12.))
                    .child(hint),
            )
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        action_button(tr::cancel(), ButtonStyle::Normal, cx)
                            .on_click(cx.listener(|this, _, w, cx| this.close_panel(w, cx))),
                    )
                    .child(
                        action_button(
                            if deleting { tr::delete() } else { tr::save() },
                            if deleting {
                                ButtonStyle::Danger
                            } else {
                                ButtonStyle::Primary
                            },
                            cx,
                        )
                        .on_click(cx.listener(|this, _, w, cx| this.submit(None, w, cx))),
                    ),
            )
            .into_any_element()
    }

    pub(super) fn overlay(&self, panel: &Panel, cx: &Cx) -> AnyElement {
        let content = match panel {
            Panel::Menu(menu) => self.menu_content(menu, cx),
            Panel::Form(field, initial) => self.form_content(*field, initial, cx),
        };
        self.modal_view(div().w(px(424.)).p(px(8.)).child(content), false, cx)
    }

    pub(super) fn dismiss_queue(&mut self, window: &mut Window, cx: &mut Cx) {
        self.queue_panel = false;
        self.focus(window, cx);
    }

    pub(super) fn modal_view(&self, card: Div, queue: bool, cx: &Cx) -> AnyElement {
        let theme = cx.theme();
        let (id, shade) = if queue {
            ("queue-panel", 0.22)
        } else {
            ("command-menu", 0.24)
        };
        let body = card
            .max_w_full()
            .max_h_full()
            .rounded(px(12.))
            .shadow_lg()
            .bg(theme.popover)
            .border_1()
            .border_color(theme.border)
            .text_size(px(13.))
            .on_mouse_down_out(cx.listener(move |this, event, window, cx| {
                if super::resize::in_grip(event, window) {
                    return;
                }
                if queue {
                    this.dismiss_queue(window, cx);
                } else {
                    this.close_panel(window, cx);
                }
            }));
        h_flex()
            .absolute()
            .inset_0()
            .occlude()
            .track_focus(&self.modal)
            .justify_center()
            .when(queue, |d| d.p(px(16.)))
            .bg(black().opacity(shade))
            .child(body)
            .with_animation(id, crate::design::transition(), |d, progress| {
                d.opacity(0.65 + 0.35 * progress)
            })
            .into_any_element()
    }
}
