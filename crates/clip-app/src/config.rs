use std::{
    fs,
    io::{self, Write},
    path::Path,
    sync::mpsc::{self, RecvTimeoutError},
    thread,
    time::Duration,
};

use async_channel::Sender;
use clip_win32::{Config, ThemeMode};
use gpui_kit::{
    App, Result,
    component::{Theme, ThemeMode as Appearance},
};
use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};

use crate::Message;

pub const DEFAULT_CONFIG: &str = include_str!("../../../docs/windows-config.example.toml");

pub fn settings(dir: &Path) -> Result<Config> {
    fs::create_dir_all(dir)?;
    let path = dir.join("config.toml");
    match fs::File::create_new(&path) {
        Ok(mut file) => file.write_all(DEFAULT_CONFIG.as_bytes())?,
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e.into()),
    }
    Ok(Config::parse(&fs::read_to_string(path)?)?)
}

pub fn apply_theme(mode: ThemeMode, cx: &mut App) {
    match mode {
        ThemeMode::System => Theme::sync_system_appearance(None, cx),
        ThemeMode::Light => Theme::change(Appearance::Light, None, cx),
        ThemeMode::Dark => Theme::change(Appearance::Dark, None, cx),
    }
}

pub fn watch(
    dir: &Path,
    apply: impl Fn(Config) -> clip_win32::Result<()> + Send + 'static,
    ui: Sender<Message>,
) -> Result<RecommendedWatcher> {
    let path = dir.join("config.toml");
    let (tx, rx) = mpsc::sync_channel(1);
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
                let _ = tx.try_send(());
            }
            Err(e) => {
                let _ = errors.try_send(Message::Error(format!("配置监听失败，{e}")));
            }
            _ => {}
        })?;
    // Watch the parent directory so an editor's atomic file replacement is observed too.
    watcher.watch(dir, RecursiveMode::NonRecursive)?;
    thread::Builder::new()
        .name("config-reload".into())
        .spawn(move || {
            while rx.recv().is_ok() {
                loop {
                    match rx.recv_timeout(Duration::from_millis(200)) {
                        Ok(()) => continue,
                        Err(RecvTimeoutError::Disconnected) => return,
                        Err(RecvTimeoutError::Timeout) => break,
                    }
                }
                let reload = || -> Result<Config> {
                    let config = Config::parse(&fs::read_to_string(&path)?)?;
                    apply(config.clone())?;
                    Ok(config)
                };
                let message = match reload() {
                    Ok(config) => Message::Configured(Box::new(config)),
                    Err(e) => Message::Error(format!("配置未生效，继续使用原设置。{e}")),
                };
                if ui.try_send(message).is_err() {
                    break;
                }
            }
        })?;
    Ok(watcher)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_launch_creates_config_and_never_overwrites_the_users_file() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("config.toml");
        assert!(settings(dir.path())?.hide_on_blur);
        assert_eq!(fs::read_to_string(&path)?, DEFAULT_CONFIG);
        fs::write(&path, "hide_on_blur = false")?;
        assert!(!settings(dir.path())?.hide_on_blur);
        fs::write(&path, "anchor = 'unknown'")?;
        assert!(settings(dir.path()).is_err());
        assert_eq!(fs::read_to_string(&path)?, "anchor = 'unknown'");
        Ok(())
    }

    #[test]
    fn watcher_survives_invalid_settings_conflicts_and_atomic_replacement() -> Result<()> {
        let dir = tempfile::tempdir()?;
        settings(dir.path())?;
        let path = dir.path().join("config.toml");
        let (tx, rx) = async_channel::unbounded();
        let _watcher = watch(
            dir.path(),
            |config| {
                if config.hotkey.to_string() == "Ctrl+F6" {
                    return Err(clip_win32::Error::Invalid("busy"));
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
            separator = " | "
            [app_rules."pwsh.exe"]
            keys = "Ctrl+V"
            delay_ms = 85
        "#,
        )?;
        fs::rename(temporary, path)?;
        let Message::Configured(config) = next() else {
            panic!("reload failed")
        };
        assert_eq!(config.hotkey.to_string(), "Ctrl+F9");
        assert_eq!(config.theme, ThemeMode::Dark);
        assert_eq!(config.separator, " | ");
        assert_eq!(config.rule("PWSH.EXE").keys, clip_win32::PasteKeys::CtrlV);
        assert_eq!(config.rule("pwsh.exe").delay_ms, 85);
        Ok(())
    }
}
