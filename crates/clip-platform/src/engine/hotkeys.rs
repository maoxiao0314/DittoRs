use crate::{Desktop, Event, Shortcut};
use std::collections::BTreeMap;

/// Registration and foreground capture stay on the native message thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HotkeyAction {
    Global(Shortcut),
    Item(i64),
}

impl HotkeyAction {
    pub fn event<H: Desktop>(self, target: H::Target, sequence: u32) -> Event<H> {
        match self {
            Self::Item(id) => Event::ItemHotkey {
                id,
                target,
                sequence,
            },
            Self::Global(Shortcut::Pause) => Event::PauseHotkey,
            Self::Global(Shortcut::Queue) => Event::QueueHotkey { target, sequence },
            Self::Global(Shortcut::PlainLatest) => Event::PlainHotkey { target, sequence },
            Self::Global(_) => Event::Hotkey(target),
        }
    }
}

/// Stage additions first. Chords that merely change owners stay registered throughout.
pub struct HotkeyTransaction<K, V> {
    next: BTreeMap<K, V>,
    add: Vec<K>,
    remove: Vec<K>,
}

impl<K: Ord + Copy, V> HotkeyTransaction<K, V> {
    pub fn plan(
        active: &BTreeMap<K, V>,
        requested: impl IntoIterator<Item = (K, V)>,
    ) -> Result<Self, K> {
        let mut next = BTreeMap::new();
        for (key, owner) in requested {
            if next.insert(key, owner).is_some() {
                return Err(key);
            }
        }
        let add = next
            .keys()
            .filter(|k| !active.contains_key(k))
            .copied()
            .collect();
        let remove = active
            .keys()
            .filter(|k| !next.contains_key(k))
            .copied()
            .collect();
        Ok(Self { next, add, remove })
    }
    /// Carbon can replace a complete registration scope atomically on the main queue.
    pub fn commit_batch<E>(
        self,
        publish: impl FnOnce(&BTreeMap<K, V>) -> Result<(), E>,
    ) -> Result<BTreeMap<K, V>, E> {
        publish(&self.next)?;
        Ok(self.next)
    }

    /// The driver supplies one reversible operation per chord. On failure try *every*
    /// inverse, including after a rollback failure, and report lost native registrations.
    pub fn apply<E>(
        self,
        mut change: impl FnMut(K, bool) -> Result<(), E>,
    ) -> Result<BTreeMap<K, V>, Rollback<K, E>> {
        let mut applied: Vec<(K, bool)> = Vec::new();
        for op in self
            .add
            .iter()
            .map(|&k| (k, true))
            .chain(self.remove.iter().map(|&k| (k, false)))
        {
            if let Err(error) = change(op.0, op.1) {
                let mut failed = Vec::new();
                for (key, add) in applied.into_iter().rev() {
                    if change(key, !add).is_err() {
                        failed.push(key);
                    }
                }
                return Err(Rollback { error, failed });
            }
            applied.push(op);
        }
        Ok(self.next)
    }
}

#[derive(Debug)]
pub struct Rollback<K, E> {
    pub error: E,
    pub failed: Vec<K>,
}
