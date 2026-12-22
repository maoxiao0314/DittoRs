use std::{
    fs,
    io::{self, Write},
    path::Path,
    sync::mpsc::{self, RecvTimeoutError},
    thread,
    time::Duration,
};

use async_channel::Sender;
use clip_win32::{Colors, Config, ThemeMode};
use gpui_kit::{
    App, Global, Hsla, Result, Window,
    component::{Theme, ThemeMode as Appearance},
    rgb,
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

struct SystemPalette(Option<Colors>);
impl Global for SystemPalette {}

pub fn apply_theme(config: &Config, cx: &mut App) {
    let mode = match config.theme {
        ThemeMode::System => cx.window_appearance().into(),
        ThemeMode::Light => Appearance::Light,
        ThemeMode::Dark => Appearance::Dark,
    };
    cx.set_global(SystemPalette(
        (config.theme == ThemeMode::System).then_some(config.colors),
    ));
    set_palette(mode, config.colors, cx);
}

pub fn sync_appearance(window: &Window, cx: &mut App) {
    if let Some(colors) = cx.try_global::<SystemPalette>().and_then(|p| p.0) {
        set_palette(window.appearance().into(), colors, cx);
    }
}

fn set_palette(mode: Appearance, colors: Colors, cx: &mut App) {
    Theme::change(mode, None, cx);
    Theme::update(cx, |theme| {
        let color = |light, dark| -> Hsla { rgb(if mode.is_dark() { dark } else { light }).into() };
        let accent = colors
            .accent
            .map_or(color(0x315dcf, 0x91b3ff), |v| rgb(v.0).into());
        let c = &mut theme.colors;
        c.background = colors
            .background
            .map_or(color(0xfbfcfe, 0x191c23), |v| rgb(v.0).into());
        c.foreground = colors
            .foreground
            .map_or(color(0x192231, 0xe8edf6), |v| rgb(v.0).into());
        c.muted = colors
            .muted
            .map_or(color(0xeef1f6, 0x252a34), |v| rgb(v.0).into());
        c.muted_foreground = colors
            .muted_foreground
            .map_or(color(0x566477, 0xa5afc1), |v| rgb(v.0).into());
        c.border = colors
            .border
            .map_or(color(0xdce2ea, 0x343b48), |v| rgb(v.0).into());
        c.blue = accent;
        c.cyan = color(0x087189, 0x73d2e9);
        c.magenta = color(0x884594, 0xdca1ef);
        c.green = color(0x167050, 0x75d8ac);
        c.warning = color(0x925500, 0xf3bd69);
        c.red = color(0xb83242, 0xff929a);
        c.primary = accent;
        c.primary_foreground = c.background;
        c.ring = accent;
        c.caret = accent;
        c.input = c.border;
        c.popover = c.background;
        c.popover_foreground = c.foreground;
        c.list_hover = c.muted;
        c.list_active = colors.selection.map_or_else(
            || {
                c.background
                    .blend(accent.opacity(if mode.is_dark() { 0.17 } else { 0.11 }))
            },
            |v| rgb(v.0).into(),
        );
        c.list_active_border = accent;
        c.selection = accent.opacity(0.27);
        c.scrollbar_thumb = c.muted_foreground.opacity(0.4);
        c.scrollbar_thumb_hover = c.muted_foreground.opacity(0.75);
    });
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
            [colors]
            accent = '#97b6f4'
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
        assert_eq!(config.colors.accent.map(|c| c.0), Some(0x97b6f4));
        assert_eq!(config.separator, " | ");
        assert_eq!(config.rule("PWSH.EXE").keys, clip_win32::PasteKeys::CtrlV);
        assert_eq!(config.rule("pwsh.exe").delay_ms, 85);
        Ok(())
    }
}
