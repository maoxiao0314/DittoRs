#![cfg(windows)]
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![forbid(unsafe_code)]

mod history;
mod quick_paste;

use std::{
    env, fs,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::mpsc,
    thread,
    time::Duration,
};

use async_channel::Sender;
use clip_core::model::ClipItem;
use clip_win32::{
    Config, Daemon, Error, Event, PasteGuard, PasteMode, Popup, Target, enable_dpi, show_error,
};
use gpui_kit::{assets::Assets, *};
use history::{History, Job, Page};
use quick_paste::QuickPasteWindow;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

const DEFAULT_CONFIG: &str = include_str!("../../../docs/windows-config.example.toml");

#[derive(Debug, thiserror::Error)]
enum StartupError {
    #[error("未找到 LOCALAPPDATA 目录")]
    MissingHome,
    #[error("无法读取或创建配置文件 {path}，{source}")]
    File { path: PathBuf, source: io::Error },
    #[error("{path} 配置无效，{source}")]
    Config { path: PathBuf, source: Error },
}

fn data_dir() -> Result<PathBuf, StartupError> {
    if let Some(path) = env::var_os("DITTORS_DATA_DIR").filter(|v| !v.is_empty()) {
        return Ok(path.into());
    }
    env::var_os("LOCALAPPDATA")
        .map(|base| PathBuf::from(base).join("DittoRS"))
        .ok_or(StartupError::MissingHome)
}

fn settings(dir: &Path) -> Result<Config, StartupError> {
    let path = dir.join("config.toml");
    let read = || -> io::Result<String> {
        fs::create_dir_all(dir)?;
        match fs::File::create_new(&path) {
            Ok(mut file) => file.write_all(DEFAULT_CONFIG.as_bytes())?,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
        fs::read_to_string(&path)
    };
    let text = read().map_err(|source| StartupError::File {
        path: path.clone(),
        source,
    })?;
    Config::parse(&text).map_err(|source| StartupError::Config { path, source })
}

enum Message {
    System(Event),
    Changed,
    Page(u64, clip_store::Result<Page>),
    Choose(i64, PasteMode),
    Loaded {
        id: i64,
        session: u64,
        mode: PasteMode,
        item: clip_store::Result<Box<ClipItem>>,
    },
    HideAfterWrite(mpsc::Sender<clip_win32::Result<()>>),
    Escape,
    Blur,
    Error(String),
}

fn bridge(daemon: &mut Daemon, ui: Sender<Message>) -> io::Result<()> {
    let events = daemon.take_events();
    thread::Builder::new()
        .name("clipboard-events".into())
        .spawn(move || {
            for event in events {
                if ui.try_send(Message::System(event)).is_err() {
                    break;
                }
            }
        })?;
    Ok(())
}

fn trim_after_idle(popup: Popup, cx: &AsyncApp) -> Task<()> {
    let idle = cx.background_executor().timer(Duration::from_secs(3));
    cx.background_spawn(async move {
        idle.await;
        popup.trim_if_hidden();
    })
}

fn native_popup(window: &mut Window) -> Result<Popup> {
    let handle = HasWindowHandle::window_handle(window)
        .map_err(|_| Error::Invalid("GPUI window unavailable"))?;
    let RawWindowHandle::Win32(hwnd) = handle.as_raw() else {
        return Err(Error::Invalid("expected Win32 window").into());
    };
    Ok(Popup::new(hwnd.hwnd.get())?)
}

fn main() {
    if let Err(err) = enable_dpi() {
        show_error(&err.to_string());
        return;
    }
    gpui_kit::application().with_assets(Assets).run(|cx| {
        gpui_kit::init(cx);
        cx.spawn(async |cx| {
            if let Err(err) = run(cx).await {
                show_error(&format!("DittoRS 无法继续运行\n{err:#}"));
            }
            cx.update(|cx| cx.quit());
        })
        .detach();
    });
}

async fn run(cx: &mut AsyncApp) -> Result<()> {
    let (ui, messages) = async_channel::unbounded();
    let background = ui.clone();
    let (
        config,
        History {
            search,
            jobs,
            writer,
        },
    ) = cx
        .background_spawn(async move {
            let dir = data_dir()?;
            let config = settings(&dir)?;
            Result::<_>::Ok((config, history::open(&dir, background)?))
        })
        .await?;
    let anchor = config.anchor;
    let hide_on_blur = config.hide_on_blur;
    let options = WindowOptions {
        titlebar: None,
        show: false,
        focus: false,
        kind: WindowKind::PopUp,
        is_resizable: false,
        is_minimizable: false,
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
            point(px(0.), px(0.)),
            size(px(620.), px(468.)),
        ))),
        ..Default::default()
    };
    let actions = ui.clone();
    let (handle, view) = cx
        .update(|cx| {
            // Kit places the content entity under its base::Root.
            gpui_kit::open_window(options, cx, move |window, cx| {
                window.set_window_title("DittoRS QuickPaste");
                cx.new(|cx| QuickPasteWindow::new(search, actions, window, cx))
            })
        })
        .await?;
    let popup = handle.update(cx, |_, window, _| native_popup(window))??;
    // Visibility/size changes dispatch Win32 messages synchronously. Leave GPUI's update first.
    popup.prepare()?;
    let capture = jobs.clone();
    let mut daemon = Daemon::start_app(config, move |item| {
        capture.send_blocking(Job::Capture(item)).is_ok()
    })?;
    bridge(&mut daemon, ui.clone())?;
    let mut idle = Some(trim_after_idle(popup, cx));
    let mut target: Option<Target> = None;
    let mut session = 0;
    let mut loading = None;
    let mut writing = None;
    while let Ok(message) = messages.recv().await {
        match message {
            Message::System(Event::Stopped) => break,
            Message::System(Event::Hotkey(snapshot)) => {
                if writing.is_some() {
                    continue;
                }
                if popup.is_foreground() && popup.is_visible() {
                    ui.try_send(Message::Escape).ok();
                    continue;
                }
                session += 1;
                loading = None;
                idle.take();
                popup.show(&snapshot, anchor)?;
                target = Some(snapshot);
                handle.update(cx, |_, window, cx| {
                    view.update(cx, |view, cx| view.focus(window, cx));
                })?;
            }
            Message::Blur if !hide_on_blur || popup.is_foreground() => {}
            Message::Escape | Message::Blur => {
                if target.is_none() {
                    continue;
                }
                let restore = matches!(message, Message::Escape) && popup.is_foreground();
                popup.hide()?;
                idle = Some(trim_after_idle(popup, cx));
                if let Some(previous) = target.take()
                    && restore
                {
                    previous.restore();
                }
                session += 1;
                loading = None;
                handle.update(cx, |_, window, cx| {
                    view.update(cx, |view, cx| view.reset(window, cx));
                })?;
            }
            Message::Choose(id, mode) => {
                if target.is_some()
                    && loading.is_none()
                    && writing.is_none()
                    && popup.is_foreground()
                {
                    loading = Some(PasteGuard::selection(popup));
                    jobs.send(Job::Load { id, session, mode })
                        .await
                        .map_err(|_| Error::Stopped)?;
                }
            }
            Message::Loaded {
                id,
                session: opened,
                mode,
                item,
            } => {
                if opened != session {
                    continue;
                }
                let Some(guard) = loading.take() else {
                    continue;
                };
                let Some(previous) = target.clone().filter(|_| popup.is_foreground()) else {
                    continue;
                };
                let item = match item {
                    Ok(item) => item,
                    Err(e) => {
                        view.update(cx, |view, cx| view.warn(e.to_string(), cx));
                        continue;
                    }
                };
                let actions = ui.clone();
                daemon.paste(previous, item, guard, mode, move || {
                    let (done, ack) = mpsc::channel();
                    actions
                        .try_send(Message::HideAfterWrite(done))
                        .map_err(|_| Error::Stopped)?;
                    ack.recv_timeout(Duration::from_secs(2))
                        .map_err(|_| Error::Stopped)?
                })?;
                writing = Some(id);
            }
            Message::HideAfterWrite(done) => {
                if !popup.is_foreground() {
                    let _ = done.send(Err(Error::Invalid("焦点已改变，已停止自动粘贴")));
                    continue;
                }
                let hidden = popup.hide();
                if hidden.is_ok() {
                    target = None;
                    idle = Some(trim_after_idle(popup, cx));
                }
                let _ = done.send(hidden);
                handle.update(cx, |_, window, cx| {
                    view.update(cx, |view, cx| view.reset(window, cx));
                })?;
            }
            Message::System(Event::Pasted { item, .. }) => {
                if let Some(id) = writing.take() {
                    jobs.send(Job::Used(id, item.last_used_at_ms))
                        .await
                        .map_err(|_| Error::Stopped)?;
                }
            }
            Message::System(Event::PasteFailed(error)) => {
                writing = None;
                view.update(cx, |view, cx| view.warn(error.to_string(), cx));
            }
            Message::System(Event::Warning(error)) => {
                view.update(cx, |view, cx| view.warn(error.to_string(), cx));
            }
            Message::System(Event::Paused(paused)) => {
                view.update(cx, |view, cx| view.pause(paused, cx))
            }
            Message::System(_) => {}
            Message::Changed => {
                if target.is_none() {
                    idle = Some(trim_after_idle(popup, cx));
                }
                view.update(cx, |view, cx| view.reload(cx));
            }
            Message::Page(version, result) => {
                view.update(cx, |view, cx| view.receive(version, result, cx));
            }
            Message::Error(error) => view.update(cx, |view, cx| view.warn(error, cx)),
        }
    }
    cx.background_spawn(async move {
        drop(daemon);
        drop(jobs);
        writer.join().map_err(|_| Error::Stopped)
    })
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{DEFAULT_CONFIG, settings};

    #[test]
    fn first_launch_creates_config_and_never_overwrites_the_users_file() -> gpui_kit::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("config.toml");
        assert!(settings(dir.path())?.hide_on_blur);
        assert_eq!(std::fs::read_to_string(&path)?, DEFAULT_CONFIG);
        std::fs::write(&path, "hide_on_blur = false")?;
        assert!(!settings(dir.path())?.hide_on_blur);
        std::fs::write(&path, "anchor = 'unknown'")?;
        assert!(settings(dir.path()).is_err());
        assert_eq!(std::fs::read_to_string(&path)?, "anchor = 'unknown'");
        Ok(())
    }
}
