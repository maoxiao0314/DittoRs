use clip_platform::Foreground as _;
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, RecvTimeoutError, Sender, channel},
    },
    thread,
    time::{Duration, Instant},
};

use clip_core::{
    model::{ClipFormat, ClipItem},
    policy::CapturePolicy,
    privacy,
};
use clip_platform::{
    Permit,
    engine::{CAPTURE_BYTES, CaptureGate, CapturePermit, Engine, OsEffect, OsEvent},
};
use jiff::Timestamp;
use windows::Win32::Foundation::HWND;

use crate::{
    Captured, ClipboardCopy, Config, Event, PasteGuard, PasteMode, PasteOutcome, Result, Target,
    clipboard::{self, Capture},
    drop_files, i18n, pump,
};

pub(crate) struct FileDrop {
    paths: drop_files::Paths,
    permit: CapturePermit,
    config: Arc<Config>,
}

impl FileDrop {
    pub fn reserve(gate: &CaptureGate, paths: Vec<std::path::PathBuf>) -> Result<Self> {
        let paths = drop_files::Paths(paths);
        let (generation, config) = gate
            .snapshot()
            .ok_or_else(|| crate::Error::Invalid(i18n::files_paused()))?;
        let bytes = paths.reservation(&config.policy)?;
        if bytes > CAPTURE_BYTES && config.policy.max_total_bytes <= CAPTURE_BYTES {
            return Err(crate::Error::Invalid(i18n::files_limit()));
        }
        let permit = gate
            .reserve(bytes, generation)
            .ok_or_else(|| crate::Error::Invalid(i18n::files_busy()))?;
        Ok(Self {
            paths,
            permit,
            config,
        })
    }
}

use clip_platform::CaptureSnapshot as Snapshot;

pub(crate) type CaptureSink = Box<dyn Fn(Captured) -> bool + Send>;

type Barrier = Box<dyn FnOnce(Result<()>) -> bool + Send>;

pub(crate) enum Work {
    DropFiles(FileDrop),
    AfterCaptures(Barrier),
    Reload(Box<Config>),
    Copy {
        content: ClipboardCopy,
        sequence: u32,
    },
    Changed {
        sequence: u32,
        generation: u32,
    },
    Paste {
        target: Target,
        item: Box<ClipItem>,
        guard: PasteGuard,
        mode: PasteMode,
        hide: Box<dyn FnOnce() -> Result<()> + Send>,
    },
    Stop,
}

enum Delivery {
    DropFiles(FileDrop),
    Snapshot(Snapshot),
    Barrier(Barrier),
}

struct Worker<'a> {
    announce_paste: bool,
    owner: isize,
    events: Sender<Event>,
    stopping: &'a AtomicBool,
    gate: CaptureGate,
}

fn private_copy(text: &str) -> Box<ClipItem> {
    let mut item = Box::new(ClipItem::text(text));
    // A failed marker write must stop publication before the first private payload.
    let markers = [
        "ExcludeClipboardContentFromMonitorProcessing",
        "CanIncludeInClipboardHistory",
        "CanUploadToCloudClipboard",
    ]
    .map(|name| ClipFormat {
        name: name.into(),
        win_format_id: None,
        data: 0u32.to_le_bytes().to_vec(),
        priority: 0,
    });
    item.formats.splice(..0, markers);
    item
}

fn paste_formats(item: &ClipItem, mode: PasteMode, default_plain: bool) -> &[ClipFormat] {
    if mode.resolve(default_plain) == PasteMode::PlainText
        && item.primary_kind.is_text()
        && let Some(text) = item.preferred_text()
    {
        return std::slice::from_ref(text);
    }
    &item.formats
}

fn execute(
    mut item: Box<ClipItem>,
    copy_only: bool,
    write: impl FnOnce(&ClipItem) -> Result<u32>,
    hide: impl FnOnce() -> Result<()>,
    send: impl FnOnce(u32) -> Result<PasteOutcome>,
) -> Result<Event> {
    let (sequence, outcome) = clip_platform::execute_paste(copy_only, || write(&item), hide, send)?;
    // Account once per successful write. Its WM_CLIPBOARDUPDATE may be coalesced or repeated.
    item.last_used_at_ms = Timestamp::now().as_millisecond();
    item.paste_count = item.paste_count.saturating_add(1);
    Ok(Event::Pasted {
        sequence,
        item,
        outcome,
    })
}

pub(crate) fn run(
    owner: isize,
    config: Config,
    rx: Receiver<Work>,
    events: Sender<Event>,
    stopping: &AtomicBool,
    gate: CaptureGate,
    sink: Option<CaptureSink>,
) {
    Worker {
        announce_paste: sink.is_none(),
        owner,
        events,
        stopping,
        gate,
    }
    .run(config, rx, sink, clipboard::capture);
}

impl Worker<'_> {
    fn classify_files(&self, files: FileDrop, sink: &Option<CaptureSink>) -> bool {
        let FileDrop {
            paths,
            mut permit,
            config,
        } = files;
        if !permit.is_current() {
            return true;
        }
        let item = match drop_files::build(paths, &config.policy) {
            Ok(item) => item,
            Err(error) => return self.events.send(Event::Warning(error)).is_ok(),
        };
        permit.shrink(item.formats[0].data.len());
        if permit.is_oversize() {
            let _ = self.events.send(Event::CaptureOversize);
        }
        self.classify(
            Snapshot {
                permit,
                sequence: 0,
                item,
                policy: config.sensitive_policy,
                max_total_bytes: config.policy.max_total_bytes,
            },
            sink,
        )
    }

    fn classify(&self, snapshot: Snapshot, sink: &Option<CaptureSink>) -> bool {
        // On normal shutdown finish accepted captures while the writer is still alive.
        snapshot.deliver(
            sink,
            &self.events,
            || sink.is_none() && self.stopping.load(Ordering::Acquire),
            "sensitive",
        )
    }

    fn run(
        &self,
        config: Config,
        rx: Receiver<Work>,
        sink: Option<CaptureSink>,
        read: impl FnMut(&CapturePolicy, &Engine, Instant, u32) -> Result<(u32, Capture)>,
    ) {
        // Read the next available sequence while expensive scans or writes are in progress.
        // Bound the backlog of unclassified clipboard data and keep classification ordered.
        thread::scope(|scope| {
            // Admission is bounded before reading. Never wait here for the history writer.
            let (tx, snapshots) = channel();
            let classifier = thread::Builder::new()
                .name("clipboard-policy".into())
                .spawn_scoped(scope, move || {
                    for delivery in &snapshots {
                        let accepted = match delivery {
                            Delivery::DropFiles(files) => self.classify_files(files, &sink),
                            Delivery::Snapshot(snapshot) => self.classify(snapshot, &sink),
                            Delivery::Barrier(submit) => {
                                self.stopping.load(Ordering::Acquire) || submit(Ok(()))
                            }
                        };
                        if !accepted {
                            self.stopping.store(true, Ordering::Release);
                            let _ = self.events.send(Event::Stopped);
                            for pending in snapshots {
                                if let Delivery::Snapshot(mut pending) = pending {
                                    privacy::wipe(&mut pending.item);
                                }
                            }
                            break;
                        }
                    }
                });
            if let Err(err) = classifier {
                let _ = self.events.send(Event::Warning(err.into()));
                let _ = self.events.send(Event::Stopped);
                return;
            }
            self.commands(config, rx, tx, read);
        });
    }

    fn commands(
        &self,
        mut config: Config,
        rx: Receiver<Work>,
        snapshots: Sender<Delivery>,
        mut read: impl FnMut(&CapturePolicy, &Engine, Instant, u32) -> Result<(u32, Capture)>,
    ) {
        let owner = self.owner;
        let stopping = self.stopping;
        let mut engine = Engine::new(self.gate.clone());
        let clock = Instant::now();
        loop {
            let (command, timed_out) = match engine.reads.pending(self.gate.generation()) {
                Some(p) => match rx.recv_timeout(p.due.saturating_sub(clock.elapsed())) {
                    Ok(work) => (work, false),
                    Err(RecvTimeoutError::Disconnected) => break,
                    Err(RecvTimeoutError::Timeout) => (
                        Work::Changed {
                            sequence: p.sequence,
                            generation: p.generation,
                        },
                        true,
                    ),
                },
                None => match rx.recv() {
                    Ok(work) => (work, false),
                    Err(_) => break,
                },
            };
            let event = match command {
                Work::Stop => break,
                Work::DropFiles(files) => {
                    if snapshots.send(Delivery::DropFiles(files)).is_err() {
                        break;
                    }
                    continue;
                }
                other if stopping.load(Ordering::Acquire) => {
                    if let Work::Copy {
                        content: ClipboardCopy::Guarded(mut item, _),
                        ..
                    } = other
                    {
                        clip_core::privacy::wipe(&mut item);
                    }
                    if self.announce_paste {
                        break;
                    }
                    continue;
                }
                Work::AfterCaptures(submit) => {
                    // The clipboard sequence already names the unread clip. A replay
                    // of the preceding row could otherwise pass the sequence guard.
                    if engine.reads.blocked() {
                        if !submit(Err(crate::Error::ClipboardChanged)) {
                            let _ = self.events.send(Event::Stopped);
                            break;
                        }
                    } else if snapshots.send(Delivery::Barrier(submit)).is_err() {
                        break;
                    }
                    continue;
                }
                Work::Reload(next) => {
                    config = *next;
                    continue;
                }
                Work::Changed {
                    sequence,
                    generation,
                } => {
                    let input = if timed_out {
                        OsEvent::Tick
                    } else {
                        OsEvent::Changed {
                            sequence,
                            generation,
                        }
                    };
                    let effects = engine.handle(clock.elapsed(), input);
                    if effects.contains(&OsEffect::Backpressure) {
                        let _ = self.events.send(Event::Ignored("capture_backpressure"));
                    }
                    let Some(&OsEffect::ReadClipboard {
                        sequence,
                        generation,
                        recheck,
                    }) = effects.last()
                    else {
                        continue;
                    };
                    let Some(mut permit) =
                        self.gate.reserve(config.policy.max_total_bytes, generation)
                    else {
                        engine.reads.defer(
                            clock.elapsed(),
                            generation,
                            sequence,
                            Duration::from_millis(10),
                            true,
                            recheck,
                        );
                        continue;
                    };
                    engine.reads.failed = false;
                    match read(&config.policy, &engine, clock, sequence) {
                        Ok((seq, Capture::Item(item))) => {
                            engine.handle(
                                clock.elapsed(),
                                OsEvent::Read {
                                    sequence: seq,
                                    generation,
                                },
                            );
                            permit
                                .shrink(item.formats.iter().map(|format| format.data.len()).sum());
                            if permit.is_oversize() {
                                let _ = self.events.send(Event::CaptureOversize);
                            }
                            if let Err(error) = snapshots.send(Delivery::Snapshot(Snapshot {
                                permit,
                                sequence: seq,
                                item,
                                policy: config.sensitive_policy,
                                max_total_bytes: config.policy.max_total_bytes,
                            })) {
                                if let Delivery::Snapshot(mut snapshot) = error.0 {
                                    privacy::wipe(&mut snapshot.item);
                                }
                                break;
                            }
                            continue;
                        }
                        Ok((seq, Capture::Ignored(reason))) => {
                            engine.handle(
                                clock.elapsed(),
                                OsEvent::Read {
                                    sequence: seq,
                                    generation,
                                },
                            );
                            Event::Ignored(reason)
                        }
                        Ok((seq, Capture::Empty(delay))) if !recheck => {
                            engine.handle(
                                clock.elapsed(),
                                OsEvent::Empty {
                                    sequence: seq,
                                    generation,
                                    delay,
                                },
                            );
                            continue;
                        }
                        Ok((_, Capture::Empty(_))) => {
                            engine.reads.failed = true;
                            Event::Ignored("empty_or_unavailable")
                        }
                        Ok((_, Capture::Own)) => continue,
                        Err(crate::Error::Busy) if !recheck => {
                            // OpenClipboard already exhausted its ten native attempts.
                            engine.handle(
                                clock.elapsed(),
                                OsEvent::Empty {
                                    sequence,
                                    generation,
                                    delay: config.policy.debounce,
                                },
                            );
                            continue;
                        }
                        Err(e) => {
                            engine.reads.failed = true;
                            Event::Warning(e)
                        }
                    }
                }
                Work::Copy { content, sequence } => {
                    let sensitive = !matches!(content, ClipboardCopy::Item(_));
                    let (mut item, guard) = match content {
                        ClipboardCopy::Item(item) => (item, PasteGuard::replay(sequence)),
                        ClipboardCopy::Guarded(mut item, permitted) => {
                            if !permitted() {
                                privacy::wipe(&mut item);
                                continue;
                            }
                            (item, PasteGuard::secret(sequence, permitted))
                        }
                        ClipboardCopy::Secret(text, permitted) => {
                            if !permitted() {
                                continue;
                            }
                            (private_copy(&text), PasteGuard::secret(sequence, permitted))
                        }
                    };
                    let result = clipboard::write(
                        HWND(owner as _),
                        &item.formats,
                        &mut engine.writes,
                        clock,
                        guard,
                        stopping,
                    );
                    if sensitive {
                        privacy::wipe(&mut item);
                    }
                    match result {
                        Ok(seq) => {
                            if engine.reads.accepted(seq) {
                                let _ = self.events.send(Event::Ignored("capture_backpressure"));
                            }
                            Event::Copied
                        }
                        Err(e) => Event::Warning(e),
                    }
                }
                Work::Paste {
                    target,
                    item,
                    guard,
                    mode,
                    hide,
                } => {
                    let direct = guard.is_direct();
                    let result = execute(
                        item,
                        mode == PasteMode::CopyOnly,
                        |item| {
                            let sequence = clipboard::write(
                                HWND(owner as _),
                                paste_formats(item, mode, config.plain_text),
                                &mut engine.writes,
                                clock,
                                guard,
                                stopping,
                            )?;
                            if engine.reads.accepted(sequence) {
                                let _ = self.events.send(Event::Ignored("capture_backpressure"));
                            }
                            Ok(sequence)
                        },
                        || {
                            hide()?;
                            if mode == PasteMode::CopyOnly && !direct {
                                target.restore();
                            }
                            Ok(())
                        },
                        |sequence| {
                            target.send(&config.rule(&target.app), sequence, stopping, direct)
                        },
                    );
                    if self.announce_paste
                        && let Ok(Event::Pasted { outcome, .. }) = &result
                        && let Some(text) = outcome.notice()
                    {
                        pump::notify(HWND(owner as _), text);
                    }
                    result.unwrap_or_else(Event::PasteFailed)
                }
            };
            if self.events.send(event).is_err() {
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clip_core::model::FormatKind;
    use clip_platform::engine::{CaptureBudget as Budget, MAX_CAPTURES};
    use std::cell::RefCell;

    #[test]
    fn capture_bytes_are_shared_until_delivery_and_oversize_runs_alone() {
        let gate = CaptureGate::default();
        let budget = Budget::default();
        let reserve = |bytes| budget.reserve(bytes, &gate, 0);
        let mut first = reserve(CAPTURE_BYTES).unwrap();
        assert!(reserve(1).is_none());
        first.shrink(1);
        let other = reserve(CAPTURE_BYTES - 1).unwrap();
        assert!(reserve(1).is_none());
        drop(other);
        assert!(reserve(usize::MAX).is_none());
        assert!(first.is_current());
        gate.invalidate();
        assert!(!first.is_current());
        drop(first);
        let big = reserve(usize::MAX).unwrap();
        assert!(big.is_oversize());
        assert!(reserve(1).is_none());
        drop(big);
        assert!(reserve(CAPTURE_BYTES).is_some());
    }

    #[test]
    fn file_drop_is_charged_before_queueing_and_invalidated_by_policy_or_lock() {
        let gate = CaptureGate::default();
        let paths = || vec![std::path::PathBuf::from(r"C:\synthetic.txt")];
        let full = gate.budget().reserve(CAPTURE_BYTES, &gate, 0).unwrap();
        assert!(FileDrop::reserve(&gate, paths()).is_err());
        drop(full);
        let pending = FileDrop::reserve(&gate, paths()).unwrap();
        let mut settings = Config::default();
        settings.policy.blocked_formats.push("CF_HDROP".into());
        gate.configure(&settings);
        assert!(!pending.permit.is_current());
        drop(pending);
        gate.configure(&Config::default());
        let pending = FileDrop::reserve(&gate, paths()).unwrap();
        gate.set_locked(true);
        assert!(FileDrop::reserve(&gate, paths()).is_err());
        gate.set_locked(false);
        assert!(!pending.permit.is_current());
        gate.toggle();
        assert!(FileDrop::reserve(&gate, paths()).is_err());
    }

    #[test]
    fn shutdown_drains_accepted_drops_in_order_but_never_reads_the_clipboard() {
        let (tx, rx) = channel();
        let (events, _output) = channel();
        let (submit, order) = channel();
        let gate = CaptureGate::default();
        let files =
            |name: &str| FileDrop::reserve(&gate, vec![std::path::PathBuf::from(name)]).unwrap();
        tx.send(Work::DropFiles(files(r"C:\old"))).unwrap();
        gate.invalidate();
        for name in [r"C:\one", r"C:\two"] {
            tx.send(Work::DropFiles(files(name))).unwrap();
        }
        tx.send(Work::Changed {
            sequence: 1,
            generation: gate.generation().unwrap(),
        })
        .unwrap();
        tx.send(Work::Stop).unwrap();
        Worker {
            announce_paste: false,
            owner: 0,
            events,
            stopping: &AtomicBool::new(true),
            gate,
        }
        .run(
            Config::default(),
            rx,
            Some(Box::new(move |capture| {
                let Captured::Regular(item, _, permit) = capture else {
                    panic!("private")
                };
                assert_eq!(permit.bytes(), item.formats[0].data.len());
                submit.send(item.file_paths[0].clone()).is_ok()
            })),
            |_, _, _, _| panic!("read during shutdown"),
        );
        assert_eq!(
            order.into_iter().collect::<Vec<_>>(),
            [r"C:\one", r"C:\two"]
        );
    }

    #[test]
    fn full_private_queue_rejects_without_falling_back_to_history() {
        let (events, output) = channel();
        let gate = CaptureGate::default();
        let private = gate.secret_budget();
        let _full = private.reserve(CAPTURE_BYTES, &gate, 0).unwrap();
        let snapshot = Snapshot {
            sequence: 1,
            policy: privacy::SensitivePolicy::Ephemeral,
            item: Box::new(ClipItem::text("PGPASSWORD=synthetic")),
            permit: Budget::default().reserve(1024, &gate, 0).unwrap(),
            max_total_bytes: 1024,
        };
        let worker = Worker {
            announce_paste: false,
            owner: 0,
            events,
            stopping: &AtomicBool::new(false),
            gate,
        };
        assert!(worker.classify(
            snapshot,
            &Some(Box::new(|_| panic!("unexpected submission"))),
        ));
        assert!(matches!(
            output.try_recv(),
            Ok(Event::Ignored("secret_backpressure"))
        ));
    }

    #[test]
    fn blocked_classifier_preserves_order_and_does_not_block_control() {
        let (tx, rx) = channel();
        let (events, output) = channel();
        let (submit, order) = channel::<usize>();
        let (release, wait) = channel();
        let (barrier, ready) = channel();
        let mut calls = 0;
        thread::scope(|scope| {
            scope.spawn(move || {
                for sequence in 1..=MAX_CAPTURES as u32 + 2 {
                    tx.send(Work::Changed {
                        sequence,
                        generation: 0,
                    })
                    .unwrap();
                }
                tx.send(Work::AfterCaptures(Box::new(move |result| {
                    barrier.send(result.is_ok()).is_ok()
                })))
                .unwrap();
                // Invalid owner fails before opening the clipboard.
                tx.send(Work::Copy {
                    content: ClipboardCopy::Item(Box::new(ClipItem::text("test"))),
                    sequence: 0,
                })
                .unwrap();
                tx.send(Work::Stop).unwrap();
                assert!(matches!(
                    output.recv_timeout(Duration::from_secs(5)),
                    Ok(Event::Ignored("capture_backpressure"))
                ));
                assert!(matches!(
                    output.recv_timeout(Duration::from_secs(5)),
                    Ok(Event::Warning(crate::Error::Invalid(_)))
                ));
                assert_eq!(ready.recv_timeout(Duration::from_secs(5)), Ok(false));
                release.send(()).unwrap();
            });
            let wait = std::cell::Cell::new(Some(wait));
            Worker {
                announce_paste: false,
                owner: 0,
                events,
                stopping: &AtomicBool::new(false),
                gate: CaptureGate::default(),
            }
            .run(
                Config::default(),
                rx,
                Some(Box::new(move |clip| {
                    if let Some(wait) = wait.take() {
                        wait.recv_timeout(Duration::from_secs(10)).unwrap();
                    }
                    let Captured::Regular(item, _, _) = clip else {
                        panic!("private")
                    };
                    submit.send(item.preview_text.parse().unwrap()).is_ok()
                })),
                |_, _, _, seq| {
                    calls += 1;
                    Ok((
                        seq,
                        Capture::Item(Box::new(ClipItem::text(&seq.to_string()))),
                    ))
                },
            );
        });
        assert_eq!(calls, MAX_CAPTURES);
        assert_eq!(
            order.into_iter().collect::<Vec<_>>(),
            (1..=MAX_CAPTURES).collect::<Vec<_>>()
        );
    }

    #[test]
    fn lock_revokes_private_writes_without_resuming_paused_capture() {
        let gate = CaptureGate::default();
        let active = gate.protect(Box::new(|| true));
        assert!(active());
        gate.set_locked(true);
        assert!(!active());
        assert_eq!(gate.generation(), None);
        let locked = gate.protect(Box::new(|| true));
        assert!(gate.toggle());
        gate.set_locked(false);
        assert_eq!(gate.generation(), None);
        assert!(!active() && !locked());
        assert!(!gate.toggle());
        assert!(gate.generation().is_some());
        assert!(gate.protect(Box::new(|| true))());
    }

    #[test]
    fn resume_never_replays_pending_or_inflight_captures() {
        let gate = CaptureGate::default();
        let reader = gate.clone();
        let pending = reader.generation();
        assert_eq!(pending, Some(0));
        assert!(gate.toggle());
        assert_eq!(reader.generation(), None);
        assert!(!gate.toggle());
        assert_ne!(reader.generation(), pending);
        assert_eq!(reader.generation(), Some(2));
    }

    #[test]
    fn pause_during_classification_discards_public_and_private_results() {
        let gate = CaptureGate::default();
        let public = || {
            Captured::Regular(
                Box::new(ClipItem::text("public")),
                1024,
                Budget::default().reserve(1024, &gate, 0).unwrap(),
            )
        };
        let private = |generation| {
            Captured::Sensitive(
                privacy::Secret::new("synthetic".into(), privacy::SensitivePolicy::Ephemeral),
                gate.secret_budget()
                    .reserve(1024, &gate, generation)
                    .unwrap(),
            )
        };
        assert!(public().current(false).is_some());
        gate.toggle();
        gate.toggle();
        assert!(public().current(false).is_none());
        assert!(private(0).current(false).is_none());
        assert!(private(2).current(false).is_some());
        assert!(public().current(true).is_none());
    }

    #[test]
    fn capture_limit_follows_the_snapshot_across_config_reload() {
        let (tx, rx) = std::sync::mpsc::channel();
        let (events, _output) = std::sync::mpsc::channel();
        let (submit, limits) = std::sync::mpsc::channel();
        for sequence in [1, 2] {
            let mut config = Config::default();
            config.policy.max_total_bytes = sequence as usize * 1024;
            tx.send(Work::Reload(Box::new(config))).unwrap();
            tx.send(Work::Changed {
                sequence,
                generation: 0,
            })
            .unwrap();
        }
        drop(tx);
        Worker {
            announce_paste: false,
            owner: 0,
            events,
            stopping: &AtomicBool::new(false),
            gate: CaptureGate::default(),
        }
        .run(
            Config::default(),
            rx,
            Some(Box::new(move |clip| {
                let Captured::Regular(_, limit, _) = clip else {
                    panic!("unexpected sensitive item")
                };
                submit.send(limit).is_ok()
            })),
            |_, _, _, seq| Ok((seq, Capture::Item(Box::new(ClipItem::text("ordinary"))))),
        );
        assert_eq!(limits.into_iter().collect::<Vec<_>>(), [1024, 2048]);
    }

    #[test]
    fn ten_rapid_browser_copies_deliver_ten_snapshots_in_order() {
        let (tx, rx) = std::sync::mpsc::channel();
        let (events, output) = std::sync::mpsc::channel();
        for sequence in 1..=10 {
            tx.send(Work::Changed {
                sequence,
                generation: 0,
            })
            .unwrap();
        }
        drop(tx);
        Worker {
            announce_paste: true,
            owner: 0,
            events,
            stopping: &AtomicBool::new(false),
            gate: CaptureGate::default(),
        }
        .run(Config::default(), rx, None, |_, _, _, seq| {
            Ok((
                seq,
                Capture::Item(Box::new(ClipItem::text(&format!("sample-{seq}")))),
            ))
        });
        for sequence in 1..=10 {
            let Event::Captured {
                sequence: actual,
                item,
                permit,
            } = output.try_recv().unwrap()
            else {
                panic!("missing capture");
            };
            assert_eq!(actual, sequence);
            assert!(permit.is_current());
            assert_eq!(item.preview_text, format!("sample-{sequence}"));
        }
        assert!(output.try_recv().is_err());
    }

    #[test]
    fn latest_paste_rejects_unread_clipboard_then_waits_for_recovered_capture() {
        for initial in [
            Err(crate::Error::Busy),
            Err(crate::Error::Invalid(i18n::privacy_markers())),
            Ok((2, Capture::Empty(Duration::from_secs(10)))),
        ] {
            let (tx, rx) = channel();
            let (events, _output) = channel();
            let (submit, order) = channel();
            let barrier = || {
                let submit = submit.clone();
                Work::AfterCaptures(Box::new(move |result| {
                    submit
                        .send(if result.is_ok() { "latest" } else { "refused" })
                        .is_ok()
                }))
            };
            let change = || Work::Changed {
                sequence: 2,
                generation: 0,
            };
            for command in [
                change(),
                barrier(),
                barrier(),
                change(),
                barrier(),
                Work::Stop,
            ] {
                tx.send(command).unwrap();
            }
            let mut first = Some(initial);
            let captured = submit.clone();
            Worker {
                announce_paste: false,
                owner: 0,
                events,
                stopping: &AtomicBool::new(false),
                gate: CaptureGate::default(),
            }
            .run(
                Config::default(),
                rx,
                Some(Box::new(move |_| captured.send("captured").is_ok())),
                |_, _, _, seq| {
                    if let Some(result) = first.take() {
                        return result;
                    }
                    Ok((seq, Capture::Item(Box::new(ClipItem::text("new")))))
                },
            );
            assert_eq!(
                order.try_iter().collect::<Vec<_>>(),
                ["refused", "refused", "captured", "latest"]
            );
        }
    }

    #[test]
    fn empty_or_busy_reads_retry_and_accept_a_new_locked_sequence() {
        for busy in [false, true] {
            let (tx, rx) = std::sync::mpsc::channel();
            let (events, output) = std::sync::mpsc::channel();
            tx.send(Work::Changed {
                sequence: 1,
                generation: 0,
            })
            .unwrap();
            let mut calls = 0;
            Worker {
                announce_paste: true,
                owner: 0,
                events,
                stopping: &AtomicBool::new(false),
                gate: CaptureGate::default(),
            }
            .run(Config::default(), rx, None, |_, _, _, _| {
                calls += 1;
                if calls == 1 {
                    if busy {
                        return Err(crate::Error::Busy);
                    }
                    return Ok((1, Capture::Empty(std::time::Duration::ZERO)));
                }
                tx.send(Work::Changed {
                    sequence: 2,
                    generation: 0,
                })
                .unwrap();
                tx.send(Work::Stop).unwrap();
                Ok((2, Capture::Item(Box::new(ClipItem::text("sample")))))
            });
            assert_eq!(calls, 2);
            assert!(matches!(
                output.try_recv(),
                Ok(Event::Captured { sequence: 2, .. })
            ));
            assert!(output.try_recv().is_err());
        }
    }

    #[test]
    fn skipped_credentials_emit_only_a_static_reason() {
        let (tx, rx) = std::sync::mpsc::channel();
        let (events, output) = std::sync::mpsc::channel();
        tx.send(Work::Changed {
            sequence: 1,
            generation: 0,
        })
        .unwrap();
        drop(tx);
        Worker {
            announce_paste: false,
            owner: 0,
            events,
            stopping: &AtomicBool::new(false),
            gate: CaptureGate::default(),
        }
        .run(
            Config::default(),
            rx,
            Some(Box::new(|_| panic!("secret reached sink"))),
            |_, _, _, seq| {
                Ok((
                    seq,
                    Capture::Item(Box::new(ClipItem::text("PGPASSWORD=synthetic"))),
                ))
            },
        );
        assert!(matches!(output.try_recv(), Ok(Event::Ignored("sensitive"))));
        assert!(output.try_recv().is_err());
    }

    #[test]
    fn private_copy_publishes_all_exclusions_before_any_text() {
        let item = private_copy("synthetic");
        let names: Vec<_> = item.formats.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "ExcludeClipboardContentFromMonitorProcessing",
                "CanIncludeInClipboardHistory",
                "CanUploadToCloudClipboard",
                "CF_UNICODETEXT",
            ]
        );
        for marker in &item.formats[..3] {
            assert_eq!(marker.data, 0u32.to_le_bytes());
        }
    }

    #[test]
    fn default_plain_keeps_images_files_and_full_text_bytes() {
        let mut item = ClipItem::text(&"中".repeat(2048));
        item.formats.push(ClipFormat {
            name: "HTML Format".into(),
            data: vec![7],
            win_format_id: None,
            priority: 0,
        });
        for kind in [FormatKind::Html, FormatKind::Rtf, FormatKind::Text] {
            item.primary_kind = kind;
            assert_eq!(paste_formats(&item, PasteMode::PlainText, false).len(), 1);
            assert_eq!(
                paste_formats(&item, PasteMode::PlainText, false)[0]
                    .data
                    .len(),
                4098
            );
            assert_eq!(paste_formats(&item, PasteMode::Original, false).len(), 2);
            assert_eq!(paste_formats(&item, PasteMode::Original, true).len(), 1);
            assert_eq!(paste_formats(&item, PasteMode::CopyOnly, true).len(), 2);
            assert!(paste_formats(&item, PasteMode::AllFormats, true) == item.formats);
        }
        for kind in [FormatKind::Files, FormatKind::Image, FormatKind::Custom] {
            item.primary_kind = kind;
            assert_eq!(paste_formats(&item, PasteMode::PlainText, false).len(), 2);
        }
        item.formats.remove(0);
        item.primary_kind = FormatKind::Html;
        assert_eq!(
            paste_formats(&item, PasteMode::PlainText, false)[0].name,
            "HTML Format"
        );
    }

    #[test]
    fn hide_follows_write_and_precedes_input_one_use_per_write() -> Result<()> {
        for copy_only in [false, true] {
            let order = RefCell::new(Vec::new());
            let event = execute(
                Box::new(ClipItem::text("synthetic")),
                copy_only,
                |_| {
                    order.borrow_mut().push("write");
                    Ok(27)
                },
                || {
                    order.borrow_mut().push("hide");
                    Ok(())
                },
                |sequence| {
                    assert_eq!(sequence, 27);
                    order.borrow_mut().push("send");
                    Ok(PasteOutcome::Elevated)
                },
            )?;
            let Event::Pasted { item, outcome, .. } = event else {
                panic!()
            };
            assert_eq!(item.paste_count, 1);
            assert!(item.last_used_at_ms >= item.created_at_ms);
            if copy_only {
                assert_eq!(outcome, PasteOutcome::Copied);
                assert_eq!(*order.borrow(), ["write", "hide"]);
            } else {
                assert_eq!(outcome, PasteOutcome::Elevated);
                assert!(outcome.notice().is_some());
                assert_eq!(*order.borrow(), ["write", "hide", "send"]);
            }
        }
        assert!(
            execute(
                Box::default(),
                false,
                |_| Err(crate::Error::Busy),
                || panic!(),
                |_| panic!()
            )
            .is_err()
        );
        Ok(())
    }
}
