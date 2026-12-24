use crate::i18n as t;
use std::{
    fs,
    io::{self, Write},
    path::Path,
    sync::{
        Arc, Mutex,
        mpsc::{self, RecvTimeoutError},
    },
    thread,
    time::Duration,
};

use async_channel::Sender;
use clip_platform::Config;
use gpui_kit::Result;
use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};

use crate::{
    Event, Message,
    daemon_mode::wire,
    preferences::{self, Change},
};
use zeroize::Zeroizing;

#[cfg(target_os = "macos")]
pub const DEFAULT_CONFIG: &str = include_str!("../../../docs/macos-config.example.toml");
#[cfg(target_os = "linux")]
pub const DEFAULT_CONFIG: &str = include_str!("../../../docs/linux-config.example.toml");
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub const DEFAULT_CONFIG: &str = include_str!("../../../docs/windows-config.example.toml");

/// The text of the exact disk revision accepted by the running daemon.
pub struct Settings {
    pub active: Config,
    disk: String,
}

pub fn settings(dir: &Path) -> Result<Settings> {
    fs::create_dir_all(dir)?;
    let path = dir.join("config.toml");
    match fs::File::create_new(&path) {
        Ok(mut file) => file.write_all(DEFAULT_CONFIG.as_bytes())?,
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e.into()),
    }
    let text = fs::read_to_string(path)?;
    Ok(Settings {
        active: Config::parse(&text)?,
        disk: text,
    })
}

enum Edit {
    Local(Change),
    Proposal {
        expected: Zeroizing<String>,
        next: String,
    },
}

type Request = Option<(u64, Edit)>;

enum Authority {
    Owner {
        _watcher: Box<RecommendedWatcher>,
        requests: mpsc::Sender<Request>,
    },
    Worker(wire::Tx),
}

pub struct SettingsWatcher {
    accepted: Arc<Mutex<String>>,
    authority: Authority,
}

impl SettingsWatcher {
    pub fn source(&self) -> String {
        self.accepted
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    pub fn mirror(&self) -> Arc<Mutex<String>> {
        self.accepted.clone()
    }

    pub fn remote(source: String, tx: wire::Tx) -> Self {
        Self {
            accepted: Arc::new(Mutex::new(source)),
            authority: Authority::Worker(tx),
        }
    }

    pub fn propose(&self, id: u64, expected: String, next: String) -> Result<()> {
        let Authority::Owner { requests, .. } = &self.authority else {
            return Err(clip_platform::Error::Unsupported.into());
        };
        requests
            .send(Some((
                id,
                Edit::Proposal {
                    expected: Zeroizing::new(expected),
                    next,
                },
            )))
            .map_err(|_| clip_platform::Error::Stopped)?;
        Ok(())
    }

    pub fn change(&self, id: u64, change: Change) -> Result<()> {
        match &self.authority {
            Authority::Owner { requests, .. } => requests
                .send(Some((id, Edit::Local(change))))
                .map_err(|_| clip_platform::Error::Stopped)?,
            Authority::Worker(tx) => {
                // Leave the mirror untouched until the owner's acknowledgement.
                let expected = Zeroizing::new(self.source());
                let next = Zeroizing::new(change.edit(&expected)?);
                let size = expected.len().saturating_add(next.len()).saturating_add(24);
                if size >= 128 * 1024 * 1024 {
                    return Err(clip_platform::Error::Busy.into());
                }
                let mut frame = wire::frame(wire::RELOAD);
                frame.try_reserve_exact(size).map_err(io::Error::other)?;
                wire::number(&mut frame, id);
                wire::bytes(&mut frame, expected.as_bytes());
                wire::bytes(&mut frame, next.as_bytes());
                wire::send(tx, frame)?;
            }
        }
        Ok(())
    }
}

pub fn watch(
    dir: &Path,
    settings: Settings,
    apply: impl Fn(Config) -> clip_platform::Result<()> + Send + 'static,
    ui: Sender<Message>,
) -> Result<SettingsWatcher> {
    let Settings { mut active, disk } = settings;
    let accepted = Arc::new(Mutex::new(disk));
    let mirror = accepted.clone();
    let path = dir.join("config.toml");
    let (requests, rx) = mpsc::channel::<Request>();
    let tx = requests.clone();
    let errors = ui.clone();
    let mut watcher =
        notify::recommended_watcher(move |event: notify::Result<notify::Event>| match event {
            Ok(event)
                if !matches!(event.kind, EventKind::Access(_))
                    && event.paths.iter().any(|p| {
                        p.file_name()
                            .is_some_and(|n| n.eq_ignore_ascii_case("config.toml"))
                    }) =>
            {
                let _ = tx.send(None);
            }
            Err(e) => {
                let _ = errors.try_send(Message::Error(t::watch_failed(e)));
            }
            _ => {}
        })?;
    // Monitor the directory so replacing config.toml never detaches the watcher.
    watcher.watch(dir, RecursiveMode::NonRecursive)?;
    // Catch edits made while the daemon was starting, before the watcher existed.
    requests
        .send(None)
        .map_err(|_| clip_platform::Error::Stopped)?;
    thread::Builder::new()
        .name("config-reload".into())
        .spawn(move || {
            let mut reconcile = false;
            loop {
                let mut change = if std::mem::take(&mut reconcile) {
                    None
                } else if let Ok(change) = rx.recv() {
                    change
                } else {
                    return;
                };
                // Coalesce file system events, but never delay or discard an edit from the UI.
                while change.is_none() {
                    match rx.recv_timeout(Duration::from_millis(200)) {
                        Ok(next) => change = next,
                        Err(RecvTimeoutError::Disconnected) => return,
                        Err(RecvTimeoutError::Timeout) => break,
                    }
                }
                let revision = change.as_ref().map(|(id, _)| *id);
                let reload = || -> Result<Option<(Config, String)>> {
                    let source = fs::read_to_string(&path)?;
                    let current = *mirror.lock().unwrap_or_else(|p| p.into_inner()) == source;
                    if let Some((_, edit)) = change {
                        // A rejected external revision on disk must never become
                        // the basis for a worker edit, even if it is valid TOML.
                        let conflict =
                            || clip_platform::Error::Invalid(t::settings::external_edit());
                        if !current {
                            return Err(conflict().into());
                        }
                        let next = match edit {
                            Edit::Local(change) => change.edit(&source)?,
                            Edit::Proposal { expected, next } if *expected == source => next,
                            Edit::Proposal { .. } => return Err(conflict().into()),
                        };
                        return preferences::save(&path, &source, next, &active, &apply).map(Some);
                    }
                    if current {
                        return Ok(None);
                    }
                    let config = Config::parse(&source)?;
                    apply(config.clone())?;
                    Ok(Some((config, source)))
                };
                let message = match reload() {
                    Ok(Some((config, text))) => {
                        active = config.clone();
                        *mirror.lock().unwrap_or_else(|p| p.into_inner()) = text;
                        Message::System(Event::Configured(revision, Box::new(config)))
                    }
                    Ok(None) => continue,
                    Err(e) => match revision {
                        Some(id) => {
                            // The edit may have consumed the only notification of an external save.
                            reconcile = true;
                            Message::PreferenceFailed(id, t::save_failed(e))
                        }
                        None => Message::Error(t::reload_failed(e)),
                    },
                };
                if ui.try_send(message).is_err() {
                    break;
                }
            }
        })?;
    Ok(SettingsWatcher {
        accepted,
        authority: Authority::Owner {
            _watcher: Box::new(watcher),
            requests,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn notification(rx: &async_channel::Receiver<Message>) -> Result<Message> {
        let start = std::time::Instant::now();
        loop {
            if let Ok(message) = rx.try_recv() {
                return Ok(message);
            }
            if start.elapsed() > Duration::from_secs(5) {
                return Err(io::Error::from(io::ErrorKind::TimedOut).into());
            }
            thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn worker_uses_last_accepted_revision_and_cannot_overwrite_rejected_disk_edit() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("config.toml");
        let original = "# keep\npreview = false\n";
        fs::write(&file, original)?;
        let state = settings(dir.path())?;
        let invalid = "theme='invalid'";
        fs::write(&file, invalid)?;
        let (ui, events) = async_channel::unbounded();
        let owner = watch(dir.path(), state, |_| Ok(()), ui)?;
        assert!(matches!(notification(&events)?, Message::Error(_)));
        let (tx, frames) = mpsc::sync_channel(1);
        let worker = SettingsWatcher::remote(owner.source(), tx);
        worker.change(42, Change::Toggle("preview", true))?;
        let frame = frames.recv_timeout(Duration::from_secs(1))?;
        let mut input = frame.as_slice();
        assert_eq!(wire::byte(&mut input)?, wire::RELOAD);
        let id = wire::take(&mut input)?;
        let expected = wire::string(&mut input)?;
        let next = wire::string(&mut input)?;
        wire::end(input)?;
        assert_eq!(expected, original);
        assert!(next.contains("# keep") && Config::parse(&next)?.preview);
        owner.propose(id, expected, next)?;
        assert!(matches!(
            notification(&events)?,
            Message::PreferenceFailed(42, _)
        ));
        assert_eq!(owner.source(), original);
        assert_eq!(worker.source(), original);
        assert_eq!(fs::read_to_string(&file)?, invalid);
        Ok(())
    }

    #[test]
    fn only_an_accepted_current_proposal_advances_the_mirror() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let (ui, events) = async_channel::unbounded();
        let owner = watch(
            dir.path(),
            settings(dir.path())?,
            |config| {
                if config.hotkey.to_string() == "Ctrl+F6" {
                    return Err(clip_platform::Error::Invalid("busy"));
                }
                Ok(())
            },
            ui,
        )?;
        let base = owner.source();
        let (tx, _frames) = mpsc::sync_channel(1);
        let worker = SettingsWatcher::remote(base.clone(), tx);
        for (id, text) in [(1, "theme='invalid'"), (2, "hotkey='Ctrl+F6'")] {
            owner.propose(id, base.clone(), text.into())?;
            assert!(matches!(notification(&events)?, Message::PreferenceFailed(n, _) if n == id));
            assert_eq!(owner.source(), base);
        }
        let next = "preview=true # updated";
        owner.propose(3, base.clone(), next.into())?;
        assert!(
            matches!(notification(&events)?, Message::System(Event::Configured(Some(3), cfg)) if cfg.preview)
        );
        assert_eq!(worker.source(), base);
        *worker.mirror().lock().unwrap_or_else(|p| p.into_inner()) = owner.source();
        assert_eq!(worker.source(), next);
        owner.propose(4, base, "preview=false".into())?;
        assert!(matches!(
            notification(&events)?,
            Message::PreferenceFailed(4, _)
        ));
        assert_eq!(fs::read_to_string(dir.path().join("config.toml"))?, next);
        assert_eq!(owner.source(), next);
        Ok(())
    }

    #[test]
    fn first_launch_creates_config_and_never_overwrites_the_users_file() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("config.toml");
        assert!(settings(dir.path())?.active.hide_on_blur);
        assert_eq!(fs::read_to_string(&path)?, DEFAULT_CONFIG);
        fs::write(&path, "hide_on_blur = false")?;
        assert!(!settings(dir.path())?.active.hide_on_blur);
        fs::write(&path, "anchor = 'unknown'")?;
        assert!(settings(dir.path()).is_err());
        assert_eq!(fs::read_to_string(&path)?, "anchor = 'unknown'");
        Ok(())
    }

    #[test]
    fn watcher_reconciles_changes_between_startup_and_registration() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let initial = settings(dir.path())?;
        fs::write(dir.path().join("config.toml"), "hide_on_blur = false")?;
        let (tx, _rx) = async_channel::unbounded();
        let (applied, changes) = mpsc::channel();
        let _watcher = watch(
            dir.path(),
            initial,
            move |config| {
                let _ = applied.send(config.hide_on_blur);
                Ok(())
            },
            tx,
        )?;
        assert!(!changes.recv_timeout(Duration::from_secs(5))?);
        Ok(())
    }

    #[test]
    fn simultaneous_disk_change_wins_and_is_reloaded_even_if_events_coalesce() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let state = settings(dir.path())?;
        let file = dir.path().join("config.toml");
        fs::write(&file, "theme='dark' # external")?;
        let (ui, events) = async_channel::unbounded();
        let watcher = watch(dir.path(), state, |_| Ok(()), ui)?;
        watcher.change(12, Change::Toggle("plain_text", true))?;
        let mut rejected = false;
        let mut reloaded = false;
        let start = std::time::Instant::now();
        while !(rejected && reloaded) && start.elapsed() < Duration::from_secs(4) {
            match events.try_recv() {
                Ok(Message::PreferenceFailed(12, _)) => rejected = true,
                Ok(Message::System(Event::Configured(None, cfg))) => {
                    reloaded = cfg.theme == clip_platform::ThemeMode::Dark
                }
                Ok(_) => break,
                Err(_) => thread::sleep(Duration::from_millis(10)),
            }
        }
        assert!(reloaded && rejected);
        assert_eq!(fs::read_to_string(file)?, "theme='dark' # external");
        Ok(())
    }

    #[test]
    fn watcher_survives_invalid_settings_conflicts_and_atomic_replacement() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let initial = settings(dir.path())?;
        let path = dir.path().join("config.toml");
        let (tx, rx) = async_channel::unbounded();
        let watcher = watch(
            dir.path(),
            initial,
            |config| {
                if config.hotkey.to_string() == "Ctrl+F6" {
                    return Err(clip_platform::Error::Invalid("busy"));
                }
                Ok(())
            },
            tx,
        )?;
        let next = || {
            let start = std::time::Instant::now();
            loop {
                if let Ok(message) = rx.try_recv() {
                    return message;
                }
                assert!(
                    start.elapsed() < Duration::from_secs(5),
                    "missing notification"
                );
                thread::sleep(Duration::from_millis(10));
            }
        };
        fs::write(&path, "theme = 'invalid'")?;
        assert!(matches!(next(), Message::Error(_)));
        fs::write(&path, "hotkey = 'Ctrl+F6'")?;
        assert!(matches!(next(), Message::Error(s) if s.contains("busy")));
        let temporary = dir.path().join("editor.tmp");
        fs::write(
            &temporary,
            r#"
            hotkey = "Ctrl+F9"
            theme = "dark"
            language = "zh-CN"
            separator = " | "
            [colors]
            accent = '#97b6f4'
            [app_rules."pwsh.exe"]
            keys = "Ctrl+V"
            delay_ms = 85
        "#,
        )?;
        fs::rename(temporary, path)?;
        let Message::System(Event::Configured(None, config)) = next() else {
            panic!("reload failed")
        };
        assert_eq!(config.hotkey.to_string(), "Ctrl+F9");
        assert_eq!(config.theme, clip_platform::ThemeMode::Dark);
        assert_eq!(config.language, clip_core::i18n::Locale::ZhCn);
        assert_eq!(config.colors.accent.map(|c| c.0), Some(0x97b6f4));
        assert_eq!(config.separator, " | ");
        assert_eq!(
            config.rule("PWSH.EXE").keys,
            clip_platform::PasteKeys::CtrlV
        );
        assert_eq!(config.rule("pwsh.exe").delay_ms, 85);
        watcher.change(1, Change::Toggle("plain_text", true))?;
        watcher.change(2, Change::Toggle("hide_on_blur", false))?;
        assert!(matches!(next(), Message::System(Event::Configured(Some(1), c)) if c.plain_text));
        assert!(
            matches!(next(), Message::System(Event::Configured(Some(2), c)) if c.plain_text && !c.hide_on_blur)
        );
        watcher.change(3, Change::Toggle("plain_text", true))?;
        assert!(matches!(next(), Message::System(Event::Configured(Some(3), c)) if c.plain_text));
        watcher.change(4, Change::Text("hotkey", "Ctrl+F6".into()))?;
        assert!(matches!(next(), Message::PreferenceFailed(4, reason) if reason.contains("busy")));
        watcher.change(5, Change::Text("language", "en".into()))?;
        assert!(
            matches!(next(), Message::System(Event::Configured(Some(5), c)) if c.language == clip_core::i18n::Locale::En)
        );
        let saved = settings(dir.path())?.active;
        assert_eq!(saved.language, clip_core::i18n::Locale::En);
        assert!(!saved.hide_on_blur && saved.plain_text);
        assert_eq!(saved.hotkey.to_string(), "Ctrl+F9");
        assert_eq!(saved.rule("pwsh.exe").delay_ms, 85);
        thread::sleep(Duration::from_millis(350));
        assert!(rx.is_empty(), "own writes re-triggered a reload");
        Ok(())
    }
}
