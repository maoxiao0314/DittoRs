#![cfg(any(windows, target_os = "linux", target_os = "macos"))]
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
#![forbid(unsafe_code)]

mod broker_transport;
mod config;
mod controller;
mod daemon_mode;
mod design;
mod history;
mod i18n;
mod media;
mod model_pack;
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
mod ui;
mod updates;
mod vault_broker;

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
use clip_linux as native;
#[cfg(target_os = "linux")]
use clip_linux::Linux as Host;
#[cfg(target_os = "macos")]
use clip_macos as native;
#[cfg(target_os = "macos")]
use clip_macos::MacOS as Host;
use clip_migrate::{ImportError, ImportKind, Progress};
use clip_platform::{
    Clipboard as _, ClipboardCopy, Config, Controls as _, Desktop, Error, Foreground as _,
    InstanceResult, PasteMode, PasteOutcome, Permit as _, Platform, PopupWindow as _,
    geometry::logical_size,
};
use clip_store::{Group, ReplayKey, vault::worker as secrets};
#[cfg(windows)]
use clip_win32 as native;
#[cfg(target_os = "windows")]
use clip_win32::Windows as Host;

use crate::ui::ActiveTheme;
use gpui_kit::*;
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
    UpdateStatus(updates::Status),
    Available(updates::Release),
    #[cfg(windows)]
    InstallUpdate,
    #[cfg(windows)]
    UpdatePrepared(Option<updates::installer::Prepared>),
    Diagnostics(u32),
    DiagnosticsReady(ClipboardCopy),
    HotkeyConflict(String),
    Startup(Option<bool>),
    StartupStatus(clip_platform::Result<bool>),
    RevealConfig,
    Archive(Archive),
    Archived(Result<Completed>),
    MeasureHistory,
    HistoryMeasured(Option<u64>),
    StartRecompression,
    StopRecompression,
    Recompressing(clip_store::RecompressProgress),
    Recompressed(clip_store::Result<clip_store::RecompressProgress>),
    System(Event),
    Preview(bool),
    Resize(clip_platform::NativeResize, bool),
    Inspect(media::Request),
    Removed(i64),
    Thumbnail(media::RowImage),
    Inspected(u64, Result<Box<preview::Preview>>),
    ToggleZoom,
    Pin(ReplayKey),
    Pinned(ReplayKey, Arc<RenderImage>, bool),
    CopySelected(ReplayKey),
    CancelSelection,
    CancelDrag,
    SaveImage(i64),
    Prune,
    CopyOcr(ReplayKey),
    Copy(Box<ClipItem>, u8),
    Ocr(ReplayKey),
    Captured(i64, bool),
    Recognized(Box<media::OcrResult>),
    CopyOcrResult(media::OcrCopy),
    Indexed(i64, bool, media::Recognition),
    SecretCommand(secrets::Command),
    Private(secrets::Update),
    PrivateCopy(secrets::Permit, i64, u64),
    WorkerStopped,
    WorkerIdle,
    WorkerTicket(u64),
    Enqueue(Vec<ReplayKey>),
    Queued(Vec<(ReplayKey, ClipLabel)>),
    Drag(ReplayKey, Option<Popup>),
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
        drag_file: Option<tempfile::TempPath>,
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
    OpenCapsule,
    DismissCapsule,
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

fn pause_label(paused: bool) -> &'static str {
    if paused {
        t::about::paused()
    } else {
        t::about::resumed()
    }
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
            let mut gaps = [None::<Instant>; 4];
            for event in events {
                if let Event::ClipboardBursts(count) = event {
                    if gaps[3].is_none_or(|at| at.elapsed() >= Duration::from_secs(30)) {
                        gaps[3] = Some(Instant::now());
                        skips.bursts(count);
                        let _ = ui.try_send(Message::Notice(t::capture_burst().into()));
                    }
                    continue;
                }
                if let Event::Ignored(reason) = event {
                    skips.record("capture", reason);
                    if t::privacy_rules::category(reason).is_some() {
                        let _ = ui.try_send(Message::System(event));
                        continue;
                    }
                    let (slot, text) = match reason {
                        "capture_backpressure" => (0, t::capture_gap()),
                        "secret_backpressure" => (1, t::secret_gap()),
                        "size_limit" => (2, t::capture_limit()),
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

fn schedule_prune(delay: Duration, ui: &Sender<Message>, cx: &AsyncApp) -> Task<()> {
    let ui = ui.clone();
    let wait = cx.background_executor().timer(delay);
    cx.background_spawn(async move {
        wait.await;
        let _ = ui.try_send(Message::Prune);
    })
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
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--vault-broker")) {
        if let Err(error) = vault_broker::run() {
            eprintln!("Vault broker stopped: {error}");
            std::process::exit(1);
        }
        return;
    }
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--ui-worker")) {
        if let Err(e) = launch_worker() {
            eprintln!("UI worker startup failed: {e}");
            std::process::exit(1);
        }
        return;
    }
    startup::begin();
    set_language(Host::resolve_language(Locale::Auto));
    if let Err(err) = launch() {
        Host::show_error(&t::fatal(err));
        std::process::exit(1);
    }
}

// Keep a handle to the same native shaper without the window's retained text cache.
fn application_with_private_text() -> (Application, ui::input::PrivateText) {
    let platform = gpui_kit::platform::current_platform(false);
    let text = ui::input::PrivateText(platform.text_system());
    (Application::with_platform(platform), text)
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
    let settings = config::settings(&paths.current)?;
    let split = paths.daemon || settings.active.idle_unload_ui_secs != 0;
    let backend = move || start_backend(paths, instance, settings);
    if split {
        return daemon_mode::service::run(backend()?);
    }
    run_ui(backend)
}

fn launch_worker() -> Result<()> {
    let (paths, link) = daemon_mode::supervisor::connect()?;
    Host::enable_dpi()?;
    #[cfg(target_os = "linux")]
    Host::check_display()?;
    startup::begin();
    set_language(Host::resolve_language(Locale::Auto));
    run_ui(move || daemon_mode::proxy::backend(paths, link))
}

fn run_ui(backend: impl FnOnce() -> Result<Backend> + Send + 'static) -> Result<()> {
    let (app, private_text) = application_with_private_text();
    #[cfg(target_os = "macos")]
    let app = app
        .with_windowing(WindowingRequest::Headless)
        .with_quit_mode(QuitMode::Explicit);
    #[cfg(target_os = "linux")]
    let app = {
        let mut environment = GraphicalEnvironment::detect();
        if Host::wayland() {
            environment.x11_display = None;
        } else {
            environment.wayland_display = None;
        }
        app.with_windowing(WindowingRequest::Windowed(environment))
            .with_quit_mode(QuitMode::Explicit)
    };
    startup::mark("platform");
    let app = app.with_assets(design::AppAssets);
    startup::mark("assets");
    // Start watching only after acquiring the profile lock. GPU setup and the
    // store can proceed independently, and the daemon queues early hotkeys.
    let backend = app.background_executor().spawn(async move {
        let backend = backend()?;
        // Resolve optional executables before the first Linux render queries capabilities.
        #[cfg(target_os = "linux")]
        let _ = Host::capabilities();
        Ok(backend)
    });
    app.run(move |cx| {
        startup::mark("graphics");
        cx.set_global(private_text);
        design::init(cx);
        startup::mark("kit");
        cx.spawn(async move |cx| {
            if let Err(err) = controller::run(backend, cx).await {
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
    daemon: daemon_mode::proxy::BackendDaemon,
    watcher: config::SettingsWatcher,
    secrets: mpsc::Sender<secrets::Command>,
    vault_thread: Option<thread::JoinHandle<()>>,
    history: History,
    ui: Sender<Message>,
    messages: async_channel::Receiver<Message>,
    jobs: Sender<Job>,
    stage: mpsc::SyncSender<Stage>,
    preparer: thread::JoinHandle<()>,
}

fn start_backend(paths: Paths, instance: Instance, settings: config::Settings) -> Result<Backend> {
    let (ui, messages) = async_channel::unbounded();
    // Queue the initial launch before IPC can deliver a second --toggle during warmup.
    #[cfg(target_os = "linux")]
    let show = paths.show.is_some()
        || (Host::wayland() && !paths.daemon && settings.active.idle_unload_ui_secs == 0);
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
    startup::mark("config");
    let config = settings.active.clone();
    let privacy = history::WriterPrivacy::default();
    privacy.install(config.policy.privacy.clone());
    set_language(Host::resolve_language(config.language));
    let updates = ui.clone();
    let (secrets, vault_thread) = vault_broker::start(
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
        privacy.clone(),
        true,
        Box::new(move |id, key| controls.bind(id, key)),
    )?;
    startup::mark("history");
    let watcher = config::watch(
        &dir,
        settings,
        move |config| {
            let rules = config.policy.privacy.clone();
            reload.reload(config)?;
            privacy.install(rules);
            Ok(())
        },
        ui.clone(),
    )?;
    startup::mark("watcher");
    Ok(Backend {
        fresh,
        paths,
        config,
        daemon: daemon_mode::proxy::BackendDaemon::Local(daemon),
        watcher,
        secrets,
        vault_thread: Some(vault_thread),
        history,
        ui,
        messages,
        stage,
        preparer,
        jobs,
    })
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
