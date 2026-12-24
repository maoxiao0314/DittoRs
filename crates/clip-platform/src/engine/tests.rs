use super::{OsEffect::*, OsEvent::*, *};
use crate::{PasteOutcome::*, Permit};
use std::collections::BTreeMap;

const ZERO: Duration = Duration::ZERO;
fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}
fn probe(seq: u32, released: bool) -> OsEvent {
    Probe {
        sequence: seq,
        focused: true,
        released,
    }
}
fn start(copy_only: bool, private: bool, delay_ms: u64) -> Engine {
    let mut e = Engine::default();
    assert_eq!(
        e.handle(
            ZERO,
            Paste {
                copy_only,
                private,
                delay_ms
            }
        ),
        [CheckFocus]
    );
    assert_eq!(e.handle(ZERO, Focus(true)), [WriteClipboard]);
    e
}
fn hidden(delay_ms: u64) -> Engine {
    let mut e = start(false, false, delay_ms);
    assert_eq!(e.handle(ZERO, Written(7)), [HidePopup]);
    assert_eq!(e.handle(ZERO, Hidden), [CheckModifiers]);
    e
}
fn change(sequence: u32) -> OsEvent {
    Changed {
        generation: 0,
        sequence,
    }
}
fn job(sequence: u32) -> OsEffect {
    ReadClipboard {
        generation: 0,
        sequence,
        recheck: false,
    }
}

#[test]
fn pause_resume_never_revives_snapshot() {
    let mut e = Engine::default();
    let permit = e.gate.reserve(8, 0).unwrap();
    assert_eq!(e.handle(ZERO, TogglePause), [Paused(true)]);
    assert!(e.handle(ZERO, change(1)).is_empty());
    assert_eq!(e.handle(ZERO, TogglePause), [Paused(false)]);
    assert!(!permit.is_current());
    assert_eq!(e.gate.generation(), Some(2));
}
#[test]
fn lock_and_pause_are_independent() {
    let mut e = Engine::default();
    e.handle(ZERO, SessionLocked(true));
    e.handle(ZERO, TogglePause);
    e.handle(ZERO, SessionLocked(false));
    assert_eq!(e.gate.generation(), None);
    assert!(e.gate.paused());
}
#[test]
fn screen_lock_revokes_publication_across_unlock() {
    let mut e = Engine::default();
    let old = e.gate.protect(Box::new(|| true));
    e.handle(ZERO, SessionLocked(true));
    let locked = e.gate.protect(Box::new(|| true));
    e.handle(ZERO, SessionLocked(false));
    assert!(!old() && !locked());
    assert!(e.gate.protect(Box::new(|| true))());
}
#[test]
fn policy_reload_freezes_old_snapshot() {
    let mut e = Engine::default();
    let (generation, old) = e.gate.snapshot().unwrap();
    let mut new = (*old).clone();
    new.policy.max_total_bytes = 1;
    e.handle(ZERO, Reload(Box::new(new)));
    assert_ne!(old.policy.max_total_bytes, 1);
    assert!(e.gate.reserve(1, generation).is_none());
    assert_eq!(e.gate.config().policy.max_total_bytes, 1);
}
#[test]
fn unrelated_reload_keeps_permits() {
    let mut e = Engine::default();
    let permit = e.gate.reserve(8, 0).unwrap();
    let mut config = Config::default();
    config.plain_text = !config.plain_text;
    e.handle(ZERO, Reload(Box::new(config)));
    assert!(permit.is_current());
}
#[test]
fn slow_read_cannot_starve_control_or_survive_lock() {
    let mut e = Engine::default();
    assert_eq!(e.handle(ZERO, change(1)), [job(1)]);
    let slow = e.gate.reserve(CAPTURE_BYTES, 0).unwrap();
    assert!(e.gate.reserve(1, 0).is_none());
    e.handle(ms(1), SessionLocked(true));
    assert!(!slow.is_current());
    e.handle(
        ms(2),
        Read {
            sequence: 1,
            generation: 0,
        },
    );
    assert_eq!(e.reads.last, None);
}
#[test]
fn oversize_is_exclusive_until_shrink_or_drop() {
    let gate = CaptureGate::default();
    let mut big = gate.reserve(usize::MAX, 0).unwrap();
    assert!(big.is_oversize() && gate.reserve(1, 0).is_none());
    big.shrink(1);
    assert!(gate.reserve(CAPTURE_BYTES - 1, 0).is_some());
    drop(big);
    assert!(gate.reserve(CAPTURE_BYTES, 0).is_some());
}
#[test]
fn count_bound_even_for_empty_formats() {
    let g = CaptureGate::default();
    let mut held: Vec<_> = (0..MAX_CAPTURES)
        .map(|_| g.reserve(0, 0).unwrap())
        .collect();
    assert!(g.reserve(0, 0).is_none());
    held.pop();
    assert!(g.reserve(0, 0).is_some());
}
#[test]
fn private_quota_is_independent_and_never_oversize() {
    let g = CaptureGate::default();
    let secret = g
        .reserve(10, 0)
        .unwrap()
        .into_secret(CAPTURE_BYTES)
        .unwrap();
    assert!(g.reserve(CAPTURE_BYTES, 0).is_some());
    assert!(g.reserve(1, 0).unwrap().into_secret(1).is_none());
    drop(secret);
    assert!(
        g.reserve(1, 0)
            .unwrap()
            .into_secret(CAPTURE_BYTES + 1)
            .is_none()
    );
}
#[test]
fn empty_read_respects_application_window() {
    let mut e = Engine::default();
    let delay = e
        .gate
        .config()
        .policy
        .capture_delay("excel.exe", &[])
        .unwrap();
    assert_eq!(delay, ms(80));
    assert_eq!(
        e.handle(
            ms(7),
            Empty {
                generation: 0,
                sequence: 1,
                delay
            }
        ),
        [WaitUntil(ms(87))]
    );
    assert!(e.handle(ms(86), Tick).is_empty());
    assert_eq!(
        e.handle(ms(87), Tick),
        [ReadClipboard {
            sequence: 1,
            generation: 0,
            recheck: true
        }]
    );
    assert!(e.handle(ms(88), Tick).is_empty());
}
#[test]
fn expired_retry_does_not_cross_reload() {
    let mut e = Engine::default();
    e.handle(
        ZERO,
        Empty {
            generation: 0,
            sequence: 1,
            delay: ms(40),
        },
    );
    e.gate.invalidate();
    assert!(e.handle(ms(41), Tick).is_empty());
}
#[test]
fn bounded_backoff_distinguishes_reads_and_writes() {
    assert_eq!(
        [0, 1, 2, 3, 4, 5, 31].map(|i| DebounceRetry::backoff(true, i)),
        [1, 2, 4, 8, 16, 16, 16].map(ms)
    );
    assert_eq!(
        [0, 1, 2, 3, 4, 5, 31].map(|i| DebounceRetry::backoff(false, i)),
        [10, 20, 40, 80, 160, 200, 200].map(ms)
    );
}
#[test]
fn busy_exhaustion_blocks_latest_replay() {
    let mut e = Engine::default();
    assert_eq!(
        e.handle(
            ZERO,
            Busy {
                sequence: 1,
                generation: 0,
                attempt: 9
            }
        ),
        [Backpressure]
    );
    assert!(e.reads.blocked());
    e.handle(
        ZERO,
        Read {
            sequence: 2,
            generation: 0,
        },
    );
    assert!(!e.reads.blocked());
}
#[test]
fn pressure_drops_only_superseded_request() {
    let mut e = Engine::default();
    e.handle(
        ZERO,
        Busy {
            sequence: 1,
            generation: 0,
            attempt: 2,
        },
    );
    assert_eq!(e.handle(ms(1), change(2)), [Backpressure, job(2)]);
    assert!(e.handle(ms(4), Tick).is_empty());
}
#[test]
fn ten_rapid_changes_keep_order_and_ignore_repeat_notifications() {
    let mut e = Engine::default();
    let mut log = vec![];
    for seq in 1..=10 {
        log.extend(e.handle(ms(seq.into()), change(seq)));
        e.handle(
            ms(seq.into()),
            Read {
                sequence: seq,
                generation: 0,
            },
        );
        log.extend(e.handle(ms(seq.into()), change(seq)));
    }
    assert_eq!(log, (1..=10).map(job).collect::<Vec<_>>());
}
#[test]
fn suppress_recent_writes_without_swallowing_next_copy() {
    let mut e = start(true, false, 0);
    e.handle(ZERO, Written(5));
    e.handle(ZERO, Hidden);
    assert_eq!(e.handle(ms(1), change(6)), [job(6)]);
    e.handle(
        ms(1),
        Read {
            sequence: 6,
            generation: 0,
        },
    );
    assert!(e.handle(ms(2), change(5)).is_empty());
    assert_eq!(e.handle(ms(2000), change(5)), [job(5)]);
}
#[test]
fn tokens_are_bounded_and_consumed_in_order() {
    let mut g = SelfWriteGuard::default();
    for n in 1..=10 {
        g.record(ZERO, n, Some(n.to_string()));
    }
    assert!(!g.matches(ZERO, 1, Some("1")));
    assert!(!g.matches(ZERO, 4, Some("3")));
    assert!(g.consume_token(|t| t == "6"));
    assert!(!g.matches(ZERO, 5, Some("5")));
    assert!(g.matches(ZERO, 7, Some("7")));
}
#[test]
fn zero_sequence_does_not_claim_ownership() {
    let mut g = SelfWriteGuard::default();
    g.record(ZERO, 0, None);
    assert!(!g.matches(ZERO, 0, None));
}
#[test]
fn modifiers_then_full_delay_then_keys() {
    let mut e = hidden(100);
    assert_eq!(e.handle(ms(12), probe(7, false)), [WaitUntil(ms(17))]);
    assert_eq!(e.handle(ms(60), probe(7, true)), [WaitUntil(ms(160))]);
    assert_eq!(e.handle(ms(159), probe(7, true)), [WaitUntil(ms(160))]);
    assert_eq!(e.handle(ms(160), probe(7, true)), [SendKeys]);
    assert!(e.handle(ms(161), probe(7, true)).is_empty());
    assert_eq!(e.handle(ms(162), SentKeys(Sent)), [Finished(Sent)]);
}
#[test]
fn copy_only_finishes_after_hide() {
    let mut e = start(true, false, 0);
    assert_eq!(e.handle(ZERO, Written(2)), [HidePopup]);
    assert_eq!(e.handle(ZERO, Hidden), [Finished(Copied)]);
    assert!(e.handle(ZERO, probe(2, true)).is_empty());
}
#[test]
fn never_send_before_hide_ack() {
    let mut e = start(false, false, 0);
    e.handle(ZERO, Written(7));
    assert!(e.handle(ms(5), probe(7, true)).is_empty());
    assert_eq!(
        e.handle(ms(6), Failed(InputBlocked)),
        [Finished(InputBlocked)]
    );
    assert!(e.handle(ms(7), Hidden).is_empty());
}
#[test]
fn changed_focus_aborts_delayed_input() {
    let mut e = hidden(50);
    e.handle(ZERO, probe(7, true));
    assert_eq!(e.handle(ms(20), Focus(false)), [Finished(FocusLost)]);
    assert!(e.handle(ms(50), probe(7, true)).is_empty());
}
#[test]
fn clipboard_change_aborts_input() {
    let mut e = hidden(50);
    assert_eq!(
        e.handle(ms(1), probe(8, true)),
        [Finished(ClipboardChanged)]
    );
}
#[test]
fn repress_during_delay_aborts_input() {
    let mut e = hidden(10);
    e.handle(ZERO, probe(7, true));
    assert_eq!(e.handle(ms(5), probe(7, false)), [Finished(ModifiersHeld)]);
}
#[test]
fn modifier_timeout_is_bounded() {
    assert_eq!(
        hidden(0).handle(ms(400), probe(7, false)),
        [Finished(ModifiersHeld)]
    );
}
#[test]
fn lock_interrupts_active_paste() {
    let mut e = hidden(5);
    assert_eq!(
        e.handle(ZERO, SessionLocked(true)),
        [Finished(InputBlocked)]
    );
    assert!(e.handle(ms(5), probe(7, true)).is_empty());
}
#[test]
fn vault_lock_revokes_pending_private_copy_and_late_ack() {
    let mut e = start(true, true, 0);
    let permit = e.gate.protect(Box::new(|| true));
    assert_eq!(e.handle(ZERO, VaultLocked), [Finished(InputBlocked)]);
    assert!(!permit());
    assert!(e.handle(ZERO, Written(4)).is_empty());
}
#[test]
fn hotkey_conflict_rejected_before_native_operations() {
    assert!(matches!(
        HotkeyTransaction::plan(&BTreeMap::new(), [(1, 1), (1, 2)]),
        Err(1)
    ));
}
#[test]
fn hotkey_swaps_only_dispatch_owners() {
    let old = BTreeMap::from([(1, 1), (2, 2)]);
    let result = HotkeyTransaction::plan(&old, [(1, 2), (2, 1)])
        .unwrap()
        .apply(|_, _| Err(()))
        .unwrap();
    assert_eq!(result[&1], 2);
}
#[test]
fn hotkey_rollback_attempts_every_inverse_even_if_one_fails() {
    let old = BTreeMap::from([(1, 1), (2, 2)]);
    let mut log = vec![];
    let error = HotkeyTransaction::plan(&old, [(3, 1), (4, 2)])
        .unwrap()
        .apply(|k, add| {
            log.push((k, add));
            if !add && (k == 2 || k == 4) {
                Err(k)
            } else {
                Ok(())
            }
        })
        .unwrap_err();
    assert_eq!(error.error, 2);
    assert_eq!(error.failed, [4]);
    assert_eq!(
        log,
        [
            (3, true),
            (4, true),
            (1, false),
            (2, false),
            (1, true),
            (4, false),
            (3, false)
        ]
    );
}

#[test]
fn admission_freezes_policy_and_releases_quota_after_revocation() -> crate::Result<()> {
    let mut config = Config::default();
    config.policy.max_total_bytes = CAPTURE_BYTES;
    let gate = CaptureGate::new(config.clone());
    let (permit, frozen) = gate.admit()?;
    assert!(matches!(gate.admit(), Err(crate::Error::Busy)));
    config.policy.max_total_bytes = 4096;
    gate.configure(&config);
    assert!(!permit.is_current());
    assert_eq!(frozen.policy.max_total_bytes, CAPTURE_BYTES);
    drop(permit);
    gate.set_locked(true);
    assert!(matches!(gate.admit(), Err(crate::Error::Busy)));
    gate.set_locked(false);
    let (permit, current) = gate.admit()?;
    assert_eq!(permit.bytes(), 4096);
    assert_eq!(current.policy.max_total_bytes, 4096);
    assert!(permit.is_current());
    Ok(())
}

#[test]
fn closed_worker_returns_stopped_and_releases_queued_payload() -> crate::Result<()> {
    let (tx, rx) = std::sync::mpsc::channel();
    drop(rx);
    let gate = CaptureGate::default();
    let permit = gate.reserve(CAPTURE_BYTES, 0).ok_or(crate::Error::Busy)?;
    assert!(matches!(dispatch(&tx, permit), Err(crate::Error::Stopped)));
    assert!(gate.admit().is_ok());
    Ok(())
}
