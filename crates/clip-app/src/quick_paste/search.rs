use super::*;
use std::time::{Duration, Instant};

#[derive(Default)]
pub(super) struct Debounce {
    last: Option<Instant>,
    pub(super) task: Option<Task<()>>,
}

impl Debounce {
    fn delay(&mut self, now: Instant, text: &str) -> Duration {
        if text.trim().is_empty() {
            self.cancel();
            return Duration::ZERO;
        }
        let rapid = self
            .last
            .replace(now)
            .is_some_and(|prev| now.duration_since(prev) < Duration::from_millis(100));
        Duration::from_millis(if rapid { 45 } else { 30 })
    }

    pub(super) fn cancel(&mut self) {
        self.last = None;
        self.task = None;
    }
}

impl QuickPasteWindow {
    pub(super) fn replacing(&self) -> bool {
        self.debounce.task.is_some() || self.pending.contains(&0)
    }

    fn clear_rows(&mut self) {
        self.pages.clear();
        self.total = 0;
        self.selected = 0;
        self.scroll.scroll_to_item_strict(0, ScrollStrategy::Top);
    }

    fn cancel_reads(&mut self) {
        self.refresh_pending = false;
        self.wheel = None;
        self.burst = None;
        self.hover_task = None;
        self.hovered = None;
        self.drag_source = None;
        self.inspecting = None;
        self.original = false;
        self.cancel_actions();
        self.next_cursor = Some((0, false));
        self.version = self.search.reset();
        self.pending.clear();
        self.search_error = None;
        self.selection.clear(0);
        if matches!(self.panel, Some(Panel::Menu(_))) {
            self.panel = None;
        }
    }

    pub(super) fn typed(&mut self, cx: &mut Context<Self>) {
        let value = self.input.read(cx).value();
        let delay = self.debounce.delay(Instant::now(), &value);
        if delay.is_zero() {
            self.reload(cx);
            return;
        }
        // Keep the rendered page, but revoke all actions and pending reads immediately.
        let first = !self.replacing();
        self.cancel_reads();
        let version = self.version;
        let timer = cx.background_executor().timer(delay);
        self.debounce.task = Some(cx.spawn(async move |view, cx| {
            timer.await;
            let _ = view.update(cx, |this, cx| {
                if this.version == version {
                    this.debounce.task = None;
                    this.submit_search(cx);
                }
            });
        }));
        if first {
            self.regions.footer(cx);
        }
    }

    pub fn reload(&mut self, cx: &mut Context<Self>) {
        self.debounce.cancel();
        self.cancel_reads();
        self.submit_search(cx);
    }

    fn submit_search(&mut self, cx: &mut Context<Self>) {
        match Filter::parse(&self.input.read(cx).value(), self.group) {
            Ok(filter) => {
                self.filter = Arc::new(filter);
                self.request(0);
            }
            Err(error) => {
                self.clear_rows();
                self.filter = Arc::default();
                self.search_error = Some(SearchError::Query(error));
            }
        }
        self.regions.chrome(cx);
        if self.total == 0 {
            self.regions.selection(cx);
        }
        cx.notify();
    }

    pub(super) fn request(&mut self, offset: usize) {
        if !self.refresh_pending
            && !self.replacing()
            && (offset == 0 || !self.pages.iter().any(|p| p.offset == offset))
            && self.pending.insert(offset)
            && !self
                .search
                .request(self.version, &self.filter, Read::Page(offset))
        {
            self.pending.remove(&offset);
            self.clear_rows();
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
                if !self.active && page.offset != 0 {
                    return;
                }
                let first = page.total.is_some();
                let selected_page = page.offset / PAGE == self.selected / PAGE;
                if let Some(total) = page.total {
                    let (index, extend) = self.next_cursor.take().unwrap_or_else(|| {
                        // A background update can reorder the first page under the selection.
                        let current = (self.selected > 0)
                            .then(|| self.display_row(self.selected))
                            .flatten();
                        let index = current
                            .and_then(|old| page.rows.iter().position(|row| row.id == old.id));
                        (index.unwrap_or(0), false)
                    });
                    self.clear_rows();
                    self.total = total;
                    if index != 0 && total > 0 {
                        let index = index.min(total - 1);
                        if extend {
                            self.extend(index, cx);
                        } else {
                            self.selected = index;
                            self.selection.clear(index);
                        }
                        self.scroll.scroll_to_item(index, ScrollStrategy::Nearest);
                    }
                }
                cache_page(&mut self.pages, self.selected, page);
                if !self.selection.waiting
                    && let Some((index, paste)) = self.pending_choice.take()
                    && !self.panel_open()
                {
                    self.choose(index, paste);
                }
                if first && self.total == 0 {
                    self.regions.scope(cx);
                }
                if !first && !selected_page {
                    self.regions.list(cx);
                    return;
                }
            }
            Err(clip_store::StoreError::HistoryChanged) => {
                self.pending.clear();
                self.cancel_actions();
                self.refresh(cx);
                if self.refresh_pending {
                    self.status(t::pending_refresh().into(), cx);
                } else {
                    self.warn(t::changed().into(), cx);
                }
            }
            Err(error) => {
                self.cancel_reads();
                self.clear_rows();
                self.search_error = Some(SearchError::Store(error));
                self.regions.chrome(cx);
            }
        }
        self.regions.selection(cx);
        cx.notify();
    }

    pub(super) fn get(&self, index: usize) -> Option<&HistoryRow> {
        if self.replacing() {
            return None;
        }
        self.display_row(index)
    }

    pub(super) fn display_row(&self, index: usize) -> Option<&HistoryRow> {
        self.page(index)?.rows.get(index % PAGE)
    }

    pub(super) fn page(&self, index: usize) -> Option<&Page> {
        let offset = index / PAGE * PAGE;
        self.pages.iter().find(|p| p.offset == offset)
    }
}

pub(super) fn cache_page(pages: &mut VecDeque<Page>, selected: usize, page: Page) {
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

#[cfg(test)]
mod tests {
    use super::{Debounce, Duration, Instant};

    #[test]
    fn typing_coalesces_and_explicit_changes_cancel_delay() {
        let mut input = Debounce::default();
        let start = Instant::now();
        assert_eq!(input.delay(start, "ab"), Duration::from_millis(30));
        assert_eq!(
            input.delay(start + Duration::from_millis(18), "abc"),
            Duration::from_millis(45)
        );
        assert_eq!(
            input.delay(start + Duration::from_millis(20), ""),
            Duration::ZERO
        );
        assert_eq!(
            input.delay(start + Duration::from_millis(21), "x"),
            Duration::from_millis(30)
        );
        input.cancel();
        assert!(input.last.is_none());
        assert!(input.task.is_none());
    }
}
