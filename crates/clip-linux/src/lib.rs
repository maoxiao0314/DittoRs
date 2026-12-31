#![cfg(target_os = "linux")]
#![forbid(unsafe_code)]

pub mod broker;
mod daemon;
mod desktop;
use clip_platform::{tesseract, unix as instance};
mod mime;
mod selection;
mod tray;
mod wayland;
mod x11;

use std::{
    collections::BTreeMap,
    env,
    path::Path,
    sync::{
        LazyLock,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
};

use clip_platform::{
    Config, Diagnostics, Error, InstanceResult, Platform, PlatformCapabilities, Result, Shortcut,
    Status,
};
use daemon::Sink;
use desktop::save_image_path;
use desktop::surface;
pub use instance::Instance;
use zeroize::Zeroize;

pub struct Linux;
type Event = clip_platform::Event<Linux>;
type Offer = BTreeMap<String, Vec<u8>>;
struct Payload(Offer);

impl Drop for Payload {
    fn drop(&mut self) {
        for bytes in self.0.values_mut() {
            bytes.zeroize();
        }
    }
}

const SECRET: &str = "x-kde-passwordManagerHint";
const MIMES: &[&str] = &[
    "UTF8_STRING",
    "text/plain;charset=utf-8",
    "text/plain",
    "text/html",
    "image/png",
    "text/uri-list",
];
static SEQUENCE: AtomicU32 = AtomicU32::new(1);
static TRAY: AtomicBool = AtomicBool::new(false);
static MONITOR: AtomicBool = AtomicBool::new(false);

// Some owners NUL-pad the KDE hint. A failed or empty hint cannot authorize a read.
fn public_hint(bytes: &[u8]) -> bool {
    let Some(value) = bytes.split(|&b| b == 0).next() else {
        return false;
    };
    let value = value.trim_ascii();
    value.is_ascii() && !value.is_empty() && !value.eq_ignore_ascii_case(b"secret")
}

fn native(e: impl std::fmt::Display) -> Error {
    Error::Native(e.to_string())
}

fn detect(backend: Option<&str>, session: Option<&str>, wayland: bool) -> bool {
    match backend.or(session) {
        Some("wayland") => true,
        Some("x11") => false,
        _ => wayland,
    }
}

pub fn is_wayland() -> bool {
    static WAYLAND: LazyLock<bool> = LazyLock::new(|| {
        detect(
            env::var("DITTORS_LINUX_BACKEND").ok().as_deref(),
            env::var("XDG_SESSION_TYPE").ok().as_deref(),
            env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty()),
        )
    });
    *WAYLAND
}

impl Linux {
    /// Only used by the UI worker. The resident process owns the X11 or
    /// Wayland clipboard connection and advances its synthetic sequence.
    pub fn mirror_session(sequence: u32, monitoring: bool, tray: bool) {
        SEQUENCE.store(sequence, Ordering::Release);
        MONITOR.store(monitoring, Ordering::Release);
        TRAY.store(tray, Ordering::Release);
    }
    pub fn check_display() -> Result<()> {
        if !is_wayland() {
            return x11::check_display();
        }
        if env::var_os("WAYLAND_SOCKET").is_none() {
            wayland_client::Connection::connect_to_env().map_err(native)?;
        }
        Ok(())
    }

    pub fn surface_focus(active: bool) {
        surface::focus(active);
    }
    pub fn wayland() -> bool {
        is_wayland()
    }

    pub fn acquire_with(directory: &Path, toggle: bool) -> Result<InstanceResult<Instance>> {
        instance::acquire(directory, toggle)
    }

    pub fn instance_running(directory: &Path) -> Result<bool> {
        Ok(instance::running(directory)?)
    }

    pub fn protocol() -> Result<&'static str> {
        if is_wayland() {
            wayland::protocol()
        } else {
            x11::protocol()
        }
    }
}

fn capabilities(wayland: bool, clipboard: bool, tray: bool, xtest: bool) -> PlatformCapabilities {
    PlatformCapabilities {
        clipboard_monitoring: clipboard,
        global_hotkeys: !wayland,
        auto_paste: !wayland && clipboard && xtest,
        foreground_app_detection: !wayland,
        offline_ocr: tesseract::available(),
        per_app_paste_rules: !wayland,
        desktop_pin_overlay: !wayland,
        login_startup: true,
        system_tray: tray,
        ..PlatformCapabilities::NONE
    }
}

impl Platform for Linux {
    const CAPABILITIES: PlatformCapabilities = PlatformCapabilities {
        login_startup: true,
        ..PlatformCapabilities::NONE
    };
    type Instance = Instance;
    type Daemon = daemon::Daemon;

    fn capabilities() -> PlatformCapabilities {
        let monitoring = MONITOR.load(Ordering::Acquire);
        capabilities(
            is_wayland(),
            monitoring,
            TRAY.load(Ordering::Acquire),
            monitoring && !is_wayland() && x11::xtest_available(),
        )
    }

    fn acquire(dir: &Path) -> Result<InstanceResult<Instance>> {
        Self::acquire_with(dir, false)
    }
    fn watch(config: Config) -> Result<Self::Daemon> {
        daemon::Daemon::launch(config, None, None)
    }

    fn probe(hotkeys: Option<&Config>) -> Result<Diagnostics> {
        let session = Self::protocol().is_ok();
        let tray = tray::Tray::available();
        TRAY.store(tray, Ordering::Release);
        MONITOR.store(session, Ordering::Release);
        let mut conflicts = if let Some(config) = hotkeys.filter(|_| !is_wayland() && session) {
            x11::Hotkeys::probe(config)?
        } else {
            BTreeMap::new()
        };
        Ok(Diagnostics {
            status: Status {
                hotkey_error: conflicts.remove(&Shortcut::History),
                tray,
                session,
            },
            conflicts,
        })
    }
}

#[cfg(test)]
fn test_sink() -> (Sink, std::sync::mpsc::Receiver<Offer>) {
    daemon::test_sink()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn privacy_hint_is_checked_before_other_targets() {
        for value in [
            &b"secret"[..],
            b"SeCrEt",
            b"secret\0\0",
            b" secret \0",
            b"",
            b"\0",
        ] {
            assert!(!public_hint(value));
        }
        assert!(public_hint(b"public"));
    }
    #[test]
    fn explicit_session_wins_and_wayland_only_offers_real_services() {
        assert!(!detect(Some("x11"), Some("wayland"), true));
        assert!(detect(Some("wayland"), Some("x11"), false));
        assert!(detect(None, None, true));
        let caps = capabilities(true, true, false, true);
        assert!(caps.clipboard_monitoring && caps.login_startup);
        assert!(!caps.global_hotkeys && !caps.auto_paste && !caps.system_tray);
        assert_eq!(caps.offline_ocr, tesseract::available());
        assert!(!capabilities(true, false, false, false).clipboard_monitoring);
        assert!(capabilities(false, true, true, true).auto_paste);
        let no_xtest = capabilities(false, true, true, false);
        assert!(no_xtest.clipboard_monitoring && !no_xtest.auto_paste);
    }
}
