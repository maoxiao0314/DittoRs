use super::*;

impl QuickPasteWindow {
    pub fn has_selection(&self) -> bool {
        !self.replacing()
            && !self.selection.waiting
            && self.deferred_cursor.is_none()
            && (!self.selection.ids.is_empty() || self.get(self.selected).is_some())
    }

    pub(super) fn send_selection(&mut self, action: Message) {
        self.selection_dispatched = self.ui.try_send(action).is_ok();
    }

    pub(super) fn cancel_selection(&mut self) {
        self.cancel_drag();
        if std::mem::take(&mut self.selection_dispatched) {
            let _ = self.ui.try_send(Message::CancelSelection);
        }
    }

    pub(super) fn track_drag(&mut self, event: &MouseMoveEvent, source: Option<crate::Popup>) {
        if !event.dragging() {
            self.cancel_drag();
            self.drag_source = None;
        } else if let Some((id, from)) = self.drag_source
            && crate::capabilities().drag_out
            && ((event.position.x - from.x).abs() > px(6.)
                || (event.position.y - from.y).abs() > px(6.))
        {
            self.drag_source = None;
            self.drag_dispatched = self.ui.try_send(Message::Drag(id, source)).is_ok();
        }
    }

    pub(super) fn cancel_drag(&mut self) {
        if std::mem::take(&mut self.drag_dispatched) {
            let _ = self.ui.try_send(Message::CancelDrag);
        }
    }

    pub(super) fn ids(&self) -> Vec<ReplayKey> {
        self.keys_at(self.selected)
    }

    fn keys_at(&self, index: usize) -> Vec<ReplayKey> {
        if self.selection.ids.is_empty() {
            self.get(index)
                .map(|row| vec![row.replay])
                .unwrap_or_default()
        } else {
            self.selection.ids.clone()
        }
    }

    pub(super) fn cancel_actions(&mut self) {
        if matches!(self.deferred_cursor.take(), Some((Cursor::FromEnd(_), _))) {
            self.search.prioritize_total(self.version, false);
        }
        self.pending_choice = None;
    }

    pub(super) fn choose(&mut self, choice: Choice) {
        if self.replacing() || self.selection.waiting || self.deferred_cursor.is_some() {
            self.pending_choice = Some(choice);
            return;
        }
        let index = match choice {
            Choice::Paste(Some(index), _) => index,
            _ => self.selected,
        };
        let ids = self.keys_at(index);
        if ids.is_empty() {
            if index < self.total {
                self.pending_choice = Some(choice);
                self.request(index / PAGE * PAGE);
            }
            return;
        }
        match choice {
            Choice::Paste(_, paste) => self.send_selection(Message::Choose(ids, paste)),
            Choice::Enqueue => {
                let _ = self.ui.try_send(Message::Enqueue(ids));
            }
        }
    }

    pub(super) fn resume_choice(&mut self) {
        if let Some(choice) = self.pending_choice.take()
            && !self.panel_open()
        {
            self.choose(choice);
        }
    }

    pub(super) fn extend(&mut self, index: usize, cx: &mut Cx) {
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
        cx: &mut Cx,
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

    pub(super) fn click(&mut self, index: usize, id: i64, m: Modifiers, count: usize, cx: &mut Cx) {
        let Some(key) = self.get(index).filter(|r| r.id == id).map(|r| r.replay) else {
            return;
        };
        self.cancel_selection();
        self.cancel_actions();
        self.request_floating();
        if m.shift {
            return self.extend(index, cx);
        }
        self.selected = index;
        self.regions.selection(cx);
        if design::primary_modifier(m) {
            self.selection.toggle(index, key);
        } else {
            self.selection.clear(index);
            let clicks = if self.config.single_click { 1 } else { 2 };
            if count == clicks {
                self.choose(Choice::Paste(Some(index), Paste::new(PasteMode::Original)));
            }
        }
        cx.notify();
    }

    pub(super) fn middle_click(&mut self, index: usize, id: i64) {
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
}
