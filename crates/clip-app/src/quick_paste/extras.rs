use super::{Message, QuickPasteWindow};
use crate::i18n as t;
use crate::{design, preview::Preview};
use clip_core::{model::ClipLabel, query::Term};
use gpui_kit::{
    component::{ActiveTheme, Icon, IconName, Sizable, tooltip::Tooltip},
    prelude::FluentBuilder as _,
    *,
};

impl QuickPasteWindow {
    fn can_hover(&self) -> bool {
        self.active
            && self.preview_open
            && self.wheel.is_none()
            && self.burst.is_none()
            && self.pending_choice.is_none()
            && self.deferred_cursor.is_none()
            && !self.interacting()
    }

    pub(super) fn hover_row(&mut self, index: usize, id: i64, cx: &mut Context<Self>) {
        if self.selected == index || !self.can_hover() {
            self.hover_task = None;
            return;
        }
        if self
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
                    if view.can_hover() && view.get(index).is_some_and(|row| row.id == id) {
                        view.selected = index;
                        view.regions.selection(cx);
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
        self.regions.all(cx);
        self.preview_failed = false;
        self.inspecting = None;
        self.original = false;
        cx.notify();
    }

    pub(crate) fn zoom_image(&mut self, id: i64, delta: f32, cx: &mut Context<Self>) {
        if let Some(preview) = self.preview.as_mut().filter(|p| p.id == id) {
            preview.zoom_by(delta);
            self.regions.preview(cx);
            cx.notify();
        }
    }

    pub fn toggle_zoom(&mut self, cx: &mut Context<Self>) {
        self.original = !self.original;
        self.regions.preview(cx);
        cx.notify();
    }

    pub(super) fn clear_images(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.clear_preview(window, cx);
        self.thumbs.clear(window, cx);
    }

    pub(super) fn clear_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.thumbs.cancel_preview();
        self.preview_ticket += 1;
        self.preview_failed = false;
        self.inspecting = None;
        if let Some(old) = self.preview.take()
            && let Some(image) = old.image
        {
            self.thumbs.release(image, Some(window), cx);
        }
    }

    fn preview_visible(&self) -> bool {
        self.active
            && self.preview_open
            && self.text_edit.is_none()
            && !self.private.open
            && self.settings.focus.is_none()
    }

    fn preview_id(&self) -> Option<i64> {
        self.get(self.selected)
            .filter(|_| self.preview_visible())
            .map(|r| r.id)
    }

    pub(super) fn sync_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_hover() {
            self.hover_task = None;
        }
        if self.replacing() && self.preview_visible() {
            return;
        }
        let selected = self.preview_id();
        if self.inspecting.is_some_and(|(id, _)| Some(id) != selected) {
            self.original = false;
        }
        let next = selected.map(|id| (id, self.original));
        if next == self.inspecting && (next.is_some() || self.preview.is_none()) {
            return;
        }
        // Keep the thumbnail on screen until its replacement is ready.
        if self
            .preview
            .as_ref()
            .is_some_and(|p| Some(p.id) == selected)
        {
            self.preview_ticket += 1;
        } else {
            self.clear_preview(window, cx);
        }
        self.inspecting = next;
        self.preview_failed = false;
        if let Some((id, original)) = next {
            self.preview_failed = !self.thumbs.inspect(
                self.preview_ticket,
                id,
                original,
                cx.theme().highlight_theme.clone(),
                &self.ui,
            );
        }
    }

    pub fn inspected(&mut self, ticket: u64, result: Result<Box<Preview>>, cx: &mut Context<Self>) {
        if self.replacing() || ticket != self.preview_ticket || self.inspecting.is_none() {
            return;
        }
        // Input can change the selection before the next frame advances the ticket.
        if self.preview_id().map(|id| (id, self.original)) != self.inspecting {
            self.inspecting = None;
            cx.notify();
            return;
        }
        match result {
            Ok(preview) => {
                self.thumbs.remember(&preview, cx);
                self.preview_failed = preview.image.is_none()
                    && self
                        .get(self.selected)
                        .is_some_and(|row| row.kind == super::FormatKind::Image);
                if let Some(old) = self.preview.replace(preview)
                    && let Some(image) = old.image
                {
                    self.thumbs.release(image, None, cx);
                }
            }
            Err(e) => {
                self.preview_failed = true;
                self.warn(t::preview_failed(e), cx);
            }
        }
        self.regions.preview(cx);
    }

    pub fn invalidate_clip(&mut self, id: i64, cx: &mut Context<Self>) {
        self.thumbs.invalidate(id, cx);
        self.regions.list(cx);
        if self.inspecting.is_some_and(|(current, _)| current == id) {
            self.regions.preview(cx);
            self.inspecting = None;
            cx.notify();
        }
    }

    pub fn indexed(&mut self, id: i64, cx: &mut Context<Self>) {
        self.invalidate_clip(id, cx);
        if self
            .filter
            .query
            .terms
            .iter()
            .any(|t| matches!(t, Term::Text(_) | Term::Ocr(_)))
        {
            self.refresh(cx);
        }
    }

    pub(super) fn sidebar(&self, window: &mut Window, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let row = self.get(self.selected);
        let (icon, color) = row.map_or_else(
            || (Icon::new(IconName::FileText), theme.muted_foreground),
            |row| super::clip_icon(row.kind, &t::label(&row.preview), theme),
        );
        let title = self.preview.as_ref().map_or_else(
            || {
                row.map_or_else(t::popup::preview, |row| t::kind(row.kind))
                    .to_owned()
            },
            |preview| preview.caption(),
        );
        let body = match &self.preview {
            Some(preview) => preview.render(window, cx),
            None if self.preview_failed => div()
                .flex()
                .items_center()
                .gap(px(8.))
                .p(px(16.))
                .text_color(theme.muted_foreground)
                .text_size(px(13.))
                .child(
                    Icon::new(IconName::CircleAlert)
                        .with_size(px(16.))
                        .text_color(theme.warning),
                )
                .child(t::unavailable())
                .into_any_element(),
            None => div()
                .id("preview-loading")
                .mx(px(16.))
                .rounded(px(design::CORNER))
                .bg(theme.popover)
                .border_1()
                .border_color(theme.border)
                .flex()
                .flex_col()
                .gap(px(12.))
                .p(px(16.))
                .children([0.8, 0.55, 0.7].map(|width| {
                    div()
                        .w(relative(width))
                        .h(px(8.))
                        .rounded(px(4.))
                        .bg(theme.muted)
                }))
                .tooltip(|window, cx| Tooltip::new(t::loading()).build(window, cx))
                .into_any_element(),
        };
        div()
            .w_full()
            .h_full()
            .flex_none()
            .flex()
            .flex_col()
            .bg(theme.muted)
            .border_l_1()
            .border_color(theme.border)
            .overflow_hidden()
            .child(
                div()
                    .h(px(48.))
                    .flex_none()
                    .pl(px(16.))
                    .pr(px(12.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .text_size(px(12.))
                    .text_color(theme.muted_foreground)
                    .child(icon.with_size(px(16.)).text_color(color))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(14.))
                            .text_color(theme.foreground)
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(title),
                    )
                    .when(self.preview_failed, |d| {
                        d.child(
                            div()
                                .id("retry-preview")
                                .cursor_pointer()
                                .px(px(8.))
                                .py(px(4.))
                                .rounded(px(design::SMALL))
                                .hover(|s| s.bg(theme.list_active))
                                .text_color(theme.primary)
                                .child(t::retry())
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.inspecting = None;
                                    cx.notify();
                                })),
                        )
                    })
                    .child(
                        div()
                            .id("close-preview")
                            .cursor_pointer()
                            .rounded(px(design::SMALL))
                            .size(px(28.))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .hover(|s| s.bg(theme.list_active).text_color(theme.primary))
                            .tooltip(|window, cx| Tooltip::new(t::collapse()).build(window, cx))
                            .child(Icon::new(IconName::Close).with_size(px(15.)))
                            .on_click(cx.listener(|this, _, _, _| {
                                let _ = this.ui.try_send(Message::Preview(false));
                            })),
                    ),
            )
            .child(div().flex_1().min_h_0().w_full().pb(px(16.)).child(body))
            .into_any_element()
    }

    pub fn enqueued(
        &mut self,
        entries: Vec<(clip_store::ReplayKey, ClipLabel)>,
        cx: &mut Context<Self>,
    ) {
        let added = entries.len();
        self.queue.extend(entries);
        self.regions.chrome(cx);
        self.status(t::enqueued(added, self.queue.entries().len()), cx);
    }

    pub fn queue_load_failed(
        &mut self,
        error: &(dyn std::error::Error + 'static),
        cx: &mut Context<Self>,
    ) -> String {
        if matches!(
            error.downcast_ref::<clip_store::StoreError>(),
            Some(clip_store::StoreError::HistoryChanged)
        ) {
            self.queue.discard_reserved();
            self.queue_cursor = 0;
            self.queue_updated(cx);
            t::queue_stale().into()
        } else {
            self.queue_finished(false, cx);
            t::queued_failed(&error.to_string())
        }
    }

    pub fn queue_finished(&mut self, sent: bool, cx: &mut Context<Self>) -> Option<(usize, usize)> {
        let progress = self.queue.finish(sent);
        if sent {
            self.notice = None;
        }
        self.queue_cursor = self.queue_cursor.saturating_sub(usize::from(sent));
        self.queue_updated(cx);
        progress
    }

    fn queue_updated(&mut self, cx: &mut Context<Self>) {
        self.regions.chrome(cx);
        self.queue_panel &= !self.queue.entries().is_empty();
        cx.notify();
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
            _ if super::actions::shortcut(&self.config, &key.key, key.modifiers)
                == Some(super::Command::QueuePanel) =>
            {
                self.queue_panel = false
            }
            "escape" => self.queue_panel = false,
            "delete" if self.queue.clear() => {
                self.queue_cursor = 0;
                self.queue_panel = false;
                self.status(t::queue_cleared().into(), cx);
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
        if self.queue_panel {
            cx.notify();
        } else {
            self.focus(window, cx);
        }
    }

    pub(super) fn queue_view(&self, cx: &Context<Self>) -> AnyElement {
        const ROW: f32 = 40.;
        let theme = cx.theme();
        let count = self.queue.entries().len();
        let list = uniform_list(
            "queue",
            count,
            cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                range
                    .filter_map(|index| {
                        let (_, description) = this.queue.entries().get(index)?;
                        let selected = this.queue_cursor == index;
                        let theme = cx.theme();
                        Some(
                            div()
                                .id(("queued", index))
                                .w_full()
                                .h(px(ROW))
                                .pr(px(12.))
                                .flex()
                                .items_center()
                                .rounded(px(design::CORNER))
                                .gap(px(8.))
                                .when(selected, |d| d.bg(theme.list_active))
                                .when(!selected, |d| d.hover(|s| s.bg(theme.list_hover)))
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.queue_cursor = index;
                                    cx.notify();
                                }))
                                .child(
                                    div()
                                        .w(px(3.))
                                        .h(px(20.))
                                        .flex_none()
                                        .rounded(px(2.))
                                        .when(selected, |d| d.bg(theme.primary)),
                                )
                                .child(
                                    div()
                                        .font(design::mono())
                                        .min_w(px(24.))
                                        .flex_none()
                                        .text_size(px(12.))
                                        .text_color(if selected {
                                            theme.primary
                                        } else {
                                            theme.muted_foreground
                                        })
                                        .child((index + 1).to_string()),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .child(t::label(description)),
                                ),
                        )
                    })
                    .collect()
            }),
        )
        .track_scroll(&self.queue_scroll)
        .w_full()
        .h(px(count.min(8) as f32 * ROW))
        .min_h_0();
        div()
            .absolute()
            .inset_0()
            .occlude()
            .track_focus(&self.modal)
            .flex()
            .items_center()
            .justify_center()
            .p(px(16.))
            .bg(black().opacity(0.22))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .w(px(448.))
                    .max_w_full()
                    .max_h_full()
                    .rounded(px(12.))
                    .p(px(16.))
                    .gap(px(12.))
                    .bg(theme.popover)
                    .border_1()
                    .border_color(theme.border)
                    .shadow_lg()
                    .text_size(px(13.))
                    .text_color(theme.foreground)
                    .on_mouse_down_out(cx.listener(|this, event, window, cx| {
                        if super::resize::in_grip(event, window) {
                            return;
                        }
                        this.queue_panel = false;
                        this.focus(window, cx);
                    }))
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .window_control_area(WindowControlArea::Drag)
                            .gap(px(8.))
                            .child(
                                Icon::empty()
                                    .data(include_bytes!("../../../../assets/icons/queue.svg"))
                                    .with_size(px(18.))
                                    .text_color(theme.primary),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(15.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(t::queue_title(count)),
                            )
                            .child(
                                div()
                                    .id("queue-close")
                                    .occlude()
                                    .cursor_pointer()
                                    .rounded(px(design::SMALL))
                                    .size(px(28.))
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_color(theme.muted_foreground)
                                    .hover(|s| s.bg(theme.list_hover).text_color(theme.primary))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.queue_panel = false;
                                        this.focus(window, cx);
                                    }))
                                    .tooltip(|window, cx| {
                                        Tooltip::new(t::settings::back()).build(window, cx)
                                    })
                                    .child(Icon::new(IconName::Close).with_size(px(15.))),
                            ),
                    )
                    .when(count == 0, |d| {
                        d.child(
                            div()
                                .py(px(20.))
                                .text_center()
                                .text_color(theme.muted_foreground)
                                .child(t::queue_hint()),
                        )
                    })
                    .when(count > 0, |d| {
                        d.child(list).child(
                            div()
                                .border_t_1()
                                .border_color(theme.border)
                                .pt(px(12.))
                                .flex_none()
                                .text_size(px(12.))
                                .text_color(theme.muted_foreground)
                                .child(t::queue_keys()),
                        )
                    }),
            )
            .with_animation("queue-panel", design::transition(), |d, progress| {
                d.opacity(0.65 + 0.35 * progress)
            })
            .into_any_element()
    }
}
