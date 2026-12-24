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

pub enum ClipboardCopy {
    Item(Box<ClipItem>),
    Guarded(Box<ClipItem>, Box<dyn Fn() -> bool + Send>),
    Secret(zeroize::Zeroizing<String>, Box<dyn Fn() -> bool + Send>),
}

pub enum Event<H: Desktop> {
    Configured(Option<u64>, Box<Config>),
    CaptureOversize,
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
    Copied,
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

    pub fn is_direct(&self) -> bool {
        matches!(self.origin, Origin::Direct(_))
    }

    pub fn check(&self, current: u32) -> Result<()> {
        if self.expected != current || (current == 0 && !matches!(self.origin, Origin::Popup(_))) {
            return Err(Error::Invalid(i18n::copy_changed()));
        }
        let active = match &self.origin {
            Origin::Replay => true,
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
