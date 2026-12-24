//! Deterministic state transitions. The caller supplies monotonic elapsed time, executes
//! effects outside the engine and rechecks native ownership at the publication boundary.
mod budget;
mod capture;
mod hotkeys;
mod paste;
mod runtime;

use crate::{Config, PasteOutcome};
pub use budget::*;
pub use capture::*;
pub use hotkeys::*;
pub use paste::*;
pub use runtime::*;
use std::time::Duration;

pub enum OsEvent {
    TogglePause,
    SessionLocked(bool),
    VaultLocked,
    Reload(Box<Config>),
    Changed {
        sequence: u32,
        generation: u32,
    },
    Empty {
        sequence: u32,
        generation: u32,
        delay: Duration,
    },
    Busy {
        sequence: u32,
        generation: u32,
        attempt: u32,
    },
    Read {
        sequence: u32,
        generation: u32,
    },
    Tick,
    Paste {
        copy_only: bool,
        private: bool,
        delay_ms: u64,
    },
    Focus(bool),
    Written(u32),
    Hidden,
    Probe {
        sequence: u32,
        focused: bool,
        released: bool,
    },
    SentKeys(PasteOutcome),
    Failed(PasteOutcome),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OsEffect {
    Paused(bool),
    ReadClipboard {
        sequence: u32,
        generation: u32,
        recheck: bool,
    },
    Backpressure,
    CheckFocus,
    WriteClipboard,
    HidePopup,
    CheckModifiers,
    WaitUntil(Duration),
    SendKeys,
    Finished(PasteOutcome),
}

#[derive(Default)]
pub struct Engine {
    pub gate: CaptureGate,
    pub reads: DebounceRetry,
    pub writes: SelfWriteGuard,
    pub paste: PasteOrchestrator,
}

impl Engine {
    pub fn new(gate: CaptureGate) -> Self {
        Self {
            gate,
            ..Self::default()
        }
    }
    pub fn handle(&mut self, now: Duration, event: OsEvent) -> Vec<OsEffect> {
        use OsEffect::*;
        use OsEvent::*;
        let mut effects = Vec::new();
        let current = self.gate.generation();
        self.reads.pending(current);
        match event {
            TogglePause => {
                effects.push(Paused(self.gate.toggle()));
                self.reads.retry = None;
            }
            SessionLocked(locked) => {
                self.gate.set_locked(locked);
                self.reads.pending(self.gate.generation());
                effects.extend(self.paste.handle(now, event));
            }
            VaultLocked => {
                self.gate.revoke_private();
                effects.extend(self.paste.handle(now, event));
            }
            Reload(config) => {
                self.gate.configure(&config);
                self.reads.pending(self.gate.generation());
            }
            Changed {
                sequence,
                generation,
            } => {
                if current != Some(generation)
                    || (sequence != 0 && self.reads.last == Some(sequence))
                    || self.writes.matches(now, sequence, None)
                {
                    return effects;
                }
                if self
                    .reads
                    .retry
                    .take()
                    .is_some_and(|p| p.pressured && p.sequence != sequence)
                {
                    effects.push(Backpressure);
                }
                effects.push(ReadClipboard {
                    sequence,
                    generation,
                    recheck: false,
                });
            }
            Empty {
                sequence,
                generation,
                delay,
            } if current == Some(generation) => {
                self.reads
                    .defer(now, generation, sequence, delay, false, true);
                effects.push(WaitUntil(now.saturating_add(delay)));
            }
            Busy {
                sequence,
                generation,
                attempt,
            } if current == Some(generation) => {
                if attempt >= 9 {
                    self.reads.failed = true;
                    self.reads.retry = None;
                    effects.push(Backpressure);
                } else {
                    let delay = DebounceRetry::backoff(true, attempt);
                    self.reads
                        .defer(now, generation, sequence, delay, true, true);
                    effects.push(WaitUntil(now.saturating_add(delay)));
                }
            }
            Tick => {
                if let Some(r) = self.reads.retry
                    && r.due <= now
                {
                    self.reads.retry = None;
                    effects.push(ReadClipboard {
                        sequence: r.sequence,
                        generation: r.generation,
                        recheck: r.recheck,
                    });
                }
            }
            Read {
                sequence,
                generation,
            } if current == Some(generation) => {
                self.reads.accepted(sequence);
            }
            Written(sequence) => {
                let effect = self.paste.handle(now, event);
                if effect.is_some() {
                    self.writes.record(now, sequence, None);
                    if self.reads.accepted(sequence) {
                        effects.push(Backpressure);
                    }
                }
                effects.extend(effect);
            }
            Paste { .. } if self.gate.locked() => {
                effects.push(Finished(PasteOutcome::InputBlocked))
            }
            _ => effects.extend(self.paste.handle(now, event)),
        }
        effects
    }
}

#[cfg(test)]
mod tests;
