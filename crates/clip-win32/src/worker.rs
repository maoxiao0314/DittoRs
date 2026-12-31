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
    engine::{CAPTURE_BYTES, CaptureGate, CapturePermit, Engine, OsEffect, OsEvent, paste_event},
};
use windows::Win32::Foundation::HWND;

use crate::{
    ClipboardCopy, Config, Event, PasteGuard, PasteMode, Result, Target, Windows,
    clipboard::{self, Capture},
    drop_files, i18n, pump,
    target::CaptureWindow,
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

pub(crate) type CaptureSink = clip_platform::CaptureSink<Windows>;

type Barrier = Box<dyn FnOnce(Result<()>) -> bool + Send>;

pub(crate) enum Work {
    DropFiles(FileDrop),
    AfterCaptures(Barrier),
    Reload(Box<Config>),
    Copy {
        allowed: Box<dyn Fn() -> bool + Send>,
        content: ClipboardCopy,
        sequence: u32,
    },
    Tick,
    Changed {
        sequence: u32,
        generation: u32,
    },
    Paste {
        allowed: Box<dyn Fn() -> bool + Send>,
        target: Target,
        item: Box<ClipItem>,
        guard: PasteGuard,
        mode: PasteMode,
        hide: Box<dyn FnOnce() -> Result<()> + Send>,
    },
    Stop,
}

impl Work {
    pub(crate) fn changed(owner: &CaptureWindow, sequence: u32, generation: u32) -> Self {
        owner.remember(generation, sequence);
        Self::Changed {
            sequence,
            generation,
        }
    }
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

#[derive(Default)]
struct Backpressure {
    pending: Option<(u32, u32)>,
    retries: u8,
}

impl Backpressure {
    fn retry(&mut self, generation: u32, sequence: u32) -> bool {
        if self.pending != Some((generation, sequence)) {
            self.pending = Some((generation, sequence));
            self.retries = 0;
        }
        if self.retries >= 20 {
            return false;
        }
        self.retries += 1;
        true
    }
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

struct SequenceWatch {
    generation: Option<u32>,
    last: u32,
    bursts: u64,
}

impl SequenceWatch {
    fn observe(&mut self, generation: Option<u32>, notified: u32, current: u32) -> Option<u64> {
        let previous = std::mem::replace(&mut self.last, current);
        let changed = self.generation != generation;
        self.generation = generation;
        // One copy can publish many formats. Count only large forward gaps,
        // never claim the sequence delta equals the number of missed clips.
        let jumped =
            |from| from != 0 && (32..=i32::MAX as u32).contains(&current.wrapping_sub(from));
        if current == 0
            || current == previous
            || generation.is_none()
            || !(jumped(notified) || (!changed && jumped(previous)))
        {
            return None;
        }
        self.bursts = self.bursts.saturating_add(1);
        Some(self.bursts)
    }
}

pub(crate) fn run(
    window: Arc<CaptureWindow>,
    config: Config,
    rx: Receiver<Work>,
    events: Sender<Event>,
    stopping: &AtomicBool,
    gate: CaptureGate,
    sink: Option<CaptureSink>,
) {
    let mut watch = SequenceWatch {
        generation: gate.generation(),
        last: clipboard::sequence(),
        bursts: 0,
    };
    let worker = Worker {
        announce_paste: sink.is_none(),
        owner: window.hwnd,
        events,
        stopping,
        gate,
    };
    worker.run(
        config,
        rx,
        sink,
        |policy, engine, clock, sequence, generation| {
            let (current, capture) =
                clipboard::capture(&window, policy, engine, clock, sequence, generation)?;
            // Successful writes update reads.last without scheduling another read.
            if let Some(last) = engine.reads.last
                && last.wrapping_sub(watch.last) <= i32::MAX as u32
            {
                watch.last = last;
            }
            if matches!(capture, Capture::Own) {
                watch.last = current;
            } else if let Some(count) = watch.observe(engine.gate.generation(), sequence, current) {
                let _ = worker.events.send(Event::ClipboardBursts(count));
            }
            Ok((current, capture))
        },
    );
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
        self.classify(Snapshot::new(permit, 0, item, &config), sink)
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
        read: impl FnMut(&CapturePolicy, &Engine, Instant, u32, u32) -> Result<(u32, Capture)>,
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
        mut read: impl FnMut(&CapturePolicy, &Engine, Instant, u32, u32) -> Result<(u32, Capture)>,
    ) {
        let owner = self.owner;
        let stopping = self.stopping;
        let mut engine = Engine::new(self.gate.clone());
        let clock = Instant::now();
        let mut backpressure = Backpressure::default();
        loop {
            let request = match engine.reads.pending(self.gate.generation()) {
                Some(p) => rx.recv_timeout(p.due.saturating_sub(clock.elapsed())),
                None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
            };
            let command = match request {
                Ok(work) => work,
                Err(RecvTimeoutError::Timeout) => Work::Tick,
                Err(RecvTimeoutError::Disconnected) => break,
            };
            let mut write = |formats: &[ClipFormat], guard, allowed: &dyn Fn() -> bool| {
                let seq = clipboard::write(
                    HWND(owner as _),
                    formats,
                    &mut engine.writes,
                    clock,
                    guard,
                    || !stopping.load(Ordering::Acquire) && allowed(),
                )?;
                if engine.reads.accepted(seq) {
                    let _ = self.events.send(Event::Ignored("capture_backpressure"));
                }
                Ok(seq)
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
                    // `pump.rs` already updates `gate` synchronously before queuing `Work::Reload`;
                    // only prune stale retries and update the worker's local policy snapshot here.
                    engine.reads.pending(self.gate.generation());
                    config = *next;
                    continue;
                }
                Work::Tick | Work::Changed { .. } => {
                    let input = if let Work::Changed {
                        sequence,
                        generation,
                    } = command
                    {
                        OsEvent::Changed {
                            sequence,
                            generation,
                        }
                    } else {
                        OsEvent::Tick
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
                        if backpressure.retry(generation, sequence) {
                            engine.reads.defer(
                                clock.elapsed(),
                                generation,
                                sequence,
                                Duration::from_millis(10),
                                true,
                                recheck,
                            );
                            continue;
                        }
                        engine.reads.failed = true;
                        let _ = self.events.send(Event::Ignored("capture_backpressure"));
                        continue;
                    };
                    backpressure = Backpressure::default();
                    engine.reads.failed = false;
                    let result = match read(&config.policy, &engine, clock, sequence, generation) {
                        // Opening and enumerating share the same ten-attempt budget.
                        Err(crate::Error::Busy) if !recheck => {
                            Ok((sequence, Capture::Empty(config.policy.debounce)))
                        }
                        result => result,
                    };
                    if let Ok((seq, Capture::Item(_) | Capture::Ignored(_))) = &result {
                        engine.handle(
                            clock.elapsed(),
                            OsEvent::Read {
                                sequence: *seq,
                                generation,
                            },
                        );
                    }
                    match result {
                        Ok((seq, Capture::Item(item))) => {
                            permit
                                .shrink(item.formats.iter().map(|format| format.data.len()).sum());
                            if permit.is_oversize() {
                                let _ = self.events.send(Event::CaptureOversize);
                            }
                            let snapshot = Snapshot::new(permit, seq, item, &config);
                            if let Err(error) = snapshots.send(Delivery::Snapshot(snapshot)) {
                                if let Delivery::Snapshot(mut snapshot) = error.0 {
                                    privacy::wipe(&mut snapshot.item);
                                }
                                break;
                            }
                            continue;
                        }
                        Ok((_, Capture::Ignored(reason))) => Event::Ignored(reason),
                        Ok((sequence, Capture::Empty(delay))) if !recheck => {
                            engine.handle(
                                clock.elapsed(),
                                OsEvent::Empty {
                                    sequence,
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
                        Err(e) => {
                            engine.reads.failed = true;
                            Event::Warning(e)
                        }
                    }
                }
                Work::Copy {
                    content,
                    sequence,
                    allowed,
                } => {
                    let tag = content.tag();
                    let sensitive = !matches!(content, ClipboardCopy::Item(..));
                    let (mut item, guard) = match content {
                        ClipboardCopy::Item(item, _) => (item, PasteGuard::replay(sequence)),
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
                    let result = write(&item.formats, guard, &allowed);
                    if sensitive {
                        privacy::wipe(&mut item);
                    }
                    result.map_or_else(Event::Warning, |_| Event::Copied(tag))
                }
                Work::Paste {
                    allowed,
                    target,
                    item,
                    guard,
                    mode,
                    hide,
                } => {
                    let direct = guard.is_direct();
                    let result = paste_event::<Windows>(
                        item,
                        mode == PasteMode::CopyOnly,
                        |item| {
                            write(
                                paste_formats(item, mode, config.plain_text),
                                guard,
                                &allowed,
                            )
                        },
                        || {
                            hide()?;
                            if mode == PasteMode::CopyOnly && !direct && allowed() {
                                target.restore();
                            }
                            Ok(())
                        },
                        |sequence| {
                            target.send(
                                &config.rule(&target.app),
                                sequence,
                                || !stopping.load(Ordering::Acquire) && allowed(),
                                direct,
                            )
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
#[path = "worker_tests.rs"]
mod tests;
