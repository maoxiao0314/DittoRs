use super::*;
use crate::history::Bookmark;
use zeroize::Zeroizing;

fn ordinary_query(text: &str, config: &clip_platform::Config) -> bool {
    let trimmed = text.trim_start();
    !trimmed.is_empty()
        && text.len() <= 4096
        && !trimmed.starts_with("/q ")
        && !trimmed.starts_with("\\q ")
        && config.policy.privacy.detect(text).is_none()
}

impl QuickPasteWindow {
    pub(crate) fn forget_position(&mut self) {
        self.bookmark = None;
        self.last_query = None;
        self.restoring = None;
    }

    pub(crate) fn session_locked(&mut self) {
        self.forget_position();
        if !self.config.remember_history_position {
            return;
        }
        self.active = false;
        self.group = None;
        self.previous = None;
    }

    pub(super) fn remember_position(&mut self, cx: &App) {
        if !self.config.remember_history_position || !self.active || self.bookmark.is_some() {
            return;
        }
        let field = self.input.read(cx);
        let query = field.value();
        if !query.is_empty() {
            if field.is_composing()
                || self.search_error.is_some()
                || !ordinary_query(query, &self.config)
            {
                return;
            }
            self.last_query = Some(Zeroizing::new(query.to_owned()));
        }
        // A hide during a pending restore must not replace the saved IDs with stale rows.
        if let Some(bookmark) = self.restoring.take() {
            self.bookmark = Some(bookmark);
            return;
        }
        let offset = self.scroll.0.borrow().base_handle.offset();
        let top = (-f32::from(offset.y) / self.row_height()).max(0.);
        self.bookmark = Some(Bookmark {
            group: self.group,
            selected: self.get(self.selected).map(|r| r.id),
            top: self.get(top as usize).map(|r| r.id),
            fraction: top.fract(),
        });
    }

    pub(super) fn resume_position(&mut self, window: &mut Window, cx: &mut Cx) {
        if self.panel_open() {
            return;
        }
        let Some(bookmark) = self.bookmark.take() else {
            return;
        };
        let query = self.last_query.take();
        if !self.config.remember_history_position
            || (bookmark.group.is_some() && self.tree.get(bookmark.group).is_none())
        {
            return;
        }
        if let Some(mut text) = query {
            if !ordinary_query(&text, &self.config) {
                return;
            }
            self.input.update(cx, |input, cx| {
                input.set_value(std::mem::take(&mut *text), window, cx)
            });
        }
        self.group = bookmark.group;
        self.restoring = Some(bookmark);
        self.reload_background(cx);
        self.regions.scope(cx);
    }

    pub(super) fn align_viewport(&mut self, top: usize, fraction: f32) {
        // The selected row may be off screen after wheel scrolling.
        let mut scroll = self.scroll.0.borrow_mut();
        scroll.deferred_scroll_to_item = None;
        scroll.base_handle.set_offset(point(
            px(0.),
            px(-(top as f32 + fraction) * self.row_height()),
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::ordinary_query;

    #[test]
    fn restore_only_ordinary_queries_not_secrets_or_aliases() {
        let config =
            clip_platform::Config::parse("[privacy]\nkeywords=['sensitive-sample']").unwrap();
        assert!(ordinary_query("中文 type:text", &config));
        for query in [
            "",
            "  ",
            " /q alias",
            "\\q secret",
            "密码：Synthetic-Zoo432",
            "sensitive-sample",
            &"a".repeat(4097),
        ] {
            assert!(!ordinary_query(query, &config));
        }
    }
}
