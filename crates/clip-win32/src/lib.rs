#![cfg(windows)]
#![deny(unsafe_op_in_unsafe_fn)]

mod clipboard;
mod drag;
mod drop_files;
mod hotkeys;
mod i18n;
mod instance;
mod ocr;
mod popup;
mod pump;
mod save_dialog;
mod startup;
mod target;
mod worker;

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, Sender},
    },
    thread::{self, JoinHandle},
};

use clip_core::{
    i18n::{Language, Locale},
    model::ClipItem,
};
use clip_platform::{
    Anchor, Clipboard, ClipboardCopy, Config, Controls as _, Desktop, Diagnostics, Error, Hotkey,
    InstanceResult, Keymap, NativeResize, PasteKeys, PasteMode, PasteOutcome, PasteRule, Placement,
    Platform, PlatformCapabilities, ResizeFrame, Result, Shortcut, Status,
};
use instance::Instance;
use popup::Popup;
use pump::Controls;
use target::{Target, enable_dpi, snapshot, taskbar_foreground};
use worker::Work;

pub struct Windows;

impl Windows {
    pub fn system_curl() -> Option<std::process::Command> {
        use std::os::windows::process::CommandExt as _;
        let root = std::path::PathBuf::from(std::env::var_os("SystemRoot")?);
        let mut cmd = std::process::Command::new(root.join("System32/curl.exe"));
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        Some(cmd)
    }
}

type Event = clip_platform::Event<Windows>;
type Captured = clip_platform::Captured<Windows>;
type PasteGuard = clip_platform::PasteGuard<Windows>;

#[cold]
fn native(error: windows::core::Error) -> Error {
    Error::Native(format!("Windows: {error}"))
}

impl Platform for Windows {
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
        drag_out: true,
    };
    type Instance = Instance;
    type Daemon = Daemon;

    fn acquire(directory: &Path) -> Result<InstanceResult<Instance>> {
        Ok(match Instance::acquire(directory)? {
            Some(owner) => InstanceResult::Primary(owner),
            None => InstanceResult::WokeExisting,
        })
    }

    /// Check registration and release everything without opening the clipboard.
    fn probe(config: &Config) -> Result<Diagnostics> {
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
        Ok(Diagnostics { status, conflicts })
    }

    fn watch(config: Config) -> Result<Daemon> {
        Daemon::launch(config, None)
    }
}

impl Desktop for Windows {
    type Target = Target;
    type Popup = Popup;
    type Permit = worker::CapturePermit;
    type SecretPermit = worker::SecretPermit;
    type Ocr = ocr::Engine;

    fn enable_dpi() -> Result<()> {
        enable_dpi()
    }

    fn resolve_language(locale: Locale) -> Language {
        // SAFETY: The API takes no pointers and returns a LANGID by value.
        locale.resolve(unsafe { windows::Win32::Globalization::GetUserDefaultUILanguage() })
    }

    fn show_error(message: &str) {
        popup::show_error(message)
    }
    fn taskbar_foreground() -> bool {
        taskbar_foreground()
    }
    fn clipboard_sequence() -> u32 {
        clipboard::sequence()
    }
    fn process_permissions() -> Result<(bool, u32)> {
        target::process_permissions()
    }
    fn installed_languages() -> Result<Vec<String>> {
        ocr::installed_languages()
    }
    fn start_drag(
        item: Box<ClipItem>,
        on_error: impl FnOnce(Error) + Send + 'static,
    ) -> Result<()> {
        drag::start(item, on_error)
    }

    fn open_logs(path: &Path) -> std::io::Result<()> {
        std::fs::create_dir_all(path)?;
        let windows = std::env::var_os("SystemRoot").ok_or(std::io::ErrorKind::NotFound)?;
        std::process::Command::new(PathBuf::from(windows).join("explorer.exe"))
            .arg(path)
            .spawn()?;
        Ok(())
    }

    fn startup_enabled(dir: Option<&Path>) -> Result<bool> {
        startup::enabled(dir)
    }
    fn set_startup(value: bool, dir: Option<&Path>) -> Result<()> {
        startup::set_enabled(value, dir)
    }
    fn wait_for_exit(pid: u32) -> Result<()> {
        startup::wait_for_exit(pid)
    }
}

pub struct Daemon {
    events: Option<Receiver<Event>>,
    status: Status,
    commands: Sender<Work>,
    gate: worker::CaptureGate,
    stopping: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
    pump: pump::Thread,
    _instance: Option<Arc<Instance>>,
}

impl Daemon {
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
            events: Some(events),
            status,
            commands,
            gate,
            stopping,
            worker: Some(worker),
            pump,
            _instance: instance,
        })
    }
}

impl Clipboard<Windows> for Daemon {
    type Controls = Controls;

    fn status(&mut self) -> &mut Status {
        &mut self.status
    }

    /// Called on the clipboard worker after releasing the clipboard. Return false to stop.
    /// Close a bounded receiver before dropping the daemon to unblock any pending send.
    fn start_app(
        config: Config,
        instance: Instance,
        capture: impl Fn(Captured) -> bool + Send + 'static,
    ) -> Result<Self> {
        Self::launch(config, Some((instance, Box::new(capture))))
    }

    fn controls(&self) -> Controls {
        self.pump.controls.clone()
    }

    fn take_events(&mut self) -> Result<Receiver<Event>> {
        self.events.take().ok_or(Error::Stopped)
    }

    /// Discard in-flight captures on private lock, preserving the pause state.
    fn invalidate_captures(&self) {
        self.gate.invalidate();
    }

    /// Called after accepted snapshots are handed off, or immediately with an
    /// error if a read is unresolved. Never block on error. False stops the service.
    fn after_captures(
        &self,
        submit: impl FnOnce(Result<()>) -> bool + Send + 'static,
    ) -> Result<()> {
        self.commands
            .send(Work::AfterCaptures(Box::new(submit)))
            .map_err(|_| Error::Stopped)
    }

    /// Reserve capture capacity now. Build and classify the file list off the UI thread.
    fn drop_files(&self, paths: Vec<std::path::PathBuf>) -> Result<()> {
        let files = self.gate.files(paths)?;
        if self.stopping.load(Ordering::Acquire) {
            return Err(Error::Stopped);
        }
        self.commands
            .send(Work::DropFiles(files))
            .map_err(|_| Error::Stopped)
    }

    fn copy(&self, content: ClipboardCopy) -> Result<()> {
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

    fn stop_on_ctrl_c(&mut self) -> Result<()> {
        self.pump.stop_on_ctrl_c()
    }

    /// Pass the original sequence for live replays. Finish hiding the popup in the callback.
    fn paste(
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_keeps_all_desktop_features_and_explicit_language_overrides() {
        let caps = Windows::CAPABILITIES;
        assert!(caps.clipboard_monitoring && caps.auto_paste && caps.system_tray);
        assert!(caps.foreground_app_detection && caps.per_app_paste_rules);
        assert!(caps.drag_out && caps.login_startup);
        assert!(Shortcut::ALL.iter().all(|&key| caps.supports_shortcut(key)));
        assert_eq!(Windows::resolve_language(Locale::En), Language::En);
        assert_eq!(Windows::resolve_language(Locale::ZhCn), Language::ZhCn);
    }
}
