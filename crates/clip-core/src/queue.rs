use crate::model::ClipLabel;
use std::collections::VecDeque;

#[derive(Default)]
pub struct PasteQueue {
    entries: VecDeque<(i64, ClipLabel)>,
    completed: usize,
    in_flight: bool,
}

impl PasteQueue {
    pub fn entries(&self) -> &VecDeque<(i64, ClipLabel)> {
        &self.entries
    }

    pub fn extend(&mut self, entries: Vec<(i64, ClipLabel)>) {
        self.entries.extend(entries);
    }

    /// The next hotkey cannot take the same entry while the paste engine owns it.
    pub fn reserve(&mut self) -> Option<i64> {
        let id = self.entries.front()?.0;
        if self.in_flight {
            return None;
        }
        self.in_flight = true;
        Some(id)
    }

    pub fn finish(&mut self, sent: bool) -> Option<(usize, usize)> {
        if !std::mem::take(&mut self.in_flight) || !sent {
            return None;
        }
        self.entries.pop_front()?;
        self.completed += 1;
        let progress = (self.completed, self.completed + self.entries.len());
        if self.entries.is_empty() {
            self.completed = 0;
        }
        Some(progress)
    }

    pub fn shift(&mut self, index: usize, delta: isize) -> Option<usize> {
        let next = index.checked_add_signed(delta)?;
        if self.in_flight || next >= self.entries.len() || index >= self.entries.len() {
            return None;
        }
        self.entries.swap(index, next);
        Some(next)
    }

    pub fn clear(&mut self) -> bool {
        if self.in_flight {
            return false;
        }
        self.entries.clear();
        self.completed = 0;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn five_pastes_preserve_duplicates_order_and_progress() {
        let mut queue = PasteQueue::default();
        let ids = [4, 8, 4, 3, 1];
        queue.extend(ids.map(|id| (id, ClipLabel::Text(id.to_string()))).into());
        for (index, id) in ids.into_iter().enumerate() {
            assert_eq!(queue.reserve(), Some(id));
            assert_eq!(queue.reserve(), None);
            assert_eq!(queue.finish(true), Some((index + 1, 5)));
            assert_eq!(queue.finish(true), None);
        }
        assert_eq!(queue.reserve(), None);
        queue.extend(vec![(9, ClipLabel::Text(String::new()))]);
        assert_eq!(queue.reserve(), Some(9));
        assert_eq!(queue.finish(true), Some((1, 1)));
    }

    #[test]
    fn failed_send_preserves_head_and_busy_queue_cannot_be_reordered() {
        let mut queue = PasteQueue::default();
        assert_eq!(queue.reserve(), None);
        assert_eq!(queue.shift(0, -1), None);
        queue.extend(vec![
            (7, ClipLabel::Text("a".into())),
            (8, ClipLabel::Text("b".into())),
        ]);
        assert_eq!(queue.shift(1, 1), None);
        assert_eq!(queue.shift(1, -1), Some(0));
        assert_eq!(queue.reserve(), Some(8));
        assert_eq!(queue.shift(0, 1), None);
        assert!(!queue.clear());
        assert_eq!(queue.finish(false), None);
        assert_eq!(queue.reserve(), Some(8));
        assert_eq!(queue.finish(true), Some((1, 2)));
        assert!(queue.clear());
        assert!(queue.entries().is_empty());
    }
}
