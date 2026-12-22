#![cfg(windows)]
#![deny(unsafe_op_in_unsafe_fn)]

mod clipboard;
mod config;
mod pump;
mod target;
mod worker;

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, Sender},
    },
    thread::{self, JoinHandle},
};

use clip_core::model::ClipItem;
use thiserror::Error;

pub use config::{Config, Hotkey, PasteKeys, PasteRule};
pub use target::{Placement, Target, enable_dpi, snapshot};
use worker::Work;

#[derive(Debug, Error)]
pub enum Error {
    #[error("Windows: {0}")]
    Win(#[from] windows::core::Error),
    #[error("configuration: {0}")]
    Config(String),
    #[error("{0}")]
    Invalid(&'static str),
    #[error("clipboard still busy after 10 attempts")]
    Busy,
    #[error("cannot start worker: {0}")]
    Thread(#[from] std::io::Error),
    #[error("Windows daemon stopped")]
    Stopped,
}

pub type Result<T> = std::result::Result<T, Error>;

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
            Self::Elevated => Some("目标为管理员窗口，已写入剪贴板，请手动粘贴"),
            Self::FocusLost => Some("原窗口或输入焦点已变化，已停止自动粘贴"),
            Self::ModifiersHeld => Some("修饰键仍按下，已写入剪贴板，请手动粘贴"),
            Self::InputBlocked => Some("系统阻止自动输入，已写入剪贴板，请手动粘贴"),
            Self::ClipboardChanged => Some("剪贴板已变化，已停止自动粘贴"),
        }
    }
}

pub enum Event {
    Captured {
        sequence: u32,
        item: Box<ClipItem>,
    },
    Ignored,
    Hotkey(Target),
    Pasted {
        sequence: u32,
        item: Box<ClipItem>,
        outcome: PasteOutcome,
    },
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
    stopping: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
    pump: pump::Thread,
}

impl Daemon {
    /// Check registration and release everything without opening the clipboard.
    pub fn probe(hotkey: Hotkey) -> Result<Status> {
        enable_dpi()?;
        let (events, _) = mpsc::sync_channel(1);
        let (commands, _) = mpsc::channel();
        let (_, status) = pump::Thread::start(hotkey, false, commands, events)?;
        Ok(status)
    }

    pub fn start(config: Config) -> Result<Self> {
        enable_dpi()?;
        let (events_tx, events) = mpsc::sync_channel(2);
        let (commands, rx) = mpsc::channel();
        let (pump, status) =
            pump::Thread::start(config.hotkey, true, commands.clone(), events_tx.clone())?;
        let owner = pump.owner;
        let stopping = Arc::new(AtomicBool::new(false));
        let cancel = Arc::clone(&stopping);
        let worker = thread::Builder::new()
            .name("clipboard-io".into())
            .spawn(move || worker::run(owner, config, rx, events_tx, &cancel))?;
        Ok(Self {
            events,
            status,
            commands,
            stopping,
            worker: Some(worker),
            pump,
        })
    }

    pub fn stop_on_ctrl_c(&mut self) -> Result<()> {
        self.pump.stop_on_ctrl_c()
    }

    /// Pass the original sequence for live replays. Finish hiding the popup in the callback.
    pub fn paste(
        &self,
        target: Target,
        item: Box<ClipItem>,
        expected: Option<u32>,
        copy_only: bool,
        hide: impl FnOnce() -> Result<()> + Send + 'static,
    ) -> Result<()> {
        self.commands
            .send(Work::Paste {
                target,
                item,
                expected,
                copy_only,
                hide: Box::new(hide),
            })
            .map_err(|_| Error::Stopped)
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        // Keep the owner and its message loop alive until the last clipboard guard is closed.
        self.stopping.store(true, Ordering::Release);
        self.events = mpsc::channel().1;
        let _ = self.commands.send(Work::Stop);
        if let Some(thread) = self.worker.take() {
            let _ = thread.join();
        }
    }
}
