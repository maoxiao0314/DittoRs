use std::{
    error::Error,
    fs,
    io::{self, ErrorKind, Read, Write},
    num::NonZeroU32,
    path::{Path, PathBuf},
    sync::mpsc::RecvTimeoutError,
    time::{Duration, Instant},
};

use crate::{Host, sanitize};
use clap::ValueEnum;
use clip_platform::{
    Clipboard as _, Config, Desktop, Diagnostics, Foreground as _, Hotkey, PasteMode, Platform,
    Shortcut, Status,
};

type Event = clip_platform::Event<Host>;
type PasteGuard = clip_platform::PasteGuard<Host>;
type Target = <Host as Desktop>::Target;

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum Action {
    Inspect,
    Copy,
    Paste,
}

#[derive(clap::Args)]
pub struct Options {
    /// Use this file instead of the optional config.toml in the data directory.
    #[arg(long)]
    config: Option<PathBuf>,
    /// Override the global hotkey for this invocation only.
    #[arg(long)]
    hotkey: Option<Hotkey>,
}

impl Options {
    pub fn load(self, dir: &Path) -> Result<Config, Box<dyn Error>> {
        const MAX_CONFIG_BYTES: u64 = 4 * 1024 * 1024;
        let optional = self.config.is_none();
        let path = self.config.unwrap_or_else(|| dir.join("config.toml"));
        let mut config = match fs::File::open(&path) {
            Ok(file) => {
                let mut text = String::new();
                file.take(MAX_CONFIG_BYTES + 1).read_to_string(&mut text)?;
                if text.len() as u64 > MAX_CONFIG_BYTES {
                    return Err(format!("{}: config exceeds 4 MiB", path.display()).into());
                }
                Config::parse(&text)?
            }
            Err(e) if optional && e.kind() == ErrorKind::NotFound => Config::default(),
            Err(e) => return Err(format!("{}: {e}", path.display()).into()),
        };
        if let Some(hotkey) = self.hotkey {
            config.with_hotkey_override(hotkey)?;
        }
        Ok(config)
    }
}

fn registrations(hotkey: Hotkey, status: &Status) -> io::Result<()> {
    #[cfg(target_os = "linux")]
    {
        let session = if Host::wayland() { "wayland" } else { "x11" };
        writeln!(
            io::stdout(),
            "host=linux session={session} listener={} tray={}",
            status.session,
            status.tray
        )?;
        match Host::protocol() {
            Ok(name) => writeln!(io::stdout(), "clipboard_protocol={name}")?,
            Err(error) => writeln!(
                io::stdout(),
                "clipboard_protocol=unavailable reason={error}"
            )?,
        }
        let caps = Host::capabilities();
        writeln!(
            io::stdout(),
            "global_hotkeys={} auto_paste={} offline_ocr={}",
            caps.global_hotkeys && status.session,
            caps.auto_paste,
            caps.offline_ocr
        )?;
        if Host::wayland() {
            writeln!(
                io::stdout(),
                "shortcut_hint=Bind dittors --toggle in the compositor settings."
            )?;
        } else if status.session {
            writeln!(
                io::stdout(),
                "hotkey={hotkey} registered={}",
                status.hotkey_error.is_none()
            )?;
        }
    }
    #[cfg(target_os = "macos")]
    writeln!(
        io::stdout(),
        "host=macos clipboard_protocol=NSPasteboard accessibility_trusted={} hotkey={hotkey} registered={} tray={}",
        Host::accessibility_trusted(),
        status.hotkey_error.is_none(),
        status.tray
    )?;
    #[cfg(windows)]
    writeln!(
        io::stdout(),
        "host=windows dpi=PerMonitorV2 listener=true tray={} wts={} hotkey={hotkey} registered={}",
        status.tray,
        status.session,
        status.hotkey_error.is_none()
    )?;
    if let Some(reason) = &status.hotkey_error {
        writeln!(io::stdout(), "hotkey_conflict={reason}")?;
    }
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub fn profile(dir: &Path) -> io::Result<()> {
    match Host::instance_running(dir) {
        Ok(running) => writeln!(io::stdout(), "instance_running={running}")?,
        Err(error) => writeln!(io::stdout(), "instance_running=unknown reason={error}")?,
    }
    match Host::startup_installed() {
        Ok(enabled) => writeln!(io::stdout(), "login_startup={enabled}")?,
        Err(error) => writeln!(io::stdout(), "login_startup=unknown reason={error}")?,
    }
    Ok(())
}

pub fn doctor(config: Config) -> Result<(), Box<dyn Error>> {
    #[cfg(windows)]
    {
        let (elevated, integrity) = Host::process_permissions()?;
        writeln!(
            io::stdout(),
            "permissions elevated={elevated} integrity_rid={integrity}"
        )?;
    }
    #[cfg(any(windows, target_os = "macos"))]
    {
        if Host::capabilities().offline_ocr {
            let languages = std::thread::Builder::new()
                .name("ocr-probe".into())
                .spawn(Host::installed_languages)?
                .join()
                .map_err(|_| "OCR probe failed")?;
            match languages {
                Ok(tags) => writeln!(
                    io::stdout(),
                    "ocr_enabled={} ocr_available={} ocr_languages={}",
                    config.ocr_enabled,
                    !tags.is_empty(),
                    tags.join(",")
                )?,
                Err(error) => writeln!(io::stdout(), "ocr_available=false reason={error}")?,
            }
        }
    }
    let Diagnostics { status, conflicts } = Host::probe(&config)?;
    registrations(config.hotkey, &status)?;
    let caps = Host::capabilities();
    let available = cfg!(windows) || status.session;
    if caps.global_hotkeys && available {
        for action in [Shortcut::Queue, Shortcut::PlainLatest, Shortcut::Pause] {
            let Some(key) = config.shortcut(action) else {
                continue;
            };
            let name = action.name();
            let conflict = conflicts.get(&action);
            writeln!(
                io::stdout(),
                "{name}_hotkey={key} registered={}",
                conflict.is_none()
            )?;
            if let Some(reason) = conflict {
                writeln!(io::stdout(), "{name}_hotkey_conflict={reason}")?;
            }
        }
    }
    writeln!(
        io::stdout(),
        "debounce_ms={} max_format_bytes={} max_total_bytes={} plain_text={}",
        config.policy.debounce.as_millis(),
        config.policy.max_format_bytes,
        config.policy.max_total_bytes,
        config.plain_text
    )?;
    if caps.foreground_app_detection && available {
        match Target::snapshot() {
            Ok(target) => match target
                .placement(Config::DEFAULT_SIZE.0 as i32, Config::DEFAULT_SIZE.1 as i32)
            {
                Ok(rect) => {
                    let rule = config.rule(target.app());
                    writeln!(
                        io::stdout(),
                        "foreground={} pid={} anchor={},{} bounds={}x{} keys={:?} delay_ms={}",
                        sanitize(target.app()),
                        target.pid(),
                        rect.x,
                        rect.y,
                        rect.width,
                        rect.height,
                        rule.keys,
                        rule.delay_ms
                    )?;
                }
                Err(error) => {
                    let _ = writeln!(io::stderr(), "foreground_placement_unavailable={error}");
                }
            },
            Err(error) => {
                let _ = writeln!(io::stderr(), "foreground_unavailable={error}");
            }
        }
    }
    #[cfg(windows)]
    if status.hotkey_error.is_some()
        || !conflicts.is_empty()
        || !status.session
        || (caps.system_tray && !status.tray)
    {
        return Err("Windows registration incomplete".into());
    }
    Ok(())
}

pub fn watch(
    config: Config,
    action: Action,
    seconds: Option<NonZeroU32>,
) -> Result<(), Box<dyn Error>> {
    #[cfg(target_os = "linux")]
    if Host::wayland() && action != Action::Inspect {
        return Err(
            "Wayland does not support global hotkey replay. Use --on-hotkey inspect.".into(),
        );
    }
    let hotkey = config.hotkey;
    let mut daemon = Host::watch(config)?;
    daemon.stop_on_ctrl_c()?;
    registrations(hotkey, daemon.status())?;
    #[cfg(target_os = "linux")]
    if !daemon.status().session {
        return Err("Clipboard monitoring is unavailable in this session.".into());
    }
    let events = daemon.take_events()?;
    writeln!(
        io::stdout(),
        "watching pid={} on_hotkey={action:?} output=metadata-only",
        std::process::id()
    )?;
    let start = Instant::now();
    let mut last = None;
    let mut captured = 0u64;
    let mut ignored = 0u64;
    loop {
        #[cfg(target_os = "macos")]
        let event = {
            // AppKit drives Carbon in the GUI. The console must service its own event queue.
            if seconds.is_some_and(|s| start.elapsed() >= Duration::from_secs(s.get().into())) {
                break;
            }
            Host::dispatch_cli_events();
            match events.recv_timeout(Duration::from_millis(25)) {
                Ok(event) => event,
                Err(RecvTimeoutError::Timeout) => continue,
                Err(e) => return Err(e.into()),
            }
        };
        #[cfg(not(target_os = "macos"))]
        let event = if let Some(seconds) = seconds {
            let duration = Duration::from_secs(seconds.get().into());
            let Some(left) = duration.checked_sub(start.elapsed()) else {
                break;
            };
            match events.recv_timeout(left) {
                Ok(e) => e,
                Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => break,
            }
        } else {
            let Ok(e) = events.recv() else {
                break;
            };
            e
        };
        match event {
            Event::Captured { sequence, item, .. } => {
                captured += 1;
                let bytes: usize = item.formats.iter().map(|f| f.data.len()).sum();
                writeln!(
                    io::stdout(),
                    "capture seq={sequence} kind={} formats={} bytes={} files={}",
                    item.primary_kind.as_str(),
                    item.formats.len(),
                    bytes,
                    item.file_paths.len()
                )?;
                if action != Action::Inspect {
                    last = Some((sequence, item));
                }
            }
            Event::Ignored(reason) => {
                last = None;
                ignored += 1;
                writeln!(io::stdout(), "ignored reason={reason}")?;
            }
            Event::Hotkey(target) => {
                match target.placement(Config::DEFAULT_SIZE.0 as i32, Config::DEFAULT_SIZE.1 as i32)
                {
                    Ok(placement) => {
                        writeln!(
                            io::stdout(),
                            "hotkey app={} anchor={},{}",
                            sanitize(target.app()),
                            placement.x,
                            placement.y
                        )?;
                    }
                    Err(error) => {
                        let _ = writeln!(io::stderr(), "hotkey_placement_unavailable={error}");
                    }
                }
                if let Some((sequence, item)) = last.take() {
                    let mode = if action == Action::Copy {
                        PasteMode::CopyOnly
                    } else {
                        PasteMode::Original
                    };
                    daemon.paste(
                        target,
                        item,
                        PasteGuard::replay(sequence),
                        Host::capabilities().paste_mode(mode),
                        || Ok(()),
                    )?;
                } else if action != Action::Inspect {
                    writeln!(io::stdout(), "no eligible capture")?;
                }
            }
            Event::Pasted {
                sequence,
                item,
                outcome,
            } => {
                writeln!(
                    io::stdout(),
                    "write seq={sequence} outcome={outcome:?} paste_count={} last_used_at_ms={}",
                    item.paste_count,
                    item.last_used_at_ms
                )?;
                if let Some(reason) = outcome.notice() {
                    let _ = writeln!(io::stderr(), "{reason}");
                }
                last = Some((sequence, item));
            }
            Event::Warning(error) | Event::PasteFailed(error) => {
                last = None;
                let _ = writeln!(io::stderr(), "warning={error}");
            }
            Event::CaptureOversize => writeln!(io::stdout(), "capture_oversize")?,
            Event::Recovered(reason) => writeln!(io::stdout(), "recovered reason={reason}")?,
            Event::Paused(paused) => writeln!(io::stdout(), "paused={paused}")?,
            Event::SessionLocked => {
                last = None;
            }
            Event::Configured(..)
            | Event::ItemHotkey { .. }
            | Event::QueueHotkey { .. }
            | Event::PlainHotkey { .. }
            | Event::TrayToggle { .. }
            | Event::Settings(_)
            | Event::OpenLogs
            | Event::CheckUpdates
            | Event::Wake(_)
            | Event::PauseHotkey
            | Event::Copied
            | Event::ImportDitto => {}
            Event::Stopped => break,
        }
    }
    writeln!(
        io::stdout(),
        "stopped captured={captured} ignored={ignored}"
    )?;
    Ok(())
}
