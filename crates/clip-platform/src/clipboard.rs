use crate::engine::CapturePermit;
use crate::{Config, Desktop, Error, Foreground, Hotkey, PopupWindow, Result, Status, i18n};
use clip_core::model::ClipItem;
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicU8, Ordering},
        mpsc::Receiver,
    },
    time::Instant,
};

pub trait Permit: Send + 'static {
    fn is_current(&self) -> bool;
}

/// The message thread owns registrations. A rejected reload leaves existing bindings active.
pub trait Controls: Clone + Send + 'static {
    fn bind(&self, id: i64, hotkey: Option<Hotkey>) -> Result<()>;
    fn reload(&self, config: Config) -> Result<()>;
    fn toggle_pause(&self);
    fn notify(&self, text: &str);
}

pub trait Clipboard<H: Desktop>: Sized {
    type Controls: Controls;
    fn start_app(
        config: Config,
        instance: H::Instance,
        capture: impl Fn(Captured<H>) -> bool + Send + 'static,
    ) -> Result<Self>;
    fn status(&mut self) -> &mut Status;
    fn controls(&self) -> Self::Controls;
    /// Transfer the single event stream to the consumer exactly once.
    fn take_events(&mut self) -> Result<Receiver<Event<H>>>;
    fn invalidate_captures(&self);
    fn after_captures(
        &self,
        submit: impl FnOnce(Result<()>) -> bool + Send + 'static,
    ) -> Result<()>;
    fn drop_files(&self, paths: Vec<PathBuf>) -> Result<()>;
    /// Publish exclusion markers before secret data, and guard every write against stale intent.
    fn copy(&self, content: ClipboardCopy) -> Result<()>;
    fn stop_on_ctrl_c(&mut self) -> Result<()>;
    fn paste(
        &self,
        target: H::Target,
        item: Box<ClipItem>,
        guard: PasteGuard<H>,
        mode: PasteMode,
        hide: impl FnOnce() -> Result<()> + Send + 'static,
    ) -> Result<()>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PasteMode {
    AllFormats,
    Original,
    PlainText,
    CopyOnly,
}

impl PasteMode {
    /// Freeze the user's default when a paste starts, before loading any blobs.
    pub fn resolve(self, plain_text: bool) -> Self {
        match self {
            Self::Original if plain_text => Self::PlainText,
            Self::Original => Self::AllFormats,
            explicit => explicit,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PasteOutcome {
    Sent,
    Copied,
    Elevated,
    FocusLost,
    ModifiersHeld,
    InputBlocked,
    ClipboardChanged,
}

impl PasteOutcome {
    pub fn notice(self) -> Option<&'static str> {
        match self {
            Self::Sent | Self::Copied => None,
            Self::Elevated => Some(i18n::elevated()),
            Self::FocusLost => Some(i18n::focus_lost()),
            Self::ModifiersHeld => Some(i18n::held()),
            Self::InputBlocked => Some(i18n::blocked()),
            Self::ClipboardChanged => Some(i18n::paste_changed()),
        }
    }
}

pub enum Captured<H: Desktop> {
    Regular(Box<ClipItem>, usize, H::Permit),
    Sensitive(clip_core::privacy::Secret, H::SecretPermit),
}

/// An admitted, unclassified capture. All desktop adapters use this handoff, including
/// the metadata-only CLI, which must never receive a secret.
pub struct CaptureSnapshot {
    pub permit: CapturePermit,
    pub sequence: u32,
    pub item: Box<ClipItem>,
    pub policy: clip_core::privacy::SensitivePolicy,
    pub rules: clip_core::policy::PrivacyRules,
    pub max_total_bytes: usize,
}

pub type CaptureSink<H> = Box<dyn Fn(Captured<H>) -> bool + Send>;

impl CaptureSnapshot {
    pub fn new(permit: CapturePermit, sequence: u32, item: Box<ClipItem>, config: &Config) -> Self {
        Self {
            permit,
            sequence,
            item,
            policy: config.sensitive_policy,
            rules: config.policy.privacy.clone(),
            max_total_bytes: config.policy.max_total_bytes,
        }
    }

    pub fn deliver<H: Desktop<Permit = CapturePermit, SecretPermit = CapturePermit>>(
        mut self,
        sink: &Option<CaptureSink<H>>,
        events: &std::sync::mpsc::Sender<Event<H>>,
        abort: impl Fn() -> bool,
        ignored: &'static str,
    ) -> bool {
        use clip_core::privacy;
        if !self.permit.is_current() || abort() {
            privacy::wipe(&mut self.item);
            return true;
        }
        let capture = match privacy::classify_with(self.item, self.policy, &self.rules) {
            Ok(item) => Captured::Regular(item, self.max_total_bytes, self.permit),
            Err((_, Some(secret))) if sink.is_some() => {
                let Some(permit) = self.permit.into_secret(secret.text.capacity()) else {
                    return events.send(Event::Ignored("secret_backpressure")).is_ok();
                };
                Captured::Sensitive(secret, permit)
            }
            Err((kind, _)) => {
                return events
                    .send(Event::Ignored(self.rules.skip_reason(kind, ignored)))
                    .is_ok();
            }
        };
        let Some(capture) = capture.current(abort()) else {
            return true;
        };
        match (sink, capture) {
            (Some(submit), clip) => submit(clip),
            (None, Captured::Regular(item, _, permit)) => events
                .send(Event::Captured {
                    sequence: self.sequence,
                    item,
                    permit,
                })
                .is_ok(),
            (None, Captured::Sensitive(..)) => events.send(Event::Ignored(ignored)).is_ok(),
        }
    }
}

impl<H: Desktop> Captured<H> {
    /// Classification may span a complete pause/resume cycle. Wipe rejected payloads
    /// explicitly. Sensitive text already owns its zeroizing buffer.
    pub fn current(mut self, stopping: bool) -> Option<Self> {
        let current = match &self {
            Self::Regular(_, _, permit) => permit.is_current(),
            Self::Sensitive(_, permit) => permit.is_current(),
        };
        if current && !stopping {
            return Some(self);
        }
        if let Self::Regular(item, _, _) = &mut self {
            clip_core::privacy::wipe(item);
        }
        None
    }
}

pub enum ClipboardCopy {
    /// Echo the caller's opaque tag only after a successful write.
    Item(Box<ClipItem>, u8),
    Guarded(Box<ClipItem>, Box<dyn Fn() -> bool + Send>),
    Secret(zeroize::Zeroizing<String>, Box<dyn Fn() -> bool + Send>),
}

impl ClipboardCopy {
    pub fn tag(&self) -> u8 {
        match self {
            Self::Item(_, tag) => *tag,
            Self::Guarded(..) | Self::Secret(..) => 0,
        }
    }
}

pub enum Event<H: Desktop> {
    Configured(Option<u64>, Box<Config>),
    CaptureOversize,
    /// Count of unusually large sequence jumps, not a count of lost items.
    ClipboardBursts(u64),
    SessionLocked,
    Captured {
        sequence: u32,
        item: Box<ClipItem>,
        permit: H::Permit,
    },
    Ignored(&'static str),
    TrayToggle {
        target: Result<H::Target>,
        shell_press: Option<Instant>,
    },
    Wake(Result<H::Target>),
    Settings(Result<H::Target>),
    OpenLogs,
    CheckUpdates,
    Hotkey(H::Target),
    PauseHotkey,
    PlainHotkey {
        target: H::Target,
        sequence: u32,
    },
    QueueHotkey {
        target: H::Target,
        sequence: u32,
    },
    ItemHotkey {
        id: i64,
        target: H::Target,
        sequence: u32,
    },
    ImportDitto,
    Paused(bool),
    Copied(u8),
    Pasted {
        sequence: u32,
        item: Box<ClipItem>,
        outcome: PasteOutcome,
    },
    PasteFailed(Error),
    Recovered(&'static str),
    Warning(Error),
    Stopped,
}

enum Origin<H: Desktop> {
    Replay,
    Secret(Box<dyn Fn() -> bool + Send>),
    Popup(H::Popup),
    Direct(H::Target),
    Remote(bool, Box<dyn Fn() -> bool + Send>),
}

/// Shared by the app and the worker until one claims the pending operation.
#[derive(Clone, Default)]
pub struct PasteCancellation(Arc<AtomicU8>);

impl PasteCancellation {
    const PENDING: u8 = 0;
    const CANCELLED: u8 = 1;
    const WRITING: u8 = 2;

    fn claim(&self, state: u8) -> bool {
        self.0
            .compare_exchange(Self::PENDING, state, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }

    /// Returns true only if this call prevented publication.
    pub fn cancel(&self) -> bool {
        self.claim(Self::CANCELLED)
    }
}

pub struct PasteGuard<H: Desktop> {
    cancellation: PasteCancellation,
    expected: u32,
    origin: Origin<H>,
}

impl<H: Desktop> PasteGuard<H> {
    pub fn cancellation(&self) -> PasteCancellation {
        self.cancellation.clone()
    }

    pub fn begin_write(&self, current: u32) -> Result<()> {
        self.check(current)?;
        if !self.cancellation.claim(PasteCancellation::WRITING) {
            return Err(Error::Invalid(i18n::cancelled()));
        }
        Ok(())
    }

    pub fn secret(expected: u32, permitted: Box<dyn Fn() -> bool + Send>) -> Self {
        Self {
            expected,
            cancellation: PasteCancellation::default(),
            origin: Origin::Secret(permitted),
        }
    }

    pub fn replay(sequence: u32) -> Self {
        Self {
            expected: sequence,
            cancellation: PasteCancellation::default(),
            origin: Origin::Replay,
        }
    }

    pub fn selection(popup: H::Popup) -> Self {
        Self {
            expected: H::clipboard_sequence(),
            cancellation: PasteCancellation::default(),
            origin: Origin::Popup(popup),
        }
    }

    pub fn direct(sequence: u32, target: H::Target) -> Self {
        Self {
            expected: sequence,
            cancellation: PasteCancellation::default(),
            origin: Origin::Direct(target),
        }
    }

    pub fn expected(&self) -> u32 {
        self.expected
    }

    /// Ask the worker that owns the popup to claim its original guard at
    /// publication time. The native owner checks the real sequence first.
    pub fn remote(expected: u32, direct: bool, claim: impl Fn() -> bool + Send + 'static) -> Self {
        Self {
            expected,
            cancellation: PasteCancellation::default(),
            origin: Origin::Remote(direct, Box::new(claim)),
        }
    }

    pub fn is_direct(&self) -> bool {
        matches!(self.origin, Origin::Direct(_) | Origin::Remote(true, _))
    }

    pub fn check(&self, current: u32) -> Result<()> {
        // On macOS, NSPasteboard.changeCount legitimately starts at 0 after login.
        let zero_invalid = !cfg!(target_os = "macos")
            && current == 0
            && !matches!(self.origin, Origin::Popup(_) | Origin::Remote(false, _));
        if self.expected != current || zero_invalid {
            return Err(Error::Invalid(i18n::copy_changed()));
        }
        let active = match &self.origin {
            Origin::Replay => true,
            Origin::Remote(_, claim) => claim(),
            Origin::Secret(permitted) => {
                if !permitted() {
                    return Err(Error::Invalid(i18n::expired()));
                }
                true
            }
            Origin::Popup(p) => p.is_visible() && p.is_foreground(),
            Origin::Direct(target) => target.is_foreground(),
        };
        if !active {
            return Err(Error::Invalid(i18n::copy_focus()));
        }
        Ok(())
    }
}

/// Synchronous driver for native workers. The write closure must claim PasteGuard under
/// the native clipboard lock. No UI dismissal or input is allowed after a rejected write.
pub fn execute_paste(
    copy_only: bool,
    write: impl FnOnce() -> Result<u32>,
    hide: impl FnOnce() -> Result<()>,
    send: impl FnOnce(u32) -> Result<PasteOutcome>,
) -> Result<(u32, PasteOutcome)> {
    use crate::engine::{OsEffect, OsEvent, PasteOrchestrator};
    let sequence = write()?;
    let mut paste = PasteOrchestrator::written(sequence, copy_only);
    hide()?;
    let outcome = match paste.handle(std::time::Duration::ZERO, OsEvent::Hidden) {
        Some(OsEffect::Finished(outcome)) => outcome,
        Some(OsEffect::CheckModifiers) => send(sequence)?,
        _ => return Err(Error::Stopped),
    };
    Ok((sequence, outcome))
}

/// Run the deterministic key guard on a worker, checking for revocation during long delays.
/// The native check supplies foreground, clipboard and authorization failures.
pub fn await_paste(
    delay_ms: u64,
    mut check: impl FnMut() -> Result<Option<PasteOutcome>>,
    mut released: impl FnMut() -> Result<bool>,
) -> Result<Option<PasteOutcome>> {
    use crate::engine::{OsEffect, PasteOrchestrator};
    use std::time::Duration;
    let clock = Instant::now();
    let mut paste = PasteOrchestrator::after_hide(Duration::ZERO, delay_ms);
    loop {
        if let Some(outcome) = check()? {
            return Ok(Some(outcome));
        }
        match paste.poll(clock.elapsed(), released()?) {
            OsEffect::SendKeys => return Ok(None),
            OsEffect::Finished(outcome) => return Ok(Some(outcome)),
            OsEffect::WaitUntil(deadline) => {
                std::thread::sleep(
                    deadline
                        .saturating_sub(clock.elapsed())
                        .min(Duration::from_millis(5)),
                );
            }
            _ => return Err(Error::Stopped),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manual_paste_notice_survives_elevation_and_sequence_changes() {
        assert_eq!(PasteOutcome::Elevated.notice(), Some(i18n::elevated()));
        assert_eq!(
            PasteOutcome::ClipboardChanged.notice(),
            Some(i18n::paste_changed())
        );
        assert_eq!(Error::ClipboardChanged.to_string(), i18n::paste_changed());
        assert_eq!(PasteOutcome::Sent.notice(), None);
        assert_eq!(PasteOutcome::Copied.notice(), None);
    }
}
