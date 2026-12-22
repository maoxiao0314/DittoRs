use super::{Message, QuickPasteWindow};
use crate::{media::Request, preview::Preview};
use clip_core::query::Term;
use gpui_kit::{component::ActiveTheme, prelude::FluentBuilder as _, *};

impl QuickPasteWindow {
    pub(super) fn hover_row(&mut self, index: usize, id: i64, cx: &mut Context<Self>) {
        if self.selected == index
            || self.selection.waiting
            || !self.selection.ids.is_empty()
            || self
                .hover_task
                .as_ref()
                .is_some_and(|(current, _)| *current == id)
        {
            return;
        }
        let delay = cx
            .background_executor()
            .timer(std::time::Duration::from_millis(160));
        self.hover_task = Some((
            id,
            cx.spawn(async move |this, cx| {
                delay.await;
                let _ = this.update(cx, |view, cx| {
                    if view.get(index).is_some_and(|row| row.id == id) {
                        view.selected = index;
                        view.selection.clear(index);
                        cx.notify();
                    }
                });
            }),
        ));
    }

    pub fn set_preview(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.hover_task = None;
        self.preview_open = enabled;
        self.inspecting = None;
        self.original = false;
        cx.notify();
    }

    pub fn toggle_zoom(&mut self, cx: &mut Context<Self>) {
        self.original = !self.original;
        cx.notify();
    }

    pub(super) fn clear_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.preview_ticket += 1;
        self.inspecting = None;
        if let Some(old) = self.preview.take()
            && let Some(image) = old.image
        {
            cx.drop_image(image, Some(window));
        }
    }

    pub(super) fn sync_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let selected = self
            .get(self.selected)
            .filter(|_| self.active && self.preview_open && !self.private.open)
            .map(|r| r.id);
        if self.inspecting.is_some_and(|(id, _)| Some(id) != selected) {
            self.original = false;
        }
        let next = selected.map(|id| (id, self.original));
        if next == self.inspecting && (next.is_some() || self.preview.is_none()) {
            return;
        }
        self.clear_preview(window, cx);
        self.inspecting = next;
        if let Some((id, original)) = next {
            let _ = self.ui.try_send(Message::Inspect(Request::Inspect {
                ticket: self.preview_ticket,
                id,
                original,
                theme: cx.theme().highlight_theme.clone(),
            }));
        }
    }

    pub fn inspected(&mut self, ticket: u64, result: Result<Box<Preview>>, cx: &mut Context<Self>) {
        if ticket != self.preview_ticket || self.inspecting.is_none() {
            return;
        }
        match result {
            Ok(preview) => self.preview = Some(preview),
            Err(e) => self.warn(e.to_string(), cx),
        }
        cx.notify();
    }

    pub fn indexed(&mut self, id: i64, empty: bool, cx: &mut Context<Self>) {
        if self.inspecting.is_some_and(|(current, _)| current == id) {
            self.inspecting = None;
            cx.notify();
        }
        if self
            .filter
            .query
            .terms
            .iter()
            .any(|t| matches!(t, Term::Text(_) | Term::Ocr(_)))
        {
            self.reload(cx);
        }
        if empty {
            self.status("未识别到文字".into(), cx);
        }
    }

    pub(super) fn sidebar(&self, window: &mut Window, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let body = match &self.preview {
            Some(preview) => preview.render(&self.ui, window, cx),
            None => div()
                .p(px(18.))
                .text_color(theme.muted_foreground)
                .text_size(px(13.))
                .child(if self.total == 0 {
                    "选择条目以预览"
                } else if self.error.is_some() {
                    "预览不可用"
                } else {
                    "正在加载…"
                })
                .into_any_element(),
        };
        div()
            .w(px(340.))
            .max_w(relative(0.48))
            .h_full()
            .flex_none()
            .border_l_1()
            .border_color(theme.border)
            .overflow_hidden()
            .child(body)
            .into_any_element()
    }

    pub fn enqueued(&mut self, entries: Vec<(i64, String)>, cx: &mut Context<Self>) {
        let added = entries.len();
        self.queue.extend(entries);
        self.status(
            format!(
                "已加入 {added} 条 · 队列共 {} 条",
                self.queue.entries().len()
            ),
            cx,
        );
    }

    pub fn queue_finished(&mut self, sent: bool, cx: &mut Context<Self>) -> Option<(usize, usize)> {
        let progress = self.queue.finish(sent);
        if sent {
            self.notice = None;
        }
        self.queue_cursor = self.queue_cursor.saturating_sub(usize::from(sent));
        self.queue_panel &= !self.queue.entries().is_empty();
        cx.notify();
        progress
    }

    pub(super) fn queue_key(
        &mut self,
        key: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.prevent_default();
        cx.stop_propagation();
        let ctrl = key.modifiers.control;
        match key.key.as_str() {
            "q" if ctrl && key.modifiers.shift => self.queue_panel = false,
            "escape" => self.queue_panel = false,
            "delete" if self.queue.clear() => {
                self.queue_cursor = 0;
                self.queue_panel = false;
                self.status("已清空队列".into(), cx);
            }
            "up" | "down" => {
                let step = if key.key == "up" { -1 } else { 1 };
                if ctrl {
                    if let Some(next) = self.queue.shift(self.queue_cursor, step) {
                        self.queue_cursor = next;
                    }
                } else {
                    self.queue_cursor = self
                        .queue_cursor
                        .saturating_add_signed(step)
                        .min(self.queue.entries().len().saturating_sub(1));
                }
                self.queue_scroll
                    .scroll_to_item(self.queue_cursor, ScrollStrategy::Nearest);
            }
            _ => return,
        }
        cx.notify();
    }

    pub(super) fn queue_view(&self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let count = self.queue.entries().len();
        let list = uniform_list(
            "queue",
            count,
            cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                range
                    .filter_map(|index| {
                        let (_, description) = this.queue.entries().get(index)?;
                        Some(
                            div()
                                .id(("queued", index))
                                .h(px(32.))
                                .px(px(9.))
                                .flex()
                                .items_center()
                                .rounded_md()
                                .gap(px(8.))
                                .when(this.queue_cursor == index, |d| {
                                    d.bg(cx.theme().blue.opacity(0.14))
                                })
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.queue_cursor = index;
                                    cx.notify();
                                }))
                                .child(
                                    div()
                                        .w(px(40.))
                                        .text_color(cx.theme().blue)
                                        .child((index + 1).to_string()),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .child(description.clone()),
                                ),
                        )
                    })
                    .collect()
            }),
        )
        .track_scroll(&self.queue_scroll)
        .h(px((count.min(8) * 32) as f32));
        div()
            .absolute()
            .inset_0()
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .bg(black().opacity(0.19))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .w(px(425.))
                    .max_w_full()
                    .rounded(px(10.))
                    .p(px(14.))
                    .gap(px(10.))
                    .bg(theme.background)
                    .border_1()
                    .border_color(theme.border)
                    .shadow_lg()
                    .text_size(px(13.))
                    .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                        this.queue_panel = false;
                        cx.notify();
                    }))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(format!("粘贴队列 · {count} 条")),
                    )
                    .when(count == 0, |d| d.child("选中历史条目，按 Ctrl+Q 加入队列"))
                    .when(count > 0, |d| d.child(list))
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(theme.muted_foreground)
                            .child("↑ ↓ 选择     Ctrl+↑ ↓ 调序     Delete 清空     Esc 返回"),
                    ),
            )
            .into_any_element()
    }
}
