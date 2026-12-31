use std::{
    borrow::Borrow,
    collections::BTreeMap,
    path::{Path, PathBuf},
    time::Instant,
};

use clip_core::{
    i18n::{Language, Locale},
    model::ClipItem,
};
use raw_window_handle::RawWindowHandle;

use crate::{
    Anchor, Clipboard, Config, Error, NativeResize, PasteMode, Permit, Placement, ResizeFrame,
    Result, Shortcut, geometry::PinAnchor,
};

/// Backend support, independent of transient failures or installed OCR languages.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PlatformCapabilities {
    pub clipboard_monitoring: bool,
    pub global_hotkeys: bool,
    pub auto_paste: bool,
    pub foreground_app_detection: bool,
    pub per_app_paste_rules: bool,
    pub offline_ocr: bool,
    pub desktop_pin_overlay: bool,
    pub login_startup: bool,
    pub system_tray: bool,
    pub drag_out: bool,
}

impl PlatformCapabilities {
    #[inline]
    pub const fn supports_shortcut(self, action: Shortcut) -> bool {
        match action {
            Shortcut::PinImage => self.desktop_pin_overlay,
            Shortcut::Ocr => self.offline_ocr,
            Shortcut::Hotkey | Shortcut::QueueAdd | Shortcut::QueuePanel => self.global_hotkeys,
            _ => !action.global() || self.global_hotkeys,
        }
    }

    pub const fn paste_mode(self, requested: PasteMode) -> PasteMode {
        if self.auto_paste {
            requested
        } else {
            PasteMode::CopyOnly
        }
    }

    pub const NONE: Self = Self {
        clipboard_monitoring: false,
        global_hotkeys: false,
        auto_paste: false,
        foreground_app_detection: false,
        per_app_paste_rules: false,
        offline_ocr: false,
        desktop_pin_overlay: false,
        login_startup: false,
        system_tray: false,
        drag_out: false,
    };
}

pub enum InstanceResult<T> {
    Primary(T),
    WokeExisting,
}

pub struct Status {
    pub hotkey_error: Option<String>,
    pub tray: bool,
    pub session: bool,
}

pub struct Diagnostics {
    pub status: Status,
    pub conflicts: BTreeMap<Shortcut, String>,
}

/// Entry points available to headless clients, even on a storage-only host.
pub trait Platform: Sized {
    const CAPABILITIES: PlatformCapabilities;
    type Instance: Send;
    type Daemon;

    /// Backends with negotiated protocols refine their baseline after connecting.
    fn capabilities() -> PlatformCapabilities {
        Self::CAPABILITIES
    }

    fn acquire(directory: &Path) -> Result<InstanceResult<Self::Instance>>;
    fn watch(config: Config) -> Result<Self::Daemon>;
    /// Pass None to check desktop services without competing for the owner's shortcuts.
    fn probe(hotkeys: Option<&Config>) -> Result<Diagnostics>;
}

/// Live desktop services. No GUI, window handles or recognizers are created by a probe.
pub trait Desktop: Platform<Daemon: Clipboard<Self>> {
    type Target: Foreground;
    type Popup: PopupWindow<Target = Self::Target>;
    type Permit: Permit;
    type SecretPermit: Permit;
    type Ocr: OcrEngine;

    fn enable_dpi() -> Result<()> {
        Ok(())
    }
    fn resolve_language(locale: Locale) -> Language;
    fn show_error(message: &str) {
        use std::io::Write;
        let _ = writeln!(std::io::stderr(), "DittoRs: {message}");
    }
    fn taskbar_foreground() -> bool {
        false
    }
    fn clipboard_sequence() -> u32;
    fn process_permissions() -> Result<(bool, u32)> {
        Err(Error::Unsupported)
    }
    fn installed_languages() -> Result<Vec<String>> {
        Err(Error::Unsupported)
    }
    fn open_logs(path: &Path) -> std::io::Result<()>;
    fn startup_enabled(dir: Option<&Path>) -> Result<bool>;
    fn set_startup(value: bool, dir: Option<&Path>) -> Result<()>;
    fn wait_for_exit(pid: u32) -> Result<()>;
}

/// The hidden-window probes run only in desktop tests.
#[cfg(feature = "test-support")]
pub trait DesktopTest: Desktop {
    fn process_sample() -> std::io::Result<String>;
    fn check_frame_and_close(popup: Self::Popup) -> Result<()>;
    fn simulate_dpi(popup: Self::Popup, dpi: u16, preview: bool) -> Result<(i32, i32)>;
}

pub trait Foreground: Clone + Send + 'static {
    fn snapshot() -> Result<Self>;
    fn detached() -> Self;
    fn captured_at(&self) -> Instant;
    fn app(&self) -> &str;
    fn pid(&self) -> u32;
    /// Compare the foreground before and after a cold UI launch. Only an
    /// owner-issued ticket can select a target for the actual native paste.
    fn window_identity(&self) -> [u64; 3] {
        [u64::from(self.pid()), 0, 0]
    }
    fn placement(&self, width: i32, height: i32) -> Result<Placement>;
    fn is_foreground(&self) -> bool;
    fn restore(&self) -> bool;
}

pub trait PopupWindow: Copy + Send + 'static {
    type Target: Foreground;
    #[cfg(windows)]
    type ImeGuard;
    #[cfg(windows)]
    fn suspend_ime(&self) -> Option<Self::ImeGuard>;
    fn from_handle(handle: RawWindowHandle) -> Result<Self>;
    fn set_frame_theme(&self, dark: bool);
    fn prepare(&self, size: (u32, u32)) -> Result<()>;
    fn show(&self, target: &Self::Target, anchor: Anchor, size: (u32, u32)) -> Result<()>;
    fn hide(&self) -> Result<()>;
    fn is_visible(&self) -> bool;
    fn is_foreground(&self) -> bool;
    fn trim_if_hidden(&self) {}
    /// Run on the popup's input thread. True only if a target accepted the drop.
    fn drag_out(&self, _item: Box<ClipItem>) -> Result<bool> {
        Err(Error::Unsupported)
    }
    fn resize_frame(&self, preview: bool, preferred: Option<(u32, u32)>) -> Result<ResizeFrame>;
    fn apply_drag(&self, resize: NativeResize) -> Result<()>;
    fn resize(&self, size: (u32, u32)) -> Result<()>;
    fn show_pin(&self, width: u32, height: u32) -> Result<()>;
    fn pin_scale_limit(&self, width: u32, height: u32) -> Result<f64>;
    fn resize_pin(&self, anchor: &mut PinAnchor, width: u32, height: u32) -> Result<()>;
    fn set_opacity(&self, alpha: u8) -> Result<()>;
    fn show_hud(&self, width: u32, height: u32, dark: bool) -> Result<()>;
    /// Accept pointer events without taking focus from the history window.
    fn show_preview(&self, frame: NativeResize, dark: bool) -> Result<()>;
    /// Keep the foreground app active so reopening can capture the paste target.
    fn show_capsule(&self, owner: Self, dark: bool) -> Result<()>;
    fn save_image_path(&self) -> Result<Option<PathBuf>>;
}

/// Backends list the system recognizer first. An unavailable explicit language
/// must not silently cause a different recognizer to replace the existing index.
pub fn select_ocr_language<'a>(languages: &'a [String], tag: &str) -> Option<&'a str> {
    languages
        .iter()
        .find(|entry| tag == "auto" || entry.eq_ignore_ascii_case(tag))
        .map(String::as_str)
}

/// Construct and use the engine on the same recognition worker.
pub trait OcrEngine: Sized {
    type Image;
    fn new() -> Result<Self>;
    fn for_language(_language: &str) -> Result<Self> {
        Self::new()
    }
    fn max_dimension(&self) -> u32;
    fn recognize(&mut self, pixels: impl Borrow<Self::Image>) -> Result<String>;
    /// A degraded recognition may seed a new index, but must not replace previous text.
    fn is_partial(&self) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizer_respects_system_order_and_never_substitutes_an_explicit_language() {
        let langs = ["en-US".to_owned(), "zh-Hans-CN".to_owned()];
        assert_eq!(select_ocr_language(&langs, "auto"), Some("en-US"));
        assert_eq!(
            select_ocr_language(&langs, "zh-hans-cn"),
            Some("zh-Hans-CN")
        );
        assert_eq!(select_ocr_language(&langs, "fr-FR"), None);
        assert_eq!(select_ocr_language(&[], "auto"), None);
    }

    #[test]
    fn capabilities_gate_live_actions_but_keep_stored_content_accessible() {
        let limited = PlatformCapabilities::NONE;
        for key in [
            Shortcut::History,
            Shortcut::Queue,
            Shortcut::Pause,
            Shortcut::PlainLatest,
            Shortcut::Hotkey,
            Shortcut::Ocr,
            Shortcut::PinImage,
        ] {
            assert!(!limited.supports_shortcut(key));
        }
        assert!(limited.supports_shortcut(Shortcut::CopyOcr));
        assert!(limited.supports_shortcut(Shortcut::Copy));
        assert_eq!(limited.paste_mode(PasteMode::Original), PasteMode::CopyOnly);
        let desktop = PlatformCapabilities {
            auto_paste: true,
            global_hotkeys: true,
            offline_ocr: true,
            desktop_pin_overlay: true,
            ..limited
        };
        assert!(
            Shortcut::ALL
                .iter()
                .all(|&key| desktop.supports_shortcut(key))
        );
        for mode in [
            PasteMode::AllFormats,
            PasteMode::Original,
            PasteMode::PlainText,
            PasteMode::CopyOnly,
        ] {
            assert_eq!(desktop.paste_mode(mode), mode);
        }
    }
}
