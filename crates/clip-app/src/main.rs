#![cfg(windows)]
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![forbid(unsafe_code)]

mod config;
mod design;
mod history;
mod i18n;
mod media;
mod onboarding;
mod overlay;
mod preferences;
mod preview;
mod quick_paste;
mod settings;
mod startup;

use std::{
    io,
    path::PathBuf,
    sync::{Arc, mpsc},
    thread,
    time::{Duration, Instant},
};

use crate::i18n as t;
use async_channel::Sender;
use clip_core::{
    i18n::{Locale, language, set_language},
    model::{ClipItem, ClipLabel},
};
use clip_migrate::{ImportError, ImportKind, Progress};
use clip_store::{Group, vault::worker as secrets};
use clip_win32::{
    Captured, ClipboardCopy, Config, Daemon, Error, Event, Instance, PasteGuard, PasteMode,
    PasteOutcome, Popup, Target, enable_dpi, show_error,
};
use gpui_kit::{assets::Assets, component::ActiveTheme, *};
use history::{Edit, History, Job, Page, Paste};
use quick_paste::QuickPasteWindow;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

use settings::{Archive, Completed, Paths};

enum Message {
    Startup(Option<bool>),
    StartupStatus(clip_win32::Result<bool>),
    RevealConfig,
    Archive(Archive),
    Archived(Result<Completed>),
    System(Event),
    Preview(bool),
    Resize(clip_win32::NativeResize, bool),
    Inspect(media::Request),
    Removed(i64),
    Thumbnail(media::RowImage),
    Inspected(u64, Result<Box<preview::Preview>>),
    ToggleZoom,
    Pin(i64),
    Pinned(i64, Arc<RenderImage>),
    CopyClip(i64),
    SaveImage(i64),
    Prune,
    CopyOcr(i64),
    Copy(Box<ClipItem>),
    Ocr(i64),
    Captured(i64, bool),
    Recognized(i64, String, media::Recognition),
    Indexed(i64, bool, media::Recognition),
    SecretCommand(secrets::Command),
    Private(secrets::Update),
    Enqueue(Vec<i64>),
    Queued(Vec<(i64, ClipLabel)>),
    Drag(i64),
    DropFiles(Vec<PathBuf>),
    Configured(Option<u64>, Box<Config>),
    Change(u64, preferences::Change),
    PreferenceFailed(u64, String),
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
    Import(ImportKind),
    ImportCopyQFolder,
    ImportDetected(PathBuf),
    Detected(Option<PathBuf>),
    DialogClosed,
    Picked(ImportKind, Result<Option<PathBuf>>),
    ImportProgress(Progress),
    Imported(Result<Progress, ImportError>),
    Escape,
    Blur,
    Notice(String),
    Error(String),
}

struct Pending {
    guard: PasteGuard,
    previous: Target,
    direct: bool,
    queued: bool,
}

fn pick_history(kind: ImportKind, folder: bool, ui: Sender<Message>, cx: &mut AsyncApp) {
    let pick = cx.update(|cx| {
        cx.prompt_for_paths(PathPromptOptions {
            files: !folder,
            directories: folder,
            multiple: false,
            prompt: Some(t::settings::import().into()),
        })
    });
    cx.spawn(async move |_| {
        let result = async { Ok(pick.await??.and_then(|mut paths| paths.pop())) }.await;
        let _ = ui.try_send(Message::Picked(kind, result));
    })
    .detach();
}

#[derive(Debug, PartialEq, Eq)]
enum TrayAction {
    Show,
    Hide,
    Ignore,
}

const SHELL_SESSION_LIMIT: Duration = Duration::from_secs(10);

enum TrayBlur {
    Other(Duration),
    Shell {
        since: Instant,
        left: Option<Instant>,
    },
}

// Once focus leaves the taskbar, returning to it cannot revive this dismissal.
fn watch_taskbar(cx: &AsyncApp) -> Task<Instant> {
    cx.spawn(async move |cx| {
        let started = Instant::now();
        while started.elapsed() < SHELL_SESSION_LIMIT && clip_win32::taskbar_foreground() {
            cx.background_executor()
                .timer(Duration::from_millis(50))
                .await;
        }
        Instant::now()
    })
}

fn tray_action(visible: bool, blur: Option<TrayBlur>, shell_press: Option<Instant>) -> TrayAction {
    if visible {
        return TrayAction::Hide;
    }
    let dismissed = match blur {
        Some(TrayBlur::Shell { since, left }) => shell_press.is_some_and(|press| {
            press.duration_since(since) < SHELL_SESSION_LIMIT && left.is_none_or(|end| press < end)
        }),
        // Explorer deactivates the popup on button down, before the tray sends button up.
        Some(TrayBlur::Other(elapsed)) => elapsed < Duration::from_millis(300),
        None => false,
    };
    if dismissed {
        TrayAction::Ignore
    } else {
        TrayAction::Show
    }
}

fn bridge(daemon: &mut Daemon, ui: Sender<Message>, log: PathBuf) -> io::Result<()> {
    let events = daemon.take_events();
    thread::Builder::new()
        .name("clipboard-events".into())
        .spawn(move || {
            let mut skips = media::MediaLog::new(log);
            for event in events {
                if let Event::Ignored(reason) = event {
                    skips.record("capture", reason);
                    continue;
                }
                if ui.try_send(Message::System(event)).is_err() {
                    break;
                }
            }
        })?;
    Ok(())
}

fn trim_after_idle(popup: Popup, jobs: &Sender<Job>, cx: &AsyncApp) -> Task<()> {
    let jobs = jobs.clone();
    cx.spawn(async move |cx| {
        cx.background_executor().timer(Duration::from_secs(4)).await;
        if !popup.is_visible() && cx.update(|cx| cx.windows().len() == 1) {
            let _ = jobs.try_send(Job::Reclaim(popup));
        }
        cx.background_executor().timer(Duration::from_secs(4)).await;
        if cx.update(|cx| cx.windows().len() == 1) {
            cx.background_spawn(async move { popup.trim_if_hidden() })
                .await;
        }
    })
}

fn popup_action(result: clip_win32::Result<()>, ui: &Sender<Message>) -> bool {
    if let Err(error) = result {
        let _ = ui.try_send(Message::Error(error.to_string()));
        return false;
    }
    true
}

fn native_popup(window: &mut Window) -> Result<Popup> {
    let handle =
        HasWindowHandle::window_handle(window).map_err(|_| Error::Invalid(t::no_window()))?;
    let RawWindowHandle::Win32(hwnd) = handle.as_raw() else {
        return Err(Error::Invalid(t::no_handle()).into());
    };
    Ok(Popup::new(hwnd.hwnd.get())?)
}

fn main() {
    startup::begin();
    set_language(clip_win32::resolve_language(Locale::Auto));
    if let Err(err) = launch() {
        show_error(&t::fatal(err));
    }
}

fn launch() -> Result<()> {
    enable_dpi()?;
    let paths = Paths::open()?;
    let Some(instance) = Instance::acquire(&paths.current)? else {
        return Ok(());
    };
    startup::mark("mutex");
    let app = gpui_kit::application();
    startup::mark("platform");
    let app = app.with_assets(Assets);
    startup::mark("assets");
    // Start watching only after acquiring the profile lock. GPU setup and the
    // store can proceed independently, and the daemon queues early hotkeys.
    let backend = app
        .background_executor()
        .spawn(async move { start_backend(paths, instance) });
    app.run(move |cx| {
        startup::mark("graphics");
        design::init(cx);
        startup::mark("kit");
        cx.spawn(async move |cx| {
            if let Err(err) = run(backend, cx).await {
                show_error(&t::fatal(err));
            }
            cx.update(|cx| cx.quit());
        })
        .detach();
    });
    Ok(())
}

struct Backend {
    paths: Paths,
    config: Config,
    daemon: Daemon,
    watcher: config::SettingsWatcher,
    secrets: mpsc::Sender<secrets::Command>,
    history: History,
    ui: Sender<Message>,
    messages: async_channel::Receiver<Message>,
    jobs: Sender<Job>,
}

fn start_backend(paths: Paths, instance: Instance) -> Result<Backend> {
    let (ui, messages) = async_channel::unbounded();
    let (jobs, work) = async_channel::bounded(8);
    let capture = jobs.clone();
    let dir = paths.current.clone();
    let settings = config::settings(&dir)?;
    startup::mark("config");
    let config = settings.active.clone();
    set_language(clip_win32::resolve_language(config.language));
    let updates = ui.clone();
    let secrets = secrets::start(
        &dir,
        move |update| {
            let _ = updates.try_send(Message::Private(update));
        },
        config.ephemeral_ttl,
        config.vault_timeout,
    )?;
    let sensitive = secrets.clone();
    startup::mark("vault");
    let daemon = Daemon::start_app(config.clone(), instance, move |item| match item {
        Captured::Regular(item, limit) => capture.send_blocking(Job::Capture(item, limit)).is_ok(),
        Captured::Sensitive(secret) => sensitive.send(secrets::Command::Capture(secret)).is_ok(),
    })?;
    let reload = daemon.controls();
    startup::mark("pump");
    let watcher = config::watch(
        &dir,
        settings,
        move |config| reload.reload(config),
        ui.clone(),
    )?;
    let controls = daemon.controls();
    startup::mark("watcher");
    let history = history::open(
        &dir,
        ui.clone(),
        work,
        Box::new(move |id, key| controls.bind(id, key)),
    )?;
    startup::mark("history");
    Ok(Backend {
        paths,
        config,
        daemon,
        watcher,
        secrets,
        history,
        ui,
        messages,
        jobs,
    })
}

async fn run(backend: Task<Result<Backend>>, cx: &mut AsyncApp) -> Result<()> {
    let Backend {
        paths,
        mut config,
        mut daemon,
        watcher,
        secrets,
        history:
            History {
                search,
                groups,
                writer,
                media,
            },
        ui,
        messages,
        jobs,
    } = backend.await?;
    cx.update(|cx| {
        gpui_kit::component::set_locale(language().tag());
        design::apply(&config, cx.window_appearance(), cx);
    });
    startup::mark("theme");
    let mut preview = config.preview;
    let mut base_size = config.popup_size();
    let (width, height) = Popup::logical_size(base_size, preview);
    let options = overlay::popup_options(width as f32, height as f32);
    let actions = ui.clone();
    let initial = config.clone();
    let (handle, view) = cx
        .update(|cx| {
            // Kit places the content entity under its base::Root.
            gpui_kit::open_window(options, cx, move |window, cx| {
                window.set_window_title(t::popup_title());
                startup::mark("window");
                cx.new(|cx| QuickPasteWindow::new(search, groups, actions, initial, window, cx))
            })
        })
        .await?;
    startup::mark("view");
    let popup = handle.update(cx, |_, window, _| native_popup(window))??;
    // Visibility/size changes dispatch Win32 messages synchronously. Leave GPUI's update first.
    popup.set_frame_theme(cx.update(|cx| cx.theme().is_dark()));
    popup.prepare((width, height))?;
    // Lay out and shape the first frame while hidden, without presenting or activating it.
    handle.update(cx, |_, window, cx| window.draw(cx).clear(cx))?;
    startup::mark("first_frame");
    if let Some(reason) = daemon.status.hotkey_error.take() {
        let _ = ui.try_send(Message::Error(reason));
    }

    let controls = daemon.controls();
    bridge(&mut daemon, ui.clone(), paths.current.join("capture.log"))?;
    let mut last_blur: Option<(Instant, Option<Task<Instant>>)> = None;
    let mut idle = Some(trim_after_idle(popup, &jobs, cx));
    let mut target: Option<Target> = None;
    let mut session = 0;
    let mut loading: Option<Pending> = None;
    let mut writing: Option<(Vec<i64>, bool)> = None;
    let mut hud = overlay::Hud::default();
    let mut importing = false;
    let mut archiving = false;
    let mut picking = false;
    let mut discovered = false;
    // Let the first search and hidden frame finish before the first retention sweep.
    let mut cleanup = {
        let ui = ui.clone();
        let wait = cx.background_executor().timer(Duration::from_secs(2));
        Some(cx.background_spawn(async move {
            wait.await;
            let _ = ui.try_send(Message::Prune);
        }))
    };
    let _age_check = {
        let ui = ui.clone();
        cx.spawn(async move |cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_secs(900))
                    .await;
                if ui.try_send(Message::Prune).is_err() {
                    break;
                }
            }
        })
    };
    startup::finish();
    let mut pending_open = None;
    loop {
        let busy = picking || writing.is_some() || loading.is_some();
        let message = if !busy && let Some(settings) = pending_open.take() {
            let target = clip_win32::snapshot();
            Message::System(if settings {
                Event::Settings(target)
            } else {
                Event::Wake(target)
            })
        } else if let Ok(message) = messages.recv().await {
            message
        } else {
            break;
        };
        let message = match message {
            Message::System(Event::TrayToggle {
                target,
                shell_press,
            }) => {
                let blur = match last_blur.take() {
                    Some((since, Some(watch))) => Some(TrayBlur::Shell {
                        since,
                        left: if watch.is_ready() {
                            Some(watch.await)
                        } else {
                            None
                        },
                    }),
                    Some((at, None)) => Some(TrayBlur::Other(at.elapsed())),
                    None => None,
                };
                match tray_action(popup.is_visible(), blur, shell_press) {
                    TrayAction::Show => Message::System(Event::Wake(target)),
                    TrayAction::Hide => Message::Escape,
                    TrayAction::Ignore => continue,
                }
            }
            other => other,
        };
        let notice = matches!(message, Message::Notice(_));
        if let Message::System(event) = &message
            && view.read_with(cx, |v, _| v.recording())
            && matches!(
                event,
                Event::Hotkey(_)
                    | Event::ItemHotkey { .. }
                    | Event::QueueHotkey { .. }
                    | Event::PlainHotkey { .. }
                    | Event::PauseHotkey
            )
        {
            view.update(cx, |v, cx| v.record_registered(event, cx));
            continue;
        }
        match message {
            Message::System(Event::Stopped) => break,
            Message::Startup(change) => paths.startup(change, ui.clone(), cx),
            Message::StartupStatus(status) => view.update(cx, |v, cx| v.startup_status(status, cx)),
            Message::System(Event::OpenLogs) => {
                let path = paths.current.clone();
                let ui = ui.clone();
                cx.background_spawn(async move {
                    if let Err(e) = settings::open_logs(&path) {
                        let _ = ui.try_send(Message::Error(t::settings::logs_failed(e)));
                    }
                })
                .detach();
            }
            Message::RevealConfig => {
                cx.update(|cx| cx.reveal_path(&paths.current.join("config.toml")))
            }
            Message::Archive(action) => {
                if importing || archiving || picking {
                    view.update(cx, |v, cx| v.warn(t::data_busy().into(), cx));
                } else {
                    archiving = true;
                    picking = true;
                    view.update(cx, |v, cx| v.archiving(Some(action), cx));
                    paths.archive(action, ui.clone(), cx);
                }
            }
            Message::DialogClosed => picking = false,
            Message::Archived(result) => {
                picking = false;
                archiving = false;
                view.update(cx, |v, cx| v.archiving(None, cx));
                match result {
                    Ok(Completed::Restart) => break,
                    Ok(Completed::Cancelled) => {}
                    Ok(Completed::Exported(text)) => {
                        let _ = ui.try_send(Message::Notice(text));
                    }
                    Err(e) => {
                        let _ = ui.try_send(Message::Error(t::archive_failed(e)));
                    }
                }
            }
            Message::Change(id, change) => {
                if let Err(e) = watcher.change(id, change) {
                    let _ = ui.try_send(Message::PreferenceFailed(id, e.to_string()));
                }
            }
            Message::PreferenceFailed(id, reason) => {
                view.update(cx, |v, cx| v.preference_failed(id, cx));
                let _ = ui.try_send(Message::Error(reason));
            }
            Message::Configured(revision, next) => {
                if next.preview != config.preview {
                    let _ = ui.try_send(Message::Preview(next.preview));
                }
                if (next.ephemeral_ttl, next.vault_timeout)
                    != (config.ephemeral_ttl, config.vault_timeout)
                {
                    secrets
                        .send(secrets::Command::Configure(
                            next.ephemeral_ttl,
                            next.vault_timeout,
                        ))
                        .map_err(|_| Error::Stopped)?;
                }
                if (next.max_items, next.max_days) != (config.max_items, config.max_days) {
                    let _ = ui.try_send(Message::Prune);
                }
                let palette_changed = (config.theme, config.colors) != (next.theme, next.colors);
                let next_language = clip_win32::resolve_language(next.language);
                let language_changed = next_language != language();
                if language_changed {
                    hud.dismiss(cx);
                }
                if config.popup_size() != next.popup_size() && base_size != next.popup_size() {
                    base_size = next.popup_size();
                    if popup.is_visible() {
                        popup_action(popup.resize(Popup::logical_size(base_size, preview)), &ui);
                    }
                }
                config = *next;
                handle.update(cx, |_, window, cx| {
                    if palette_changed {
                        design::apply(&config, window.appearance(), cx);
                    }
                    view.update(cx, |v, cx| {
                        v.config = config.clone();
                        v.preferences_changed(cx);
                        if language_changed {
                            v.apply_language(next_language, window, cx);
                        }
                        if palette_changed {
                            v.theme_changed(cx);
                        }
                        if let Some(id) = revision {
                            v.preference_saved(id, window, cx);
                        } else {
                            v.external_change(window, cx);
                        }
                    });
                })?;
                if palette_changed {
                    popup.set_frame_theme(cx.update(|cx| cx.theme().is_dark()));
                }
            }
            Message::Resize(resize, finished) => {
                if !popup.is_visible() || !popup_action(popup.apply_drag(resize), &ui) {
                    continue;
                }
                base_size = resize.logical;
                if finished {
                    view.update(cx, |v, _| v.remember_size(base_size));
                }
            }
            Message::Preview(enabled) => {
                if preview == enabled {
                    continue;
                }
                view.update(cx, |v, cx| v.set_preview(enabled, cx));
                if popup.is_visible()
                    && !popup_action(popup.resize(Popup::logical_size(base_size, enabled)), &ui)
                {
                    view.update(cx, |v, cx| v.set_preview(preview, cx));
                    continue;
                }
                preview = enabled;
            }
            Message::Thumbnail(result) => view.update(cx, |v, cx| v.thumbnail(result, cx)),
            Message::Removed(id) => view.update(cx, |v, cx| v.removed(id, cx)),
            Message::Inspect(request) => media.request(request),
            Message::Inspected(ticket, result) => {
                view.update(cx, |v, cx| v.inspected(ticket, result, cx))
            }
            Message::ToggleZoom => view.update(cx, |v, cx| v.toggle_zoom(cx)),
            Message::Pin(id) => media.request(media::Request::Pin(id)),
            Message::Pinned(id, image) => {
                if let Err(e) = overlay::pin(id, image, ui.clone(), cx).await {
                    let _ = ui.try_send(Message::Error(e.to_string()));
                }
            }
            Message::SaveImage(id) => {
                if picking || archiving || importing {
                    view.update(cx, |v, cx| v.warn(t::data_busy().into(), cx));
                } else {
                    picking = true;
                    media.save_image(id, popup);
                }
            }
            Message::CopyClip(id) => jobs.send(Job::Copy(id)).await.map_err(|_| Error::Stopped)?,
            Message::CopyOcr(id) => {
                media.recognize(id, media::Recognition::Copy, config.sensitive_policy)
            }
            Message::Ocr(id) => {
                view.update(cx, |v, cx| v.status(t::offline_ocr().into(), cx));
                media.recognize(id, media::Recognition::Manual, config.sensitive_policy)
            }
            Message::Recognized(id, text, how) => jobs
                .send(Job::Index(id, text, how))
                .await
                .map_err(|_| Error::Stopped)?,
            Message::Indexed(id, empty, how) => {
                view.update(cx, |v, cx| v.indexed(id, cx));
                if how != media::Recognition::Automatic
                    && (empty || how == media::Recognition::Manual)
                {
                    let text = if empty { t::no_text() } else { t::indexed() };
                    let _ = ui.try_send(Message::Notice(text.into()));
                }
            }
            Message::Copy(item) => daemon.copy(ClipboardCopy::Item(item))?,
            Message::SecretCommand(command) => secrets.send(command).map_err(|_| Error::Stopped)?,
            Message::Private(secrets::Update::State(state)) => {
                handle.update(cx, |_, window, cx| {
                    view.update(cx, |v, cx| v.secrets(state, window, cx));
                })?
            }
            Message::Private(secrets::Update::Copy(permit, text)) => {
                if view.read_with(cx, |v, _| v.accepts(&permit)) {
                    daemon.copy(ClipboardCopy::Secret(
                        text,
                        Box::new(move || permit.valid()),
                    ))?;
                }
            }
            Message::System(Event::Copied) => {
                let _ = ui.try_send(Message::Notice(t::copied().into()));
            }
            Message::Enqueue(ids) => jobs
                .send(Job::Enqueue(ids))
                .await
                .map_err(|_| Error::Stopped)?,
            Message::Queued(entries) => view.update(cx, |v, cx| v.enqueued(entries, cx)),
            Message::Drag(id) => {
                if popup.is_visible() && popup_action(popup.release_drag(), &ui) {
                    jobs.send(Job::Drag(id)).await.map_err(|_| Error::Stopped)?;
                }
            }
            Message::DropFiles(paths) => {
                let policy = config.policy.clone();
                let sensitive = config.sensitive_policy;
                let ui = ui.clone();
                let jobs = jobs.clone();
                cx.background_spawn(async move {
                    match clip_win32::drop_files::build(paths, &policy) {
                        Ok(item) => match clip_core::privacy::classify(item, sensitive) {
                            Ok(item) => {
                                let _ = jobs.send(Job::Capture(item, policy.max_total_bytes)).await;
                            }
                            Err(Some(secret)) => {
                                let _ = ui.try_send(Message::SecretCommand(
                                    secrets::Command::Capture(secret),
                                ));
                            }
                            Err(None) => {}
                        },
                        Err(e) => {
                            let _ = ui.try_send(Message::Error(e.to_string()));
                        }
                    }
                })
                .detach();
            }
            Message::Detected(path) => view.update(cx, |v, cx| {
                v.migration.candidate = path;
                cx.notify();
            }),
            Message::System(Event::ImportDitto)
            | Message::Import(_)
            | Message::ImportCopyQFolder
            | Message::ImportDetected(_) => {
                if importing || archiving || picking {
                    let _ = ui.try_send(Message::Error(t::data_busy().into()));
                    continue;
                }
                importing = true;
                let (kind, folder) = match message {
                    Message::ImportDetected(path) => {
                        let _ = ui.try_send(Message::Picked(ImportKind::Ditto, Ok(Some(path))));
                        continue;
                    }
                    Message::Import(kind) => (kind, false),
                    Message::ImportCopyQFolder => (ImportKind::CopyQ, true),
                    _ => (ImportKind::Ditto, false),
                };
                picking = true;
                pick_history(kind, folder, ui.clone(), cx);
            }
            Message::Picked(kind, result) => {
                picking = false;
                match result {
                    Ok(Some(path)) => {
                        view.update(cx, |v, cx| {
                            v.migration.running = true;
                            v.migration.progress = Some(Progress::default());
                            cx.notify();
                        });
                        jobs.send(Job::Import(kind, path))
                            .await
                            .map_err(|_| Error::Stopped)?;
                    }
                    other => {
                        importing = false;
                        if let Err(e) = other {
                            let _ = ui.try_send(Message::Error(e.to_string()));
                        }
                    }
                }
            }
            Message::ImportProgress(p) => {
                view.update(cx, |v, cx| {
                    v.migration.progress = Some(p);
                    cx.notify();
                });
            }
            Message::Imported(result) => {
                importing = false;
                let _ = ui.try_send(Message::Prune);
                view.update(cx, |v, cx| {
                    v.migration.running = false;
                    v.migration.progress = result.as_ref().ok().copied();
                    cx.notify();
                });
                let message = match result {
                    Ok(p) => Message::Notice(t::imported(p.imported, p.skipped + p.skipped_groups)),
                    Err(ImportError::PendingWal | ImportError::PendingJournal) => {
                        Message::Error(t::offline_only().into())
                    }
                    Err(e) => Message::Error(t::import_failed(e)),
                };
                let _ = ui.try_send(message);
            }
            Message::Edit(edit) => {
                jobs.send(Job::Edit(edit))
                    .await
                    .map_err(|_| Error::Stopped)?;
            }
            Message::System(event @ (Event::Hotkey(_) | Event::Settings(_) | Event::Wake(_))) => {
                let settings = matches!(event, Event::Settings(_));
                if busy {
                    if !matches!(event, Event::Hotkey(_)) {
                        pending_open = Some(settings || pending_open == Some(true));
                    }
                    continue;
                }
                let active = popup.is_foreground() && popup.is_visible();
                let snapshot = match event {
                    Event::Hotkey(_) if active => {
                        ui.try_send(Message::Escape).ok();
                        continue;
                    }
                    Event::Hotkey(snapshot)
                    | Event::Settings(Ok(snapshot))
                    | Event::Wake(Ok(snapshot)) => snapshot,
                    Event::Settings(Err(_)) | Event::Wake(Err(_)) => {
                        clip_win32::snapshot().unwrap_or_else(|_| Target::detached())
                    }
                    _ => continue,
                };
                idle.take();
                handle.update(cx, |_, window, cx| {
                    gpui_kit::base::apply_system_reduce_motion(cx);
                    view.update(cx, |view, cx| {
                        if settings {
                            view.open_settings(window, cx);
                        } else {
                            view.focus(window, cx);
                        }
                    });
                    window.refresh();
                })?;
                if active {
                    continue;
                }
                base_size = config.popup_size();
                if !popup_action(
                    popup.show(
                        &snapshot,
                        config.anchor,
                        Popup::logical_size(base_size, preview),
                    ),
                    &ui,
                ) {
                    handle.update(cx, |_, window, cx| {
                        view.update(cx, |view, cx| view.reset(window, cx));
                    })?;
                    continue;
                }
                session += 1;
                last_blur = None;
                target = Some(snapshot);
            }
            Message::Blur
                if popup.is_foreground()
                    || !view.read_with(cx, |v, _| v.should_hide_on_blur(picking)) => {}
            Message::Escape | Message::Blur => {
                if target.is_none() {
                    continue;
                }
                let restore = matches!(message, Message::Escape) && popup.is_foreground();
                let shell = matches!(message, Message::Blur) && clip_win32::taskbar_foreground();
                if !popup_action(popup.hide(), &ui) {
                    continue;
                }
                last_blur = matches!(message, Message::Blur)
                    .then(|| (Instant::now(), shell.then(|| watch_taskbar(cx))));
                idle = Some(trim_after_idle(popup, &jobs, cx));
                if let Some(previous) = target.take()
                    && restore
                {
                    previous.restore();
                }
                session += 1;
                if loading.take().is_some_and(|pending| pending.queued) {
                    view.update(cx, |v, cx| v.queue_finished(false, cx));
                }
                handle.update(cx, |_, window, cx| {
                    view.update(cx, |view, cx| view.reset(window, cx));
                })?;
            }

            Message::System(
                Event::ItemHotkey { .. } | Event::QueueHotkey { .. } | Event::PlainHotkey { .. },
            ) if picking || writing.is_some() || loading.is_some() => {}
            Message::System(
                event @ (Event::ItemHotkey { .. }
                | Event::QueueHotkey { .. }
                | Event::PlainHotkey { .. }),
            ) => {
                let direct = !popup.is_foreground();
                let (id, previous, sequence, queued) = match event {
                    Event::ItemHotkey {
                        id,
                        target,
                        sequence,
                    } => (Some(id), target, sequence, false),
                    Event::PlainHotkey { target, sequence } => (None, target, sequence, false),
                    Event::QueueHotkey { target, sequence } => {
                        let Some(id) = view.update(cx, |v, _| v.queue.reserve()) else {
                            let _ = ui.try_send(Message::Notice(t::queue_empty().into()));
                            continue;
                        };
                        (Some(id), target, sequence, true)
                    }
                    _ => continue,
                };
                let (previous, guard) = if direct {
                    (previous.clone(), PasteGuard::direct(sequence, previous))
                } else if let Some(original) = target.clone() {
                    (original, PasteGuard::selection(popup))
                } else {
                    if queued {
                        view.update(cx, |v, cx| v.queue_finished(false, cx));
                    }
                    continue;
                };
                loading = Some(Pending {
                    guard,
                    previous,
                    direct,
                    queued,
                });
                jobs.send(match id {
                    Some(id) => Job::Load {
                        ids: vec![id],
                        session,
                        paste: Paste::new(PasteMode::Original.resolve(config.plain_text)),
                        separator: String::new(),
                    },
                    None => Job::PlainLatest(session),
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
                        queued: false,
                    });
                    jobs.send(Job::Load {
                        ids,
                        session,
                        paste: Paste {
                            mode: paste.mode.resolve(config.plain_text),
                            ..paste
                        },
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
                    queued,
                }) = loading.take()
                else {
                    continue;
                };
                if queued && (item.is_err() || !direct && !popup.is_foreground()) {
                    view.update(cx, |v, cx| v.queue_finished(false, cx));
                }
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
                writing = Some((ids, queued));
            }
            Message::HideAfterWrite(done) => {
                if !popup.is_foreground() {
                    let _ = done.send(Err(Error::Invalid(t::focus_changed())));
                    continue;
                }
                if view.read_with(cx, |v, _| v.keep_open) {
                    let _ = done.send(Ok(()));
                    continue;
                }
                if let Err(error) = popup.hide() {
                    let _ = done.send(Err(error));
                    continue;
                }
                target = None;
                idle = Some(trim_after_idle(popup, &jobs, cx));
                let _ = done.send(Ok(()));
                handle.update(cx, |_, window, cx| {
                    view.update(cx, |view, cx| view.reset(window, cx));
                })?;
            }
            Message::System(Event::Pasted { item, outcome, .. }) => {
                let queued = writing.as_ref().is_some_and(|(_, queued)| *queued);
                if let Some(reason) = outcome.notice() {
                    let text = if queued {
                        t::queued_failed(reason)
                    } else {
                        reason.into()
                    };
                    let _ = ui.try_send(Message::Error(text));
                } else if outcome == PasteOutcome::Copied {
                    let _ = ui.try_send(Message::Notice(t::copied().into()));
                }
                if let Some((ids, queued)) = writing.take() {
                    if queued {
                        let sent = outcome == PasteOutcome::Sent;
                        let progress = view.update(cx, |v, cx| v.queue_finished(sent, cx));
                        if let Some((done, total)) = progress {
                            let _ = ui.try_send(Message::Notice(t::queue_progress(done, total)));
                        } else {
                            continue;
                        }
                    }
                    jobs.send(Job::Used(ids, item.last_used_at_ms))
                        .await
                        .map_err(|_| Error::Stopped)?;
                }
            }
            Message::System(Event::PasteFailed(error)) => {
                if let Some((_, true)) = writing.take() {
                    view.update(cx, |v, cx| v.queue_finished(false, cx));
                }
                let _ = ui.try_send(Message::Error(error.to_string()));
            }
            Message::System(Event::Warning(error)) => {
                let _ = ui.try_send(Message::Error(error.to_string()));
            }
            Message::System(Event::PauseHotkey) => controls.toggle_pause(),
            Message::System(Event::Paused(paused)) => {
                view.update(cx, |view, cx| view.pause(paused, cx))
            }
            Message::System(_) => {}
            Message::Prune => {
                cleanup = None;
                if !importing && (config.max_items != 0 || config.max_days != 0) {
                    jobs.send(Job::Prune(config.max_items, config.max_days))
                        .await
                        .map_err(|_| Error::Stopped)?;
                }
            }
            Message::Changed | Message::Captured(..) => {
                if !importing
                    && cleanup.is_none()
                    && (config.max_items != 0 || config.max_days != 0)
                {
                    let ui = ui.clone();
                    let wait = cx.background_executor().timer(Duration::from_millis(750));
                    cleanup = Some(cx.background_spawn(async move {
                        wait.await;
                        let _ = ui.try_send(Message::Prune);
                    }));
                }
                if let Message::Captured(id, image) = message {
                    view.update(cx, |v, cx| v.invalidate_clip(id, cx));
                    if image && config.ocr_enabled {
                        media.recognize(id, media::Recognition::Automatic, config.sensitive_policy);
                    }
                }
                if target.is_none() {
                    idle = Some(trim_after_idle(popup, &jobs, cx));
                }
                view.update(cx, |view, cx| view.refresh(cx));
            }

            Message::Groups(groups, enter) => {
                view.update(cx, |view, cx| view.groups(groups, enter, cx));
            }
            Message::Range(version, ticket, ids) => {
                view.update(cx, |view, cx| view.range(version, ticket, ids, cx));
            }
            Message::Page(version, result) => {
                let empty = view.update(cx, |v, cx| {
                    v.receive(version, result, cx);
                    v.empty_history()
                });
                if !discovered && empty {
                    discovered = true;
                    let ui = ui.clone();
                    cx.background_spawn(async move {
                        let _ = ui.try_send(Message::Detected(onboarding::discover()));
                    })
                    .detach();
                }
            }
            Message::Notice(text)
            | Message::Error(text)
            | Message::Private(secrets::Update::Error(text)) => {
                if popup.is_visible() && popup.is_foreground() {
                    view.update(cx, |v, cx| {
                        if notice {
                            v.status(text, cx)
                        } else {
                            v.warn(text, cx)
                        }
                    });
                } else if hud.show(text.clone(), !notice, cx).await.is_err() {
                    controls.notify(&text);
                }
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

#[cfg(test)]
mod tests {
    use super::{
        Duration, Error, Instant, Message, TrayAction, TrayBlur, popup_action, tray_action,
    };

    #[test]
    fn failed_window_operation_only_reports_the_failure() {
        let (ui, events) = async_channel::unbounded();
        assert!(!popup_action(
            Err(Error::Invalid("monitor unavailable")),
            &ui
        ));
        assert!(
            matches!(events.try_recv(), Ok(Message::Error(reason)) if reason.contains("monitor unavailable"))
        );
        assert!(popup_action(Ok(()), &ui));
        assert!(events.is_empty());
    }

    #[test]
    fn tray_overflow_slow_click_still_dismisses_the_popup() {
        let since = Instant::now();
        for ms in [850, 1550, 2760, 3000, 9999] {
            let press = since + Duration::from_millis(ms);
            for left in [None, Some(press + Duration::from_millis(10))] {
                let blur = TrayBlur::Shell { since, left };
                assert_eq!(
                    tray_action(false, Some(blur), Some(press)),
                    TrayAction::Ignore,
                    "click at {ms} ms"
                );
            }
        }
    }

    #[test]
    fn tray_overflow_session_ends_on_app_switch_or_timeout() {
        let since = Instant::now();
        let left = Some(since + Duration::from_millis(30));
        for press in [
            None,
            Some(since + Duration::from_millis(40)),
            Some(since + Duration::from_secs(3)),
        ] {
            let blur = TrayBlur::Shell { since, left };
            assert_eq!(tray_action(false, Some(blur), press), TrayAction::Show);
        }
        let blur = TrayBlur::Shell { since, left: None };
        let timeout = since + Duration::from_secs(10);
        assert_eq!(
            tray_action(false, Some(blur), Some(timeout)),
            TrayAction::Show
        );
    }

    #[test]
    fn tray_release_after_a_blur_does_not_reopen_the_popup() {
        assert_eq!(tray_action(true, None, None), TrayAction::Hide);
        let blur = |ms| Some(TrayBlur::Other(Duration::from_millis(ms)));
        assert_eq!(tray_action(false, blur(40), None), TrayAction::Ignore);
        assert_eq!(tray_action(false, blur(1000), None), TrayAction::Show);
        assert_eq!(tray_action(false, None, None), TrayAction::Show);
    }
}
