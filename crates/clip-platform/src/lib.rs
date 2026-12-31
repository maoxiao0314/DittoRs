#![forbid(unsafe_code)]

mod clipboard;
mod config;
pub mod engine;
pub mod geometry;
mod host;
pub mod i18n;
mod keymap;
pub mod ocr;
#[cfg(any(windows, target_os = "macos", target_os = "linux"))]
pub mod tesseract;
#[cfg(unix)]
mod time;
#[cfg(unix)]
pub use time::format_local_timestamp;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub mod unix;
#[cfg(any(not(windows), test))]
pub mod unsupported;

pub use clipboard::*;
pub use config::{
    Colors, Config, Density, MiddleClick, PasteKeys, PasteRule, ThemeMode, config_fields,
    normalize_process,
};
pub use geometry::{Anchor, NativeResize, Placement, ResizeFrame};
pub use host::*;
pub use keymap::{Hotkey, Key, Keymap, Modifier, NumberKeys, Shortcut};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Native(String),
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
    #[error("{}", i18n::paste_changed())]
    ClipboardChanged,
    #[error("{}", i18n::unavailable())]
    Unsupported,
}

impl Error {
    pub fn bound(key: Hotkey, owner: &str) -> Self {
        Self::Config(i18n::bound(key, owner))
    }
}

pub type Result<T> = std::result::Result<T, Error>;
