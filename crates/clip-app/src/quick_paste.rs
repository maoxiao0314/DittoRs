mod actions;
mod chrome;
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
use clip_core::{
    model::FormatKind,
    query::{Query, Term},
};
use clip_store::{Group, HistoryRow, Sticky};
use clip_win32::PasteMode;
use gpui_kit::{
    component::{
        ActiveTheme, Icon, IconName, Sizable,
        input::{InputEvent, InputState},
        scroll::{Scrollbar, ScrollbarMode},
    },
    prelude::FluentBuilder as _,
    *,
};
use jiff::Timestamp;

use crate::{
    Message, design,
    history::{Edit, Filter, PAGE, Page, Paste, Read, Search},
};

use actions::{Command, Selection, Tree, shortcut};
use panel::{Field, MenuKind, Panel};

enum ButtonStyle {
    Normal,
    Primary,
    Danger,
}

// GPUI permits one hover style per control. Pick colors before installing it.
fn action_button(label: &'static str, style: ButtonStyle, cx: &App) -> Stateful<Div> {
    let t = cx.theme();
    let (bg, fg, hover) = match style {
        ButtonStyle::Normal => (t.muted, t.foreground, t.list_active),
        ButtonStyle::Primary => (t.primary, t.primary_foreground, t.primary_hover),
        ButtonStyle::Danger => (
            t.danger,
            t.danger_foreground,
            t.danger.blend(t.foreground.opacity(0.1)),
        ),
    };
    div()
        .id(label)
        .flex_none()
        .px(px(12.))
        .py(px(4.))
        .rounded(px(design::CORNER))
        .cursor_pointer()
        .bg(bg)
        .text_color(fg)
        .hover(|s| s.bg(hover))
        .child(label)
}

pub struct QuickPasteWindow {
    pub config: clip_win32::Config,
    pub migration: crate::onboarding::Migration,
    modal: FocusHandle,
    refresh_pending: bool,
    toast_timeout: Option<Task<()>>,
    search_error: Option<String>,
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
    preview_failed: bool,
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
        config: clip_win32::Config,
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
            if this.config.theme == clip_win32::ThemeMode::System {
                crate::design::apply(&this.config, window.appearance(), cx);
                this.theme_changed(cx);
            }
        });
        let activation = cx.observe_window_activation(window, |this, window, cx| {
            if !this.active {
                return;
            }
            if !window.is_window_active() {
                this.hover_task = None;
                this.drag_source = None;
                this.close_private(window, cx);
                let _ = this.ui.try_send(Message::Blur);
            } else if this.settings.focus.is_none()
                && this.panel.is_none()
                && !this.queue_panel
                && !this.private.open
            {
                this.focus(window, cx);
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
            preview_open: config.preview,
            config,
            migration: Default::default(),
            modal: cx.focus_handle(),
            refresh_pending: false,
            toast_timeout: None,
            search_error: None,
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
            hover_task: None,
            preview_ticket: 0,
            preview_failed: false,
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
        let modal = self
            .settings
            .focus
            .as_ref()
            .or_else(|| (self.panel.is_some() || self.queue_panel).then_some(&self.modal));
        if let Some(focus) = modal {
            if !focus.contains_focused(window, cx) {
                window.focus(focus, cx);
            }
        } else {
            self.input.update(cx, |input, cx| input.focus(window, cx));
        }
        cx.notify();
    }

    pub fn reset(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.active = false;
        self.close_private(window, cx);
        self.settings.close();
        self.notice = None;
        self.toast_timeout = None;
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
        if !self.input.read(cx).value().is_empty() || self.refresh_pending {
            self.input
                .update(cx, |input, cx| input.set_value("", window, cx));
            self.reload(cx);
        } else {
            self.selected = 0;
            self.scroll.scroll_to_item_strict(0, ScrollStrategy::Top);
            cx.notify();
        }
    }

    pub fn theme_changed(&mut self, cx: &mut Context<Self>) {
        self.inspecting = None;
        cx.notify();
    }

    pub fn empty_history(&self) -> bool {
        self.total == 0
            && self.pending.is_empty()
            && self.search_error.is_none()
            && self.group.is_none()
            && self.filter.scope.alias.is_none()
            && self.filter.query.terms.is_empty()
    }

    pub fn status(&mut self, text: String, cx: &mut Context<Self>) {
        self.error = None;
        self.notice = Some(text);
        self.expire_toast(cx);
    }

    fn expire_toast(&mut self, cx: &mut Context<Self>) {
        let duration = crate::overlay::duration(self.error.is_some());
        let delay = cx.background_executor().timer(duration);
        self.toast_timeout = Some(cx.spawn(async move |view, cx| {
            delay.await;
            let _ = view.update(cx, |v, cx| {
                v.error = None;
                v.notice = None;
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn interacting(&self) -> bool {
        self.panel.is_some()
            || self.queue_panel
            || self.settings.focus.is_some()
            || self.private.open
            || self.selection.waiting
            || !self.selection.ids.is_empty()
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.interacting() {
            self.refresh_pending = true;
        } else {
            self.reload(cx);
        }
    }

    pub fn groups(&mut self, groups: Vec<Group>, enter: Option<i64>, cx: &mut Context<Self>) {
        let current = self.group;
        let parent = self.tree.get(current).and_then(|g| g.parent_id);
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
        if self.group == current {
            self.refresh(cx);
            cx.notify();
        } else {
            self.reload(cx);
        }
    }

    pub fn pause(&mut self, paused: bool, cx: &mut Context<Self>) {
        self.paused = paused;
        cx.notify();
    }

    pub fn warn(&mut self, error: String, cx: &mut Context<Self>) {
        self.notice = None;
        self.error = Some(error);
        self.expire_toast(cx);
    }

    pub fn reload(&mut self, cx: &mut Context<Self>) {
        self.refresh_pending = false;
        self.hover_task = None;
        self.pending_enqueue = false;
        self.version = self.search.reset();
        self.pages.clear();
        self.pending.clear();
        self.pending_choice = None;
        self.total = 0;
        self.selected = 0;
        self.search_error = None;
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
            Err(error) => {
                self.filter = Arc::default();
                self.search_error = Some(match error {
                    clip_core::query::QueryError::UnclosedQuote => {
                        "请补全搜索词右侧的双引号".into()
                    }
                    clip_core::query::QueryError::InvalidValue(key) => {
                        format!("请检查 {key}: 后的筛选值")
                    }
                    clip_core::query::QueryError::Nul => "搜索词包含无法处理的空字符".into(),
                });
            }
        }
        cx.notify();
    }

    fn request(&mut self, offset: usize) {
        if !self.refresh_pending
            && !self.pages.iter().any(|p| p.offset == offset)
            && self.pending.insert(offset)
            && !self
                .search
                .request(self.version, &self.filter, Read::Page(offset))
        {
            self.pending.remove(&offset);
            self.search_error = Some("历史查询线程已退出".into());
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
                cache_page(&mut self.pages, self.selected, page);
                if !self.selection.waiting
                    && let Some((index, paste)) = self.pending_choice.take()
                {
                    self.choose(index, paste);
                }
            }
            Err(clip_store::StoreError::HistoryChanged) => {
                self.pending.clear();
                self.pending_choice = None;
                self.pending_enqueue = false;
                self.refresh(cx);
                if self.refresh_pending {
                    self.status("历史已变化，当前操作结束后刷新".into(), cx);
                } else {
                    self.warn("历史已变化，请重新选择".into(), cx);
                }
            }
            Err(error) => {
                self.pending.clear();
                self.pending_choice = None;
                self.total = 0;
                self.search_error = Some(error.to_string());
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
        let enqueue = std::mem::take(&mut self.pending_enqueue);
        match ids {
            Ok(ids) if ids.len() == self.selection.anchor.abs_diff(self.selected) + 1 => {
                self.selection.ids = ids;
                if enqueue {
                    let _ = self.ui.try_send(Message::Enqueue(self.ids()));
                }
                if let Some((index, paste)) = self.pending_choice.take() {
                    self.choose(index, paste);
                }
            }
            Err(e) if !matches!(e, clip_store::StoreError::HistoryChanged) => {
                self.selection.clear(self.selected);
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
        self.set_query(String::new(), window, cx);
    }

    fn set_query(&mut self, query: String, window: &mut Window, cx: &mut Context<Self>) {
        self.input
            .update(cx, |input, cx| input.set_value(query, window, cx));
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
            Move(step, extend) | PageBy(step, extend) => {
                let step = if matches!(command, PageBy(..)) {
                    let size = self.scroll.0.borrow().last_item_size;
                    step * size
                        .map_or(1, |s| (s.item.height / px(design::ROW)) as isize)
                        .max(1)
                } else {
                    step
                };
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
            AliasSearch => return self.set_query("/q ".into(), window, cx),
            PinnedOnly => {
                let input = self.input.read(cx);
                if self.filter.scope.alias.is_none()
                    && !input.is_composing()
                    && let Ok(query) = Query::toggle_pinned(&input.value())
                {
                    self.set_query(query, window, cx);
                }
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
                window.focus(&self.modal, cx);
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
    fn row(
        &self,
        index: usize,
        now: i64,
        compact: bool,
        term: Option<&str>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let base = div()
            .w_full()
            .h(px(design::ROW))
            .pl(px(8.))
            .pr(px(12.))
            .py(px(2.));
        let Some(row) = self.get(index) else {
            return base
                .child(
                    div()
                        .h_full()
                        .rounded(px(design::CORNER))
                        .bg(theme.muted.opacity(0.35)),
                )
                .into_any_element();
        };
        let order = self.selection.order(index, row.id);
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
        if let Some(term) = term {
            let lower = term
                .bytes()
                .any(|b| b.is_ascii_lowercase())
                .then(|| row.preview.to_ascii_lowercase());
            let preview = lower.as_deref().unwrap_or(&row.preview);
            let style = HighlightStyle {
                color: Some(theme.blue),
                font_weight: Some(FontWeight::SEMIBOLD),
                ..Default::default()
            };
            text = text.with_highlights(
                preview
                    .match_indices(term)
                    .map(|(i, s)| (i..i + s.len(), style)),
            );
        }
        let line = div()
            .id(("clip", id as u64))
            .flex()
            .h_full()
            .w_full()
            .items_center()
            .relative()
            .rounded(px(design::CORNER))
            .pl(px(12.))
            .pr(px(8.))
            .gap(px(8.))
            .cursor_pointer()
            .when(selected, |el| {
                el.bg(theme.list_active).child(
                    div()
                        .absolute()
                        .left(px(0.))
                        .top(px(8.))
                        .bottom(px(8.))
                        .w(px(3.))
                        .rounded_full()
                        .bg(theme.list_active_border),
                )
            })
            .when(!selected && self.selected == index, |d| {
                d.bg(theme.list_hover)
            })
            .when(!selected, |el| el.hover(|s| s.bg(theme.list_hover)))
            .when(self.preview_open, |el| {
                el.on_mouse_move(
                    cx.listener(move |this, event: &MouseMoveEvent, window, cx| {
                        if window.is_window_active()
                            && !event.dragging()
                            && !event.modifiers.control
                            && !event.modifiers.shift
                        {
                            this.hover_row(index, id, cx);
                        }
                    }),
                )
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
                    if this.selection.order(index, id).is_none() {
                        this.selection.clear(index);
                    }
                    this.selected = index;
                    this.menu(MenuKind::Actions, window, cx);
                }),
            )
            .child(
                div()
                    .flex_none()
                    .min_w(px(24.))
                    .h(px(24.))
                    .px(px(4.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(design::SMALL))
                    .bg(if order.is_some() {
                        theme.primary
                    } else {
                        color.opacity(0.10)
                    })
                    .when_some(order, |el, n| {
                        el.text_color(theme.primary_foreground)
                            .font(design::mono())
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
                    .when(row.kind == FormatKind::Files, |d| {
                        d.font(design::mono()).text_size(px(13.))
                    })
                    .child(text),
            )
            .when_some(
                row.quick_paste_key.as_ref().filter(|_| !compact),
                |el, key| {
                    el.child(
                        div()
                            .max_w(px(72.))
                            .font(design::mono())
                            .truncate()
                            .text_size(px(12.))
                            .text_color(theme.blue)
                            .child(format!("/{key}")),
                    )
                },
            )
            .when_some(
                row.custom_hotkey
                    .as_ref()
                    .filter(|key| !compact && key.contains('+')),
                |el, key| {
                    el.child(
                        div()
                            .max_w(px(100.))
                            .font(design::mono())
                            .truncate()
                            .text_color(theme.muted_foreground)
                            .text_size(px(12.))
                            .child(key.clone()),
                    )
                },
            )
            .when(row.dont_auto_delete && !compact, |el| {
                el.child(
                    div()
                        .text_size(px(12.))
                        .text_color(theme.green)
                        .child("保留"),
                )
            })
            .when(row.sticky, |el| {
                el.child(
                    Icon::empty()
                        .data(include_bytes!("../../../assets/icons/pin.svg"))
                        .with_size(px(16.))
                        .text_color(theme.warning),
                )
            })
            .when_some(row.source_app.as_deref(), |el, app| {
                el.child(
                    div()
                        .max_w(px(if compact { 68. } else { 96. }))
                        .truncate()
                        .rounded(px(4.))
                        .px(px(6.))
                        .py(px(2.))
                        .bg(if selected {
                            theme.popover.opacity(0.72)
                        } else {
                            theme.muted
                        })
                        .text_color(theme.muted_foreground)
                        .text_size(px(12.))
                        .child(app_name(app).to_owned()),
                )
            })
            .child(
                div()
                    .flex_none()
                    .w(px(64.))
                    .font(design::mono())
                    .text_right()
                    .text_size(px(12.))
                    .text_color(theme.muted_foreground)
                    .child(relative_time(now, row.last_used_at_ms)),
            )
            .when(!compact, |d| {
                d.child(
                    div()
                        .flex_none()
                        .w(px(44.))
                        .font(design::mono())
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
                )
            });
        base.child(line).into_any_element()
    }

    fn list(&self, cx: &Context<Self>) -> AnyElement {
        if self.total == 0 {
            return self.empty(cx);
        }
        let list = uniform_list(
            "history",
            self.total,
            cx.processor(|this, range: std::ops::Range<usize>, window, cx| {
                // Avoid queuing stale pages during a fast scrollbar drag. Each
                // completion redraws the current viewport and refills the budget.
                if !range.is_empty() {
                    let end = range.end.saturating_add(16).min(this.total);
                    for page in range.start / PAGE..end.div_ceil(PAGE) {
                        if this.pending.len() >= 3 {
                            break;
                        }
                        this.request(page * PAGE);
                    }
                }
                let now = Timestamp::now().as_millisecond();
                let width = window.viewport_size().width;
                let compact = width < px(if this.preview_open { 848. } else { 528. });
                let term = this.filter.query.terms.iter().find_map(|t| match t {
                    Term::Text(t) => Some(t.to_ascii_lowercase()),
                    _ => None,
                });
                range
                    .map(|i| this.row(i, now, compact, term.as_deref(), cx))
                    .collect()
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
        if self.refresh_pending && !self.interacting() {
            self.reload(cx);
        }
        self.sync_preview(window, cx);
        let theme = cx.theme();
        let header = self.header(window, cx);
        let footer = self.footer(window.viewport_size().width, cx);
        div()
            .flex()
            .flex_col()
            .size_full()
            .overflow_hidden()
            .bg(theme.background)
            .text_color(theme.foreground)
            .font(design::ui())
            .text_size(px(14.))
            .rounded(px(12.))
            .border_1()
            .border_color(theme.border)
            .relative()
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, _| {
                if !this.private.open
                    && this.settings.focus.is_none()
                    && this.panel.is_none()
                    && !this.queue_panel
                {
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
            .children(self.filters(cx))
            .child(self.breadcrumbs(cx))
            .children(self.import_progress(cx))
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
                    .when(
                        self.preview_open
                            && self.total > 0
                            && self.settings.focus.is_none()
                            && !self.private.open,
                        |d| d.child(self.sidebar(window, cx)),
                    ),
            )
            .child(footer)
            .when(self.queue_panel, |el| el.child(self.queue_view(cx)))
            .when_some(self.panel.as_ref(), |el, p| el.child(self.overlay(p, cx)))
            .when(self.settings.focus.is_some(), |el| {
                el.child(self.settings_panel(cx))
            })
            .when(self.private.open, |el| el.child(self.private_panel(cx)))
            .when_some(self.error.as_ref().or(self.notice.as_ref()), |d, text| {
                d.child(
                    div()
                        .absolute()
                        .bottom(px(design::FOOTER + 8.))
                        .right(px(12.))
                        .max_w(relative(0.90))
                        .rounded(px(design::CORNER))
                        .shadow_md()
                        .id("popup-toast")
                        .occlude()
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.error = None;
                            this.notice = None;
                            this.toast_timeout = None;
                            cx.notify();
                        }))
                        .child(crate::overlay::toast(text, self.error.is_some(), cx)),
                )
            })
    }
}

fn cache_page(pages: &mut VecDeque<Page>, selected: usize, page: Page) {
    // GPUI measures row zero. The inspector and keyboard actions need the
    // selected row even when the user scrolls away with the mouse wheel.
    if pages.len() >= 5
        && let Some(index) = pages
            .iter()
            .position(|p| p.offset != 0 && p.offset / PAGE != selected / PAGE)
    {
        pages.remove(index);
    }
    pages.push_back(page);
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
    use super::{PAGE, Page, VecDeque, cache_page, relative_time};

    #[test]
    fn scrolling_keeps_the_measurement_page_and_the_active_preview() {
        let mut pages = VecDeque::new();
        for i in 0..12 {
            cache_page(
                &mut pages,
                PAGE + 6,
                Page {
                    offset: i * PAGE,
                    total: None,
                    rows: vec![],
                },
            );
        }
        assert_eq!(
            pages.iter().map(|p| p.offset / PAGE).collect::<Vec<_>>(),
            [0, 1, 9, 10, 11]
        );
    }

    #[test]
    fn relative_age_handles_future_clocks_and_unit_boundaries() {
        assert_eq!(relative_time(0, 12000), "刚刚");
        assert_eq!(relative_time(59999, 0), "刚刚");
        assert_eq!(relative_time(60000, 0), "1 分前");
        assert_eq!(relative_time(3600000, 0), "1 小时前");
        assert_eq!(relative_time(86400000, 0), "1 天前");
    }
}
