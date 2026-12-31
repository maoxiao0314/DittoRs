//! The foreground task owns the popup and serializes user intent and backend replies.
mod playback;
mod visibility;

use super::*;
use std::sync::atomic::{AtomicBool, Ordering};

struct Controller {
    paths: Paths,
    config: Config,
    daemon: daemon_mode::proxy::BackendDaemon,
    hidden_since: Option<Instant>,
    watcher: config::SettingsWatcher,
    secrets: mpsc::Sender<secrets::Command>,
    ui: Sender<Message>,
    urgent: Sender<Message>,
    jobs: Sender<Job>,
    stage: mpsc::SyncSender<Stage>,
    loader: replay::Loader,
    drag_files: std::collections::VecDeque<Task<()>>,
    media: media::Media,
    view: Entity<QuickPasteWindow>,
    handle: AnyWindowHandle,
    popup: Popup,
    preview: bool,
    base_size: (u32, u32),
    idle: Option<Task<()>>,
    cleanup: Option<Task<()>>,
    trace: startup::Interaction,
    copy_valid: Arc<AtomicBool>,
    diagnosing: bool,
    schedule: Option<Task<()>>,
    checks: updates::Checks,

    #[cfg(target_os = "linux")]
    unmounted: bool,
    last_blur: Option<(Instant, Option<Task<Instant>>)>,
    target: Option<Target>,
    session: u64,
    operation: Operation,
    number: u64,
    writes: Writes,
    hud: overlay::Hud,
    capsule: Option<AnyWindowHandle>,
    importing: bool,
    archiving: bool,
    recompress: Option<Recompression>,
    picking: bool,
    discovered: bool,
    pending_open: Option<(bool, clip_platform::Result<Target>)>,
    activation: u64,
    ack_pending: bool,
    stop_pending: bool,
}

struct Recompression {
    cancel: Arc<AtomicBool>,
    worker: thread::JoinHandle<()>,
}

impl Recompression {
    fn start(dir: PathBuf, ui: Sender<Message>) -> std::io::Result<Self> {
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = cancel.clone();
        // Compress on a separate connection, outside the capture and paste workers.
        let worker = thread::Builder::new()
            .name("recompress".into())
            .spawn(move || {
                let result = clip_store::Store::open(&dir).and_then(|mut store| {
                    let mut last = Instant::now();
                    store.recompress(&stop, |p| {
                        if last.elapsed() >= Duration::from_millis(240) {
                            let _ = ui.try_send(Message::Recompressing(p));
                            last = Instant::now();
                        }
                    })
                });
                let _ = ui.try_send(Message::Recompressed(result));
            })?;
        Ok(Self { cancel, worker })
    }
}

pub(super) async fn run(backend: Task<Result<Backend>>, cx: &mut AsyncApp) -> Result<()> {
    let Backend {
        fresh,
        vault_thread,
        paths,
        config,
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
                ..
            },
        ui,
        messages,
        stage,
        preparer,
        jobs,
    } = backend.await?;
    cx.update(|cx| {
        design::apply(&config, cx.window_appearance(), cx);
    });
    startup::mark("theme");
    let preview = config.preview;
    let base_size = config.popup_size();
    let (width, height) = logical_size(base_size, preview);
    let options = overlay::history_options(base_size, preview);
    let actions = ui.clone();
    let initial = config.clone();
    let models_dir = paths.root.join("models");
    let bookmark = daemon.take_bookmark();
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
                    view.models_dir = models_dir;
                    view.bookmark = bookmark;
                    view
                })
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
    let (urgent, control) = async_channel::unbounded();
    daemon.attach(
        ui.clone(),
        urgent.clone(),
        paths.current.join("capture.log"),
    )?;
    let _idle_poll = daemon.is_worker().then(|| {
        let ui = ui.clone();
        cx.spawn(async move |cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(250))
                    .await;
                if ui.try_send(Message::WorkerIdle).is_err() {
                    break;
                }
            }
        })
    });
    // Let the first search and hidden frame finish before the first retention sweep.
    let cleanup = Some(schedule_prune(Duration::from_secs(2), &ui, cx));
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

    let mut app = Controller {
        diagnosing: false,
        drag_files: Default::default(),
        checks: updates::Checks::default(),
        schedule: updates::schedule(
            !daemon.is_worker() && config.check_for_updates,
            ui.clone(),
            cx,
        ),
        hidden_since: None,
        idle: Some(trim_after_idle(popup, &jobs, cx)),
        preview,
        base_size,
        popup,
        handle,
        view,
        ui,
        jobs,
        urgent,
        config,
        daemon,
        stage,
        loader,
        media,
        watcher,
        secrets,
        paths,
        cleanup,
        trace: startup::Interaction::new(),
        copy_valid: Arc::new(AtomicBool::new(true)),
        #[cfg(target_os = "linux")]
        unmounted: false,
        last_blur: None,
        target: None,
        session: 0,
        operation: Operation::Idle,
        number: 0,
        writes: Writes::default(),
        hud: overlay::Hud::default(),
        capsule: None,
        importing: false,
        archiving: false,
        recompress: None,
        picking: false,
        discovered: false,
        pending_open: None,
        activation: 0,
        ack_pending: false,
        stop_pending: false,
    };
    let result = loop {
        let Some(message) = app.receive(&control, &messages).await else {
            break Ok(());
        };
        match app.dispatch(message, cx).await {
            Ok(true) => {}
            Ok(false) => break Ok(()),
            Err(error) => break Err(error),
        }
    };
    drop(app.schedule);
    cx.background_spawn(async move {
        if let Some(task) = app.recompress {
            task.cancel.store(true, Ordering::Release);
            let _ = task.worker.join();
        }
        drop(app.watcher);
        stopping.store(true, Ordering::Release);
        drop(app.daemon);
        drop(app.secrets);
        drop(app.stage);
        let staged = preparer.join();
        app.jobs.close();
        let stored = writer.join();
        let private = vault_thread.map(thread::JoinHandle::join).transpose();
        staged.and(stored).and(private).map_err(|_| Error::Stopped)
    })
    .await?;
    result
}

impl Controller {
    fn post(&self, message: Message) {
        let _ = self.ui.try_send(message);
    }

    fn error(&self, error: impl ToString) {
        self.post(Message::Error(error.to_string()));
    }

    fn submit(&mut self, job: Job) -> bool {
        self.writes.submit(&self.jobs, job, &self.ui)
    }

    fn busy(&self) -> bool {
        self.picking || self.operation.busy()
    }

    #[cfg(windows)]
    fn restart_blocked(&self, cx: &AsyncApp) -> bool {
        self.data_busy()
            || self.busy()
            || overlay::has_pin()
            || !self.view.read_with(cx, |v, _| v.ready_to_restart())
    }

    fn data_busy(&self) -> bool {
        self.picking || self.importing || self.archiving || self.recompress.is_some()
    }

    async fn receive(
        &mut self,
        control: &async_channel::Receiver<Message>,
        messages: &async_channel::Receiver<Message>,
    ) -> Option<Message> {
        loop {
            let message = if let Ok(message) = control.try_recv() {
                message
            } else if !self.busy()
                && let Some((settings, target)) = self.pending_open.take()
            {
                Message::System(if settings {
                    Event::Settings(target)
                } else {
                    Event::Wake(target)
                })
            } else {
                next_message(control, messages).await?
            };
            let Message::System(Event::TrayToggle {
                target,
                shell_press,
            }) = message
            else {
                return Some(message);
            };
            let blur = match self.last_blur.take() {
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
            match tray_action(self.popup.is_visible(), blur, shell_press) {
                TrayAction::Show => return Some(Message::System(Event::Wake(target))),
                TrayAction::Hide => return Some(Message::Escape),
                TrayAction::Ignore => continue,
            }
        }
    }

    async fn dispatch(&mut self, message: Message, cx: &mut AsyncApp) -> Result<bool> {
        use Message::*;
        let view = &self.view;
        use crate::{overlay::Toast, updates::Status};
        let kind = match &message {
            Notice(_) | UpdateStatus(Status::Current) => Toast::Success,
            UpdateStatus(Status::Checking) => Toast::Pending,
            _ => Toast::Warning,
        };
        let retain = !self.importing && (self.config.max_items != 0 || self.config.max_days != 0);
        if let System(
            event @ (Event::Hotkey(_)
            | Event::ItemHotkey { .. }
            | Event::QueueHotkey { .. }
            | Event::PlainHotkey { .. }
            | Event::PauseHotkey),
        ) = &message
            && view.read_with(cx, |v, _| v.recording())
        {
            view.update(cx, |v, cx| v.record_registered(event, cx));
            return Ok(true);
        }
        match message {
            Copy(..) | CopyOcr(_) | CopySelected(_) | Choose(..)
                if !capabilities().clipboard_monitoring =>
            {
                self.error(t::settings::no_data_control())
            }
            WorkerTicket(serial) => {
                self.activation = serial;
                // Coalesce acknowledgements under backpressure. A full IPC
                // queue must never close an editor or discard its draft.
                self.ack_pending = self.daemon.activated(serial).is_err();
                self.hidden_since = None;
            }
            WorkerIdle if self.stop_pending => {
                return Ok(self.stop_owner());
            }
            WorkerIdle => {
                if self.ack_pending {
                    self.ack_pending = self.daemon.activated(self.activation).is_err();
                }
                // Drafts, pins, queued pastes and searches stay in the worker.
                // Only numeric browsing anchors can transfer on retirement.
                let retained = self.target.is_some()
                    || self.capsule.is_some()
                    || self.busy()
                    || self.data_busy()
                    || self.pending_open.is_some()
                    || overlay::has_pin()
                    || view.read_with(cx, |v, _| v.retains_session() || v.updating);
                if retained {
                    self.hidden_since = None;
                } else {
                    let timeout = match self.config.idle_unload_ui_secs {
                        0 => 60,
                        n => n,
                    };
                    if self.hidden_since.get_or_insert_with(Instant::now).elapsed()
                        >= Duration::from_secs(timeout)
                    {
                        // Only the owner can retire a worker. A concurrent wake
                        // invalidates this request before it can close the UI.
                        let position = view.read_with(cx, |v, _| v.bookmark);
                        let _ = self.daemon.exit(false, self.activation, position);
                        self.hidden_since = None;
                    }
                }
            }
            PrivateCopy(permit, id, ticket) => {
                let accepted = view.read_with(cx, |v, _| v.accepts_selected(&permit, id));
                self.report(self.daemon.confirm(ticket, accepted));
            }
            // A native close on the worker must also reach the owner. A STOP
            // from the owner, including an idle retirement, never echoes back.
            System(Event::Stopped) if self.daemon.is_worker() => {
                self.operation.cancel(None);
                self.revoke();
                return Ok(self.stop_owner());
            }
            WorkerStopped | System(Event::Stopped) => {
                self.operation.cancel(None);
                self.revoke();
                return Ok(false);
            }
            System(Event::SessionLocked) => {
                self.drag_files.clear();
                view.update(cx, |v, _| v.session_locked());
                self.invalidate(None, cx);
                if self.secrets.send(secrets::Command::Lock).is_err() {
                    return Ok(false);
                }
                self.post(Escape);
            }
            CancelDrag => self.operation.cancel_drag(),
            CancelSelection => {
                self.copy_valid.store(false, Ordering::Release);
                if self.operation.selection() {
                    self.cancel(None, cx);
                }
            }
            Startup(change) => self.paths.startup(change, self.ui.clone(), cx),
            StartupStatus(status) => view.update(cx, |v, cx| v.startup_status(status, cx)),
            Diagnostics(dpi) if !self.diagnosing => {
                self.diagnosing = true;
                let dir = self.paths.current.clone();
                let ui = self.ui.clone();
                let guard = self.copy_guard(Host::clipboard_sequence());
                cx.background_spawn(async move {
                    let text = updates::diagnostics(&dir, dpi);
                    let copy = ClipboardCopy::Guarded(Box::new(ClipItem::text(&text)), guard);
                    let _ = ui.try_send(DiagnosticsReady(copy));
                })
                .detach();
            }
            Diagnostics(_) => {}
            DiagnosticsReady(copy) => {
                self.diagnosing = false;
                self.copy(copy);
            }
            System(Event::CheckUpdates) if self.daemon.is_worker() => {
                self.report(self.daemon.check_updates());
            }
            AutomaticCheck | System(Event::CheckUpdates) => {
                let manual = matches!(message, System(_));
                self.checks.request(
                    manual,
                    self.config.check_for_updates,
                    &self.paths.current,
                    &self.ui,
                    Some(cx),
                );
            }
            Checked(result) => {
                self.checks.complete(
                    result,
                    self.config.check_for_updates,
                    &self.paths.current,
                    &self.ui,
                    Some(cx),
                );
            }
            Available(release) => {
                view.update(cx, |v, cx| {
                    if !v.updating {
                        v.offer_update(release, cx);
                    }
                });
            }
            #[cfg(windows)]
            InstallUpdate => {
                if self.restart_blocked(cx) {
                    self.error(t::about::update_busy());
                } else if let Some(version) = view.update(cx, |v, cx| {
                    if v.updating || !v.can_update {
                        return None;
                    }
                    let version = v.update_available.as_ref()?.version.clone();
                    v.updating = true;
                    v.update_changed(cx);
                    Some(version)
                }) {
                    let paths = self.paths.clone();
                    let ui = self.ui.clone();
                    cx.background_spawn(async move {
                        let ready = updates::installer::prepare(&version, &paths);
                        let _ = ui.send(UpdatePrepared(ready)).await;
                    })
                    .detach();
                }
            }
            #[cfg(windows)]
            UpdatePrepared(ready) => {
                view.update(cx, |v, cx| {
                    v.updating = false;
                    v.update_changed(cx);
                });
                if self.restart_blocked(cx) {
                    self.error(t::about::update_busy());
                } else if ready.is_some_and(updates::installer::Prepared::install) {
                    return Ok(self.daemon.is_worker() && self.stop_owner());
                } else {
                    self.error(t::about::update_failed());
                }
            }
            HotkeyConflict(text) => {
                view.update(cx, |v, cx| {
                    v.hotkey_conflict = Some(text.clone());
                    cx.notify();
                });
                if !self.popup.is_visible() {
                    self.post(Error(text));
                }
            }
            System(Event::Ignored(reason)) if self.config.policy.privacy.options().notify_skips => {
                if let Some(category) = t::privacy_rules::category(reason) {
                    self.post(Notice(t::privacy_rules::skipped(category)));
                }
            }
            System(Event::OpenLogs) => {
                let path = self.paths.current.clone();
                let ui = self.ui.clone();
                cx.background_spawn(async move {
                    if let Err(e) = Host::open_logs(&path) {
                        let _ = ui.try_send(Error(t::settings::logs_failed(e)));
                    }
                })
                .detach();
            }
            RevealConfig => cx.update(|cx| cx.reveal_path(&self.paths.current.join("config.toml"))),
            MeasureHistory => {
                let dir = self.paths.current.clone();
                let ui = self.ui.clone();
                cx.background_spawn(async move {
                    let bytes = clip_store::profile::history_bytes(&dir).ok();
                    let _ = ui.send(HistoryMeasured(bytes)).await;
                })
                .detach();
            }
            HistoryMeasured(bytes) => view.update(cx, |v, cx| v.history_measured(bytes, cx)),
            Archive(_) | StartRecompression if self.data_busy() => {
                view.update(cx, |v, cx| v.warn(t::data_busy().into(), cx))
            }
            SaveImage(_) if self.picking || self.importing || self.archiving => {
                view.update(cx, |v, cx| v.warn(t::data_busy().into(), cx))
            }
            StartRecompression => {
                match Recompression::start(self.paths.current.clone(), self.ui.clone()) {
                    Ok(task) => {
                        self.recompress = Some(task);
                        view.update(cx, |v, cx| {
                            v.compression(Some(Default::default()), true, cx)
                        });
                    }
                    Err(e) => self.error(e),
                }
            }
            StopRecompression => {
                if let Some(task) = &self.recompress {
                    task.cancel.store(true, Ordering::Release);
                }
            }
            Recompressing(p) => view.update(cx, |v, cx| v.compression(Some(p), true, cx)),
            Recompressed(result) => {
                self.recompress = None;
                view.update(cx, |v, cx| {
                    v.compression(result.as_ref().ok().copied(), false, cx)
                });
                match result {
                    Ok(p) => self.post(Notice(t::settings::compression_complete(
                        if p.cancelled {
                            t::settings::stopped()
                        } else {
                            t::settings::finished()
                        },
                        onboarding::bytes(p.reclaimed_bytes),
                    ))),
                    Err(e) => self.error(e),
                }
            }
            Archive(action) => {
                self.archiving = true;
                self.picking = true;
                view.update(cx, |v, cx| v.archiving(Some(action), cx));
                self.paths.archive(action, self.ui.clone(), cx);
            }
            DialogClosed => self.picking = false,
            Archived(result) => {
                self.picking = false;
                self.archiving = false;
                view.update(cx, |v, cx| v.archiving(None, cx));
                match result {
                    Ok(Completed::Restart) => {
                        if !self.daemon.is_worker() {
                            return Ok(false);
                        }
                        return Ok(self.stop_owner());
                    }
                    Ok(Completed::Cancelled) => {}
                    Ok(Completed::Exported(text)) => self.post(Notice(text)),
                    Err(e) => self.error(t::archive_failed(e)),
                }
            }
            Change(id, change) => {
                if let Err(e) = self.watcher.change(id, change) {
                    self.post(PreferenceFailed(id, e.to_string()));
                }
            }
            PreferenceFailed(id, reason) => {
                view.update(cx, |v, cx| v.preference_failed(id, cx));
                self.post(Error(reason));
            }
            System(Event::Configured(revision, next)) => self.configure(revision, *next, cx)?,
            Resize(resize, finished) => {
                if self.popup.is_visible() && self.report(self.popup.apply_drag(resize)) {
                    self.base_size = resize.logical;
                    if finished {
                        view.update(cx, |v, _| v.remember_size(self.base_size));
                    }
                }
            }
            Preview(enabled) => self.preview(enabled, cx),
            Thumbnail(result) => view.update(cx, |v, cx| v.thumbnail(result, cx)),
            Removed(id) => view.update(cx, |v, cx| v.removed(id, cx)),
            Inspect(request) => self.media.request(request),
            Inspected(ticket, result) => view.update(cx, |v, cx| v.inspected(ticket, result, cx)),
            ToggleZoom => view.update(cx, |v, cx| v.toggle_zoom(cx)),
            Pin(id) => self.media.request(media::Request::Pin(id)),
            Pinned(id, image, cached) => {
                if let Err(e) =
                    overlay::pin(id, image, cached, view.clone(), self.ui.clone(), cx).await
                {
                    self.error(e);
                }
            }
            SaveImage(id) => {
                self.picking = true;
                self.media.save_image(id, self.popup);
            }
            CopyOcr(id) | Ocr(id) => {
                let how = if matches!(message, Ocr(_)) {
                    view.update(cx, |v, cx| v.status(t::offline_ocr().into(), cx));
                    media::Recognition::Manual
                } else {
                    media::Recognition::Copy
                };
                self.report(self.daemon.recognize(&self.media, id, how, &self.config));
            }
            Recognized(result) => {
                self.submit(Job::Index(result));
            }
            CopyOcrResult(copy) => self.copy(copy.into_clipboard()),
            Indexed(id, empty, how) => {
                view.update(cx, |v, cx| {
                    v.indexed(id, cx);
                    cx.emit(overlay::OcrChanged { id, cached: !empty });
                });
                if how != media::Recognition::Automatic
                    && (empty || how == media::Recognition::Manual)
                {
                    let text = if empty { t::no_text() } else { t::indexed() };
                    self.post(Notice(text.into()));
                }
            }
            Copy(item, tag) => self.copy(ClipboardCopy::Item(item, tag)),
            SecretCommand(command) => {
                if matches!(command, secrets::Command::Lock) {
                    self.copy_valid.store(false, Ordering::Release);
                    self.daemon.invalidate_captures();
                    self.media.invalidate();
                    self.cancel(None, cx);
                }
                self.secret(command);
            }
            Private(secrets::Update::State(state)) => {
                #[cfg(target_os = "linux")]
                if self.unmounted {
                    view.update(cx, |v, _| v.hidden_secrets(state));
                    return Ok(true);
                }
                self.window(cx, |v, w, cx| v.secrets(state, w, cx))?;
            }
            Private(secrets::Update::Copy(permit, text)) => {
                if view.read_with(cx, |v, _| v.accepts(&permit)) {
                    self.copy(ClipboardCopy::Secret(
                        text,
                        Box::new(move || permit.valid()),
                    ));
                }
            }
            System(Event::Copied(tag)) => self.post(Notice(QuickPasteWindow::copy_notice(tag))),
            Enqueue(keys) => {
                self.submit(Job::Enqueue(keys));
            }
            Queued(entries) => view.update(cx, |v, cx| v.enqueued(entries, cx)),
            CopySelected(key) | Drag(key, _) => {
                if self.busy() {
                    self.error(t::busy());
                } else if matches!(message, CopySelected(_)) {
                    self.load_selection(key, Action::Copy(Host::clipboard_sequence()));
                } else if let Drag(_, source) = message
                    && self.popup.is_visible()
                    && self.popup.is_foreground()
                {
                    let action = Action::Drag(source);
                    if cfg!(windows) && !view.read_with(cx, |v, _| v.private_image(key.id)) {
                        self.load(
                            Source::ImageDrop(key, self.config.policy.privacy.clone()),
                            Paste::new(PasteMode::AllFormats),
                            String::new(),
                            action,
                        );
                    } else {
                        self.load_selection(key, action);
                    }
                }
            }
            DropFiles(paths) => {
                self.report(self.daemon.drop_files(paths));
            }
            Detected(path) => view.update(cx, |v, cx| {
                v.migration.candidate = path;
                cx.notify();
            }),
            System(Event::ImportDitto) | Import(_) | ImportCopyQFolder | ImportDetected(_) => {
                if self.data_busy() {
                    self.error(t::data_busy());
                } else {
                    self.importing = true;
                    if let ImportDetected(path) = message {
                        self.post(Picked(ImportKind::Ditto, Ok(Some(path))));
                    } else {
                        self.picking = true;
                        let (kind, folder) = match message {
                            Import(kind) => (kind, false),
                            ImportCopyQFolder => (ImportKind::CopyQ, true),
                            _ => (ImportKind::Ditto, false),
                        };
                        pick_history(kind, folder, self.ui.clone(), cx);
                    }
                }
            }
            Picked(kind, result) => {
                self.picking = false;
                self.importing = match result {
                    Ok(Some(path)) => self.submit(Job::Import(kind, path)),
                    Ok(None) => false,
                    Err(e) => {
                        self.error(e);
                        false
                    }
                };
                if self.importing {
                    self.progress(Some(Progress::default()), cx);
                }
            }
            ImportProgress(p) => view.update(cx, |v, cx| {
                v.migration.progress = Some(p);
                cx.notify();
            }),
            Imported(result) => {
                self.importing = false;
                self.post(Prune);
                self.progress(result.as_ref().ok().copied(), cx);
                match result {
                    Ok(p) => self.post(Notice(t::imported(
                        p.imported,
                        p.skipped + p.skipped_groups,
                    ))),
                    Err(ImportError::PendingWal | ImportError::PendingJournal) => {
                        self.error(t::offline_only())
                    }
                    Err(e) => self.error(t::import_failed(e)),
                }
            }
            Edit(edit) => self.edit(edit, cx),
            System(event @ (Event::Hotkey(_) | Event::Settings(_) | Event::Wake(_))) => {
                self.show(event, cx).await?
            }
            Blur if self.popup.is_foreground()
                || !view.read_with(cx, |v, _| v.should_hide_on_blur(self.picking)) => {}
            OpenCapsule => {
                if self.capsule.is_some() {
                    self.report(self.daemon.open_capsule(&self.ui));
                }
            }
            DismissCapsule => self.dismiss_capsule(cx),
            Escape => {
                self.dismiss_capsule(cx);
                self.hide(false, cx)?;
            }
            Blur => {
                let visible = self.target.is_some();
                self.hide(true, cx)?;
                if visible
                    && self.target.is_none()
                    && self.config.floating_capsule
                    && capabilities().desktop_pin_overlay
                {
                    match overlay::capsule(self.popup, self.ui.clone(), cx).await {
                        Ok(handle) => self.capsule = Some(handle),
                        Err(error) => self.error(error),
                    }
                }
            }
            System(
                event @ (Event::ItemHotkey { .. }
                | Event::QueueHotkey { .. }
                | Event::PlainHotkey { .. }),
            ) => {
                if !self.busy() {
                    self.hotkey(event, cx);
                }
            }
            Choose(keys, paste) => self.choose(keys, paste),
            Loaded {
                ids,
                operation,
                mode,
                item,
                drag_file,
            } => self.loaded(ids, operation, mode, item, drag_file, cx),
            HideAfterWrite(finished, done) => self.hide_after_write(finished, done, cx)?,
            System(Event::Pasted { item, outcome, .. }) => {
                self.pasted(item.last_used_at_ms, outcome, cx)
            }
            System(Event::PasteFailed(error)) => {
                let queued = matches!(self.operation.finish(), Some((_, true)));
                self.release_queue(queued, cx);
                self.error(error);
            }
            System(Event::Warning(error)) => self.error(error),
            System(Event::PauseHotkey) => self.daemon.toggle_pause(),
            System(Event::Paused(paused)) => {
                view.update(cx, |v, cx| v.pause(paused, cx));
                self.post(Notice(pause_label(paused).into()));
            }
            System(_) => {}
            Prune => {
                self.cleanup = None;
                if retain {
                    if self.operation.busy() {
                        self.schedule_cleanup(cx);
                    } else {
                        self.submit(Job::Prune(self.config.max_items, self.config.max_days));
                    }
                }
            }
            Changed | Captured(..) => {
                if retain && self.cleanup.is_none() {
                    self.schedule_cleanup(cx);
                }
                if let Captured(id, image) = message {
                    self.cancel(Some(id), cx);
                    self.view.update(cx, |v, cx| v.invalidate_clip(id, cx));
                    if image && self.config.ocr_enabled && capabilities().offline_ocr {
                        self.media
                            .recognize(id, media::Recognition::Automatic, &self.config);
                    }
                }
                if self.target.is_none() {
                    self.arm_idle(cx);
                }
                self.view.update(cx, |v, cx| v.refresh(cx));
            }
            Groups(groups, enter) => view.update(cx, |v, cx| v.groups(groups, enter, cx)),
            Total(version, result) => view.update(cx, |v, cx| v.receive_total(version, result, cx)),
            Range(version, ticket, ids) => {
                view.update(cx, |v, cx| v.range(version, ticket, ids, cx))
            }
            Page(version, result) => {
                let empty = view.update(cx, |v, cx| {
                    v.receive(version, result, cx);
                    if v.has_selection() {
                        v.welcome = false;
                    }
                    v.empty_history()
                });
                if self.trace.enabled() && self.target.is_some() {
                    self.trace
                        .selection(view.read_with(cx, |v, _| v.has_selection()));
                }
                if !self.discovered && empty {
                    self.discovered = true;
                    let ui = self.ui.clone();
                    cx.background_spawn(async move {
                        let _ = ui.try_send(Detected(onboarding::discover()));
                    })
                    .detach();
                }
            }
            UpdateStatus(status) => {
                view.update(cx, |v, cx| {
                    if !v.updating {
                        v.update_available = None;
                        v.update_status = Some(status);
                        v.update_changed(cx);
                    }
                });
                self.feedback(status.text().to_owned(), kind, cx).await;
            }
            Notice(text) | Error(text) | Private(secrets::Update::Error(text)) => {
                self.feedback(text, kind, cx).await;
            }
        }
        Ok(true)
    }

    async fn feedback(&mut self, text: String, kind: crate::overlay::Toast, cx: &mut AsyncApp) {
        if self.popup.is_visible() && self.popup.is_foreground() {
            self.view.update(cx, |v, cx| v.feedback(text, kind, cx));
        } else if (cfg!(target_os = "linux") && !capabilities().auto_paste)
            || self.hud.show(text.clone(), kind, cx).await.is_err()
        {
            self.daemon.notify(&text);
        }
    }

    // Owner replies with STOP. If its queue is full keep the worker alive
    // until the next idle poll rather than mistaking a close for a crash.
    fn stop_owner(&mut self) -> bool {
        let result = self.daemon.exit(true, self.activation, None);
        self.stop_pending = matches!(result, Err(Error::Busy));
        self.stop_pending || result.is_ok()
    }

    fn report(&self, result: clip_platform::Result<()>) -> bool {
        popup_action(result, &self.ui)
    }

    fn secret(&self, command: secrets::Command) {
        if self.secrets.send(command).is_err() {
            self.error(Error::Stopped);
        }
    }

    fn progress(&self, progress: Option<Progress>, cx: &mut AsyncApp) {
        self.view.update(cx, |v, cx| {
            v.migration.running = self.importing;
            v.migration.progress = progress;
            if !self.importing {
                v.refresh_history_size();
            }
            cx.notify();
        });
    }

    fn schedule_cleanup(&mut self, cx: &AsyncApp) {
        self.cleanup = Some(schedule_prune(Duration::from_millis(750), &self.ui, cx));
    }
}
