#![cfg(windows)]
#![deny(unsafe_op_in_unsafe_fn)]

mod clipboard;
mod config;
pub mod drag;
mod drop_files;
mod hotkeys;
mod i18n;
mod instance;
mod keymap;
pub mod ocr;
mod popup;
mod pump;
mod save_dialog;
pub mod startup;
mod target;
mod worker;

use std::{
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, Sender},
    },
    thread::{self, JoinHandle},
    time::Instant,
};

use clip_core::model::ClipItem;
use thiserror::Error;

pub use clipboard::{PasteCancellation, PasteGuard, sequence as clipboard_sequence};
pub use config::{
    Colors, Config, Density, MiddleClick, PasteKeys, PasteRule, ThemeMode, config_fields,
    normalize_process, resolve_language,
};
pub use instance::Instance;
pub use keymap::{Hotkey, Keymap, NumberKeys, Shortcut};
pub use popup::{Anchor, NativeResize, Popup, ResizeFrame, show_error};
pub use pump::Controls;
pub use target::{
    Placement, Target, enable_dpi, process_permissions, snapshot, taskbar_foreground,
};
use worker::Work;
pub use worker::{CapturePermit, SecretPermit};

#[derive(Debug, Error)]
pub enum Error {
    #[error("Windows: {0}")]
    Win(#[from] windows::core::Error),
    #[error("{}: {}", i18n::configuration(), .0)]
    Config(String),
    #[error("{0}")]
    Invalid(&'static str),
    #[error("{}", i18n::busy())]
    Busy,
    #[error("{}: {}", i18n::no_worker(), .0)]
    Thread(#[from] std::io::Error),
    #[error("{}", i18n::stopped())]
    Stopped,
}

pub type Result<T> = std::result::Result<T, Error>;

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

pub enum Captured {
    Regular(Box<ClipItem>, usize, CapturePermit),
    Sensitive(clip_core::privacy::Secret, SecretPermit),
}

pub enum ClipboardCopy {
    Item(Box<ClipItem>),
    Guarded(Box<ClipItem>, Box<dyn Fn() -> bool + Send>),
    Secret(zeroize::Zeroizing<String>, Box<dyn Fn() -> bool + Send>),
}

pub enum Event {
    CaptureOversize,
    SessionLocked,
    Captured {
        sequence: u32,
        item: Box<ClipItem>,
        permit: CapturePermit,
    },
    Ignored(&'static str),
    TrayToggle {
        target: Result<Target>,
        shell_press: Option<Instant>,
    },
    Wake(Result<Target>),
    Settings(Result<Target>),
    OpenLogs,
    Hotkey(Target),
    PauseHotkey,
    PlainHotkey {
        target: Target,
        sequence: u32,
    },
    QueueHotkey {
        target: Target,
        sequence: u32,
    },
    ItemHotkey {
        id: i64,
        target: Target,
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

pub struct Status {
    pub hotkey_error: Option<String>,
    pub tray: bool,
    pub session: bool,
}

pub struct Daemon {
    pub events: Receiver<Event>,
    pub status: Status,
    commands: Sender<Work>,
    gate: worker::CaptureGate,
    stopping: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
    pump: pump::Thread,
    _instance: Option<Arc<Instance>>,
}

impl Daemon {
    /// Check registration and release everything without opening the clipboard.
    pub fn probe(config: &Config) -> Result<(Status, BTreeMap<Shortcut, String>)> {
        enable_dpi()?;
        let (events, _) = mpsc::channel();
        let (commands, _) = mpsc::channel();
        let (probe, status) =
            pump::Thread::start(config.hotkey, pump::Mode::Probe, commands, events)?;
        let mut conflicts = BTreeMap::new();
        for (id, action) in [Shortcut::Queue, Shortcut::PlainLatest, Shortcut::Pause]
            .into_iter()
            .enumerate()
        {
            if let Some(key) = config.shortcut(action)
                && let Err(error) = probe.controls.bind(id as i64, Some(key))
            {
                conflicts.insert(action, error.to_string());
            }
        }
        Ok((status, conflicts))
    }

    pub fn start(config: Config) -> Result<Self> {
        Self::launch(config, None)
    }

    /// Called on the clipboard worker after releasing the clipboard. Return false to stop.
    /// Close a bounded receiver before dropping the daemon to unblock any pending send.
    pub fn start_app(
        config: Config,
        instance: Instance,
        capture: impl Fn(Captured) -> bool + Send + 'static,
    ) -> Result<Self> {
        Self::launch(config, Some((instance, Box::new(capture))))
    }

    fn launch(config: Config, app: Option<(Instance, worker::CaptureSink)>) -> Result<Self> {
        enable_dpi()?;
        let gate = worker::CaptureGate::default();
        let (instance, capture) = app.map(|(owner, sink)| (Arc::new(owner), sink)).unzip();
        let mode = if let Some(owner) = &instance {
            gate.configure(&config);
            pump::Mode::App(gate.clone(), Box::new(config.clone()), owner.clone())
        } else {
            pump::Mode::Watch
        };
        let (events_tx, events) = mpsc::channel();
        let (commands, rx) = mpsc::channel();
        let (pump, status) =
            pump::Thread::start(config.hotkey, mode, commands.clone(), events_tx.clone())?;
        let owner = pump.owner;
        let stopping = Arc::new(AtomicBool::new(false));
        let cancel = Arc::clone(&stopping);
        let worker_gate = gate.clone();
        let worker = thread::Builder::new()
            .name("clipboard-io".into())
            .spawn(move || {
                worker::run(owner, config, rx, events_tx, &cancel, worker_gate, capture)
            })?;
        Ok(Self {
            events,
            status,
            commands,
            gate,
            stopping,
            worker: Some(worker),
            pump,
            _instance: instance,
        })
    }

    pub fn controls(&self) -> Controls {
        self.pump.controls.clone()
    }

    pub fn take_events(&mut self) -> Receiver<Event> {
        std::mem::replace(&mut self.events, mpsc::channel().1)
    }

    /// Discard in-flight captures on private lock, preserving the pause state.
    pub fn invalidate_captures(&self) {
        self.gate.invalidate();
    }

    /// Called after accepted snapshots are handed off, or immediately with an
    /// error if a read is unresolved. Never block on error. False stops the service.
    pub fn after_captures(
        &self,
        submit: impl FnOnce(Result<()>) -> bool + Send + 'static,
    ) -> Result<()> {
        self.commands
            .send(Work::AfterCaptures(Box::new(submit)))
            .map_err(|_| Error::Stopped)
    }

    /// Reserve capture capacity now. Build and classify the file list off the UI thread.
    pub fn drop_files(&self, paths: Vec<std::path::PathBuf>) -> Result<()> {
        let files = self.gate.files(paths)?;
        if self.stopping.load(Ordering::Acquire) {
            return Err(Error::Stopped);
        }
        self.commands
            .send(Work::DropFiles(files))
            .map_err(|_| Error::Stopped)
    }

    pub fn copy(&self, content: ClipboardCopy) -> Result<()> {
        let content = match content {
            ClipboardCopy::Guarded(item, permitted) => {
                ClipboardCopy::Guarded(item, self.gate.protect(permitted))
            }
            ClipboardCopy::Secret(text, permitted) => {
                ClipboardCopy::Secret(text, self.gate.protect(permitted))
            }
            item => item,
        };
        self.commands
            .send(Work::Copy {
                content,
                sequence: clipboard::sequence(),
            })
            .map_err(|_| Error::Stopped)
    }

    pub fn stop_on_ctrl_c(&mut self) -> Result<()> {
        self.pump.stop_on_ctrl_c()
    }

    /// Pass the original sequence for live replays. Finish hiding the popup in the callback.
    pub fn paste(
        &self,
        target: Target,
        item: Box<ClipItem>,
        guard: PasteGuard,
        mode: PasteMode,
        hide: impl FnOnce() -> Result<()> + Send + 'static,
    ) -> Result<()> {
        self.commands
            .send(Work::Paste {
                target,
                item,
                guard,
                mode,
                hide: Box::new(hide),
            })
            .map_err(|_| Error::Stopped)
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        // Keep the owner and its message loop alive until the last clipboard guard is closed.
        self.stopping.store(true, Ordering::Release);
        let _ = self.commands.send(Work::Stop);
        if let Some(thread) = self.worker.take() {
            let _ = thread.join();
        }
    }
}
