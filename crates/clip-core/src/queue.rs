use crate::model::ClipLabel;
use std::collections::VecDeque;

#[derive(Default)]
pub struct PasteQueue<K = i64> {
    entries: VecDeque<(K, ClipLabel)>,
    completed: usize,
    in_flight: Option<K>,
}

impl<K: Copy + Eq + PartialEq<i64>> PasteQueue<K> {
    pub fn entries(&self) -> &VecDeque<(K, ClipLabel)> {
        &self.entries
    }

    pub fn extend(&mut self, entries: Vec<(K, ClipLabel)>) {
        self.entries.extend(entries);
    }

    pub fn remove(&mut self, id: i64) {
        self.entries.retain(|&(entry, _)| entry != id);
        if self.entries.is_empty() && self.in_flight.is_none() {
            self.completed = 0;
        }
    }

    /// The next hotkey cannot take the same entry while the paste engine owns it.
    pub fn reserve(&mut self) -> Option<K> {
        let id = self.entries.front()?.0;
        if self.in_flight.is_some() {
            return None;
        }
        self.in_flight = Some(id);
        Some(id)
    }

    /// A deleted or superseded revision can never be replayed. A newer one
    /// with the same database ID remains a distinct queue entry.
    pub fn discard_reserved(&mut self) {
        if let Some(stale) = self.in_flight.take() {
            self.entries.retain(|(key, _)| *key != stale);
            if self.entries.is_empty() {
                self.completed = 0;
            }
        }
    }

    pub fn finish(&mut self, sent: bool) -> Option<(usize, usize)> {
        let id = self.in_flight.take()?;
        if sent {
            // The reserved clip may have been deleted while the paste was pending.
            if self.entries.front().is_some_and(|entry| entry.0 == id) {
                self.entries.pop_front();
            }
            self.completed += 1;
        }
        let progress = (self.completed, self.completed + self.entries.len());
        if self.entries.is_empty() {
            self.completed = 0;
        }
        sent.then_some(progress)
    }

    pub fn shift(&mut self, index: usize, delta: isize) -> Option<usize> {
        let next = index.checked_add_signed(delta)?;
        if self.in_flight.is_some() || next >= self.entries.len() || index >= self.entries.len() {
            return None;
        }
        self.entries.swap(index, next);
        Some(next)
    }

    pub fn clear(&mut self) -> bool {
        if self.in_flight.is_some() {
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
    fn stale_reservation_removes_only_the_exact_revision_without_counting_a_paste() {
        #[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
        struct Key(i64, u8);
        impl PartialEq<i64> for Key {
            fn eq(&self, id: &i64) -> bool {
                self.0 == *id
            }
        }
        let mut queue = PasteQueue::default();
        let (old, next, updated) = (Key(1, 0), Key(2, 0), Key(1, 1));
        queue.extend(
            [old, next, old, updated]
                .map(|key| (key, ClipLabel::Text(String::new())))
                .into(),
        );
        assert_eq!(queue.reserve(), Some(old));
        queue.finish(false);
        assert_eq!(queue.reserve(), Some(old));
        queue.discard_reserved();
        assert_eq!(queue.reserve(), Some(next));
        assert_eq!(queue.finish(true), Some((1, 2)));
        assert_eq!(queue.reserve(), Some(updated));
        assert_eq!(queue.finish(true), Some((2, 2)));
    }

    #[test]
    fn removing_duplicates_during_a_paste_never_consumes_the_next_entry() {
        for sent in [false, true] {
            let mut queue = PasteQueue::default();
            queue.extend(
                [4, 7, 4, 8]
                    .map(|id| (id, ClipLabel::Text(id.to_string())))
                    .into(),
            );
            assert_eq!(queue.reserve(), Some(4));
            queue.remove(4);
            assert_eq!(queue.entries().len(), 2);
            assert_eq!(queue.reserve(), None);
            assert_eq!(queue.finish(sent), sent.then_some((1, 3)));
            assert_eq!(queue.reserve(), Some(7));
            queue.remove(8);
            assert_eq!(queue.finish(false), None);
            assert_eq!(queue.reserve(), Some(7));
            assert_eq!(queue.finish(true), Some(if sent { (2, 2) } else { (1, 1) }));
            assert_eq!(queue.reserve(), None);
        }
    }

    #[test]
    fn removing_last_clip_resets_progress_even_if_its_paste_fails() {
        let mut queue = PasteQueue::default();
        queue.extend(
            [1, 2]
                .map(|id| (id, ClipLabel::Text(id.to_string())))
                .into(),
        );
        assert_eq!(queue.reserve(), Some(1));
        assert_eq!(queue.finish(true), Some((1, 2)));
        assert_eq!(queue.reserve(), Some(2));
        queue.remove(2);
        assert_eq!(queue.finish(false), None);
        queue.extend(vec![(3, ClipLabel::Text("new".into()))]);
        assert_eq!(queue.reserve(), Some(3));
        assert_eq!(queue.finish(true), Some((1, 1)));
    }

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
