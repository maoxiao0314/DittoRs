mod actions;
mod chrome;
mod editor;
mod extras;
mod panel;
mod private;
mod resize;
mod settings;
mod wheel;
#[cfg(test)]
mod window_test;

use std::{
    collections::{HashSet, VecDeque},
    sync::Arc,
};

use async_channel::Sender;
use clip_core::{
    model::FormatKind,
    query::{Query, QueryError, Term},
};
use clip_store::{Group, HistoryRow, Sticky};
use clip_win32::{Density, MiddleClick, NumberKeys, PasteMode, Shortcut};
use gpui_kit::{
    component::{
        ActiveTheme, Icon, IconName, Sizable, Theme,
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
    i18n as t,
};

use actions::{Command, Selection, Tree, shortcut};
use panel::{Field, MenuKind, Panel};

#[derive(Debug, PartialEq)]
enum TextMark {
    Text,
    Url,
    Color,
    Json,
    Sql,
    Code,
    Console,
}

fn text_mark(summary: &str) -> TextMark {
    let text = summary.trim();
    if text.starts_with("https://") || text.starts_with("http://") {
        return TextMark::Url;
    }
    if text.starts_with('{') || text.starts_with("[{") {
        return TextMark::Json;
    }
    if (text.starts_with('#') || text.ends_with(')')) && clip_core::color::parse(text).is_some() {
        return TextMark::Color;
    }
    if matches!(
        text.split_ascii_whitespace().next(),
        Some("cargo" | "git" | "npm" | "pwsh" | "rustup" | "docker" | "pip")
    ) {
        return TextMark::Console;
    }
    match crate::preview::snippet_language(text) {
        Some("sql") => TextMark::Sql,
        Some(_) => TextMark::Code,
        None => TextMark::Text,
    }
}

pub(crate) fn clip_icon(kind: FormatKind, summary: &str, t: &Theme) -> (Icon, Hsla) {
    let svg = |data: &'static [u8]| Icon::empty().data(data);
    match kind {
        FormatKind::Text => match text_mark(summary) {
            TextMark::Text => (
                svg(include_bytes!("../../../assets/icons/text.svg")),
                t.blue,
            ),
            TextMark::Url => (
                svg(include_bytes!("../../../assets/icons/link.svg")),
                t.cyan,
            ),
            TextMark::Json => (
                svg(include_bytes!("../../../assets/icons/braces.svg")),
                t.magenta,
            ),
            TextMark::Code => (
                svg(include_bytes!("../../../assets/icons/code.svg")),
                t.magenta,
            ),
            TextMark::Sql => (
                svg(include_bytes!("../../../assets/icons/database.svg")),
                t.cyan,
            ),
            TextMark::Color => (Icon::new(IconName::Palette), t.blue),
            TextMark::Console => (Icon::new(IconName::SquareTerminal), t.green),
        },
        FormatKind::Html => (Icon::new(IconName::Globe), t.cyan),
        FormatKind::Rtf => (Icon::new(IconName::CaseSensitive), t.magenta),
        FormatKind::Files => (Icon::new(IconName::Folder), t.warning),
        FormatKind::Image => (Icon::new(IconName::GalleryVerticalEnd), t.green),
        FormatKind::Custom => (Icon::new(IconName::Frame), t.muted_foreground),
    }
}

enum ButtonStyle {
    Normal,
    Primary,
    Danger,
}

enum SearchError {
    Query(QueryError),
    Store(clip_store::StoreError),
    Stopped,
}

impl SearchError {
    fn message(&self) -> String {
        match self {
            Self::Query(error) => error.to_string(),
            Self::Store(error) => error.to_string(),
            Self::Stopped => t::search_stopped().into(),
        }
    }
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
        .active(|s| s.bg(hover.blend(fg.opacity(0.08))))
        .child(label)
}

pub struct QuickPasteWindow {
    pub config: clip_win32::Config,
    pub migration: crate::onboarding::Migration,
    modal: FocusHandle,
    refresh_pending: bool,
    toast_timeout: Option<Task<()>>,
    search_error: Option<SearchError>,
    input: Entity<InputState>,
    ui: Sender<Message>,
    search: Search,
    filter: Arc<Filter>,
    tree: Tree,
    group: Option<i64>,
    previous: Option<i64>,
    selection: Selection,
    panel: Option<Panel>,
    text_edit: Option<editor::TextEdit>,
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
    pointer: Option<Point<Pixels>>,
    preview_ticket: u64,
    preview_failed: bool,
    inspecting: Option<(i64, bool)>,
    preview: Option<Box<crate::preview::Preview>>,
    original: bool,
    resizing: Option<resize::Drag>,
    drag_source: Option<(i64, Point<Pixels>)>,
    notice: Option<String>,
    version: u64,
    pages: VecDeque<Page>,
    pending: HashSet<usize>,
    pending_choice: Option<(usize, Paste)>,
    total: usize,
    selected: usize,
    scroll: UniformListScrollHandle,
    wheel: Option<wheel::Glide>,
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
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(t::search()));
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
                this.wheel = None;
                this.drag_source = None;
                this.resizing = None;
                this.settings.recording = None;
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
            text_edit: None,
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
            pointer: None,
            preview_ticket: 0,
            preview_failed: false,
            inspecting: None,
            preview: None,
            original: false,
            resizing: None,
            drag_source: None,
            notice: None,
            version: 0,
            pages: VecDeque::new(),
            pending: HashSet::new(),
            pending_choice: None,
            total: 0,
            selected: 0,
            scroll: UniformListScrollHandle::new(),
            wheel: None,
            paused: false,
            error: None,
            _subscriptions: vec![change, activation, appearance, keys],
        };
        this.reload(cx);
        this
    }

    pub fn focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.active = true;
        if self.text_edit.is_some() {
            return self.focus_text_edit(window, cx);
        }
        self.pointer = Some(window.mouse_position());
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
        self.resizing = None;
        self.text_edit = None;
        self.wheel = None;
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

    pub fn apply_language(
        &mut self,
        language: clip_core::i18n::Language,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        clip_core::i18n::set_language(language);
        gpui_kit::component::set_locale(language.tag());
        window.set_window_title(t::popup_title());
        self.input.update(cx, |field, cx| {
            field.set_placeholder(t::search(), window, cx)
        });
        if let Some(field) = &self.private.password {
            field.update(cx, |field, cx| {
                field.set_placeholder(t::private::password(), window, cx)
            });
        }
        self.notice = None;
        self.error = None;
        self.toast_timeout = None;
        cx.refresh_windows();
        cx.notify();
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
            || self.text_edit.is_some()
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

    fn invalidate_results(&mut self) {
        self.refresh_pending = false;
        self.wheel = None;
        self.hover_task = None;
        self.drag_source = None;
        self.inspecting = None;
        self.original = false;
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
    }

    pub fn reload(&mut self, cx: &mut Context<Self>) {
        self.invalidate_results();
        match Filter::parse(&self.input.read(cx).value(), self.group) {
            Ok(filter) => {
                self.filter = Arc::new(filter);
                self.request(0);
            }
            Err(error) => {
                self.filter = Arc::default();
                self.search_error = Some(SearchError::Query(error));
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
            self.search_error = Some(SearchError::Stopped);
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
                    self.status(t::pending_refresh().into(), cx);
                } else {
                    self.warn(t::changed().into(), cx);
                }
            }
            Err(error) => {
                self.invalidate_results();
                self.search_error = Some(SearchError::Store(error));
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
            self.warn(t::search_stopped().into(), cx);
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
                self.warn(t::changed().into(), cx);
            }
        }
        cx.notify();
    }

    fn click(&mut self, index: usize, id: i64, m: Modifiers, count: usize, cx: &mut Context<Self>) {
        if self.get(index).is_none_or(|row| row.id != id) {
            return;
        }
        self.pending_choice = None;
        self.pending_enqueue = false;
        self.selected = index;
        if m.shift {
            self.extend(index, cx);
        } else if m.control {
            self.selection.toggle(index, id);
        } else {
            self.selection.clear(index);
            if (self.config.single_click && count == 1) || (!self.config.single_click && count == 2)
            {
                self.choose(index, Paste::new(PasteMode::Original));
            }
        }
        cx.notify();
    }

    fn middle_click(&mut self, index: usize, id: i64) {
        let Some(row) = self.get(index).filter(|row| row.id == id) else {
            return;
        };
        let action = match self.config.middle_click {
            MiddleClick::Off => return,
            MiddleClick::PlainText => Message::Choose(vec![id], Paste::new(PasteMode::PlainText)),
            MiddleClick::Pin => Message::Edit(Edit::Pin(
                id,
                if row.sticky { Sticky::Off } else { Sticky::Top },
            )),
        };
        self.pending_choice = None;
        self.hover_task = None;
        let _ = self.ui.try_send(action);
    }

    fn row_height(&self) -> f32 {
        match self.config.density {
            Density::Compact => 40.,
            Density::Standard => design::ROW,
        }
    }

    fn key_label(&self, action: Shortcut) -> String {
        self.config
            .shortcut(action)
            .map(|k| k.to_string())
            .unwrap_or_default()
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
        self.wheel = None;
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
                        .map_or(1, |s| (s.item.height / px(self.row_height())) as isize)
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
                    return self.warn(t::select_image().into(), cx);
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
                    self.warn(t::select_queue().into(), cx);
                }
                return;
            }
            QueuePanel => {
                self.queue_panel = true;
                window.focus(&self.modal, cx);
                cx.notify();
                return;
            }
            EditText => return self.edit_text(window, cx),
            SaveImage => return self.save_image(cx),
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
                return self.warn(t::select_group().into(), cx);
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
            _ => return self.warn(t::select_item().into(), cx),
        };
        let _ = self.ui.try_send(Message::Edit(edit));
    }

    fn on_key(&mut self, event: &KeystrokeEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = &event.keystroke;
        if self.text_edit.is_some() {
            return self.text_edit_key(key, window, cx);
        }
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
        let Some(command) = shortcut(&self.config, &key.key, key.modifiers) else {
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
            .h(px(self.row_height()))
            .pl(px(8.))
            .pr(px(12.))
            .py(px(1.))
            .on_scroll(cx.listener(Self::wheel_scroll));
        let Some(row) = self.get(index) else {
            let ghost = theme.muted_foreground.opacity(0.105);
            return base
                .flex()
                .gap(px(12.))
                .pl(px(20.))
                .items_center()
                .child(div().size(px(32.)).rounded(px(design::CORNER)).bg(ghost))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(8.))
                        .flex_1()
                        .child(
                            div()
                                .h(px(10.))
                                .rounded(px(4.))
                                .w(relative([0.62, 0.4, 0.51][index % 3]))
                                .bg(ghost),
                        )
                        .child(div().h(px(7.)).rounded(px(3.)).w(px(96.)).bg(ghost)),
                )
                .into_any_element();
        };
        let order = self.selection.order(index, row.id);
        let selected = order.is_some() || self.selected == index && self.selection.ids.is_empty();
        let id = row.id;
        let summary: SharedString = t::label(&row.preview).into();
        let (icon, color) = clip_icon(row.kind, &summary, theme);
        let mut text = StyledText::new(summary.clone());
        if let Some(term) = term {
            let lower = term
                .bytes()
                .any(|b| b.is_ascii_lowercase())
                .then(|| summary.to_ascii_lowercase());
            let preview = lower.as_deref().unwrap_or(&summary);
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
            .pr(px(12.))
            .gap(px(12.))
            .cursor_pointer()
            .when(selected, |el| {
                el.bg(theme.list_active).child(
                    div()
                        .absolute()
                        .left(px(0.))
                        .w(px(3.))
                        .rounded_full()
                        .bg(theme.list_active_border)
                        .with_animation("selection", design::transition(), |stripe, progress| {
                            let inset = px(10. + 6. * (1. - progress));
                            stripe.top(inset).bottom(inset)
                        }),
                )
            })
            .when(!selected && self.selected == index, |d| {
                d.bg(theme.list_hover)
            })
            .when(!selected, |el| el.hover(|s| s.bg(theme.list_hover)))
            .when(self.preview_open, |el| {
                el.on_mouse_move(
                    cx.listener(move |this, event: &MouseMoveEvent, window, cx| {
                        if this.pointer.replace(event.position) != Some(event.position)
                            && window.is_window_active()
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
                    if this.get(index).is_none_or(|row| row.id != id) {
                        return;
                    }
                    this.hover_task = None;
                    this.drag_source = Some((id, event.position));
                }),
            )
            .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                if this.drag_source.take().is_some_and(|(from, _)| from == id) {
                    this.click(index, id, event.modifiers(), event.click_count(), cx);
                }
            }))
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(move |this, _, _, _| this.middle_click(index, id)),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, _, window, cx| {
                    if this.get(index).is_none_or(|row| row.id != id) {
                        return;
                    }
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
                    .min_w(px(32.))
                    .h(px(32.))
                    .px(px(4.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(design::CORNER))
                    .bg(if order.is_some() {
                        theme.primary
                    } else {
                        color.opacity(0.105)
                    })
                    .when_some(order, |el, n| {
                        el.text_color(theme.primary_foreground)
                            .font(design::mono())
                            .text_size(px(13.))
                            .child((n + 1).to_string())
                    })
                    .when(order.is_none(), |el| {
                        el.child(icon.with_size(px(18.)).text_color(color))
                    }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .justify_center()
                    .gap(px(1.))
                    .child(
                        div()
                            .w_full()
                            .truncate()
                            .text_size(px(14.))
                            .line_height(px(20.))
                            .when(row.kind == FormatKind::Files, |d| {
                                d.font(design::mono()).text_size(px(13.))
                            })
                            .child(text),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(7.))
                            .w_full()
                            .overflow_hidden()
                            .text_color(theme.muted_foreground)
                            .text_size(px(12.))
                            .line_height(px(16.))
                            .when_some(
                                row.source_app.as_deref().filter(|s| !s.is_empty()),
                                |el, app| {
                                    el.child(
                                        div()
                                            .max_w(px(124.))
                                            .truncate()
                                            .child(app_name(app).to_owned()),
                                    )
                                    .child(
                                        div()
                                            .flex_none()
                                            .size(px(3.))
                                            .rounded_full()
                                            .bg(theme.muted_foreground.opacity(0.6)),
                                    )
                                },
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .whitespace_nowrap()
                                    .font(design::mono())
                                    .text_size(px(11.))
                                    .child(relative_time(now, row.last_used_at_ms)),
                            )
                            .when_some(row.quick_paste_key.as_deref(), |el, key| {
                                el.child(
                                    div()
                                        .max_w(px(120.))
                                        .truncate()
                                        .font(design::mono())
                                        .text_color(theme.primary)
                                        .text_size(px(11.))
                                        .child(format!("/{key}")),
                                )
                            })
                            .when_some(
                                row.custom_hotkey
                                    .as_ref()
                                    .filter(|key| !compact && key.contains('+')),
                                |el, key| {
                                    el.child(
                                        div()
                                            .max_w(px(128.))
                                            .truncate()
                                            .font(design::mono())
                                            .text_size(px(11.))
                                            .child(key.clone()),
                                    )
                                },
                            )
                            .when(row.dont_auto_delete && !compact, |el| {
                                el.child(
                                    div()
                                        .whitespace_nowrap()
                                        .text_color(theme.green)
                                        .child(t::keep()),
                                )
                            }),
                    ),
            )
            .when(row.sticky, |el| {
                el.child(
                    Icon::empty()
                        .data(include_bytes!("../../../assets/icons/pin.svg"))
                        .with_size(px(16.))
                        .text_color(theme.warning),
                )
            })
            .when(
                !compact
                    && index < 9
                    && self.config.show_numbers
                    && self.config.keymap.numbers != NumberKeys::Off,
                |d| {
                    d.child(
                        div()
                            .flex_none()
                            .font(design::mono())
                            .text_size(px(11.))
                            .line_height(px(18.))
                            .px(px(6.))
                            .rounded(px(5.))
                            .border_1()
                            .border_color(if selected {
                                theme.primary.opacity(0.2)
                            } else {
                                theme.border
                            })
                            .text_color(if selected {
                                theme.primary
                            } else {
                                theme.muted_foreground
                            })
                            .bg(theme.popover.opacity(if selected { 0.68 } else { 0.36 }))
                            .child(format!(
                                "{} {}",
                                if self.config.keymap.numbers == NumberKeys::Ctrl {
                                    "Ctrl"
                                } else {
                                    "Alt"
                                },
                                index + 1
                            )),
                    )
                },
            );
        base.child(line).into_any_element()
    }

    fn list(&self, cx: &Context<Self>) -> AnyElement {
        if self.total == 0 {
            if self.pending.contains(&0) {
                return div()
                    .size_full()
                    .overflow_hidden()
                    .children((0..6).map(|index| self.row(index, 0, true, None, cx)))
                    .into_any_element();
            }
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
            .capture_any_mouse_down(cx.listener(|this, _, _, _| {
                this.wheel = None;
                this.hover_task = None;
            }))
            .child(list)
            .child(Scrollbar::vertical(&self.scroll).mode(ScrollbarMode::Scrolling))
            .into_any_element()
    }
}

impl Render for QuickPasteWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.refresh_pending && !self.interacting() {
            self.reload(cx);
        }
        self.advance_wheel(window, cx);
        self.sync_preview(window, cx);
        let theme = cx.theme();
        let root = div()
            .flex()
            .flex_col()
            .size_full()
            .overflow_hidden()
            .bg(theme.background)
            .text_color(theme.foreground)
            .font(design::ui())
            .text_size(px(14.))
            .relative()
            .capture_any_mouse_down(cx.listener(|this, _, _, _| {
                this.drag_source = None;
            }))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, _| {
                if !this.private.open
                    && this.text_edit.is_none()
                    && this.settings.focus.is_none()
                    && this.panel.is_none()
                    && !this.queue_panel
                {
                    let _ = this.ui.try_send(Message::DropFiles(paths.paths().to_vec()));
                }
            }))
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, _| {
                if !event.dragging() {
                    this.drag_source = None;
                } else if let Some((id, from)) = this.drag_source
                    && ((event.position.x - from.x).abs() > px(6.)
                        || (event.position.y - from.y).abs() > px(6.))
                {
                    this.drag_source = None;
                    let _ = this.ui.try_send(Message::Drag(id));
                }
            }));
        // Detach the previous page so its tooltips and hit targets cannot outlive it.
        let page = if let Some(edit) = &self.text_edit {
            root.child(self.text_edit_panel(edit, cx))
        } else if self.private.open {
            root.child(self.private_panel(cx))
        } else if self.settings.focus.is_some() {
            root.child(self.settings_panel(cx))
        } else {
            root.child(self.header(window, cx))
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
                            self.preview_open && (self.total > 0 || self.pending.contains(&0)),
                            |d| d.child(self.sidebar(window, cx)),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_none()
                        .child(self.footer(window, cx).flex_1().min_w_0())
                        .child(self.resize_handle(cx)),
                )
                .when(self.queue_panel, |el| el.child(self.queue_view(cx)))
                .when_some(self.panel.as_ref(), |el, p| el.child(self.overlay(p, cx)))
        };
        page.when_some(self.error.as_ref().or(self.notice.as_ref()), |d, text| {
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
                    .child(crate::overlay::toast(text, self.error.is_some(), cx))
                    .with_animation("notice", design::transition(), |el, progress| {
                        el.opacity(0.55 + progress * 0.45)
                    }),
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
        ..60 => t::now().into(),
        60..3600 => t::minutes(seconds / 60),
        3600..86400 => t::hours(seconds / 3600),
        _ => t::days(seconds / 86400),
    }
}

#[cfg(test)]
mod tests {
    use super::{PAGE, Page, TextMark, VecDeque, cache_page, relative_time, t, text_mark};

    #[test]
    fn content_marks_use_the_summary_without_parsing_full_documents() {
        for (summary, expected) in [
            ("  https://example.org", TextMark::Url),
            ("#305ECA", TextMark::Color),
            ("hsl(210 40% 50%)", TextMark::Color),
            ("# 会议记录", TextMark::Text),
            ("[周五] 10:30", TextMark::Text),
            ("fn double(n: u32) -> u32 { n * 2 }", TextMark::Code),
            (r#"{"config": …"#, TextMark::Json),
            ("cargo test", TextMark::Console),
            ("SELECT * FROM clips", TextMark::Sql),
        ] {
            assert_eq!(text_mark(summary), expected, "{summary}");
        }
    }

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
        assert_eq!(relative_time(0, 12000), t::now());
        assert_eq!(relative_time(59999, 0), t::now());
        assert_eq!(relative_time(60000, 0), t::minutes(1));
        assert_eq!(relative_time(3600000, 0), t::hours(1));
        assert_eq!(relative_time(86400000, 0), t::days(1));
    }
}
