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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Cursor {
    Index(usize),
    FromEnd(usize),
}

impl Cursor {
    pub(super) fn step(self, step: isize) -> Self {
        match (self, step) {
            (_, isize::MIN) => Self::Index(0),
            (_, isize::MAX) => Self::FromEnd(0),
            (Self::Index(index), _) => Self::Index(index.saturating_add_signed(step)),
            (Self::FromEnd(back), _) => Self::FromEnd(back.saturating_add_signed(-step)),
        }
    }

    fn resolve(self, total: usize, exact: bool) -> Option<usize> {
        let last = total.saturating_sub(1);
        match self {
            Self::Index(index) if exact || index < last => Some(index.min(last)),
            Self::FromEnd(back) if exact => Some(last.saturating_sub(back)),
            _ => None,
        }
    }
}

impl QuickPasteWindow {
    pub(super) fn replacing(&self) -> bool {
        self.debounce.task.is_some() || self.pending.contains(&0)
    }

    fn clear_rows(&mut self) {
        self.pages.clear();
        self.total = 0;
        self.exact = true;
        self.selected = 0;
        self.scroll.scroll_to_item_strict(0, ScrollStrategy::Top);
    }

    fn cancel_reads(&mut self) {
        self.refresh_pending = false;
        self.retry = None;
        self.count_failed = false;
        self.wheel = None;
        self.burst = None;
        self.hover_task = None;
        self.hovered = None;
        self.drag_source = None;
        self.inspecting = None;
        self.original = false;
        self.cancel_actions();
        self.next_cursor = Some((Cursor::Index(0), false));
        self.version = self.search.reset();
        self.pending.clear();
        self.search_error = None;
        self.selection.clear(0);
        if matches!(self.panel, Some(Panel::Menu(_))) {
            self.panel = None;
        }
    }

    pub(super) fn typed(&mut self, cx: &mut Cx) {
        self.restoring = None;
        self.floating.dismiss(cx);
        self.cancel_selection();
        self.invalidations = 0;
        let value = self.input.read(cx).value();
        let delay = self.debounce.delay(Instant::now(), value);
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

    pub fn reload(&mut self, cx: &mut Cx) {
        self.restoring = None;
        self.cancel_selection();
        self.invalidations = 0;
        self.reload_background(cx);
    }

    pub(super) fn reload_background(&mut self, cx: &mut Cx) {
        self.floating.dismiss(cx);
        self.debounce.cancel();
        self.cancel_reads();
        self.submit_search(cx);
    }

    fn submit_search(&mut self, cx: &mut Cx) {
        match Filter::parse(
            self.input.read(cx).value(),
            self.group,
            self.config.hide_pinned,
        ) {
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
        let read = if offset == 0
            && let Some(bookmark) = self.restoring
        {
            Read::Resume(bookmark)
        } else if offset == 0 && self.invalidations >= 2 {
            Read::ConsistentFirst
        } else {
            Read::Page(offset)
        };
        if !self.refresh_pending
            && !self.replacing()
            && (offset == 0 || !self.pages.iter().any(|p| p.offset == offset))
            && self.pending.insert(offset)
            && !self.search.request(self.version, &self.filter, read)
        {
            self.pending.remove(&offset);
            self.cancel_actions();
            self.clear_rows();
            self.search_error = Some(SearchError::Stopped);
        }
    }

    pub(super) fn move_to(&mut self, target: Cursor, extend: bool, cx: &mut Cx) {
        let Some(index) = target.resolve(self.total, self.exact) else {
            // The final slot is a loading indicator, never an actionable offset.
            let from_end = matches!(target, Cursor::FromEnd(_));
            if from_end && self.count_failed {
                self.warn(t::popup::count_failed().into(), cx);
                return;
            }
            self.deferred_cursor = Some((target, extend));
            if from_end {
                self.search.prioritize_total(self.version, true);
            } else {
                self.request(self.total.saturating_sub(1));
            }
            return;
        };
        if extend && self.total > 0 {
            self.extend(index, cx);
        } else {
            self.selection.clear(index);
            self.selected = index;
        }
        if self.total != 0 && self.page(index).is_none() {
            self.request(index / PAGE * PAGE);
        }
        self.regions.selection(cx);
        self.scroll.scroll_to_item(index, ScrollStrategy::Nearest);
        cx.notify();
    }

    fn resume_navigation(&mut self, cx: &mut Cx) {
        if let Some((target, extend)) = self.deferred_cursor.take() {
            self.move_to(target, extend, cx);
        }
        self.resume_choice();
    }

    pub(super) fn history_changed(&mut self, cx: &mut Cx) {
        self.pending.clear();
        self.cancel_actions();
        self.selection.waiting = false;
        self.refresh_pending = true;
        if self.retry.is_some() {
            return;
        }
        self.invalidations = self.invalidations.saturating_add(1);
        if self.interacting() {
            // The ordinary render loop resumes once a menu or selection closes.
            self.status(t::pending_refresh().into(), cx);
            return;
        }
        self.warn(t::changed().into(), cx);
        // Coalesce writes without pinning a read transaction during the quiet period.
        let timer = cx.background_executor().timer(Duration::from_millis(100));
        self.retry = Some(cx.spawn(async move |view, cx| {
            timer.await;
            let _ = view.update(cx, |this, cx| {
                this.retry = None;
                this.refresh(cx);
            });
        }));
    }

    pub fn receive_total(&mut self, version: u64, result: clip_store::Result<usize>, cx: &mut Cx) {
        if self.version != version || self.exact || self.retry.is_some() {
            return;
        }
        match result {
            Ok(total) => {
                self.total = total;
                self.exact = true;
                self.invalidations = 0;
                self.resume_navigation(cx);
                self.regions.list(cx);
                self.regions.footer(cx);
                cx.notify();
            }
            Err(clip_store::StoreError::HistoryChanged) => self.history_changed(cx),
            Err(error) => {
                self.count_failed = true;
                if matches!(self.deferred_cursor, Some((Cursor::FromEnd(_), _))) {
                    self.cancel_actions();
                }
                self.warn(error.to_string(), cx);
            }
        }
    }

    pub fn receive(&mut self, version: u64, result: clip_store::Result<Page>, cx: &mut Cx) {
        if self.version != version || self.retry.is_some() {
            return;
        }
        match result {
            Ok(page) => {
                self.pending.remove(&page.offset);
                if !self.active && !page.first {
                    // A terminal page can supersede the worker's pending count.
                    if let Extent::Exact(total) = page.extent {
                        self.receive_total(version, Ok(total), cx);
                    }
                    return;
                }
                let first = page.first;
                let selected_page = page.offset / PAGE == self.selected / PAGE;
                let mut viewport = None;
                if first {
                    if let Some(bookmark) = self.restoring.take()
                        && let Some([selected, top]) = page.restored
                        && self
                            .next_cursor
                            .is_none_or(|cursor| cursor == (Cursor::Index(0), false))
                    {
                        if selected.is_none() && bookmark.selected.is_some() {
                            self.pending_choice = None;
                        }
                        self.next_cursor =
                            Some((Cursor::Index(selected.or(top).unwrap_or(0)), false));
                        viewport = top.map(|row| (row, bookmark.fraction));
                    }
                    let cursor = self.next_cursor.take().unwrap_or_else(|| {
                        let previous = (self.selected > 0)
                            .then(|| self.display_row(self.selected))
                            .flatten();
                        let index = previous.and_then(|old| {
                            page.rows.iter().position(|row| row.replay == old.replay)
                        });
                        (Cursor::Index(index.unwrap_or(0)), false)
                    });
                    self.clear_rows();
                    self.deferred_cursor = Some(cursor);
                }
                if first || !self.exact {
                    match page.extent {
                        Extent::Exact(n) => {
                            self.total = n;
                            self.exact = true;
                            self.invalidations = 0;
                        }
                        Extent::AtLeast(n) => {
                            self.total = self.total.max(n);
                            self.exact = false;
                        }
                    }
                    self.regions.footer(cx);
                }
                cache_page(&mut self.pages, self.selected, page);
                self.resume_navigation(cx);
                if let Some((top, fraction)) = viewport {
                    self.align_viewport(top, fraction);
                }
                if first && self.total == 0 {
                    self.regions.scope(cx);
                }
                if !first && !selected_page {
                    self.regions.list(cx);
                    return;
                }
            }
            Err(clip_store::StoreError::HistoryChanged) => self.history_changed(cx),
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
    if let Some(cached) = pages.iter_mut().find(|cached| cached.offset == page.offset) {
        *cached = page;
        return;
    }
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
    use super::{Cursor, Debounce, Duration, Instant};

    #[test]
    fn pending_navigation_never_selects_the_probe_or_clamps_to_a_partial_tail() {
        let cursor = Cursor::Index(95);
        assert_eq!(cursor.resolve(97, false), Some(95));
        assert_eq!(cursor.step(1).resolve(97, false), None);
        assert_eq!(cursor.step(1).resolve(193, false), Some(96));
        let tail = cursor.step(isize::MAX);
        assert_eq!(tail.resolve(97, false), None);
        assert_eq!(tail.step(-2).resolve(97, false), None);
        assert_eq!(tail.step(-2).resolve(100_000, true), Some(99_997));
        assert_eq!(tail.step(1).resolve(100_000, true), Some(99_999));
        assert_eq!(tail.step(isize::MIN), Cursor::Index(0));
    }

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
