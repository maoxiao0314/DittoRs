use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, Ordering},
        mpsc::{Receiver, RecvTimeoutError, Sender, SyncSender, sync_channel},
    },
    thread,
    time::Instant,
};

use clip_core::{
    model::{ClipFormat, ClipItem},
    policy::CapturePolicy,
    privacy,
};
use jiff::Timestamp;
use windows::Win32::Foundation::HWND;

use crate::{
    Captured, ClipboardCopy, Config, Event, PasteGuard, PasteMode, PasteOutcome, Result, Target,
    clipboard::{self, Capture, SelfWrites},
    pump,
};

// A pause invalidates work already queued or blocked in a delayed clipboard read.
// Odd generations are paused. A quick resume must not resurrect stale payloads.
#[derive(Clone, Default)]
pub(crate) struct CaptureGate(Arc<AtomicU32>);

impl CaptureGate {
    pub fn generation(&self) -> Option<u32> {
        let value = self.0.load(Ordering::Acquire);
        (value & 1 == 0).then_some(value)
    }

    // Classifying a large clip may span a complete pause/resume cycle.
    fn current(
        &self,
        generation: u32,
        stopping: &AtomicBool,
        mut clip: Captured,
    ) -> Option<Captured> {
        if !stopping.load(Ordering::Acquire) && self.generation() == Some(generation) {
            return Some(clip);
        }
        if let Captured::Regular(item, _) = &mut clip {
            privacy::wipe(item);
        }
        None
    }

    pub fn toggle(&self) -> bool {
        self.0.fetch_add(1, Ordering::AcqRel) & 1 == 0
    }
}

pub(crate) type CaptureSink = Box<dyn Fn(Captured) -> bool + Send>;

pub(crate) enum Work {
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

struct Retry {
    generation: u32,
    sequence: u32,
    due: Instant,
}

struct Snapshot {
    generation: u32,
    sequence: u32,
    item: Box<ClipItem>,
    policy: privacy::SensitivePolicy,
    max_total_bytes: usize,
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
    if mode.resolve(default_plain) == PasteMode::PlainText && item.primary_kind.is_text() {
        for name in clip_core::formats::PLAIN_TEXT {
            if let Some(text) = item
                .formats
                .iter()
                .find(|f| f.name.eq_ignore_ascii_case(name))
            {
                return std::slice::from_ref(text);
            }
        }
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
    let sequence = write(&item)?;
    hide()?;
    let outcome = if copy_only {
        PasteOutcome::Copied
    } else {
        send(sequence)?
    };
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
    fn classify(&self, mut snapshot: Snapshot, sink: &Option<CaptureSink>) -> bool {
        let generation = snapshot.generation;
        if self.gate.generation() != Some(generation) || self.stopping.load(Ordering::Acquire) {
            privacy::wipe(&mut snapshot.item);
            return true;
        }
        let clip = match privacy::classify(snapshot.item, snapshot.policy) {
            Ok(item) => Captured::Regular(item, snapshot.max_total_bytes),
            Err(Some(secret)) => Captured::Sensitive(secret),
            Err(None) => return self.events.send(Event::Ignored("sensitive")).is_ok(),
        };
        let Some(clip) = self.gate.current(generation, self.stopping, clip) else {
            return true;
        };
        match (sink, clip) {
            (Some(submit), clip) => submit(clip),
            (None, Captured::Regular(item, _)) => self
                .events
                .send(Event::Captured {
                    sequence: snapshot.sequence,
                    item,
                })
                .is_ok(),
            (None, Captured::Sensitive(_)) => self.events.send(Event::Ignored("sensitive")).is_ok(),
        }
    }

    fn run(
        &self,
        config: Config,
        rx: Receiver<Work>,
        sink: Option<CaptureSink>,
        read: impl FnMut(&CapturePolicy, &SelfWrites, Option<u32>, u32) -> Result<(u32, Capture)>,
    ) {
        // Read the next available sequence while expensive scans or writes are in progress.
        // Bound the backlog of unclassified clipboard data and keep classification ordered.
        thread::scope(|scope| {
            let (tx, snapshots) = sync_channel(4);
            let classifier = thread::Builder::new()
                .name("clipboard-policy".into())
                .spawn_scoped(scope, move || {
                    for snapshot in &snapshots {
                        if !self.classify(snapshot, &sink) {
                            self.stopping.store(true, Ordering::Release);
                            let _ = self.events.send(Event::Stopped);
                            for mut pending in snapshots {
                                privacy::wipe(&mut pending.item);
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
        snapshots: SyncSender<Snapshot>,
        mut read: impl FnMut(&CapturePolicy, &SelfWrites, Option<u32>, u32) -> Result<(u32, Capture)>,
    ) {
        let owner = self.owner;
        let stopping = self.stopping;
        let writes = SelfWrites::default();
        let mut last = None;
        let mut retry: Option<Retry> = None;
        loop {
            let (command, recheck) = match &retry {
                Some(p) => match rx.recv_timeout(p.due.saturating_duration_since(Instant::now())) {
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
            if stopping.load(Ordering::Acquire) {
                break;
            }
            let event = match command {
                Work::Stop => break,
                Work::Reload(next) => {
                    config = *next;
                    continue;
                }
                Work::Changed {
                    sequence,
                    generation,
                } => {
                    if !recheck && sequence != 0 && last == Some(sequence) {
                        continue;
                    }
                    retry = None;
                    if self.gate.generation() != Some(generation) {
                        continue;
                    }
                    match read(&config.policy, &writes, last, sequence) {
                        Ok((seq, Capture::Item(item))) => {
                            last = Some(seq);
                            if let Err(mut error) = snapshots.send(Snapshot {
                                generation,
                                sequence: seq,
                                item,
                                policy: config.sensitive_policy,
                                max_total_bytes: config.policy.max_total_bytes,
                            }) {
                                privacy::wipe(&mut error.0.item);
                                break;
                            }
                            continue;
                        }
                        Ok((seq, Capture::Ignored(reason))) => {
                            last = Some(seq);
                            Event::Ignored(reason)
                        }
                        Ok((seq, Capture::Empty(delay))) if !recheck => {
                            retry = Some(Retry {
                                generation,
                                sequence: seq,
                                due: Instant::now() + delay,
                            });
                            continue;
                        }
                        Ok((_, Capture::Empty(_))) => Event::Ignored("empty_or_unavailable"),
                        Ok((_, Capture::Own)) => continue,
                        Err(crate::Error::Busy) if !recheck => {
                            retry = Some(Retry {
                                generation,
                                sequence,
                                due: Instant::now() + config.policy.debounce,
                            });
                            continue;
                        }
                        Err(e) => Event::Warning(e),
                    }
                }
                Work::Copy { content, sequence } => {
                    let sensitive = matches!(content, ClipboardCopy::Secret(..));
                    let (mut item, guard) = match content {
                        ClipboardCopy::Item(item) => (item, PasteGuard::replay(sequence)),
                        ClipboardCopy::Secret(text, permitted) => {
                            if !permitted() {
                                continue;
                            }
                            (private_copy(&text), PasteGuard::secret(sequence, permitted))
                        }
                    };
                    let result =
                        clipboard::write(HWND(owner as _), &item.formats, &writes, guard, stopping);
                    if sensitive {
                        privacy::wipe(&mut item);
                    }
                    match result {
                        Ok(seq) => {
                            retry = None;
                            last = Some(seq);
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
                                &writes,
                                guard,
                                stopping,
                            )?;
                            retry = None;
                            last = Some(sequence);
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
    use std::cell::RefCell;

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
        let stopped = AtomicBool::new(false);
        let public = || Captured::Regular(Box::new(ClipItem::text("public")), 1024);
        let private = || {
            Captured::Sensitive(privacy::Secret::new(
                "synthetic".into(),
                privacy::SensitivePolicy::Ephemeral,
            ))
        };
        assert!(gate.current(0, &stopped, public()).is_some());
        gate.toggle();
        gate.toggle();
        assert!(gate.current(0, &stopped, public()).is_none());
        assert!(gate.current(0, &stopped, private()).is_none());
        assert!(gate.current(2, &stopped, private()).is_some());
        stopped.store(true, Ordering::Release);
        assert!(gate.current(2, &stopped, public()).is_none());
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
                let Captured::Regular(_, limit) = clip else {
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
            } = output.try_recv().unwrap()
            else {
                panic!("missing capture");
            };
            assert_eq!(actual, sequence);
            assert_eq!(item.preview_text, format!("sample-{sequence}"));
        }
        assert!(output.try_recv().is_err());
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
                assert_eq!(outcome.notice(), Some(crate::i18n::elevated()));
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
