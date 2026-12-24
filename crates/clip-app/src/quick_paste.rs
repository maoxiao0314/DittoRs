use clip_platform::PopupWindow as _;
mod actions;
mod chrome;
mod editor;
mod extras;
mod panel;
mod preview_bar;
mod private;
mod regions;
mod resize;
mod rows;
mod search;
mod settings;
mod wheel;
#[cfg(all(test, windows))]
mod window_test;

use std::{
    collections::{HashSet, VecDeque},
    sync::Arc,
};

use async_channel::Sender;
use clip_core::{
    model::FormatKind,
    query::{Query, QueryError},
};
use clip_platform::{Density, MiddleClick, NumberKeys, PasteMode, Shortcut};
use clip_store::{Group, HistoryRow, ReplayKey, Sticky};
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
    history::{Edit, Extent, Filter, PAGE, Page, Paste, Read, Search},
    i18n as t,
};

use actions::{Command, Selection, Tree, shortcut};
use panel::{Field, MenuKind, Panel};

use rows::clip_icon;
use search::Cursor;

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

fn step_cursor(cursor: usize, len: usize, delta: isize) -> usize {
    cursor
        .saturating_add_signed(delta)
        .min(len.saturating_sub(1))
}

fn close_button(id: &'static str, tooltip: &'static str, cx: &App) -> Stateful<Div> {
    let t = cx.theme();
    div()
        .id(id)
        .occlude()
        .cursor_pointer()
        .rounded(px(design::SMALL))
        .size(px(28.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .text_color(t.muted_foreground)
        .hover(|s| s.bg(t.list_active).text_color(t.primary))
        .tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(tooltip).build(w, cx))
        .child(Icon::new(IconName::Close).with_size(px(15.)))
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

enum Choice {
    Paste(Option<usize>, Paste),
    Enqueue,
}

pub struct QuickPasteWindow {
    pub config: clip_platform::Config,
    regions: regions::Regions,
    debounce: search::Debounce,
    thumbs: crate::media::Thumbnails,
    hovered: Option<i64>,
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
    pub(crate) queue: clip_core::queue::PasteQueue<ReplayKey>,
    queue_cursor: usize,
    queue_panel: bool,
    queue_scroll: UniformListScrollHandle,
    selection_dispatched: bool,
    drag_dispatched: bool,
    active: bool,
    pub keep_open: bool,
    preview_open: bool,
    hover_task: Option<(i64, Task<()>)>,
    pointer: Option<Point<Pixels>>,
    preview_ticket: u64,
    preview_failed: bool,
    inspecting: Option<(i64, bool)>,
    preview: Option<Box<crate::preview::Preview>>,
    original: bool,
    resizing: Option<resize::Drag>,
    drag_source: Option<(ReplayKey, Point<Pixels>)>,
    notice: Option<String>,
    version: u64,
    pages: VecDeque<Page>,
    pending: HashSet<usize>,
    pending_choice: Option<Choice>,
    next_cursor: Option<(Cursor, bool)>,
    total: usize,
    exact: bool,
    count_failed: bool,
    retry: Option<Task<()>>,
    invalidations: u8,
    deferred_cursor: Option<(Cursor, bool)>,
    selected: usize,
    scroll: UniformListScrollHandle,
    wheel: Option<wheel::Glide>,
    burst: Option<wheel::Burst>,
    paused: bool,
    error: Option<String>,
    _subscriptions: Vec<Subscription>,
}

impl QuickPasteWindow {
    pub fn new(
        search: Search,
        groups: Vec<Group>,
        ui: Sender<Message>,
        config: clip_platform::Config,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(t::search()));
        let editor = cx.new(|cx| InputState::new(window, cx));
        let subscriptions = Self::observe(&input, &ui, window, cx);
        let mut this = Self {
            preview_open: config.preview,
            regions: regions::Regions::new(cx),
            debounce: Default::default(),
            thumbs: Default::default(),
            hovered: None,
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
            selection_dispatched: false,
            drag_dispatched: false,
            active: false,
            keep_open: false,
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
            next_cursor: None,
            total: 0,
            exact: true,
            count_failed: false,
            retry: None,
            invalidations: 0,
            deferred_cursor: None,
            selected: 0,
            scroll: UniformListScrollHandle::new(),
            wheel: None,
            burst: None,
            paused: false,
            error: None,
            _subscriptions: subscriptions,
        };
        this.reload(cx);
        this
    }

    fn observe(
        input: &Entity<InputState>,
        ui: &Sender<Message>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Subscription> {
        let change = cx.subscribe_in(input, window, |this, _, event, _, cx| {
            if matches!(event, InputEvent::Change) {
                this.typed(cx);
            }
        });
        let appearance = cx.observe_window_appearance(window, |this, window, cx| {
            if this.config.theme == clip_platform::ThemeMode::System {
                crate::design::apply(&this.config, window.appearance(), cx);
                this.theme_changed(cx);
            }
            // GPUI applies the OS frame color after this callback, even for a fixed theme.
            if let Ok(popup) = crate::native_popup(window) {
                cx.spawn(async move |_, cx| {
                    popup.set_frame_theme(cx.update(|cx| cx.theme().is_dark()));
                })
                .detach();
            }
        });
        let activation = cx.observe_window_activation(window, |this, window, cx| {
            #[cfg(target_os = "linux")]
            if crate::Host::wayland() {
                crate::Host::surface_focus(window.is_window_active());
            }
            if !this.active {
                return;
            }
            if !window.is_window_active() {
                this.cancel_selection();
                this.cancel_actions();
                if this.next_cursor.is_some() {
                    this.next_cursor = Some((Cursor::Index(0), false));
                }
                this.hover_task = None;
                this.wheel = None;
                this.burst = None;
                this.drag_source = None;
                this.resizing = None;
                this.settings.recording = None;
                if this.private.open {
                    this.lock_private(window, cx);
                }
                if this.should_hide_on_blur(false) {
                    let _ = this.ui.try_send(Message::Blur);
                }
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
        vec![change, activation, appearance, keys]
    }

    #[cfg(target_os = "linux")]
    pub fn unmount_wayland(&mut self) {
        self.unmount_text_edit();
    }

    #[cfg(target_os = "linux")]
    pub fn remount(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.input = cx.new(|cx| InputState::new(window, cx).placeholder(t::search()));
        self.editor = cx.new(|cx| InputState::new(window, cx));
        self.remount_text_edit(window, cx);
        self._subscriptions = Self::observe(&self.input, &self.ui, window, cx);
        self.regions.all(cx);
    }

    pub fn focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.active = true;
        self.regions.all(cx);
        if self.settings.focus.is_none() && self.text_edit.is_some() {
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
        self.selection_dispatched = false;
        self.drag_dispatched = false;
        self.pages.retain(|page| page.offset == 0);
        self.hovered = None;
        self.debounce.cancel();
        self.resizing = None;
        self.wheel = None;
        self.burst = None;
        self.close_private(window, cx);
        self.settings.close();
        self.clear_toast();
        self.queue_panel = false;
        self.cancel_actions();
        self.drag_source = None;
        self.hover_task = None;
        self.original = false;
        self.clear_images(window, cx);
        self.regions.all(cx);
        window.blur(cx);
        self.selection.clear(0);
        self.panel = None;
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
        self.clear_toast();
        cx.refresh_windows();
        cx.notify();
    }

    pub fn theme_changed(&mut self, cx: &mut Context<Self>) {
        self.inspecting = None;
        self.regions.all(cx);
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

    fn clear_toast(&mut self) {
        self.notice = None;
        self.error = None;
        self.toast_timeout = None;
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

    pub fn should_hide_on_blur(&self, picking: bool) -> bool {
        self.config.hide_on_blur && !picking && !self.keep_open && !self.panel_open()
    }

    fn panel_open(&self) -> bool {
        self.panel.is_some()
            || self.text_edit.is_some()
            || self.queue_panel
            || self.settings.focus.is_some()
            || self.private.open
    }

    fn interacting(&self) -> bool {
        self.panel_open() || self.selection.waiting || !self.selection.ids.is_empty()
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.debounce.task.is_some() {
            return;
        }
        if self.selection.waiting || self.deferred_cursor.is_some() || self.pending_choice.is_some()
        {
            self.selection.waiting = false;
            self.cancel_actions();
            self.warn(t::changed().into(), cx);
        }
        if self.retry.is_some() || self.interacting() || self.replacing() {
            self.refresh_pending = true;
        } else {
            self.reload_background(cx);
            // A background refresh keeps the current page actionable by ID.
            self.next_cursor = None;
        }
    }

    pub fn groups(&mut self, groups: Vec<Group>, enter: Option<i64>, cx: &mut Context<Self>) {
        let current = self.group;
        let parent = self.tree.get(current).and_then(|g| g.parent_id);
        self.tree = Tree::new(groups);
        self.regions.scope(cx);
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

    pub fn preferences_changed(&self, cx: &mut Context<Self>) {
        self.regions.all(cx);
    }

    pub fn thumbnail(&mut self, result: crate::media::RowImage, cx: &mut Context<Self>) {
        if self.thumbs.receive(result, cx) {
            self.regions.list(cx);
        }
    }

    pub fn removed(&mut self, id: i64, cx: &mut Context<Self>) {
        self.queue_cursor -= self
            .queue
            .entries()
            .iter()
            .take(self.queue_cursor)
            .filter(|entry| entry.0.id == id)
            .count();
        self.queue.remove(id);
        self.queue_cursor = self
            .queue_cursor
            .min(self.queue.entries().len().saturating_sub(1));
        self.queue_panel &= !self.queue.entries().is_empty();
        self.thumbs.invalidate(id, cx);
        self.selection.clear(0);
        self.cancel_actions();
        self.regions.all(cx);
        self.refresh(cx);
    }

    pub fn pause(&mut self, paused: bool, cx: &mut Context<Self>) {
        self.paused = paused;
        self.regions.footer(cx);
        cx.notify();
    }

    pub fn warn(&mut self, error: String, cx: &mut Context<Self>) {
        self.notice = None;
        self.error = Some(error);
        self.expire_toast(cx);
    }

    pub fn has_selection(&self) -> bool {
        !self.replacing()
            && !self.selection.waiting
            && self.deferred_cursor.is_none()
            && (!self.selection.ids.is_empty() || self.get(self.selected).is_some())
    }

    fn send_selection(&mut self, action: Message) {
        self.selection_dispatched = self.ui.try_send(action).is_ok();
    }

    fn cancel_selection(&mut self) {
        self.cancel_drag();
        if std::mem::take(&mut self.selection_dispatched) {
            let _ = self.ui.try_send(Message::CancelSelection);
        }
    }

    fn cancel_drag(&mut self) {
        if std::mem::take(&mut self.drag_dispatched) {
            let _ = self.ui.try_send(Message::CancelDrag);
        }
    }

    fn ids(&self) -> Vec<ReplayKey> {
        if self.selection.ids.is_empty() {
            self.get(self.selected)
                .map(|row| vec![row.replay])
                .unwrap_or_default()
        } else {
            self.selection.ids.clone()
        }
    }

    fn cancel_actions(&mut self) {
        if matches!(self.deferred_cursor.take(), Some((Cursor::FromEnd(_), _))) {
            self.search.prioritize_total(self.version, false);
        }
        self.pending_choice = None;
    }

    fn choose(&mut self, choice: Choice) {
        if self.replacing() || self.selection.waiting || self.deferred_cursor.is_some() {
            self.pending_choice = Some(choice);
            return;
        }
        let index = match choice {
            Choice::Paste(Some(index), _) => index,
            _ => self.selected,
        };
        let ids = if !self.selection.ids.is_empty() {
            self.selection.ids.clone()
        } else if let Some(item) = self.get(index) {
            vec![item.replay]
        } else {
            if index < self.total {
                self.pending_choice = Some(choice);
                self.request(index / PAGE * PAGE);
            }
            return;
        };
        match choice {
            Choice::Paste(_, paste) => self.send_selection(Message::Choose(ids, paste)),
            Choice::Enqueue => {
                let _ = self.ui.try_send(Message::Enqueue(ids));
            }
        }
    }

    fn resume_choice(&mut self) {
        if let Some(choice) = self.pending_choice.take()
            && !self.panel_open()
        {
            self.choose(choice);
        }
    }

    fn extend(&mut self, index: usize, cx: &mut Context<Self>) {
        self.selected = index;
        self.regions.selection(cx);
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
            self.cancel_actions();
            self.warn(t::search_stopped().into(), cx);
        }
        cx.notify();
    }

    pub fn range(
        &mut self,
        version: u64,
        ticket: u64,
        ids: clip_store::Result<Vec<ReplayKey>>,
        cx: &mut Context<Self>,
    ) {
        if self.version != version || !self.selection.waiting || self.selection.ticket != ticket {
            return;
        }
        self.selection.waiting = false;
        self.regions.selection(cx);
        match ids {
            Ok(ids) if ids.len() == self.selection.anchor.abs_diff(self.selected) + 1 => {
                self.selection.replace(ids);
                self.resume_choice();
            }
            Err(e) if !matches!(e, clip_store::StoreError::HistoryChanged) => {
                self.selection.clear(self.selected);
                self.pending_choice = None;
                self.warn(e.to_string(), cx);
            }
            _ => self.history_changed(cx),
        }
        cx.notify();
    }

    fn click(&mut self, index: usize, id: i64, m: Modifiers, count: usize, cx: &mut Context<Self>) {
        let Some(key) = self
            .get(index)
            .filter(|row| row.id == id)
            .map(|row| row.replay)
        else {
            return;
        };
        self.cancel_selection();
        self.cancel_actions();
        self.selected = index;
        self.regions.selection(cx);
        if m.shift {
            self.extend(index, cx);
        } else if design::primary_modifier(m) {
            self.selection.toggle(index, key);
        } else {
            self.selection.clear(index);
            if (self.config.single_click && count == 1) || (!self.config.single_click && count == 2)
            {
                self.choose(Choice::Paste(Some(index), Paste::new(PasteMode::Original)));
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
            MiddleClick::PlainText => {
                Message::Choose(vec![row.replay], Paste::new(PasteMode::PlainText))
            }
            MiddleClick::Pin => Message::Edit(Edit::Pin(
                id,
                if row.sticky { Sticky::Off } else { Sticky::Top },
            )),
        };
        self.cancel_actions();
        self.hover_task = None;
        if matches!(action, Message::Choose(..)) {
            self.send_selection(action);
        } else {
            let _ = self.ui.try_send(action);
        }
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
        if self.burst.is_some() || self.hovered.is_some() {
            self.burst = None;
            self.hovered = None;
            self.regions.list(cx);
        }
        // A delayed cursor still points at the previous row. Only paste and
        // enqueue can wait for the destination's identities.
        let deferred = self.deferred_cursor;
        if (self.replacing() || deferred.is_some())
            && matches!(
                command,
                Select
                    | Menu
                    | Special
                    | EditText
                    | SaveImage
                    | MoveItems
                    | Pin
                    | ShiftPin(_)
                    | Keep
                    | Alias
                    | Hotkey
                    | Zoom
                    | PinImage
                    | Ocr
                    | CopyOcr
            )
        {
            self.pending_choice = None;
            if deferred.is_some() {
                self.status(t::loading().into(), cx);
            }
            return;
        }
        if matches!(command, Move(..) | PageBy(..) | Select | Choose(Some(_), _)) {
            self.cancel_selection();
        }
        if matches!(command, Choose(None, _) | QueueAdd) {
            self.pending_choice = None;
        } else {
            self.cancel_actions();
        }
        if self.debounce.task.is_some()
            && matches!(command, Move(..) | PageBy(..) | Choose(..) | QueueAdd)
        {
            self.reload(cx);
        }
        if self.replacing() {
            if let Choose(index, paste) = command {
                if self.next_cursor.is_some() {
                    if index.is_some() {
                        self.next_cursor = Some((Cursor::Index(0), false));
                    }
                    self.choose(Choice::Paste(index, paste));
                } else if let Some(row) = self.display_row(index.unwrap_or(self.selected)) {
                    self.send_selection(Message::Choose(vec![row.replay], paste));
                }
                return;
            }
            if command == QueueAdd {
                if self.next_cursor.is_some() {
                    self.choose(Choice::Enqueue);
                }
                return;
            }
        }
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
                if self.replacing() {
                    let (index, _) = self
                        .next_cursor
                        .unwrap_or((Cursor::Index(self.selected), false));
                    self.next_cursor = Some((index.step(step), extend));
                    return;
                }
                let base = deferred.map_or(Cursor::Index(self.selected), |(i, _)| i);
                self.move_to(base.step(step), extend, cx);
                return;
            }
            Select => {
                if let Some(key) = row.map(|row| row.replay) {
                    self.selection.toggle(self.selected, key);
                    self.regions.selection(cx);
                    cx.notify();
                }
                return;
            }
            Choose(index, paste) => {
                if let Some(i) = index {
                    self.selection.clear(i);
                }
                self.choose(Choice::Paste(index, paste));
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
            KeepOpen => {
                self.keep_open = !self.keep_open;
                self.regions.chrome(cx);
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
                    PinImage => Message::Pin(row.replay),
                    Ocr => Message::Ocr(row.replay),
                    CopyOcr => Message::CopyOcr(row.replay),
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
                if self.total == 0 {
                    self.warn(t::select_queue().into(), cx);
                } else {
                    self.choose(Choice::Enqueue);
                }
                return;
            }
            QueuePanel => {
                self.queue_panel = true;
                self.regions.chrome(cx);
                window.focus(&self.modal, cx);
                cx.notify();
                return;
            }
            EditText => return self.edit_text(window, cx),
            SaveImage => return self.save_image(cx),
            Settings => return self.open_settings(window, cx),
            Vault => return self.open_private(window, cx),
            Import => {
                let _ = self
                    .ui
                    .try_send(Message::Import(clip_migrate::ImportKind::Ditto));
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
        if self.settings.focus.is_none() && self.text_edit.is_some() {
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
        self.pointer = Some(window.mouse_position());
        self.execute(command, window, cx);
    }
}

impl Render for QuickPasteWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.refresh_pending && self.retry.is_none() && !self.interacting() && !self.replacing()
        {
            self.refresh(cx);
        }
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
                this.cancel_drag();
                this.drag_source = None;
            }))
            .capture_any_mouse_up(cx.listener(|this, event: &MouseUpEvent, _, _| {
                if event.button == MouseButton::Left {
                    this.cancel_drag();
                }
            }))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, _| {
                if !this.panel_open() {
                    let _ = this.ui.try_send(Message::DropFiles(paths.paths().to_vec()));
                }
            }))
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, _| {
                if !event.dragging() {
                    this.cancel_drag();
                    this.drag_source = None;
                } else if crate::capabilities().drag_out
                    && let Some((id, from)) = this.drag_source
                    && ((event.position.x - from.x).abs() > px(6.)
                        || (event.position.y - from.y).abs() > px(6.))
                {
                    this.drag_source = None;
                    this.drag_dispatched = this.ui.try_send(Message::Drag(id)).is_ok();
                }
            }));
        let page = self.regions.compose(self, root, cx);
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
                        this.clear_toast();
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
