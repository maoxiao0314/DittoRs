#![cfg(target_os = "macos")]

pub mod broker;
mod daemon;
mod desktop;
mod hotkeys;
mod ocr;
mod pasteboard;
mod popup;

use clip_platform::{
    Config, Diagnostics, Error, InstanceResult, Platform, PlatformCapabilities, Result,
    unix::{self, Instance},
};
pub use desktop::Target;
pub use popup::Popup;
use std::path::Path;

pub struct MacOS;
type Event = clip_platform::Event<MacOS>;

fn native(e: impl std::fmt::Display) -> Error {
    Error::Native(e.to_string())
}

impl MacOS {
    pub fn acquire_with(directory: &Path, toggle: bool) -> Result<InstanceResult<Instance>> {
        unix::acquire(directory, toggle)
    }

    pub fn instance_running(directory: &Path) -> Result<bool> {
        Ok(unix::running(directory)?)
    }
}

impl Platform for MacOS {
    const CAPABILITIES: PlatformCapabilities = PlatformCapabilities {
        clipboard_monitoring: true,
        global_hotkeys: true,
        auto_paste: true,
        foreground_app_detection: true,
        per_app_paste_rules: true,
        offline_ocr: true,
        desktop_pin_overlay: true,
        login_startup: true,
        system_tray: true,
        drag_out: false,
    };
    type Instance = Instance;
    type Daemon = daemon::Daemon;

    fn capabilities() -> PlatformCapabilities {
        PlatformCapabilities {
            auto_paste: desktop::trusted(),
            ..Self::CAPABILITIES
        }
    }

    fn acquire(directory: &Path) -> Result<InstanceResult<Instance>> {
        Self::acquire_with(directory, false)
    }

    fn watch(config: Config) -> Result<Self::Daemon> {
        daemon::Daemon::launch(config, None, None)
    }

    fn probe(config: Option<&Config>) -> Result<Diagnostics> {
        hotkeys::probe(config)
    }
}
