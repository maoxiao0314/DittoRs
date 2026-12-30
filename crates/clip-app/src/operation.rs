//! Exactly one history action can own the UI or a FIFO reservation. After a
//! write has been handed to Win32, only its terminal event releases that slot.
use crate::{Pending, history::replay::Request};
use clip_platform::PasteCancellation;

pub enum Action {
    Paste(Pending),
    Copy(u32),
    Drag(Option<crate::Popup>),
}

impl Action {
    pub fn queued(&self) -> bool {
        matches!(self, Self::Paste(Pending { queued: true, .. }))
    }
}

#[derive(Default)]
pub enum Operation {
    #[default]
    Idle,
    Loading {
        number: u64,
        session: u64,
        ids: Vec<i64>,
        action: Action,
    },
    Writing {
        ids: Vec<i64>,
        queued: bool,
        selection: bool,
        plain: bool,
        cancel: PasteCancellation,
    },
}

impl Operation {
    pub fn busy(&self) -> bool {
        !matches!(self, Self::Idle)
    }

    pub fn begin(&mut self, request: &Request, session: u64, action: Action) {
        debug_assert!(!self.busy());
        *self = Self::Loading {
            number: request.operation,
            session,
            ids: request.source.ids(),
            action,
        };
    }

    pub fn take(&mut self, number: u64, session: u64) -> Option<Action> {
        if matches!(self,Self::Loading{number:n, session:s,..} if *n==number && *s==session)
            && let Self::Loading { action, .. } = std::mem::take(self)
        {
            return Some(action);
        }
        None
    }

    pub fn resolving_latest(&self) -> bool {
        matches!(self,Self::Loading{ids,..} if ids.is_empty())
    }

    pub fn cancel_drag(&mut self) {
        if matches!(
            self,
            Self::Loading {
                action: Action::Drag(_),
                ..
            }
        ) {
            *self = Self::Idle;
        }
    }

    pub fn selection(&self) -> bool {
        matches!(
            self,
            Self::Loading {
                action: Action::Paste(Pending {
                    direct: false,
                    queued: false,
                    ..
                }) | Action::Drag(_)
                    | Action::Copy(_),
                ..
            } | Self::Writing {
                selection: true,
                ..
            }
        )
    }

    // Return true only when the caller must release a queue reservation now.
    pub fn cancel(&mut self, affected: Option<i64>) -> bool {
        match self {
            Self::Loading { ids, .. } | Self::Writing { ids, .. }
                if affected.is_some_and(|id| !ids.contains(&id)) =>
            {
                false
            }
            Self::Loading { action, .. } => {
                let queued = action.queued();
                *self = Self::Idle;
                queued
            }
            Self::Writing { cancel, .. } => {
                cancel.cancel();
                false
            }
            Self::Idle => false,
        }
    }

    pub fn finish(&mut self) -> Option<(Vec<i64>, bool)> {
        if matches!(self, Self::Writing { .. })
            && let Self::Writing { ids, queued, .. } = std::mem::take(self)
        {
            return Some((ids, queued));
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{PasteGuard, Target};
    use clip_platform::Foreground as _;

    #[test]
    fn cancelled_drag_ignores_the_late_payload() {
        let mut operation = Operation::Loading {
            number: 5,
            session: 2,
            ids: vec![7],
            action: Action::Drag(None),
        };
        assert!(operation.selection());
        operation.cancel_drag();
        assert!(!operation.busy());
        assert!(operation.take(5, 2).is_none());
    }

    #[test]
    fn releasing_a_rejected_drag_does_not_cancel_an_active_hotkey() {
        let mut operation = Operation::Loading {
            number: 6,
            session: 2,
            ids: Vec::new(),
            action: Action::Paste(Pending {
                direct: false,
                queued: false,
                previous: Target::detached(),
                guard: PasteGuard::replay(4),
            }),
        };
        operation.cancel_drag();
        assert!(matches!(operation.take(6, 2), Some(Action::Paste(_))));
    }

    #[test]
    fn stale_completion_never_consumes_next_reservation_or_cancels_unrelated_ids() {
        let mut operation = Operation::Loading {
            number: 9,
            session: 4,
            ids: vec![22, 33],
            action: Action::Paste(Pending {
                direct: true,
                queued: true,
                previous: Target::detached(),
                guard: PasteGuard::replay(4),
            }),
        };
        assert!(operation.take(8, 4).is_none());
        assert!(operation.take(9, 3).is_none());
        assert!(!operation.cancel(Some(3)));
        assert!(operation.busy());
        assert!(operation.cancel(Some(22)));
        assert!(!operation.cancel(None));
        assert!(operation.take(9, 4).is_none());

        let token = PasteCancellation::default();
        operation = Operation::Writing {
            ids: vec![2],
            queued: true,
            selection: false,
            plain: false,
            cancel: token.clone(),
        };
        assert!(!operation.cancel(None));
        assert!(!token.cancel());
        assert!(operation.busy());
        assert_eq!(operation.finish(), Some((vec![2], true)));
        assert_eq!(operation.finish(), None);
    }
}
