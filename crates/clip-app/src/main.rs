#![cfg(any(windows, target_os = "linux", target_os = "macos"))]
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
#![forbid(unsafe_code)]

mod config;
mod design;
mod history;
mod i18n;
mod media;
mod onboarding;
mod operation;
use history::replay::{self, Source, Stage, Writes};
use operation::{Action, Operation};
mod overlay;
mod preferences;
mod preview;
mod quick_paste;
mod settings;
mod startup;
mod updates;

use std::{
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
#[cfg(target_os = "linux")]
use clip_linux::Linux as Host;
#[cfg(target_os = "macos")]
use clip_macos::MacOS as Host;
use clip_migrate::{ImportError, ImportKind, Progress};
use clip_platform::{
    Clipboard as _, ClipboardCopy, Config, Controls as _, Desktop, Error, Foreground as _,
    InstanceResult, PasteMode, PasteOutcome, Permit as _, Platform, PopupWindow as _,
    geometry::logical_size,
};
use clip_store::{Group, ReplayKey, vault::worker as secrets};
#[cfg(target_os = "windows")]
use clip_win32::Windows as Host;

use gpui_kit::{assets::Assets, component::ActiveTheme, *};
use history::{Edit, History, Job, Page, Paste};
use quick_paste::QuickPasteWindow;
use raw_window_handle::HasWindowHandle;

use settings::{Archive, Completed, Paths};

fn capabilities() -> clip_platform::PlatformCapabilities {
    Host::capabilities()
}

type Instance = <Host as Platform>::Instance;
type Daemon = <Host as Platform>::Daemon;
type Target = <Host as Desktop>::Target;
type Popup = <Host as Desktop>::Popup;
type CapturePermit = <Host as Desktop>::Permit;
type Event = clip_platform::Event<Host>;
type Captured = clip_platform::Captured<Host>;
type PasteGuard = clip_platform::PasteGuard<Host>;

enum Message {
    AutomaticCheck,
    Checked(updates::Check),
    Diagnostics(u32),
    DiagnosticsReady(ClipboardCopy),
    HotkeyConflict(String),
    Startup(Option<bool>),
    StartupStatus(clip_platform::Result<bool>),
    RevealConfig,
    Archive(Archive),
    Archived(Result<Completed>),
    System(Event),
    Preview(bool),
    Resize(clip_platform::NativeResize, bool),
    Inspect(media::Request),
    Removed(i64),
    Thumbnail(media::RowImage),
    Inspected(u64, Result<Box<preview::Preview>>),
    ToggleZoom,
    Pin(ReplayKey),
    Pinned(ReplayKey, Arc<RenderImage>),
    CopySelected(ReplayKey),
    CancelSelection,
    CancelDrag,
    SaveImage(i64),
    Prune,
    CopyOcr(ReplayKey),
    Copy(Box<ClipItem>),
    Ocr(ReplayKey),
    Captured(i64, bool),
    Recognized(Box<media::OcrResult>),
    CopyOcrResult(media::OcrCopy),
    Indexed(i64, bool, media::Recognition),
    SecretCommand(secrets::Command),
    Private(secrets::Update),
    Enqueue(Vec<ReplayKey>),
    Queued(Vec<(ReplayKey, ClipLabel)>),
    Drag(ReplayKey),
    DropFiles(Vec<PathBuf>),
    Change(u64, preferences::Change),
    PreferenceFailed(u64, String),
    Changed,
    Groups(Vec<Group>, Option<i64>),
    Page(u64, clip_store::Result<Page>),
    Total(u64, clip_store::Result<usize>),
    Range(u64, u64, clip_store::Result<Vec<ReplayKey>>),
    Edit(Edit),
    Choose(Vec<ReplayKey>, Paste),
    Loaded {
        ids: Vec<i64>,
        operation: u64,
        mode: PasteMode,
        item: Result<Box<ClipItem>>,
    },
    HideAfterWrite(u64, mpsc::Sender<clip_platform::Result<()>>),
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
        while started.elapsed() < SHELL_SESSION_LIMIT && Host::taskbar_foreground() {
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

// Hide acknowledgements and OS lock/stop notifications bypass even a long
// stream of page and progress messages. UI selection commands stay FIFO.
async fn next_message(
    control: &async_channel::Receiver<Message>,
    messages: &async_channel::Receiver<Message>,
) -> Option<Message> {
    let mut urgent = std::pin::pin!(control.recv());
    let mut normal = std::pin::pin!(messages.recv());
    std::future::poll_fn(|cx| {
        if let std::task::Poll::Ready(Ok(message)) = urgent.as_mut().poll(cx) {
            return std::task::Poll::Ready(Some(message));
        }
        normal.as_mut().poll(cx).map(Result::ok)
    })
    .await
}

fn bridge(
    daemon: &mut Daemon,
    ui: Sender<Message>,
    control: Sender<Message>,
    log: PathBuf,
) -> Result<()> {
    let events = daemon.take_events()?;
    thread::Builder::new()
        .name("clipboard-events".into())
        .spawn(move || {
            let mut skips = media::MediaLog::new(log);
            let mut gaps = [None::<Instant>; 2];
            for event in events {
                if let Event::Ignored(reason) = event {
                    skips.record("capture", reason);
                    if t::privacy_rules::category(reason).is_some() {
                        let _ = ui.try_send(Message::System(event));
                        continue;
                    }
                    let (slot, text) = match reason {
                        "capture_backpressure" => (0, t::capture_gap()),
                        "secret_backpressure" => (1, t::secret_gap()),
                        _ => continue,
                    };
                    if gaps[slot].is_none_or(|at| at.elapsed() >= Duration::from_secs(30)) {
                        gaps[slot] = Some(Instant::now());
                        let _ = ui.try_send(Message::Error(text.into()));
                    }
                    continue;
                }
                if matches!(event, Event::CaptureOversize) {
                    skips.record("capture", "capture_oversize");
                    continue;
                }
                let output = match event {
                    Event::SessionLocked | Event::Stopped => &control,
                    _ => &ui,
                };
                if output.try_send(Message::System(event)).is_err() {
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

fn popup_action(result: clip_platform::Result<()>, ui: &Sender<Message>) -> bool {
    if let Err(error) = result {
        let _ = ui.try_send(Message::Error(error.to_string()));
        return false;
    }
    true
}

fn native_popup(window: &mut Window) -> Result<Popup> {
    let handle =
        HasWindowHandle::window_handle(window).map_err(|_| Error::Invalid(t::no_window()))?;
    let popup = Popup::from_handle(handle.as_raw())?;
    #[cfg(target_os = "linux")]
    let popup = popup.with_scale(window.scale_factor());
    Ok(popup)
}

fn main() {
    startup::begin();
    set_language(Host::resolve_language(Locale::Auto));
    if let Err(err) = launch() {
        Host::show_error(&t::fatal(err));
    }
}

fn launch() -> Result<()> {
    Host::enable_dpi()?;
    let paths = Paths::open()?;
    #[cfg(windows)]
    let ownership = Host::acquire(&paths.current)?;
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let ownership = Host::acquire_with(&paths.current, paths.show == Some(true))?;
    let InstanceResult::Primary(instance) = ownership else {
        return Ok(());
    };
    startup::mark("mutex");
    #[cfg(target_os = "linux")]
    Host::check_display()?;
    #[cfg(any(windows, target_os = "macos"))]
    let app = gpui_kit::application();
    #[cfg(target_os = "macos")]
    let app = app
        .with_windowing(WindowingRequest::Headless)
        .with_quit_mode(QuitMode::Explicit);
    #[cfg(target_os = "linux")]
    let app = gpui_kit::platform::linux(if Host::wayland() {
        WindowingModes::WAYLAND
    } else {
        WindowingModes::X11
    })
    .with_quit_mode(QuitMode::Explicit);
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
                Host::show_error(&t::fatal(err));
            }
            cx.update(|cx| cx.quit());
        })
        .detach();
    });
    Ok(())
}

struct Backend {
    fresh: bool,
    paths: Paths,
    config: Config,
    daemon: Daemon,
    watcher: config::SettingsWatcher,
    secrets: mpsc::Sender<secrets::Command>,
    history: History,
    ui: Sender<Message>,
    messages: async_channel::Receiver<Message>,
    jobs: Sender<Job>,
    stage: mpsc::SyncSender<Stage>,
    preparer: thread::JoinHandle<()>,
}

fn start_backend(paths: Paths, instance: Instance) -> Result<Backend> {
    let (ui, messages) = async_channel::unbounded();
    // Queue the initial launch before IPC can deliver a second --toggle during warmup.
    #[cfg(target_os = "linux")]
    let show = paths.show.is_some() || Host::wayland();
    #[cfg(target_os = "macos")]
    let show = paths.show.is_some();
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if show {
        let _ = ui.try_send(Message::System(Event::Wake(Target::snapshot())));
    }
    let (jobs, work) = async_channel::bounded(8);
    let dir = paths.current.clone();
    let fresh = !dir.join("history.db").try_exists()?;
    let (stage, preparer) = replay::stager(dir.clone(), jobs.clone())?;
    let capture = stage.clone();
    let settings = config::settings(&dir)?;
    startup::mark("config");
    let config = settings.active.clone();
    // Queue the initial policy before the first capture, then update on the config worker.
    let privacy_jobs = jobs.clone();
    let configure_writer = move |rules| {
        privacy_jobs
            .send_blocking(Job::Privacy(rules))
            .map_err(|_| Error::Stopped)
    };
    configure_writer(config.policy.privacy.clone())?;
    set_language(Host::resolve_language(config.language));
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
        Captured::Regular(item, limit, permit) => capture
            .send(Stage::Capture(item, limit, Some(permit)))
            .is_ok(),
        Captured::Sensitive(secret, permit) => sensitive
            .send(secrets::Command::GuardedCapture(
                secret,
                Box::new(move || permit.is_current()),
            ))
            .is_ok(),
    })?;
    let reload = daemon.controls();
    startup::mark("pump");
    let controls = daemon.controls();
    let history = history::open(
        &dir,
        ui.clone(),
        work,
        Box::new(move |id, key| controls.bind(id, key)),
    )?;
    startup::mark("history");
    let watcher = config::watch(
        &dir,
        settings,
        move |config| {
            let rules = config.policy.privacy.clone();
            reload.reload(config)?;
            configure_writer(rules)
        },
        ui.clone(),
    )?;
    startup::mark("watcher");
    Ok(Backend {
        fresh,
        paths,
        config,
        daemon,
        watcher,
        secrets,
        history,
        ui,
        messages,
        stage,
        preparer,
        jobs,
    })
}

async fn run(backend: Task<Result<Backend>>, cx: &mut AsyncApp) -> Result<()> {
    let Backend {
        fresh,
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
                stopping,
                loader,
                media,
            },
        ui,
        messages,
        stage,
        preparer,
        jobs,
    } = backend.await?;
    cx.update(|cx| {
        gpui_kit::component::set_locale(language().tag());
        design::apply(&config, cx.window_appearance(), cx);
    });
    startup::mark("theme");
    let mut preview = config.preview;
    let mut base_size = config.popup_size();
    let (width, height) = logical_size(base_size, preview);
    let options = overlay::history_options(base_size, preview);
    let actions = ui.clone();
    let initial = config.clone();
    let (handle, view) = cx
        .update(|cx| {
            // Kit places the content entity under its base::Root.
            gpui_kit::open_window(options, cx, move |window, cx| {
                // GPUI maps the X11 window even when show is false. Hide it before building the view.
                #[cfg(target_os = "linux")]
                if !Host::wayland()
                    && let Ok(popup) = native_popup(window)
                {
                    let _ = popup.hide();
                }
                window.set_window_title(t::popup_title());
                startup::mark("window");
                cx.new(|cx| {
                    let mut view =
                        QuickPasteWindow::new(search, groups, actions, initial, window, cx);
                    view.welcome = fresh;
                    view
                })
            })
        })
        .await?;
    #[cfg(target_os = "linux")]
    let mut handle = handle;
    #[cfg(target_os = "linux")]
    let mut unmounted = false;
    startup::mark("view");
    let popup = handle.update(cx, |_, window, _| native_popup(window))??;
    // Visibility/size changes dispatch Win32 messages synchronously. Leave GPUI's update first.
    popup.set_frame_theme(cx.update(|cx| cx.theme().is_dark()));
    popup.prepare((width, height))?;
    // Lay out and shape the first frame while hidden, without presenting or activating it.
    handle.update(cx, |_, window, cx| window.draw(cx).clear(cx))?;
    startup::mark("first_frame");
    if let Some(reason) = daemon.status().hotkey_error.take() {
        let _ = ui.try_send(Message::HotkeyConflict(reason));
    }

    let controls = daemon.controls();
    let (urgent, control) = async_channel::unbounded();
    bridge(
        &mut daemon,
        ui.clone(),
        urgent.clone(),
        paths.current.join("capture.log"),
    )?;
    let mut last_blur: Option<(Instant, Option<Task<Instant>>)> = None;
    let mut idle = Some(trim_after_idle(popup, &jobs, cx));
    let mut target: Option<Target> = None;
    let mut session = 0;
    let mut trace = startup::Interaction::new();
    let mut operation = Operation::Idle;
    let mut number = 0_u64;
    let mut writes = Writes::default();
    let mut copy_valid = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let mut hud = overlay::Hud::default();
    let mut importing = false;
    let mut archiving = false;
    let mut picking = false;
    let mut discovered = false;
    let mut schedule = updates::schedule(config.check_for_updates, ui.clone(), cx);
    let mut checking = false;
    let mut manual_requested = false;
    let mut diagnosing = false;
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
        let busy = picking || operation.busy();
        let message = if let Ok(message) = control.try_recv() {
            message
        } else if !busy && let Some(settings) = pending_open.take() {
            let target = Target::snapshot();
            Message::System(if settings {
                Event::Settings(target)
            } else {
                Event::Wake(target)
            })
        } else if let Some(message) = next_message(&control, &messages).await {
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
            Message::Copy(_)
            | Message::CopyOcr(_)
            | Message::CopySelected(_)
            | Message::Choose(..)
                if !capabilities().clipboard_monitoring =>
            {
                let _ = ui.try_send(Message::Error(t::settings::no_data_control().into()));
            }
            Message::System(Event::Ignored(reason))
                if config.policy.privacy.options().notify_skips =>
            {
                if let Some(category) = t::privacy_rules::category(reason) {
                    let _ = ui.try_send(Message::Notice(t::privacy_rules::skipped(category)));
                }
            }
            Message::System(Event::Stopped) => {
                operation.cancel(None);
                copy_valid.store(false, std::sync::atomic::Ordering::Release);
                media.invalidate();
                break;
            }
            Message::System(Event::SessionLocked) => {
                media.invalidate();
                copy_valid.store(false, std::sync::atomic::Ordering::Release);
                if operation.cancel(None) {
                    view.update(cx, |v, cx| v.queue_finished(false, cx));
                }
                secrets
                    .send(secrets::Command::Lock)
                    .map_err(|_| Error::Stopped)?;
                let _ = ui.try_send(Message::Escape);
            }
            Message::CancelDrag => operation.cancel_drag(),
            Message::CancelSelection => {
                copy_valid.store(false, std::sync::atomic::Ordering::Release);
                if operation.selection() && operation.cancel(None) {
                    view.update(cx, |v, cx| v.queue_finished(false, cx));
                }
            }
            Message::Startup(change) => paths.startup(change, ui.clone(), cx),
            Message::StartupStatus(status) => view.update(cx, |v, cx| v.startup_status(status, cx)),
            Message::Diagnostics(_) if diagnosing => continue,
            Message::Diagnostics(dpi) => {
                diagnosing = true;
                let sequence = Host::clipboard_sequence();
                copy_valid.store(false, std::sync::atomic::Ordering::Release);
                copy_valid = Arc::new(std::sync::atomic::AtomicBool::new(true));
                let valid = copy_valid.clone();
                let dir = paths.current.clone();
                let ui = ui.clone();
                cx.background_spawn(async move {
                    let text = updates::diagnostics(&dir, dpi);
                    let copy = ClipboardCopy::Guarded(
                        Box::new(ClipItem::text(&text)),
                        Box::new(move || {
                            valid.load(std::sync::atomic::Ordering::Acquire)
                                && sequence != 0
                                && sequence == Host::clipboard_sequence()
                        }),
                    );
                    let _ = ui.try_send(Message::DiagnosticsReady(copy));
                })
                .detach();
            }
            Message::DiagnosticsReady(copy) => {
                diagnosing = false;
                daemon.copy(copy)?;
            }
            Message::AutomaticCheck | Message::System(Event::CheckUpdates) => {
                let manual = matches!(message, Message::System(_));
                if manual {
                    manual_requested = true;
                    let _ = ui.try_send(Message::Notice(t::about::checking().into()));
                }
                if !checking && (manual || config.check_for_updates) {
                    checking = true;
                    updates::start(manual, paths.current.clone(), ui.clone(), cx);
                }
            }
            Message::Checked(result) => {
                if manual_requested && matches!(result, updates::Check::NotDue) {
                    updates::start(true, paths.current.clone(), ui.clone(), cx);
                    continue;
                }
                let manual = std::mem::take(&mut manual_requested);
                checking = false;
                if !manual && !config.check_for_updates {
                    continue;
                }
                if manual || matches!(result, updates::Check::New(_)) {
                    let _ = ui.try_send(Message::Notice(updates::feedback(&result)));
                }
                if let updates::Check::New(version) = result {
                    view.update(cx, |v, cx| {
                        v.update_available = Some(version);
                        cx.notify();
                    });
                }
            }
            Message::System(Event::OpenLogs) => {
                let path = paths.current.clone();
                let ui = ui.clone();
                cx.background_spawn(async move {
                    if let Err(e) = Host::open_logs(&path) {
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
            Message::System(Event::Configured(revision, next)) => {
                media.invalidate();
                copy_valid.store(false, std::sync::atomic::Ordering::Release);
                if operation.cancel(None) {
                    view.update(cx, |v, cx| v.queue_finished(false, cx));
                }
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
                let next_language = Host::resolve_language(next.language);
                let language_changed = next_language != language();
                if language_changed {
                    hud.dismiss(cx);
                }
                if config.popup_size() != next.popup_size() && base_size != next.popup_size() {
                    base_size = next.popup_size();
                    if popup.is_visible() {
                        popup_action(popup.resize(logical_size(base_size, preview)), &ui);
                    }
                }
                if next.check_for_updates != config.check_for_updates {
                    schedule = updates::schedule(next.check_for_updates, ui.clone(), cx);
                }
                config = *next;
                #[cfg(target_os = "linux")]
                if unmounted {
                    set_language(next_language);
                    cx.update(|cx| {
                        gpui_kit::component::set_locale(next_language.tag());
                        design::apply(&config, cx.window_appearance(), cx);
                    });
                    view.update(cx, |v, cx| {
                        v.config = config.clone();
                        v.preferences_changed(cx);
                    });
                    continue;
                }
                handle.update(cx, |_, window, cx| {
                    if palette_changed {
                        design::apply(&config, window.appearance(), cx);
                    }
                    view.update(cx, |v, cx| {
                        v.config = config.clone();
                        v.preferences_changed(cx);
                        if language_changed {
                            v.apply_language(next_language, window, cx);
                            #[cfg(target_os = "macos")]
                            controls.refresh_menu();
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
                    && !popup_action(popup.resize(logical_size(base_size, enabled)), &ui)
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

            Message::CopyOcr(id) => {
                media.recognize_selected(id, media::Recognition::Copy, config.sensitive_policy)
            }
            Message::Ocr(id) => {
                view.update(cx, |v, cx| v.status(t::offline_ocr().into(), cx));
                media.recognize_selected(id, media::Recognition::Manual, config.sensitive_policy)
            }
            Message::Recognized(result) => {
                writes.submit(&jobs, Job::Index(result), &ui);
            }
            Message::CopyOcrResult(copy) => daemon.copy(copy.into_clipboard())?,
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
            Message::SecretCommand(command) => {
                if matches!(command, secrets::Command::Lock) {
                    copy_valid.store(false, std::sync::atomic::Ordering::Release);
                    daemon.invalidate_captures();
                    media.invalidate();
                    if operation.cancel(None) {
                        view.update(cx, |v, cx| v.queue_finished(false, cx));
                    }
                }
                secrets.send(command).map_err(|_| Error::Stopped)?;
            }
            Message::Private(secrets::Update::State(state)) => {
                #[cfg(target_os = "linux")]
                if unmounted {
                    view.update(cx, |v, _| v.hidden_secrets(state));
                    continue;
                }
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
            Message::Enqueue(keys) => {
                writes.submit(&jobs, Job::Enqueue(keys), &ui);
            }
            Message::Queued(entries) => view.update(cx, |v, cx| v.enqueued(entries, cx)),
            Message::CopySelected(_) | Message::Drag(_) => {
                if busy {
                    let _ = ui.try_send(Message::Error(t::busy().into()));
                    continue;
                }
                let copy = Action::Copy(Host::clipboard_sequence());
                let (action, source) = match message {
                    Message::CopySelected(key) => (copy, Source::Selection(vec![key])),
                    Message::Drag(key)
                        if popup.is_visible() && popup_action(popup.release_drag(), &ui) =>
                    {
                        (Action::Drag, Source::Selection(vec![key]))
                    }
                    _ => continue,
                };
                number += 1;
                let request = writes.request(
                    number,
                    source,
                    Paste::new(PasteMode::AllFormats),
                    String::new(),
                );
                operation.begin(&request, session, action);
                loader.send(request, &ui);
            }
            Message::DropFiles(paths) => {
                if let Err(error) = daemon.drop_files(paths) {
                    let _ = ui.try_send(Message::Error(error.to_string()));
                }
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
                        if !writes.submit(&jobs, Job::Import(kind, path), &ui) {
                            importing = false;
                            continue;
                        }
                        view.update(cx, |v, cx| {
                            v.migration.running = true;
                            v.migration.progress = Some(Progress::default());
                            cx.notify();
                        });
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
                let affected = match &edit {
                    Edit::Remove(id) | Edit::SaveText(id, _, false, _) => Some(Some(*id)),
                    Edit::Delete(_) => Some(None),
                    _ => None,
                };
                if writes.submit(&jobs, Job::Edit(edit), &ui)
                    && let Some(id) = affected
                {
                    media.invalidate();
                    copy_valid.store(false, std::sync::atomic::Ordering::Release);
                    if operation.cancel(if operation.resolving_latest() {
                        None
                    } else {
                        id
                    }) {
                        view.update(cx, |v, cx| v.queue_finished(false, cx));
                    }
                }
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
                        Target::snapshot().unwrap_or_else(|_| Target::detached())
                    }
                    _ => continue,
                };
                idle.take();
                // Wayland has no portable unminimize request. Recreate only the surface,
                // keeping the history, active search and in-memory editor in the same entity.
                #[cfg(target_os = "linux")]
                if unmounted {
                    let options = overlay::history_options(config.popup_size(), preview);
                    let current = view.clone();
                    handle = cx
                        .update(|cx| {
                            gpui_kit::open_window(options, cx, move |window, cx| {
                                window.set_window_title(t::popup_title());
                                current.update(cx, |v, cx| v.remount(window, cx));
                                current
                            })
                        })
                        .await?
                        .0;
                    unmounted = false;
                }
                if !active {
                    trace.open(session + 1, snapshot.captured_at());
                }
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
                    popup.show(&snapshot, config.anchor, logical_size(base_size, preview)),
                    &ui,
                ) {
                    handle.update(cx, |_, window, cx| {
                        view.update(cx, |view, cx| view.reset(window, cx));
                    })?;
                    continue;
                }
                #[cfg(target_os = "linux")]
                if Host::wayland() {
                    handle.update(cx, |_, window, _| {
                        window.activate_window();
                        Host::surface_focus(window.is_window_active());
                    })?;
                }
                session += 1;
                trace.mark("visible");
                if trace.enabled() {
                    trace.selection(view.read_with(cx, |v, _| v.has_selection()));
                    let frame = trace.clone();
                    handle.update(cx, |_, window, _| {
                        window.on_next_frame(move |_, _| frame.mark("frame"))
                    })?;
                }
                last_blur = None;
                target = Some(snapshot);
            }
            Message::Blur
                if popup.is_foreground()
                    || !view.read_with(cx, |v, _| v.should_hide_on_blur(picking)) => {}
            Message::Escape | Message::Blur => {
                copy_valid.store(false, std::sync::atomic::Ordering::Release);
                if target.is_none() {
                    continue;
                }
                let restore = matches!(message, Message::Escape) && popup.is_foreground();
                let shell = matches!(message, Message::Blur) && Host::taskbar_foreground();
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
                if operation.cancel(None) {
                    view.update(cx, |v, cx| v.queue_finished(false, cx));
                }
                handle.update(cx, |_, window, cx| {
                    view.update(cx, |view, cx| view.reset(window, cx));
                    #[cfg(target_os = "linux")]
                    if Host::wayland() {
                        window.remove_window();
                        unmounted = true;
                    }
                })?;
            }

            Message::System(
                Event::ItemHotkey { .. } | Event::QueueHotkey { .. } | Event::PlainHotkey { .. },
            ) if picking || operation.busy() => {}
            Message::System(
                event @ (Event::ItemHotkey { .. }
                | Event::QueueHotkey { .. }
                | Event::PlainHotkey { .. }),
            ) => {
                let direct = !popup.is_foreground();
                let (source, previous, sequence, queued) = match event {
                    Event::ItemHotkey {
                        id,
                        target,
                        sequence,
                    } => (Source::Hotkey(id), target, sequence, false),
                    Event::PlainHotkey { target, sequence } => {
                        (Source::Latest, target, sequence, false)
                    }
                    Event::QueueHotkey { target, sequence } => {
                        let Some(id) = view.update(cx, |v, _| v.queue.reserve()) else {
                            let _ = ui.try_send(Message::Notice(t::queue_empty().into()));
                            continue;
                        };
                        (Source::Selection(vec![id]), target, sequence, true)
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
                number += 1;
                let latest = matches!(source, Source::Latest);
                let mode = if latest {
                    PasteMode::PlainText
                } else {
                    PasteMode::Original.resolve(config.plain_text)
                };
                let request = writes.request(number, source, Paste::new(mode), String::new());
                operation.begin(
                    &request,
                    session,
                    Action::Paste(Pending {
                        guard,
                        previous,
                        direct,
                        queued,
                    }),
                );
                if latest {
                    let (stage, loader, ui) = (stage.clone(), loader.clone(), ui.clone());
                    daemon.after_captures(move |result| match result {
                        Ok(()) => stage.send(Stage::Latest(loader, request)).is_ok(),
                        Err(error) => ui.try_send(request.failure(error)).is_ok(),
                    })?;
                } else {
                    loader.send(request, &ui);
                }
            }
            Message::Choose(keys, paste) => {
                if let Some(previous) = target.clone()
                    && !busy
                    && popup.is_foreground()
                {
                    number += 1;
                    trace.mark("confirm");
                    let paste = Paste {
                        mode: paste.mode.resolve(config.plain_text),
                        ..paste
                    };
                    let request = writes.request(
                        number,
                        Source::Selection(keys),
                        paste,
                        config.separator.clone(),
                    );
                    operation.begin(
                        &request,
                        session,
                        Action::Paste(Pending {
                            guard: PasteGuard::selection(popup),
                            previous,
                            direct: false,
                            queued: false,
                        }),
                    );
                    loader.send(request, &ui);
                }
            }
            Message::Loaded {
                ids,
                operation: finished,
                mode,
                item,
            } => {
                let Some(action) = operation.take(finished, session) else {
                    continue;
                };
                let item = match item {
                    Ok(item) => item,
                    Err(error) => {
                        let reason = if action.queued() {
                            view.update(cx, |v, cx| v.queue_load_failed(error.as_ref(), cx))
                        } else {
                            error.to_string()
                        };
                        let _ = ui.try_send(Message::Error(reason));
                        continue;
                    }
                };
                let Pending {
                    guard,
                    previous,
                    direct,
                    queued,
                } = match action {
                    Action::Copy(sequence) => {
                        copy_valid.store(false, std::sync::atomic::Ordering::Release);
                        copy_valid = Arc::new(std::sync::atomic::AtomicBool::new(true));
                        let valid = copy_valid.clone();
                        daemon.copy(ClipboardCopy::Guarded(
                            item,
                            Box::new(move || {
                                valid.load(std::sync::atomic::Ordering::Acquire)
                                    && sequence != 0
                                    && sequence == Host::clipboard_sequence()
                            }),
                        ))?;
                        continue;
                    }
                    Action::Drag => {
                        if popup.is_visible() && popup.is_foreground() {
                            let updates = ui.clone();
                            if let Err(error) = Host::start_drag(item, move |error| {
                                let _ = updates.try_send(Message::Error(t::drag_failed(error)));
                            }) {
                                let _ = ui.try_send(Message::Error(t::drag_failed(error)));
                            } else {
                                let _ = ui.try_send(Message::Escape);
                            }
                        }
                        continue;
                    }
                    Action::Paste(pending) => pending,
                };
                if !direct && !popup.is_foreground() {
                    if queued {
                        view.update(cx, |v, cx| v.queue_finished(false, cx));
                    }
                    continue;
                }
                if !direct {
                    trace.mark("loaded");
                }
                let cancel = guard.cancellation();
                let actions = urgent.clone();
                daemon.paste(previous, item, guard, mode, move || {
                    if direct {
                        return Ok(());
                    }
                    let (done, ack) = mpsc::channel();
                    actions
                        .try_send(Message::HideAfterWrite(finished, done))
                        .map_err(|_| Error::Stopped)?;
                    ack.recv_timeout(Duration::from_secs(2))
                        .map_err(|_| Error::Stopped)?
                })?;
                operation = Operation::Writing {
                    ids,
                    queued,
                    cancel,
                    selection: !direct && !queued,
                    plain: mode == PasteMode::PlainText,
                };
            }
            Message::HideAfterWrite(finished, done) => {
                if finished != number || !matches!(operation, Operation::Writing { .. }) {
                    let _ = done.send(Err(Error::Stopped));
                    continue;
                }
                trace.mark("written");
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
                    #[cfg(target_os = "linux")]
                    if Host::wayland() {
                        window.remove_window();
                        unmounted = true;
                    }
                })?;
            }
            Message::System(Event::Pasted { item, outcome, .. }) => {
                if operation.selection() {
                    trace.mark("completed");
                }
                let queued = matches!(operation, Operation::Writing { queued: true, .. });
                if let Some(reason) = outcome.notice() {
                    let text = if queued {
                        t::queued_failed(reason)
                    } else {
                        reason.into()
                    };
                    let _ = ui.try_send(Message::Error(text));
                } else if outcome == PasteOutcome::Sent
                    && matches!(
                        operation,
                        Operation::Writing {
                            plain: true,
                            queued: false,
                            ..
                        }
                    )
                {
                    let _ = ui.try_send(Message::Notice(t::about::pasted_plain().into()));
                } else if outcome == PasteOutcome::Copied {
                    let message = if capabilities().auto_paste {
                        t::copied()
                    } else {
                        t::paste_manually()
                    };
                    let _ = ui.try_send(Message::Notice(message.into()));
                }
                if let Some((ids, queued)) = operation.finish() {
                    if queued {
                        let sent = outcome == PasteOutcome::Sent;
                        let progress = view.update(cx, |v, cx| v.queue_finished(sent, cx));
                        if let Some((done, total)) = progress {
                            let _ = ui.try_send(Message::Notice(t::queue_progress(done, total)));
                        } else {
                            continue;
                        }
                    }
                    writes.submit(&jobs, Job::Used(ids, item.last_used_at_ms), &ui);
                }
            }
            Message::System(Event::PasteFailed(error)) => {
                if let Some((_, true)) = operation.finish() {
                    view.update(cx, |v, cx| v.queue_finished(false, cx));
                }
                let _ = ui.try_send(Message::Error(error.to_string()));
            }
            Message::System(Event::Warning(error)) => {
                let _ = ui.try_send(Message::Error(error.to_string()));
            }
            Message::System(Event::PauseHotkey) => controls.toggle_pause(),
            Message::System(Event::Paused(paused)) => {
                view.update(cx, |view, cx| view.pause(paused, cx));
                let label = if paused {
                    t::about::paused()
                } else {
                    t::about::resumed()
                };
                let _ = ui.try_send(Message::Notice(label.into()));
            }
            Message::System(_) => {}
            Message::Prune => {
                cleanup = None;
                if !importing
                    && !operation.busy()
                    && (config.max_items != 0 || config.max_days != 0)
                {
                    writes.submit(&jobs, Job::Prune(config.max_items, config.max_days), &ui);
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
                    if operation.cancel(Some(id)) {
                        view.update(cx, |v, cx| v.queue_finished(false, cx));
                    }
                    view.update(cx, |v, cx| v.invalidate_clip(id, cx));
                    if capabilities().offline_ocr && image && config.ocr_enabled {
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
            Message::Total(version, result) => {
                view.update(cx, |v, cx| v.receive_total(version, result, cx))
            }
            Message::Range(version, ticket, ids) => {
                view.update(cx, |view, cx| view.range(version, ticket, ids, cx));
            }
            Message::Page(version, result) => {
                let empty = view.update(cx, |v, cx| {
                    v.receive(version, result, cx);
                    if v.has_selection() {
                        v.welcome = false;
                    }
                    v.empty_history()
                });
                if trace.enabled() && target.is_some() {
                    trace.selection(view.read_with(cx, |v, _| v.has_selection()));
                }
                if !discovered && empty {
                    discovered = true;
                    let ui = ui.clone();
                    cx.background_spawn(async move {
                        let _ = ui.try_send(Message::Detected(onboarding::discover()));
                    })
                    .detach();
                }
            }
            Message::HotkeyConflict(text) => {
                view.update(cx, |v, cx| {
                    v.hotkey_conflict = Some(text.clone());
                    cx.notify();
                });
                if !popup.is_visible() {
                    let _ = ui.try_send(Message::Error(text));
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
                } else if (cfg!(target_os = "linux") && !capabilities().auto_paste)
                    || hud.show(text.clone(), !notice, cx).await.is_err()
                {
                    controls.notify(&text);
                }
            }
        }
    }
    cx.background_spawn(async move {
        drop(schedule);
        drop(watcher);
        stopping.store(true, std::sync::atomic::Ordering::Release);
        drop(daemon);
        drop(stage);
        let staged = preparer.join();
        jobs.close();
        let stored = writer.join();
        staged.and(stored).map_err(|_| Error::Stopped)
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
    fn lock_and_hide_acknowledgements_bypass_regular_ui_traffic() {
        use std::task::{Context, Poll, Waker};
        let (urgent, control) = async_channel::unbounded();
        let (ui, events) = async_channel::unbounded();
        for _ in 0..100 {
            assert!(ui.try_send(Message::Changed).is_ok());
        }
        let (done, ack) = std::sync::mpsc::channel();
        assert!(
            urgent
                .try_send(Message::System(crate::Event::SessionLocked))
                .is_ok()
        );
        assert!(urgent.try_send(Message::HideAfterWrite(7, done)).is_ok());
        let next = || {
            let mut f = std::pin::pin!(super::next_message(&control, &events));
            f.as_mut().poll(&mut Context::from_waker(Waker::noop()))
        };
        assert!(matches!(
            next(),
            Poll::Ready(Some(Message::System(crate::Event::SessionLocked)))
        ));
        let Poll::Ready(Some(Message::HideAfterWrite(7, acknowledge))) = next() else {
            panic!()
        };
        assert!(acknowledge.send(Ok(())).is_ok());
        assert!(matches!(ack.try_recv(), Ok(Ok(()))));
        assert_eq!(events.len(), 100);
        assert!(matches!(next(), Poll::Ready(Some(Message::Changed))));
    }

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
