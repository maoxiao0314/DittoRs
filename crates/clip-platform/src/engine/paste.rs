use super::{OsEffect, OsEvent};
use crate::PasteOutcome;
use std::time::Duration;

#[derive(Default, Clone, Copy)]
enum Stage {
    #[default]
    Idle,
    Focus,
    Writing,
    Hiding,
    Modifiers(Duration),
    Delay(Duration),
    Sending,
}

#[derive(Default)]
pub struct PasteOrchestrator {
    stage: Stage,
    delay: Duration,
    copy_only: bool,
    private: bool,
    sequence: u32,
}

impl PasteOrchestrator {
    /// Adapters that validate native focus and authorize the write in one locked operation
    /// join the same state machine at the publication acknowledgement.
    pub(crate) fn written(sequence: u32, copy_only: bool) -> Self {
        Self {
            stage: Stage::Hiding,
            sequence,
            copy_only,
            ..Self::default()
        }
    }

    pub(crate) fn after_hide(now: Duration, delay_ms: u64) -> Self {
        Self {
            stage: Stage::Modifiers(now.saturating_add(Duration::from_millis(400))),
            delay: Duration::from_millis(delay_ms),
            ..Self::default()
        }
    }

    pub(crate) fn poll(&mut self, now: Duration, released: bool) -> OsEffect {
        use OsEffect::*;
        match self.stage {
            Stage::Modifiers(deadline) if !released && now < deadline => {
                WaitUntil(deadline.min(now.saturating_add(Duration::from_millis(5))))
            }
            Stage::Modifiers(_) | Stage::Delay(_) if !released => {
                self.finish(PasteOutcome::ModifiersHeld)
            }
            Stage::Modifiers(_) if !self.delay.is_zero() => {
                let deadline = now.saturating_add(self.delay);
                self.stage = Stage::Delay(deadline);
                WaitUntil(deadline)
            }
            Stage::Delay(deadline) if now < deadline => WaitUntil(deadline),
            Stage::Modifiers(_) | Stage::Delay(_) => {
                self.stage = Stage::Sending;
                SendKeys
            }
            _ => self.finish(PasteOutcome::InputBlocked),
        }
    }

    fn finish(&mut self, outcome: PasteOutcome) -> OsEffect {
        self.stage = Stage::Idle;
        OsEffect::Finished(outcome)
    }

    pub fn handle(&mut self, now: Duration, event: OsEvent) -> Option<OsEffect> {
        use OsEffect::*;
        use OsEvent::*;
        use PasteOutcome::*;
        let effect = match (self.stage, event) {
            (
                Stage::Idle,
                Paste {
                    copy_only,
                    private,
                    delay_ms,
                },
            ) => {
                self.delay = Duration::from_millis(delay_ms);
                self.copy_only = copy_only;
                self.private = private;
                self.stage = Stage::Focus;
                CheckFocus
            }
            (Stage::Idle, _) => return None,
            (_, Focus(false)) => self.finish(FocusLost),
            (_, Failed(reason)) => self.finish(reason),
            (_, SessionLocked(true)) => self.finish(InputBlocked),
            (_, VaultLocked) if self.private => self.finish(InputBlocked),
            (Stage::Focus, Focus(true)) => {
                self.stage = Stage::Writing;
                WriteClipboard
            }
            (Stage::Writing, Written(sequence)) => {
                self.sequence = sequence;
                self.stage = Stage::Hiding;
                HidePopup
            }
            (Stage::Hiding, Hidden) if self.copy_only => self.finish(Copied),
            (Stage::Hiding, Hidden) if self.sequence == 0 => self.finish(ClipboardChanged),
            (Stage::Hiding, Hidden) => {
                self.stage = Stage::Modifiers(now.saturating_add(Duration::from_millis(400)));
                CheckModifiers
            }
            (Stage::Modifiers(_) | Stage::Delay(_), Probe { sequence, .. })
                if sequence != self.sequence =>
            {
                self.finish(ClipboardChanged)
            }
            (Stage::Modifiers(_) | Stage::Delay(_), Probe { focused: false, .. }) => {
                self.finish(FocusLost)
            }
            (Stage::Modifiers(_) | Stage::Delay(_), Probe { released, .. }) => {
                self.poll(now, released)
            }
            (Stage::Sending, SentKeys(outcome)) => self.finish(outcome),
            _ => return None,
        };
        Some(effect)
    }
}
