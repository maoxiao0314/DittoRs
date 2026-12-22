#![cfg(windows)]
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![forbid(unsafe_code)]

mod config;
mod history;
mod quick_paste;

use std::{env, io, path::PathBuf, sync::mpsc, thread, time::Duration};

use async_channel::Sender;
use clip_core::model::ClipItem;
use clip_migrate::{ImportError, Progress};
use clip_store::Group;
use clip_win32::{
    Config, Daemon, Error, Event, PasteGuard, PasteMode, Popup, Target, enable_dpi, show_error,
};
use gpui_kit::{assets::Assets, *};
use history::{Edit, History, Job, Page, Paste};
use quick_paste::QuickPasteWindow;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

fn data_dir() -> Result<PathBuf> {
    if let Some(path) = env::var_os("DITTORS_DATA_DIR").filter(|v| !v.is_empty()) {
        return Ok(path.into());
    }
    env::var_os("LOCALAPPDATA")
        .map(|base| PathBuf::from(base).join("DittoRS"))
        .ok_or_else(|| Error::Invalid("未找到 LOCALAPPDATA 目录").into())
}

enum Message {
    System(Event),
    Configured(Box<Config>),
    Changed,
    Groups(Vec<Group>, Option<i64>),
    Page(u64, clip_store::Result<Page>),
    Range(u64, u64, clip_store::Result<Vec<i64>>),
    Edit(Edit),
    Choose(Vec<i64>, Paste),
    Loaded {
        ids: Vec<i64>,
        session: u64,
        mode: PasteMode,
        item: Result<Box<ClipItem>>,
    },
    HideAfterWrite(mpsc::Sender<clip_win32::Result<()>>),
    Import,
    Picked(Result<Option<PathBuf>>),
    ImportProgress(Progress),
    Imported(Result<Progress, ImportError>),
    Escape,
    Blur,
    Error(String),
}

struct Pending {
    guard: PasteGuard,
    previous: Target,
    direct: bool,
}

fn pick_database(ui: Sender<Message>, cx: &mut AsyncApp) {
    let pick = cx.update(|cx| {
        cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("选择离线 Ditto.db 备份".into()),
        })
    });
    cx.spawn(async move |_| {
        let result = async { Ok(pick.await??.and_then(|mut paths| paths.pop())) }.await;
        let _ = ui.try_send(Message::Picked(result));
    })
    .detach();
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

    let (jobs, work) = async_channel::bounded(8);
    let capture = jobs.clone();
    let background = ui.clone();
    let (
        mut config,
        mut daemon,
        watcher,
        History {
            search,
            groups,
            writer,
        },
    ) = cx
        .background_spawn(async move {
            let dir = data_dir()?;
            let config = config::settings(&dir)?;
            let daemon = Daemon::start_app(config.clone(), move |item| {
                capture.send_blocking(Job::Capture(item)).is_ok()
            })?;
            let reload = daemon.controls();
            let watcher = config::watch(
                &dir,
                move |config| reload.reload(config),
                background.clone(),
            )?;
            let controls = daemon.controls();
            let history = history::open(
                &dir,
                background,
                work,
                Box::new(move |id, key| controls.bind(id, key)),
            )?;
            Result::<_>::Ok((config, daemon, watcher, history))
        })
        .await?;
    cx.update(|cx| config::apply_theme(config.theme, cx));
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
                cx.new(|cx| QuickPasteWindow::new(search, groups, actions, window, cx))
            })
        })
        .await?;
    let popup = handle.update(cx, |_, window, _| native_popup(window))??;
    // Visibility/size changes dispatch Win32 messages synchronously. Leave GPUI's update first.
    popup.prepare()?;

    let controls = daemon.controls();
    bridge(&mut daemon, ui.clone())?;
    let mut idle = Some(trim_after_idle(popup, cx));
    let mut target: Option<Target> = None;
    let mut session = 0;
    let mut loading: Option<Pending> = None;
    let mut writing = None;
    let mut importing = false;
    while let Ok(message) = messages.recv().await {
        match message {
            Message::System(Event::Stopped) => break,
            Message::Configured(next) => {
                config = *next;
                cx.update(|cx| config::apply_theme(config.theme, cx));
                view.update(cx, |view, cx| view.status("配置已重载".into(), cx));
            }
            Message::System(Event::ImportDitto) | Message::Import => {
                if importing {
                    controls.notify("已有导入正在运行，打开主窗口可查看进度");
                } else {
                    importing = true;
                    pick_database(ui.clone(), cx);
                }
            }
            Message::Picked(Ok(Some(path))) => {
                view.update(cx, |view, cx| view.status("正在读取 Ditto.db…".into(), cx));
                jobs.send(Job::Import(path))
                    .await
                    .map_err(|_| Error::Stopped)?;
            }
            Message::Picked(result) => {
                importing = false;
                if let Err(e) = result {
                    let _ = ui.try_send(Message::Error(e.to_string()));
                }
            }
            Message::ImportProgress(p) => {
                let text = format!(
                    "导入中 · {} 组 · 已扫描 {} · 新增 {} · 跳过 {}",
                    p.groups, p.scanned, p.imported, p.skipped
                );
                if p.batches == 0 && p.groups < 500
                    || p.batches == 1
                    || p.batches > 0 && p.batches.is_multiple_of(100)
                {
                    controls.notify(&text);
                }
                view.update(cx, |view, cx| view.status(text, cx));
            }
            Message::Imported(result) => {
                importing = false;
                let text = match result {
                    Ok(p) => format!(
                        "导入完成 · {} 组 · 新增 {} · 已有 {} · 跳过 {}",
                        p.groups,
                        p.imported,
                        p.existing,
                        p.skipped + p.skipped_groups
                    ),
                    Err(e) => format!("导入失败，{e}"),
                };
                controls.notify(&text);
                view.update(cx, |view, cx| view.status(text, cx));
            }
            Message::Edit(edit) => {
                jobs.send(Job::Edit(edit))
                    .await
                    .map_err(|_| Error::Stopped)?;
            }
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
                popup.show(&snapshot, config.anchor)?;
                target = Some(snapshot);
                handle.update(cx, |_, window, cx| {
                    view.update(cx, |view, cx| view.focus(window, cx));
                })?;
            }
            Message::Blur if !config.hide_on_blur || popup.is_foreground() => {}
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

            Message::System(Event::ItemHotkey {
                id,
                target: previous,
                sequence,
            }) => {
                if writing.is_some() || loading.is_some() {
                    continue;
                }
                if popup.is_foreground() {
                    let _ = ui.try_send(Message::Choose(vec![id], Paste::new(PasteMode::Original)));
                    continue;
                }
                loading = Some(Pending {
                    guard: PasteGuard::direct(sequence, previous.clone()),
                    previous,
                    direct: true,
                });
                jobs.send(Job::Load {
                    ids: vec![id],
                    session,
                    paste: Paste::new(PasteMode::Original),
                    separator: String::new(),
                })
                .await
                .map_err(|_| Error::Stopped)?;
            }
            Message::Choose(ids, paste) => {
                if let Some(previous) = target.clone()
                    && loading.is_none()
                    && writing.is_none()
                    && popup.is_foreground()
                {
                    loading = Some(Pending {
                        guard: PasteGuard::selection(popup),
                        previous,
                        direct: false,
                    });
                    jobs.send(Job::Load {
                        ids,
                        session,
                        paste,
                        separator: config.separator.clone(),
                    })
                    .await
                    .map_err(|_| Error::Stopped)?;
                }
            }
            Message::Loaded {
                ids,
                session: opened,
                mode,
                item,
            } => {
                if opened != session {
                    continue;
                }
                let Some(Pending {
                    guard,
                    previous,
                    direct,
                }) = loading.take()
                else {
                    continue;
                };
                if !direct && !popup.is_foreground() {
                    continue;
                }
                let item = match item {
                    Ok(item) => item,
                    Err(e) => {
                        let _ = ui.try_send(Message::Error(e.to_string()));
                        continue;
                    }
                };
                let actions = ui.clone();
                daemon.paste(previous, item, guard, mode, move || {
                    if direct {
                        return Ok(());
                    }
                    let (done, ack) = mpsc::channel();
                    actions
                        .try_send(Message::HideAfterWrite(done))
                        .map_err(|_| Error::Stopped)?;
                    ack.recv_timeout(Duration::from_secs(2))
                        .map_err(|_| Error::Stopped)?
                })?;
                writing = Some(ids);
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
                if let Some(ids) = writing.take() {
                    jobs.send(Job::Used(ids, item.last_used_at_ms))
                        .await
                        .map_err(|_| Error::Stopped)?;
                }
            }
            Message::System(Event::PasteFailed(error)) => {
                writing = None;
                let _ = ui.try_send(Message::Error(error.to_string()));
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

            Message::Groups(groups, enter) => {
                view.update(cx, |view, cx| view.groups(groups, enter, cx));
            }
            Message::Range(version, ticket, ids) => {
                view.update(cx, |view, cx| view.range(version, ticket, ids, cx));
            }
            Message::Page(version, result) => {
                view.update(cx, |view, cx| view.receive(version, result, cx));
            }
            Message::Error(error) => {
                if !popup.is_visible() {
                    controls.notify(&error);
                }
                view.update(cx, |view, cx| view.warn(error, cx));
            }
        }
    }
    cx.background_spawn(async move {
        drop(watcher);
        jobs.close();
        drop(daemon);
        writer.join().map_err(|_| Error::Stopped)
    })
    .await?;
    Ok(())
}
