use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, RecvTimeoutError, SyncSender},
    },
    time::Instant,
};

use clip_core::{
    model::{ClipFormat, ClipItem},
    policy::CapturePolicy,
    transform::plain_text,
};
use jiff::Timestamp;
use windows::Win32::Foundation::HWND;

use crate::{
    Config, Event, PasteOutcome, Result, Target,
    clipboard::{self, Capture, SelfWrites},
    pump, target,
};

pub(crate) enum Work {
    Changed(u32),
    Paste {
        target: Target,
        item: Box<ClipItem>,
        expected: Option<u32>,
        copy_only: bool,
        hide: Box<dyn FnOnce() -> Result<()> + Send>,
    },
    Stop,
}

struct Pending {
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
    fn changed(&mut self, policy: &CapturePolicy, sequence: u32, app: String, now: Instant) {
        self.last = Some(sequence);
        self.pending = policy.capture_delay(&app, &[]).map(|delay| Pending {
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

fn paste_formats(item: &ClipItem, plain: bool) -> &[ClipFormat] {
    if plain && plain_text(item.primary_kind, Some(&item.preview_text)).is_some() {
        for name in ["CF_UNICODETEXT", "CF_TEXT", "CF_OEMTEXT"] {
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
    events: SyncSender<Event>,
    stopping: &AtomicBool,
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
            Ok(Work::Changed(sequence)) => {
                if sequence != 0 && debounce.last == Some(sequence) {
                    continue;
                }
                let app = target::owner_app().unwrap_or_default();
                debounce.changed(&config.policy, sequence, app, Instant::now());
                if debounce.pending.is_some() {
                    continue;
                }
                Event::Ignored
            }
            Err(RecvTimeoutError::Timeout) => {
                let Some(Pending { sequence, app, .. }) = debounce.pending.take() else {
                    continue;
                };
                match clipboard::capture(&config.policy, &app, &writes, sequence) {
                    Ok(Capture::Item(item)) => Event::Captured { sequence, item },
                    Ok(Capture::Ignored | Capture::Empty) => Event::Ignored,
                    Ok(Capture::Own | Capture::Stale) => continue,
                    Err(e) => Event::Warning(e),
                }
            }
            Ok(Work::Paste {
                target,
                item,
                expected,
                copy_only,
                hide,
            }) => {
                let result = execute(
                    item,
                    copy_only,
                    |item| {
                        let sequence = clipboard::write(
                            HWND(owner as _),
                            paste_formats(item, config.plain_text),
                            &writes,
                            expected,
                        )?;
                        debounce.written(sequence);
                        Ok(sequence)
                    },
                    hide,
                    |sequence| target.send(&config.rule(&target.app), sequence, stopping),
                );
                if let Ok(Event::Pasted { outcome, .. }) = &result
                    && let Some(text) = outcome.notice()
                {
                    pump::notify(HWND(owner as _), text);
                }
                result.unwrap_or_else(Event::Warning)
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
    fn browser_burst_replaces_deadline_and_blocked_updates_cancel_pending_reads() {
        use std::time::Duration;
        let mut policy = Config::default().policy;
        policy.blocked_apps.push("secret.exe".into());
        let mut state = Debounce::default();
        let start = Instant::now();
        state.changed(&policy, 1, "notepad.exe".into(), start);
        assert_eq!(
            state.pending.as_ref().unwrap().due,
            start + Duration::from_millis(40)
        );
        state.changed(
            &policy,
            2,
            "chrome.exe".into(),
            start + Duration::from_millis(20),
        );
        let pending = state.pending.as_ref().unwrap();
        assert_eq!(pending.sequence, 2);
        assert_eq!(pending.due, start + Duration::from_millis(100));
        state.changed(
            &policy,
            3,
            "secret.exe".into(),
            start + Duration::from_millis(30),
        );
        assert!(state.pending.is_none());
        state.changed(
            &policy,
            4,
            "excel.exe".into(),
            start + Duration::from_millis(35),
        );
        state.written(5);
        assert!(state.pending.is_none());
        assert_eq!(state.last, Some(5));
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
            assert_eq!(paste_formats(&item, true).len(), 1);
            assert_eq!(paste_formats(&item, true)[0].data.len(), 4098);
            assert_eq!(paste_formats(&item, false).len(), 2);
        }
        for kind in [FormatKind::Files, FormatKind::Image, FormatKind::Custom] {
            item.primary_kind = kind;
            assert_eq!(paste_formats(&item, true).len(), 2);
        }
        item.formats.remove(0);
        item.primary_kind = FormatKind::Html;
        assert_eq!(paste_formats(&item, true)[0].name, "HTML Format");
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
                assert!(outcome.notice().is_some_and(|s| s.contains("管理员")));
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
