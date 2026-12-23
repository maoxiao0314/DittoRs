use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, Ordering},
        mpsc::{Receiver, RecvTimeoutError, Sender},
    },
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
    pump, target,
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
        if let Captured::Regular(item) = &mut clip {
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

struct Pending {
    generation: u32,
    sequence: u32,
    app: String,
    due: Instant,
}

#[derive(Default)]
struct Debounce {
    last: Option<u32>,
    pending: Option<Pending>,
}

impl Debounce {
    fn changed(
        &mut self,
        policy: &CapturePolicy,
        generation: u32,
        sequence: u32,
        app: String,
        now: Instant,
    ) {
        self.last = Some(sequence);
        self.pending = policy.capture_delay(&app, &[]).map(|delay| Pending {
            generation,
            sequence,
            app,
            due: now + delay,
        });
    }

    fn written(&mut self, sequence: u32) {
        self.pending = None;
        self.last = Some(sequence);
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
    mut config: Config,
    rx: Receiver<Work>,
    events: Sender<Event>,
    stopping: &AtomicBool,
    gate: CaptureGate,
    sink: Option<CaptureSink>,
) {
    let writes = SelfWrites::default();
    let mut debounce = Debounce::default();
    loop {
        let command = match &debounce.pending {
            Some(p) => rx.recv_timeout(p.due.saturating_duration_since(Instant::now())),
            None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        if stopping.load(Ordering::Acquire) {
            break;
        }
        let event = match command {
            Ok(Work::Stop) | Err(RecvTimeoutError::Disconnected) => break,
            Ok(Work::Reload(next)) => {
                config = *next;
                if let Some(pending) = debounce.pending.take() {
                    debounce.changed(
                        &config.policy,
                        pending.generation,
                        pending.sequence,
                        pending.app,
                        Instant::now(),
                    );
                }
                continue;
            }
            Ok(Work::Changed {
                sequence,
                generation,
            }) => {
                if gate.generation() != Some(generation) {
                    continue;
                }
                if sequence != 0 && debounce.last == Some(sequence) {
                    continue;
                }
                let app = target::owner_app().unwrap_or_default();
                debounce.changed(&config.policy, generation, sequence, app, Instant::now());
                if debounce.pending.is_some() {
                    continue;
                }
                Event::Ignored
            }
            Err(RecvTimeoutError::Timeout) => {
                let Some(Pending {
                    sequence,
                    generation,
                    app,
                    ..
                }) = debounce.pending.take()
                else {
                    continue;
                };
                if gate.generation() != Some(generation) {
                    continue;
                }
                let capture = clipboard::capture(&config.policy, &app, &writes, sequence);
                if stopping.load(Ordering::Acquire) || gate.generation() != Some(generation) {
                    if let Ok(Capture::Item(mut item)) = capture {
                        privacy::wipe(&mut item);
                    }
                    if stopping.load(Ordering::Acquire) {
                        break;
                    }
                    continue;
                }
                match capture {
                    Ok(Capture::Item(item)) => {
                        let clip = match privacy::classify(item, config.sensitive_policy) {
                            Ok(item) => Some(Captured::Regular(item)),
                            Err(secret) => secret.map(Captured::Sensitive),
                        }
                        .and_then(|clip| gate.current(generation, stopping, clip));
                        match (&sink, clip) {
                            (None, Some(Captured::Regular(item))) => {
                                Event::Captured { sequence, item }
                            }
                            (None, _) => Event::Ignored,
                            (Some(_), None) => continue,
                            (Some(submit), Some(clip)) => {
                                if !submit(clip) {
                                    let _ = events.send(Event::Stopped);
                                    break;
                                }
                                continue;
                            }
                        }
                    }
                    Ok(Capture::Ignored | Capture::Empty) => Event::Ignored,
                    Ok(Capture::Own | Capture::Stale) => continue,
                    Err(e) => Event::Warning(e),
                }
            }
            Ok(Work::Copy { content, sequence }) => {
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
                        debounce.written(seq);
                        Event::Copied
                    }
                    Err(e) => Event::Warning(e),
                }
            }
            Ok(Work::Paste {
                target,
                item,
                guard,
                mode,
                hide,
            }) => {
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
                        debounce.written(sequence);
                        Ok(sequence)
                    },
                    || {
                        hide()?;
                        if mode == PasteMode::CopyOnly && !direct {
                            target.restore();
                        }
                        Ok(())
                    },
                    |sequence| target.send(&config.rule(&target.app), sequence, stopping, direct),
                );
                if sink.is_none()
                    && let Ok(Event::Pasted { outcome, .. }) = &result
                    && let Some(text) = outcome.notice()
                {
                    pump::notify(HWND(owner as _), text);
                }
                result.unwrap_or_else(Event::PasteFailed)
            }
        };
        if events.send(event).is_err() {
            break;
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
        let public = || Captured::Regular(Box::new(ClipItem::text("public")));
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
    fn browser_burst_replaces_deadline_and_blocked_updates_cancel_pending_reads() {
        use std::time::Duration;
        let mut policy = Config::default().policy;
        policy.blocked_apps.push("secret.exe".into());
        let mut state = Debounce::default();
        let start = Instant::now();
        state.changed(&policy, 0, 1, "notepad.exe".into(), start);
        assert_eq!(
            state.pending.as_ref().unwrap().due,
            start + Duration::from_millis(40)
        );
        state.changed(
            &policy,
            0,
            2,
            "chrome.exe".into(),
            start + Duration::from_millis(20),
        );
        let pending = state.pending.as_ref().unwrap();
        assert_eq!(pending.sequence, 2);
        assert_eq!(pending.due, start + Duration::from_millis(100));
        state.changed(
            &policy,
            0,
            3,
            "secret.exe".into(),
            start + Duration::from_millis(30),
        );
        assert!(state.pending.is_none());
        state.changed(
            &policy,
            0,
            4,
            "excel.exe".into(),
            start + Duration::from_millis(35),
        );
        state.written(5);
        assert!(state.pending.is_none());
        assert_eq!(state.last, Some(5));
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
