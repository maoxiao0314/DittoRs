use super::{Cx, Message, QuickPasteWindow};
use crate::i18n as t;
use crate::ui::{ActiveTheme, Icon, IconName, tooltip::Tooltip};
use crate::{design, preview::Preview};
use clip_core::{model::ClipLabel, query::Term};
use gpui_kit::base::{h_flex, v_flex};
use gpui_kit::{prelude::FluentBuilder as _, *};

impl QuickPasteWindow {
    fn can_hover(&self) -> bool {
        self.active
            && ((self.preview_open && !self.interacting())
                || (self.can_float() && !self.selection.waiting))
            && self.wheel.is_none()
            && self.burst.is_none()
            && self.pending_choice.is_none()
            && self.deferred_cursor.is_none()
    }

    pub(super) fn hover_row(&mut self, index: usize, id: i64, cx: &mut Cx) {
        if (self.preview_open && self.selected == index) || !self.can_hover() {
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
        let pause = if self.floating.mounted() { 42 } else { 180 };
        let delay = cx
            .background_executor()
            .timer(std::time::Duration::from_millis(pause));
        self.hover_task = Some((
            id,
            cx.spawn(async move |this, cx| {
                delay.await;
                let _ = this.update(cx, |view, cx| view.finish_hover(index, id, cx));
            }),
        ));
    }

    pub(super) fn finish_hover(&mut self, index: usize, id: i64, cx: &mut Cx) {
        if self.hovered != Some(id)
            || !self.can_hover()
            || self.get(index).is_none_or(|row| row.id != id)
        {
            return;
        }
        if self.preview_open {
            self.selected = index;
            self.regions.selection(cx);
            self.selection.clear(index);
        } else {
            self.float_hover(index, id);
        }
        cx.notify();
    }

    pub fn set_preview(&mut self, enabled: bool, cx: &mut Cx) {
        self.hover_task = None;
        self.floating.dismiss(cx);
        self.preview_open = enabled;
        self.regions.all(cx);
        self.preview_failed = false;
        self.inspecting = None;
        self.original = false;
        cx.notify();
    }

    pub(crate) fn zoom_image(&mut self, id: i64, delta: f32, cx: &mut Cx) {
        if let Some(preview) = self.preview.as_mut().filter(|p| p.id == id) {
            preview.zoom_by(delta);
            self.floating.refresh(cx);
            self.regions.preview(cx);
            cx.notify();
        }
    }

    pub fn toggle_zoom(&mut self, cx: &mut Cx) {
        self.original = !self.original;
        self.regions.preview(cx);
        cx.notify();
    }

    pub(crate) fn clear_images(&mut self, window: &mut Window, cx: &mut Cx) {
        self.floating.dismiss(cx);
        self.clear_preview(window, cx);
        self.thumbs.clear(window, cx);
    }

    pub(super) fn clear_preview(&mut self, window: &mut Window, cx: &mut Cx) {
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
            && (self.preview_open || self.floating_requested())
            && self.text_edit.is_none()
            && !self.private.open
            && self.settings.focus.is_none()
    }

    pub(super) fn preview_id(&self) -> Option<i64> {
        self.preview_row()
            .filter(|_| self.preview_visible())
            .map(|r| r.id)
    }

    pub(super) fn sync_preview(&mut self, window: &mut Window, cx: &mut Cx) {
        self.sync_floating(window, cx);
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
            if self.preview_failed {
                self.floating.dismiss(cx);
            }
        }
    }

    pub fn inspected(&mut self, ticket: u64, result: Result<Box<Preview>>, cx: &mut Cx) {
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
            Ok(preview) if preview.sensitive && self.floating_requested() => {
                self.floating.dismiss(cx);
                cx.notify();
                return;
            }
            Ok(preview) => {
                self.thumbs.remember(&preview, cx);
                self.preview_failed = preview.image.is_none()
                    && self
                        .preview_row()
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
        if self.preview_failed {
            self.floating.dismiss(cx);
        } else if self.floating_requested() {
            // OCR and edits can change the dimensions of the same row.
            self.floating.remeasure();
            cx.notify();
        }
    }

    pub fn invalidate_clip(&mut self, id: i64, cx: &mut Cx) {
        self.thumbs.invalidate(id, cx);
        self.regions.list(cx);
        if self.inspecting.is_some_and(|(current, _)| current == id) {
            self.regions.preview(cx);
            self.inspecting = None;
            cx.notify();
        }
    }

    pub fn indexed(&mut self, id: i64, cx: &mut Cx) {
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

    pub(super) fn sidebar(&self, window: &mut Window, cx: &Cx) -> AnyElement {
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
            Some(preview) => {
                preview.render(window, cx, self.active_ocr_language(), self.layout.small)
            }
            None if self.preview_failed => h_flex()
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
            None => v_flex()
                .id("preview-loading")
                .mx(px(16.))
                .rounded(px(design::CORNER))
                .bg(theme.popover)
                .border_1()
                .border_color(theme.border)
                .gap(px(12.))
                .p(px(16.))
                .children([0.8, 0.55, 0.7].map(|width| {
                    div()
                        .w(relative(width))
                        .h(px(8.))
                        .rounded(px(4.))
                        .bg(theme.muted)
                }))
                .tooltip(Tooltip::lazy(t::loading))
                .into_any_element(),
        };
        v_flex()
            .w_full()
            .h_full()
            .flex_none()
            .bg(theme.muted)
            .border_l_1()
            .border_color(theme.border)
            .overflow_hidden()
            .child(
                h_flex()
                    .h(px(if self.layout.small { 36. } else { 48. }))
                    .flex_none()
                    .pl(px(if self.layout.small { 12. } else { 16. }))
                    .pr(px(12.))
                    .gap(px(8.))
                    .text_size(px(12.))
                    .text_color(theme.muted_foreground)
                    .child(icon.with_size(px(16.)).text_color(color))
                    .child(
                        super::truncated_label()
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
                        super::close_button("close-preview", t::collapse(), cx).on_click(
                            cx.listener(|this, _, _, _| {
                                let _ = this.ui.try_send(Message::Preview(false));
                            }),
                        ),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .pb(px(if self.layout.small { 8. } else { 16. }))
                    .child(body),
            )
            .into_any_element()
    }

    pub fn enqueued(&mut self, entries: Vec<(clip_store::ReplayKey, ClipLabel)>, cx: &mut Cx) {
        let added = entries.len();
        self.queue.extend(entries);
        self.regions.chrome(cx);
        self.status(t::enqueued(added, self.queue.entries().len()), cx);
    }

    pub fn queue_load_failed(
        &mut self,
        error: &(dyn std::error::Error + 'static),
        cx: &mut Cx,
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

    pub fn queue_finished(&mut self, sent: bool, cx: &mut Cx) -> Option<(usize, usize)> {
        let progress = self.queue.finish(sent);
        if sent {
            self.notice = None;
        }
        self.queue_cursor = self.queue_cursor.saturating_sub(usize::from(sent));
        self.queue_updated(cx);
        progress
    }

    fn queue_updated(&mut self, cx: &mut Cx) {
        self.regions.chrome(cx);
        self.queue_panel &= !self.queue.entries().is_empty();
        cx.notify();
    }

    pub(super) fn queue_key(&mut self, key: &Keystroke, window: &mut Window, cx: &mut Cx) {
        window.prevent_default();
        cx.stop_propagation();
        let primary = design::primary_modifier(key.modifiers);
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
                if primary {
                    if let Some(next) = self.queue.shift(self.queue_cursor, step) {
                        self.queue_cursor = next;
                    }
                } else {
                    self.queue_cursor =
                        super::step_cursor(self.queue_cursor, self.queue.entries().len(), step);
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

    pub(super) fn queue_view(&self, cx: &Cx) -> AnyElement {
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
                            super::panel::list_entry(("queued", index), ROW, selected, cx)
                                .pr(px(12.))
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
                                .child(super::truncated_label().child(t::label(description))),
                        )
                    })
                    .collect()
            }),
        )
        .track_scroll(&self.queue_scroll)
        .w_full()
        .h(px(count.min(8) as f32 * ROW))
        .min_h_0();
        let card = v_flex()
            .w(px(448.))
            .p(px(16.))
            .gap(px(12.))
            .text_color(theme.foreground)
            .child(
                h_flex()
                    .flex_none()
                    .window_control_area(WindowControlArea::Drag)
                    .gap(px(8.))
                    .child(
                        design::AppIcon::Queue
                            .icon()
                            .with_size(px(18.))
                            .text_color(theme.primary),
                    )
                    .child(
                        super::truncated_label()
                            .text_size(px(15.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(t::queue_title(count)),
                    )
                    .child(
                        super::close_button("queue-close", t::settings::back(), cx).on_click(
                            cx.listener(|this, _, window, cx| {
                                this.dismiss_queue(window, cx);
                            }),
                        ),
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
            });
        self.modal_view(card, true, cx)
    }
}
