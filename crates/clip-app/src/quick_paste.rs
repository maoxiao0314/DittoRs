use std::{
    collections::{HashSet, VecDeque},
    sync::Arc,
};

use async_channel::Sender;
use clip_core::{
    model::FormatKind,
    query::{Query, Term},
};
use clip_store::HistoryRow;
use clip_win32::PasteMode;
use gpui_kit::{
    component::{
        ActiveTheme, Icon, IconName, Sizable,
        input::{Input, InputEvent, InputState},
    },
    prelude::FluentBuilder as _,
    *,
};
use jiff::Timestamp;

use crate::{
    Message,
    history::{PAGE, Page, Search},
};

#[derive(Debug, PartialEq, Eq)]
enum Shortcut {
    Move(isize),
    Choose(Option<usize>, PasteMode),
    Escape,
}

fn shortcut(key: &str, m: Modifiers) -> Option<Shortcut> {
    use Shortcut::*;
    if m.platform || m.function {
        return None;
    }
    match (key, m.control, m.alt, m.shift) {
        ("up", false, false, false) | ("p", true, false, false) => Some(Move(-1)),
        ("down", false, false, false) | ("n", true, false, false) => Some(Move(1)),
        ("escape", false, false, false) => Some(Escape),
        ("enter", false, false, false) => Some(Choose(None, PasteMode::Original)),
        ("enter", false, false, true) => Some(Choose(None, PasteMode::PlainText)),
        ("enter", true, false, false) => Some(Choose(None, PasteMode::CopyOnly)),
        (key, ctrl, alt, false) if ctrl != alt => match key.as_bytes() {
            [digit @ b'1'..=b'9'] => {
                Some(Choose(Some(usize::from(digit - b'1')), PasteMode::Original))
            }
            _ => None,
        },
        _ => None,
    }
}

pub struct QuickPasteWindow {
    input: Entity<InputState>,
    ui: Sender<Message>,
    search: Search,
    query: Arc<Query>,
    version: u64,
    pages: VecDeque<Page>,
    pending: HashSet<usize>,
    pending_choice: Option<(usize, PasteMode)>,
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
        ui: Sender<Message>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("搜索剪贴板历史"));
        let change = cx.subscribe_in(&input, window, |this, _, event, _, cx| {
            if matches!(event, InputEvent::Change) {
                this.reload(cx);
            }
        });
        let activation = cx.observe_window_activation(window, |this, window, _| {
            if !window.is_window_active() {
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
            query: Arc::default(),
            version: 0,
            pages: VecDeque::new(),
            pending: HashSet::new(),
            pending_choice: None,
            total: 0,
            selected: 0,
            scroll: UniformListScrollHandle::new(),
            paused: false,
            error: None,
            _subscriptions: vec![change, activation, keys],
        };
        this.reload(cx);
        this
    }

    pub fn focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
    }

    pub fn reset(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.blur(cx);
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

    pub fn pause(&mut self, paused: bool, cx: &mut Context<Self>) {
        self.paused = paused;
        cx.notify();
    }

    pub fn warn(&mut self, error: String, cx: &mut Context<Self>) {
        self.error = Some(error);
        cx.notify();
    }

    pub fn reload(&mut self, cx: &mut Context<Self>) {
        self.version = self.search.reset();
        self.pages.clear();
        self.pending.clear();
        self.pending_choice = None;
        self.total = 0;
        self.selected = 0;
        self.error = None;
        self.scroll.scroll_to_item_strict(0, ScrollStrategy::Top);
        match Query::parse(&self.input.read(cx).value()) {
            Ok(query) => {
                self.query = Arc::new(query);
                self.request(0);
            }
            Err(error) => self.error = Some(error.to_string()),
        }
        cx.notify();
    }

    fn request(&mut self, offset: usize) {
        if !self.pages.iter().any(|p| p.offset == offset)
            && self.pending.insert(offset)
            && !self.search.page(self.version, &self.query, offset)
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
                if let Some((index, mode)) = self.pending_choice.take() {
                    self.choose(index, mode);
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

    fn choose(&mut self, index: usize, mode: PasteMode) {
        if let Some(item) = self.get(index) {
            let _ = self.ui.try_send(Message::Choose(item.id, mode));
        } else if index < self.total || self.pending.contains(&0) {
            self.pending_choice = Some((index, mode));
            self.request(index / PAGE * PAGE);
        }
    }

    fn on_key(&mut self, event: &KeystrokeEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = &event.keystroke;
        let Some(command) = shortcut(&key.key, key.modifiers) else {
            return;
        };
        if self.input.read(cx).is_composing() {
            return;
        }
        cx.stop_propagation();
        window.prevent_default();
        self.pending_choice = None;
        match command {
            Shortcut::Escape => {
                let _ = self.ui.try_send(Message::Escape);
            }
            Shortcut::Move(step) => {
                self.selected = self
                    .selected
                    .saturating_add_signed(step)
                    .min(self.total.saturating_sub(1));
                self.scroll
                    .scroll_to_item(self.selected, ScrollStrategy::Nearest);
                cx.notify();
            }
            Shortcut::Choose(index, mode) => {
                self.choose(index.unwrap_or(self.selected), mode);
            }
        }
    }

    fn row(&self, index: usize, now: i64, cx: &App) -> AnyElement {
        let theme = cx.theme();
        let base = div().w_full().h(px(40.)).px(px(8.)).py(px(1.));
        let Some(row) = self.get(index) else {
            return base
                .child(div().h(px(38.)).rounded_md().bg(theme.muted.opacity(0.35)))
                .into_any_element();
        };
        let selected = self.selected == index;
        let (icon, color) = match row.kind {
            FormatKind::Text => (IconName::FileText, theme.blue),
            FormatKind::Html => (IconName::Globe, theme.cyan),
            FormatKind::Rtf => (IconName::CaseSensitive, theme.magenta),
            FormatKind::Files => (IconName::Folder, theme.warning),
            FormatKind::Image => (IconName::GalleryVerticalEnd, theme.green),
            FormatKind::Custom => (IconName::Frame, theme.muted_foreground),
        };
        let ui = self.ui.clone();
        let id = row.id;
        let mut text = StyledText::new(row.preview.clone());
        if let Some(term) = self.query.terms.iter().find_map(|t| match t {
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
            .when(selected, |el| el.bg(theme.blue.opacity(0.13)))
            .when(!selected, |el| el.hover(|s| s.bg(theme.list_hover)))
            .on_click(move |_, _, _| {
                let _ = ui.try_send(Message::Choose(id, PasteMode::Original));
            })
            .child(
                div()
                    .flex_none()
                    .size(px(26.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(6.))
                    .bg(color.opacity(0.12))
                    .child(Icon::new(icon).with_size(px(16.)).text_color(color)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(14.))
                    .child(text),
            )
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
                        .text_size(px(11.))
                        .child(app_name(app).to_owned()),
                )
            })
            .child(
                div()
                    .flex_none()
                    .w(px(54.))
                    .text_right()
                    .text_size(px(11.))
                    .text_color(theme.muted_foreground)
                    .child(relative_time(now, row.last_used_at_ms)),
            )
            .child(
                div()
                    .flex_none()
                    .w(px(22.))
                    .text_right()
                    .text_size(px(11.))
                    .text_color(if selected {
                        theme.blue
                    } else {
                        theme.muted_foreground
                    })
                    .child(if index < 9 {
                        format!("^{}", index + 1)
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
            } else if self.query.terms.is_empty() {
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
        uniform_list(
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
        .w_full()
        .into_any_element()
    }
}

impl Render for QuickPasteWindow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let header = div()
            .flex()
            .items_center()
            .flex_none()
            .h(px(56.))
            .px(px(18.))
            .gap(px(10.))
            .border_b_1()
            .border_color(theme.border)
            .child(
                Icon::new(IconName::Search)
                    .with_size(px(19.))
                    .text_color(theme.blue),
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
            );
        let status = if self.paused {
            "监听已暂停"
        } else {
            "DittoRS"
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
                    .child(
                        div()
                            .truncate()
                            .child(self.error.clone().unwrap_or_else(|| status.into())),
                    ),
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
            .gap(px(6.))
            .child(header)
            .child(self.list(cx))
            .child(footer)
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
    use super::{Shortcut::*, relative_time, shortcut};
    use clip_win32::PasteMode::*;
    use gpui_kit::Modifiers;

    #[test]
    fn movement_and_paste_are_exact_chords() {
        let plain = Modifiers::default();
        let ctrl = Modifiers {
            control: true,
            ..plain
        };
        let alt = Modifiers { alt: true, ..plain };
        let shift = Modifiers {
            shift: true,
            ..plain
        };
        assert_eq!(shortcut("up", plain), Some(Move(-1)));
        assert_eq!(shortcut("down", plain), Some(Move(1)));
        assert_eq!(shortcut("p", ctrl), Some(Move(-1)));
        assert_eq!(shortcut("n", ctrl), Some(Move(1)));
        assert_eq!(shortcut("escape", plain), Some(Escape));
        assert_eq!(shortcut("enter", plain), Some(Choose(None, Original)));
        assert_eq!(shortcut("enter", shift), Some(Choose(None, PlainText)));
        assert_eq!(shortcut("enter", ctrl), Some(Choose(None, CopyOnly)));
        for digit in 1..=9 {
            for modifier in [ctrl, alt] {
                assert_eq!(
                    shortcut(&digit.to_string(), modifier),
                    Some(Choose(Some(digit - 1), Original))
                );
            }
        }
        assert_eq!(shortcut("0", ctrl), None);
        assert_eq!(shortcut("1", Modifiers { alt: true, ..ctrl }), None);
        assert_eq!(
            shortcut(
                "enter",
                Modifiers {
                    shift: true,
                    ..ctrl
                }
            ),
            None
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
