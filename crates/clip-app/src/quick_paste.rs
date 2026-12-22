mod actions;
mod extras;
mod panel;
mod private;
mod settings;
#[cfg(test)]
mod window_test;

use std::{
    collections::{HashSet, VecDeque},
    sync::Arc,
};

use async_channel::Sender;
use clip_core::{model::FormatKind, query::Term};
use clip_store::{Group, HistoryRow, Sticky};
use clip_win32::PasteMode;
use gpui_kit::{
    component::{
        ActiveTheme, Icon, IconName, Sizable,
        input::{Input, InputEvent, InputState},
        scroll::{Scrollbar, ScrollbarMode},
    },
    prelude::FluentBuilder as _,
    *,
};
use jiff::Timestamp;

use crate::{
    Message,
    history::{Edit, Filter, PAGE, Page, Paste, Read, Search},
};

use actions::{Command, Selection, Tree, shortcut};
use panel::{Field, MenuKind, Panel};

pub struct QuickPasteWindow {
    input: Entity<InputState>,
    ui: Sender<Message>,
    search: Search,
    filter: Arc<Filter>,
    tree: Tree,
    group: Option<i64>,
    previous: Option<i64>,
    selection: Selection,
    panel: Option<Panel>,
    editor: Entity<InputState>,
    private: private::Private,
    settings: settings::Preferences,
    pub(crate) queue: clip_core::queue::PasteQueue,
    queue_cursor: usize,
    queue_panel: bool,
    queue_scroll: UniformListScrollHandle,
    pending_enqueue: bool,
    active: bool,
    preview_open: bool,
    hover_task: Option<(i64, Task<()>)>,
    preview_ticket: u64,
    inspecting: Option<(i64, bool)>,
    preview: Option<Box<crate::preview::Preview>>,
    original: bool,
    drag_source: Option<(i64, Point<Pixels>)>,
    notice: Option<String>,
    version: u64,
    pages: VecDeque<Page>,
    pending: HashSet<usize>,
    pending_choice: Option<(usize, Paste)>,
    total: usize,
    selected: usize,
    scroll: UniformListScrollHandle,
    paused: bool,
    error: Option<String>,
    _subscriptions: Vec<Subscription>,
}

impl QuickPasteWindow {
    pub fn new(
        search: Search,
        groups: Vec<Group>,
        ui: Sender<Message>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("搜索剪贴板历史"));
        let editor = cx.new(|cx| InputState::new(window, cx));
        let change = cx.subscribe_in(&input, window, |this, _, event, _, cx| {
            if matches!(event, InputEvent::Change) {
                this.reload(cx);
            }
        });
        let appearance = cx.observe_window_appearance(window, |this, window, cx| {
            crate::config::sync_appearance(window, cx);
            this.inspecting = None;
            cx.notify();
        });
        let activation = cx.observe_window_activation(window, |this, window, cx| {
            if !window.is_window_active() {
                this.close_private(window, cx);
                let _ = this.ui.try_send(Message::Blur);
            }
        });
        let close = ui.clone();
        window.on_window_should_close(cx, move |_, _| {
            let _ = close.try_send(Message::Escape);
            false
        });
        // Intercept before Input's own movement/confirm actions, only in this window.
        let id = window.window_handle().window_id();
        let listener = cx.listener(Self::on_key);
        let keys = cx.intercept_keystrokes(move |event, window, cx| {
            if window.window_handle().window_id() == id {
                listener(event, window, cx);
            }
        });
        let mut this = Self {
            input,
            ui,
            search,
            filter: Arc::default(),
            tree: Tree::new(groups),
            group: None,
            previous: None,
            selection: Selection::default(),
            panel: None,
            editor,
            private: private::Private::default(),
            settings: settings::Preferences::default(),
            queue: Default::default(),
            queue_cursor: 0,
            queue_panel: false,
            queue_scroll: UniformListScrollHandle::new(),
            pending_enqueue: false,
            active: false,
            preview_open: false,
            hover_task: None,
            preview_ticket: 0,
            inspecting: None,
            preview: None,
            original: false,
            drag_source: None,
            notice: None,
            version: 0,
            pages: VecDeque::new(),
            pending: HashSet::new(),
            pending_choice: None,
            total: 0,
            selected: 0,
            scroll: UniformListScrollHandle::new(),
            paused: false,
            error: None,
            _subscriptions: vec![change, activation, appearance, keys],
        };
        this.reload(cx);
        this
    }

    pub fn focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.active = true;
        self.input.update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
    }

    pub fn reset(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.private.open {
            self.close_private(window, cx);
        }
        self.settings.close();
        self.active = false;
        self.queue_panel = false;
        self.pending_enqueue = false;
        self.drag_source = None;
        self.hover_task = None;
        self.original = false;
        self.clear_preview(window, cx);
        window.blur(cx);
        self.selection.clear(0);
        self.panel = None;
        self.error = None;
        self.pending_choice = None;
        if !self.input.read(cx).value().is_empty() {
            self.input
                .update(cx, |input, cx| input.set_value("", window, cx));
            self.reload(cx);
        } else {
            self.selected = 0;
            self.scroll.scroll_to_item_strict(0, ScrollStrategy::Top);
            cx.notify();
        }
    }

    pub fn status(&mut self, text: String, cx: &mut Context<Self>) {
        self.error = None;
        self.notice = Some(text);
        cx.notify();
    }

    pub fn groups(&mut self, groups: Vec<Group>, enter: Option<i64>, cx: &mut Context<Self>) {
        let parent = self.tree.get(self.group).and_then(|g| g.parent_id);
        self.tree = Tree::new(groups);
        if self.group.is_some() && self.tree.get(self.group).is_none() {
            self.group = parent.filter(|id| self.tree.get(Some(*id)).is_some());
        }
        if self.tree.get(self.previous).is_none() {
            self.previous = None;
        }
        if let Some(group) = enter {
            self.previous = self.group;
            self.group = Some(group);
        }
        self.reload(cx);
    }

    pub fn pause(&mut self, paused: bool, cx: &mut Context<Self>) {
        self.paused = paused;
        cx.notify();
    }

    pub fn warn(&mut self, error: String, cx: &mut Context<Self>) {
        self.error = Some(error);
        cx.notify();
    }

    pub fn reload(&mut self, cx: &mut Context<Self>) {
        self.hover_task = None;
        self.pending_enqueue = false;
        self.version = self.search.reset();
        self.pages.clear();
        self.pending.clear();
        self.pending_choice = None;
        self.total = 0;
        self.selected = 0;
        self.error = None;
        self.scroll.scroll_to_item_strict(0, ScrollStrategy::Top);
        self.selection.clear(0);
        if matches!(self.panel, Some(Panel::Menu(_))) {
            self.panel = None;
        }
        match Filter::parse(&self.input.read(cx).value(), self.group) {
            Ok(filter) => {
                self.filter = Arc::new(filter);
                self.request(0);
            }
            Err(error) => self.error = Some(error.to_string()),
        }
        cx.notify();
    }

    fn request(&mut self, offset: usize) {
        if !self.pages.iter().any(|p| p.offset == offset)
            && self.pending.insert(offset)
            && !self
                .search
                .request(self.version, &self.filter, Read::Page(offset))
        {
            self.pending.remove(&offset);
            self.error = Some("历史查询线程已退出".into());
        }
    }

    pub fn receive(
        &mut self,
        version: u64,
        result: clip_store::Result<Page>,
        cx: &mut Context<Self>,
    ) {
        if self.version != version {
            return;
        }
        match result {
            Ok(page) => {
                self.pending.remove(&page.offset);
                if let Some(total) = page.total {
                    self.total = total;
                }
                // GPUI measures row zero, so retain the first page alongside recent ranges.
                if self.pages.len() >= 5 {
                    self.pages.remove(1);
                }
                self.pages.push_back(page);
                if !self.selection.waiting
                    && let Some((index, paste)) = self.pending_choice.take()
                {
                    self.choose(index, paste);
                }
            }
            Err(error) => {
                self.pending.clear();
                self.pending_choice = None;
                self.total = 0;
                self.error = Some(error.to_string());
            }
        }
        cx.notify();
    }

    fn get(&self, index: usize) -> Option<&HistoryRow> {
        let offset = index / PAGE * PAGE;
        self.pages
            .iter()
            .find(|p| p.offset == offset)?
            .rows
            .get(index - offset)
    }

    fn ids(&self) -> Vec<i64> {
        if self.selection.ids.is_empty() {
            self.get(self.selected)
                .map(|row| vec![row.id])
                .unwrap_or_default()
        } else {
            self.selection.ids.clone()
        }
    }

    fn choose(&mut self, index: usize, paste: Paste) {
        if self.selection.waiting {
            self.pending_choice = Some((index, paste));
            return;
        }
        let ids = if !self.selection.ids.is_empty() {
            self.selection.ids.clone()
        } else if let Some(item) = self.get(index) {
            vec![item.id]
        } else {
            if index < self.total || self.pending.contains(&0) {
                self.pending_choice = Some((index, paste));
                self.request(index / PAGE * PAGE);
            }
            return;
        };
        let _ = self.ui.try_send(Message::Choose(ids, paste));
    }

    fn extend(&mut self, index: usize, cx: &mut Context<Self>) {
        self.selected = index;
        let ticket = self.selection.range();
        if !self.search.request(
            self.version,
            &self.filter,
            Read::Range {
                ticket,
                from: self.selection.anchor,
                to: index,
            },
        ) {
            self.selection.waiting = false;
            self.warn("历史查询线程已退出".into(), cx);
        }
        cx.notify();
    }

    pub fn range(
        &mut self,
        version: u64,
        ticket: u64,
        ids: clip_store::Result<Vec<i64>>,
        cx: &mut Context<Self>,
    ) {
        if self.version != version || !self.selection.waiting || self.selection.ticket != ticket {
            return;
        }
        self.selection.waiting = false;
        match ids {
            Ok(ids) if ids.len() == self.selection.anchor.abs_diff(self.selected) + 1 => {
                self.selection.ids = ids;
                if std::mem::take(&mut self.pending_enqueue) {
                    let _ = self.ui.try_send(Message::Enqueue(self.ids()));
                }
                if let Some((index, paste)) = self.pending_choice.take() {
                    self.choose(index, paste);
                }
            }
            Err(e) => {
                self.pending_choice = None;
                self.warn(e.to_string(), cx);
            }
            _ => {
                self.reload(cx);
                self.warn("历史已变化，请重新选择".into(), cx);
            }
        }
        cx.notify();
    }

    fn click(&mut self, index: usize, id: i64, m: Modifiers, cx: &mut Context<Self>) {
        self.pending_choice = None;
        self.pending_enqueue = false;
        self.selected = index;
        if m.shift {
            self.extend(index, cx);
        } else if m.control {
            self.selection.toggle(index, id);
        } else {
            self.selection.clear(index);
            self.choose(index, Paste::new(PasteMode::Original));
        }
        cx.notify();
    }

    fn switch(&mut self, group: Option<i64>, window: &mut Window, cx: &mut Context<Self>) {
        if group != self.group {
            self.previous = self.group;
            self.group = group;
        }
        self.input
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.reload(cx);
        self.focus(window, cx);
    }

    fn execute(&mut self, command: Command, window: &mut Window, cx: &mut Context<Self>) {
        use Command::*;
        self.hover_task = None;
        self.pending_enqueue = false;
        self.pending_choice = None;
        let row = self.get(self.selected);
        let id = row.map(|r| r.id);
        let edit = match command {
            Escape => {
                let _ = self.ui.try_send(Message::Escape);
                return;
            }
            Move(step, extend) => {
                let index = self
                    .selected
                    .saturating_add_signed(step)
                    .min(self.total.saturating_sub(1));
                if extend && self.total > 0 {
                    self.extend(index, cx);
                } else {
                    self.selection.clear(index);
                    self.selected = index;
                }
                self.scroll.scroll_to_item(index, ScrollStrategy::Nearest);
                cx.notify();
                return;
            }
            Select => {
                if let Some(id) = id {
                    self.selection.toggle(self.selected, id);
                    cx.notify();
                }
                return;
            }
            Choose(index, paste) => {
                if let Some(i) = index {
                    self.selection.clear(i);
                }
                self.choose(index.unwrap_or(self.selected), paste);
                return;
            }
            Groups => return self.menu(MenuKind::Browse, window, cx),
            Menu => return self.menu(MenuKind::Actions, window, cx),
            Special => return self.menu(MenuKind::Special, window, cx),
            MoveItems if id.is_some() && !self.selection.waiting => {
                return self.menu(MenuKind::MoveItems, window, cx);
            }
            MoveGroup if self.group.is_some() => return self.menu(MenuKind::MoveGroup, window, cx),
            Open(group) => return self.switch(group, window, cx),
            Parent => {
                return self.switch(
                    self.tree.get(self.group).and_then(|g| g.parent_id),
                    window,
                    cx,
                );
            }
            Previous => return self.switch(self.previous, window, cx),
            Jump(i) => {
                if let Some((group, _)) = self.tree.rows.get(i) {
                    self.switch(Some(group.id), window, cx);
                }
                return;
            }
            AliasSearch => {
                self.input
                    .update(cx, |input, cx| input.set_value("/q ", window, cx));
                self.reload(cx);
                self.focus(window, cx);
                return;
            }
            Preview => {
                let _ = self.ui.try_send(Message::Preview(!self.preview_open));
                return;
            }
            Zoom | PinImage | Ocr | CopyOcr => {
                let Some(row) = row.filter(|r| r.kind == FormatKind::Image) else {
                    return self.warn("请先选择图片条目".into(), cx);
                };
                let message = match command {
                    PinImage => Message::Pin(row.id),
                    Ocr => Message::Ocr(row.id),
                    CopyOcr => Message::CopyOcr(row.id),
                    _ => {
                        if !self.preview_open {
                            let _ = self.ui.try_send(Message::Preview(true));
                        }
                        Message::ToggleZoom
                    }
                };
                let _ = self.ui.try_send(message);
                return;
            }
            QueueAdd => {
                if self.selection.waiting {
                    self.pending_enqueue = true;
                } else if id.is_some() || !self.selection.ids.is_empty() {
                    let _ = self.ui.try_send(Message::Enqueue(self.ids()));
                } else {
                    self.warn("请先选择要加入队列的条目".into(), cx);
                }
                return;
            }
            QueuePanel => {
                self.queue_panel = true;
                cx.notify();
                return;
            }
            Settings => return self.open_settings(window, cx),
            Vault => return self.open_private(window, cx),
            Import => {
                let _ = self.ui.try_send(Message::Import);
                return;
            }
            New => return self.prompt(Field::New(self.group), String::new(), window, cx),
            Rename | Delete => {
                if let Some(g) = self.tree.get(self.group) {
                    let field = if command == Rename {
                        Field::Rename(g.id)
                    } else {
                        Field::Delete(g.id)
                    };
                    return self.prompt(field, g.name.clone(), window, cx);
                }
                return self.warn("请先进入要管理的分组".into(), cx);
            }
            Alias | Hotkey => {
                if let Some(row) = row {
                    let (field, value) = if command == Alias {
                        (Field::Alias(row.id), row.quick_paste_key.clone())
                    } else {
                        (Field::Hotkey(row.id), row.custom_hotkey.clone())
                    };
                    self.prompt(field, value.unwrap_or_default(), window, cx);
                }
                return;
            }
            Keep if let Some(row) = row => Edit::Keep(row.id, !row.dont_auto_delete),
            Pin if let Some(row) = row => {
                Edit::Pin(row.id, if row.sticky { Sticky::Off } else { Sticky::Top })
            }
            ShiftPin(action) if let Some(id) = id => Edit::Pin(id, action),
            _ => return self.warn("请先选择相应的分组或条目".into(), cx),
        };
        let _ = self.ui.try_send(Message::Edit(edit));
    }

    fn on_key(&mut self, event: &KeystrokeEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = &event.keystroke;
        if self.settings.focus.is_some() {
            self.settings_key(key, window, cx);
            return;
        }
        if self.private.open {
            self.private_key(key, window, cx);
            return;
        }
        if self.queue_panel {
            self.queue_key(key, window, cx);
            return;
        }
        if self.panel.is_some() {
            self.panel_key(key, window, cx);
            return;
        }
        let Some(command) = shortcut(&key.key, key.modifiers) else {
            return;
        };
        if self.input.read(cx).is_composing() {
            return;
        }
        cx.stop_propagation();
        window.prevent_default();
        self.execute(command, window, cx);
    }
    fn row(&self, index: usize, now: i64, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let base = div().w_full().h(px(40.)).pl(px(8.)).pr(px(12.)).py(px(1.));
        let Some(row) = self.get(index) else {
            return base
                .child(div().h(px(38.)).rounded_md().bg(theme.muted.opacity(0.35)))
                .into_any_element();
        };
        let order = self.selection.ids.iter().position(|id| *id == row.id);
        let selected = order.is_some() || self.selected == index && self.selection.ids.is_empty();
        let (icon, color) = match row.kind {
            FormatKind::Text => (IconName::FileText, theme.blue),
            FormatKind::Html => (IconName::Globe, theme.cyan),
            FormatKind::Rtf => (IconName::CaseSensitive, theme.magenta),
            FormatKind::Files => (IconName::Folder, theme.warning),
            FormatKind::Image => (IconName::GalleryVerticalEnd, theme.green),
            FormatKind::Custom => (IconName::Frame, theme.muted_foreground),
        };
        let id = row.id;
        let mut text = StyledText::new(row.preview.clone());
        if let Some(term) = self.filter.query.terms.iter().find_map(|t| match t {
            Term::Text(t) => Some(t),
            _ => None,
        }) {
            let lower = row.preview.to_ascii_lowercase();
            let style = HighlightStyle {
                color: Some(theme.blue),
                font_weight: Some(FontWeight::SEMIBOLD),
                ..Default::default()
            };
            text = text.with_highlights(
                lower
                    .match_indices(&term.to_ascii_lowercase())
                    .map(|(i, s)| (i..i + s.len(), style)),
            );
        }
        let line = div()
            .id(("clip", id as u64))
            .flex()
            .h_full()
            .w_full()
            .items_center()
            .rounded(px(7.))
            .px(px(10.))
            .gap(px(10.))
            .cursor_pointer()
            .when(selected, |el| el.bg(theme.list_active))
            .when(!selected, |el| el.hover(|s| s.bg(theme.list_hover)))
            .when(self.preview_open, |el| {
                el.on_mouse_move(cx.listener(move |this, event: &MouseMoveEvent, _, cx| {
                    if !event.dragging() && !event.modifiers.control && !event.modifiers.shift {
                        this.hover_row(index, id, cx);
                    }
                }))
                .on_hover(cx.listener(move |this, inside: &bool, _, _| {
                    if !*inside
                        && this
                            .hover_task
                            .as_ref()
                            .is_some_and(|(current, _)| *current == id)
                    {
                        this.hover_task = None;
                    }
                }))
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, _, _| {
                    this.hover_task = None;
                    this.drag_source = Some((id, event.position));
                }),
            )
            .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                if this.drag_source.take().is_some_and(|(from, _)| from == id) {
                    this.click(index, id, event.modifiers(), cx);
                }
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, _, window, cx| {
                    this.hover_task = None;
                    if !this.selection.ids.contains(&id) {
                        this.selection.clear(index);
                    }
                    this.selected = index;
                    this.menu(MenuKind::Actions, window, cx);
                }),
            )
            .child(
                div()
                    .flex_none()
                    .size(px(26.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(6.))
                    .bg(color.opacity(0.12))
                    .when_some(order, |el, n| {
                        el.text_color(theme.blue)
                            .text_size(px(12.))
                            .child((n + 1).to_string())
                    })
                    .when(order.is_none(), |el| {
                        el.child(Icon::new(icon).with_size(px(16.)).text_color(color))
                    }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(14.))
                    .child(text),
            )
            .when_some(row.quick_paste_key.clone(), |el, key| {
                el.child(
                    div()
                        .max_w(px(80.))
                        .truncate()
                        .text_size(px(12.))
                        .text_color(theme.blue)
                        .child(format!("/{key}")),
                )
            })
            .when_some(
                row.custom_hotkey.as_ref().filter(|key| key.contains('+')),
                |el, key| {
                    el.child(
                        div()
                            .max_w(px(112.))
                            .truncate()
                            .text_color(theme.muted_foreground)
                            .text_size(px(12.))
                            .child(key.clone()),
                    )
                },
            )
            .when(row.dont_auto_delete, |el| {
                el.child(
                    div()
                        .text_size(px(12.))
                        .text_color(theme.green)
                        .child("保留"),
                )
            })
            .when(row.sticky, |el| {
                el.child(
                    Icon::new(IconName::StarFill)
                        .with_size(px(13.))
                        .text_color(theme.warning),
                )
            })
            .when_some(row.source_app.as_deref(), |el, app| {
                el.child(
                    div()
                        .max_w(px(105.))
                        .truncate()
                        .rounded(px(4.))
                        .px(px(6.))
                        .py(px(2.))
                        .bg(theme.foreground.opacity(0.06))
                        .text_color(theme.muted_foreground)
                        .text_size(px(12.))
                        .child(app_name(app).to_owned()),
                )
            })
            .child(
                div()
                    .flex_none()
                    .w(px(58.))
                    .text_right()
                    .text_size(px(12.))
                    .text_color(theme.muted_foreground)
                    .child(relative_time(now, row.last_used_at_ms)),
            )
            .child(
                div()
                    .flex_none()
                    .w(px(32.))
                    .text_right()
                    .text_size(px(11.))
                    .text_color(if selected {
                        theme.blue
                    } else {
                        theme.muted_foreground
                    })
                    .child(if index < 9 {
                        format!("Ctrl {}", index + 1)
                    } else {
                        String::new()
                    }),
            );
        base.child(line).into_any_element()
    }

    fn list(&self, cx: &Context<Self>) -> AnyElement {
        if self.total == 0 {
            let theme = cx.theme();
            let (title, hint) = if let Some(error) = &self.error {
                ("无法显示结果", error.as_str())
            } else if self.pending.contains(&0) {
                ("正在检索…", "")
            } else if self.filter.scope.alias.is_some() {
                ("未找到此快捷别名", "输入 /q 和完整别名，或按 F4 设置别名")
            } else if self.filter.query.terms.is_empty() {
                (
                    "还没有剪贴板记录",
                    "复制文本、图片或文件后，会在这里看到历史记录",
                )
            } else {
                (
                    "未找到匹配记录",
                    "试试更短的关键词，或使用 type:img、app:code、pin:true",
                )
            };
            return div()
                .flex_1()
                .flex()
                .flex_col()
                .justify_center()
                .items_center()
                .gap(px(9.))
                .child(
                    Icon::new(IconName::Copy)
                        .with_size(px(28.))
                        .text_color(theme.blue),
                )
                .child(div().font_weight(FontWeight::MEDIUM).child(title))
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(theme.muted_foreground)
                        .child(hint.to_owned()),
                )
                .into_any_element();
        }
        let list = uniform_list(
            "history",
            self.total,
            cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                if !range.is_empty() {
                    this.request(range.start / PAGE * PAGE);
                    let end = (range.end + 16).min(this.total).saturating_sub(1);
                    this.request(end / PAGE * PAGE);
                }
                let now = Timestamp::now().as_millisecond();
                range.map(|i| this.row(i, now, cx)).collect()
            }),
        )
        .track_scroll(&self.scroll)
        .flex_1()
        .min_h_0()
        .w_full();
        div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .min_h_0()
            .child(list)
            .child(Scrollbar::vertical(&self.scroll).mode(ScrollbarMode::Always))
            .into_any_element()
    }
}

impl Render for QuickPasteWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_preview(window, cx);
        let theme = cx.theme();
        let focused = self.input.read(cx).focus_handle(cx).is_focused(window);
        let header = div()
            .flex()
            .items_center()
            .flex_none()
            .h(px(49.))
            .px(px(14.))
            .gap(px(10.))
            .border_b_1()
            .border_color(if focused { theme.ring } else { theme.border })
            .child(
                Icon::new(IconName::Search)
                    .with_size(px(19.))
                    .text_color(if focused {
                        theme.ring
                    } else {
                        theme.muted_foreground
                    }),
            )
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .child(Input::new(&self.input).appearance(false).cleanable(true)),
            )
            .child(
                div()
                    .window_control_area(WindowControlArea::Drag)
                    .text_size(px(12.))
                    .text_color(theme.muted_foreground)
                    .child(format!("{} 条", self.total)),
            )
            .child(
                div()
                    .id("settings-button")
                    .flex_none()
                    .size(px(30.))
                    .rounded_md()
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .text_color(theme.muted_foreground)
                    .hover(|s| s.bg(theme.list_hover).text_color(theme.foreground))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.execute(Command::Settings, window, cx)
                    }))
                    .child(Icon::new(IconName::Settings).with_size(px(17.))),
            );
        let status = if self.paused {
            "监听已暂停".to_owned()
        } else if self.selection.waiting {
            "正在选择…".to_owned()
        } else if !self.selection.ids.is_empty() {
            format!("已选 {} 条", self.selection.ids.len())
        } else {
            if self.queue.entries().is_empty() {
                "DittoRS".into()
            } else {
                format!("队列 {} 条", self.queue.entries().len())
            }
        };
        let footer = div()
            .window_control_area(WindowControlArea::Drag)
            .flex()
            .items_center()
            .flex_none()
            .h(px(38.))
            .px(px(16.))
            .gap(px(14.))
            .border_t_1()
            .border_color(theme.border)
            .bg(theme.muted.opacity(0.5))
            .text_color(theme.muted_foreground)
            .text_size(px(11.))
            .child(
                div()
                    .flex_1()
                    .flex()
                    .gap(px(6.))
                    .items_center()
                    .min_w_0()
                    .child(div().size(px(6.)).rounded_full().bg(if self.paused {
                        theme.warning
                    } else {
                        theme.green
                    }))
                    .child(div().truncate().child(status)),
            )
            .children(
                [
                    ("↑ ↓", "选择"),
                    ("↵", "粘贴"),
                    ("Shift ↵", "纯文本"),
                    ("Ctrl ↵", "仅复制"),
                    ("Esc", "关闭"),
                ]
                .into_iter()
                .map(|(key, label)| {
                    div()
                        .flex()
                        .items_center()
                        .gap(px(5.))
                        .child(
                            div()
                                .border_1()
                                .border_color(theme.border)
                                .bg(theme.background)
                                .px(px(4.))
                                .rounded(px(4.))
                                .text_color(theme.foreground)
                                .child(key),
                        )
                        .child(label)
                }),
            );
        div()
            .flex()
            .flex_col()
            .size_full()
            .overflow_hidden()
            .bg(theme.background)
            .text_color(theme.foreground)
            .rounded(px(10.))
            .border_1()
            .border_color(theme.border)
            .relative()
            .gap(px(3.))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, _| {
                if !this.private.open && this.settings.focus.is_none() {
                    let _ = this.ui.try_send(Message::DropFiles(paths.paths().to_vec()));
                }
            }))
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, _| {
                if let Some((id, from)) = this.drag_source
                    && event.dragging()
                    && ((event.position.x - from.x).abs() > px(6.)
                        || (event.position.y - from.y).abs() > px(6.))
                {
                    this.drag_source = None;
                    let _ = this.ui.try_send(Message::Drag(id));
                }
            }))
            .child(header)
            .child(self.breadcrumbs(cx))
            .when_some(self.error.as_ref().or(self.notice.as_ref()), |el, text| {
                el.child(
                    div()
                        .id("notice")
                        .w_full()
                        .px(px(15.))
                        .py(px(3.))
                        .text_size(px(12.))
                        .bg(theme.muted.opacity(0.7))
                        .text_color(if self.error.is_some() {
                            theme.red
                        } else {
                            theme.blue
                        })
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.error = None;
                            this.notice = None;
                            cx.notify();
                        }))
                        .child(text.clone()),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .child(self.list(cx)),
                    )
                    .when(self.preview_open, |d| d.child(self.sidebar(window, cx))),
            )
            .child(footer)
            .when(self.queue_panel, |el| el.child(self.queue_view(cx)))
            .when_some(self.panel.as_ref(), |el, p| el.child(self.overlay(p, cx)))
            .when(self.settings.focus.is_some(), |el| {
                el.child(self.settings_panel(cx))
            })
            .when(self.private.open, |el| el.child(self.private_panel(cx)))
    }
}

fn app_name(app: &str) -> &str {
    let Some((stem, ext)) = app.rsplit_once('.') else {
        return app;
    };
    if ext.eq_ignore_ascii_case("exe") {
        stem
    } else {
        app
    }
}

fn relative_time(now: i64, at: i64) -> String {
    let seconds = now.saturating_sub(at) / 1000;
    match seconds {
        ..60 => "刚刚".into(),
        60..3600 => format!("{} 分前", seconds / 60),
        3600..86400 => format!("{} 小时前", seconds / 3600),
        _ => format!("{} 天前", seconds / 86400),
    }
}

#[cfg(test)]
mod tests {
    use super::relative_time;
    #[test]
    fn relative_age_handles_future_clocks_and_unit_boundaries() {
        assert_eq!(relative_time(0, 12000), "刚刚");
        assert_eq!(relative_time(59999, 0), "刚刚");
        assert_eq!(relative_time(60000, 0), "1 分前");
        assert_eq!(relative_time(3600000, 0), "1 小时前");
        assert_eq!(relative_time(86400000, 0), "1 天前");
    }
}
