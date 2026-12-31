//! Headless profile owner. No GPUI application, font system or renderer is
//! constructed here. Native events keep flowing while a worker warms up.
use super::{Link, private, proxy::BackendDaemon, supervisor, wire::*};
use crate::{
    Backend, ClipboardCopy, Daemon, Event, Host, Job, Message, PasteGuard, Stage, Target, media,
    secrets, updates,
};
use clip_core::i18n::set_language;
use clip_platform::{Clipboard as _, Controls as _, Desktop, Error, Foreground, Result};
use std::{
    collections::{BTreeSet, VecDeque},
    process::Child,
    sync::{atomic::Ordering, mpsc},
    thread,
    time::{Duration, Instant},
};

fn status() -> Frame {
    let mut f = frame(STATUS);
    number(&mut f, Host::clipboard_sequence().into());
    let caps = crate::capabilities();
    f.extend([
        u8::from(caps.clipboard_monitoring),
        u8::from(caps.system_tray),
    ]);
    f
}

fn configuration(backend: &Backend, revision: Option<u64>) -> Frame {
    let mut f = frame(CONFIG);
    number(&mut f, revision.unwrap_or(0));
    bytes(&mut f, backend.watcher.source().as_bytes());
    f
}
fn rejected(id: u64, reason: &str) -> Frame {
    let mut f = frame(PREF_FAILED);
    number(&mut f, id);
    bytes(&mut f, reason.as_bytes());
    f
}

// One paste is outstanding per UI. Losing its terminal event would leave the
// controller busy indefinitely. Retry it without blocking the native pump.
fn flush_paste(tx: &Tx, pending: &mut Option<Frame>) -> Result<()> {
    if let Some(frame) = pending.take() {
        match tx.try_send(frame) {
            Ok(()) => {}
            Err(mpsc::TrySendError::Full(frame)) => *pending = Some(frame),
            Err(mpsc::TrySendError::Disconnected(_)) => return Err(Error::Stopped),
        }
    }
    Ok(())
}

enum OwnerEvent {
    Message(Message),
    Frame(u64, Frame),
    WorkerClosed(u64),
}

struct Worker {
    id: u64,
    starting: Option<Instant>,
    pending: Option<Event>,
    paste_result: Option<Frame>,
    bindings: BTreeSet<i64>,
    process: Child,
    peer: Peer,
    targets: VecDeque<(u64, Target)>,
    serial: u64,
    private: private::Parent,
    last_sequence: u32,
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.private.revoke();
        if !matches!(self.process.try_wait(), Ok(Some(_))) {
            let _ = self.process.kill();
            let _ = self.process.wait();
        }
    }
}

impl Worker {
    fn start(
        id: u64,
        backend: &Backend,
        paused: bool,
        position: Option<crate::history::Bookmark>,
        events: mpsc::SyncSender<OwnerEvent>,
    ) -> Result<Self> {
        let (process, super::transport::Streams { reader, writer }) =
            supervisor::spawn(&backend.paths)?;
        let on_close = events.clone();
        let tx = Link::open_sink(
            reader,
            writer,
            move |frame| events.send(OwnerEvent::Frame(id, frame)).is_ok(),
            move || {
                let _ = on_close.send(OwnerEvent::WorkerClosed(id));
            },
        )?;
        let worker = Self {
            id,
            starting: Some(Instant::now()),
            pending: None,
            paste_result: None,
            bindings: BTreeSet::new(),
            process,
            peer: Peer::new(tx),
            targets: VecDeque::new(),
            serial: 0,
            private: private::Parent::default(),
            last_sequence: Host::clipboard_sequence(),
        };
        worker.send(status())?;
        let mut initial = configuration(backend, None);
        initial.push(backend.fresh.into());
        bookmark(&mut initial, position);
        worker.send(initial)?;
        if paused {
            worker.send(Frame::new(vec![PAUSED, 1]))?;
        }
        backend
            .secrets
            .send(secrets::Command::List)
            .map_err(|_| Error::Stopped)?;
        Ok(worker)
    }
    fn send(&self, f: Frame) -> Result<()> {
        super::transport::deliver(&self.peer.tx, f).map_err(|error| match error {
            mpsc::TrySendError::Full(f)
                if !matches!(f.first().copied(), Some(LOCK | PROTECTED | STOP | CONFIG)) =>
            {
                Error::Busy
            }
            _ => Error::Stopped,
        })
    }
    fn close(&mut self) {
        let _ = self.send(frame(STOP));
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(5) {
            if !matches!(self.process.try_wait(), Ok(None)) {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
    }
    fn open(&mut self, event: Event, reused: bool) -> Result<()> {
        let seq = Host::clipboard_sequence();
        let serial = self.serial.wrapping_add(1);
        let (op, target, sequence, extra) = match event {
            Event::Hotkey(target) => (HOTKEY, target, seq, None),
            Event::Settings(t) => (
                SETTINGS,
                t.unwrap_or_else(|_| Target::detached()),
                seq,
                None,
            ),
            Event::Wake(t) => (WAKE, t.unwrap_or_else(|_| Target::detached()), seq, None),
            Event::TrayToggle {
                target,
                shell_press,
            } => (
                TRAY,
                target.unwrap_or_else(|_| Target::detached()),
                seq,
                Some(shell_press.map_or(u64::MAX, |p| p.elapsed().as_millis() as u64)),
            ),
            Event::ItemHotkey {
                target,
                sequence,
                id,
            } => (ITEM, target, sequence, Some(id as u64)),
            Event::PlainHotkey { target, sequence } => (PLAIN, target, sequence, None),
            Event::QueueHotkey { target, sequence } => (QUEUE, target, sequence, None),
            Event::ImportDitto => {
                self.send(frame_u64(IMPORT, serial))?;
                self.serial = serial;
                self.pending = None;
                return Ok(());
            }
            _ => return Err(Error::Unsupported),
        };
        let mut f = frame(op);
        number(&mut f, serial);
        number(&mut f, sequence.into());
        for component in target.window_identity() {
            number(&mut f, component);
        }
        if let Some(v) = extra {
            number(&mut f, v);
        }
        let sent = self.send(f);
        if matches!(sent, Err(Error::Busy)) {
            // No ticket was published. Keep the last valid retirement serial.
            return sent;
        }
        // A previous UI can be dying while its next wake is being queued.
        // Retry the popup once, never replay clipboard, import or paste actions.
        self.pending = match op {
            HOTKEY | WAKE | TRAY if reused => Some(Event::Wake(Ok(target.clone()))),
            SETTINGS if reused => Some(Event::Settings(Ok(target.clone()))),
            _ => None,
        };
        sent?;
        self.serial = serial;
        self.targets.push_back((serial, target));
        if self.targets.len() > 64 {
            self.targets.pop_front();
        }
        Ok(())
    }
    fn finish_paste(&mut self, result: Frame) -> Result<()> {
        self.paste_result = Some(result);
        flush_paste(&self.peer.tx, &mut self.paste_result)
    }
    fn paste_failed(&mut self, error: Error) -> Result<()> {
        self.finish_paste(frame_bytes(FAILED, error.to_string().as_bytes()))
    }
    fn warning(&self, op: u8, msg: &str) -> Result<()> {
        self.send(frame_bytes(op, msg.as_bytes()))
    }
    fn paste(&self, d: &Daemon, mut data: &[u8]) -> Result<()> {
        let key = take(&mut data)?;
        let sequence = take(&mut data)?.try_into().map_err(|_| invalid())?;
        let direct = byte(&mut data)? != 0;
        let mode = *MODES.get(byte(&mut data)? as usize).ok_or_else(invalid)?;
        let target = self
            .targets
            .iter()
            .find(|e| e.0 == key)
            .ok_or(Error::Stopped)?
            .1
            .clone();
        let claim = self.peer.clone();
        let hide = self.peer.clone();
        let check = target.clone();
        let guard = PasteGuard::remote(sequence, direct, move || {
            (!direct || check.is_foreground())
                && claim
                    .request(frame(CLAIM), Duration::from_millis(400))
                    .is_ok()
        });
        d.paste(target, read_item(data)?, guard, mode, move || {
            hide.request(frame(HIDE), Duration::from_secs(3))
        })
    }
    fn barrier(&self, d: &Daemon, backend: &Backend, id: u64) -> Result<()> {
        let stage = backend.stage.clone();
        let tx = self.peer.tx.clone();
        let result = d.after_captures(move |result| {
            let tx = tx.clone();
            let answer = tx.clone();
            let barrier = thread::Builder::new()
                .name("paste-barrier".into())
                .spawn(move || {
                    let ready = result.and_then(|()| {
                        let (done, rx) = mpsc::channel();
                        stage
                            .send(Stage::Barrier(done))
                            .map_err(|_| Error::Stopped)?;
                        match rx.recv_timeout(Duration::from_secs(12)) {
                            Ok(true) => Ok(()),
                            _ => Err(Error::Invalid(crate::t::dependency_failed())),
                        }
                    });
                    let _ = reply(&answer, id, ready);
                });
            if barrier.is_err() {
                let _ = reply(&tx, id, Err(Error::Stopped));
            }
            true
        });
        if result.is_err() {
            reply(&self.peer.tx, id, result)?;
        }
        Ok(())
    }
    fn handle(&mut self, backend: &mut Backend, f: Frame) -> Result<Flow> {
        let BackendDaemon::Local(d) = &backend.daemon else {
            return Err(Error::Stopped);
        };
        let mut body = &f[..];
        let op = byte(&mut body)?;
        let tx = &self.peer.tx;
        match op {
            READY => {
                backend.fresh = false;
                self.starting = None;
            }
            OPEN_CAPSULE => {
                end(body)?;
                self.open(Event::Wake(Target::snapshot()), true)?;
            }
            CHECK_UPDATES => {
                end(body)?;
                let _ = backend.ui.try_send(Message::System(Event::CheckUpdates));
            }
            ACTIVATED => {
                if take(&mut body)? == self.serial {
                    self.pending = None;
                }
            }
            RETIRE => {
                if self.starting.is_none() && take(&mut body)? == self.serial {
                    return Ok(Flow::Retire(read_bookmark(body)?));
                }
            }
            RESTART => return Ok(Flow::Stop),
            REPLY => self.peer.complete(body)?,
            BARRIER => self.barrier(d, backend, ticket(&mut body)?)?,
            BIND => {
                let request = ticket(&mut body)?;
                let id = take(&mut body)? as i64;
                let key = if body.is_empty() {
                    None
                } else {
                    Some(string(&mut body)?.parse()?)
                };
                let result = d.controls().bind(id, key);
                if result.is_ok() {
                    self.bindings.insert(id);
                }
                reply(tx, request, result)?;
            }
            RELOAD => {
                let id = take(&mut body)?;
                let expected = string(&mut body)?;
                let next = string(&mut body)?;
                end(body)?;
                if let Err(e) = backend.watcher.propose(id, expected, next) {
                    self.send(rejected(id, &e.to_string()))?;
                }
            }
            OCR => {
                let id = take(&mut body)? as i64;
                let digest = block(&mut body)?;
                let how = *RECOGNITION
                    .get(byte(&mut body)? as usize)
                    .ok_or_else(invalid)?;
                let sequence = take(&mut body)?;
                end(body)?;
                let reader = &mut backend.history.recheck;
                let key = reader.get().and_then(|db| db.key(id));
                reader.close();
                let unchanged = || {
                    how != media::Recognition::Copy
                        || sequence == u64::from(Host::clipboard_sequence())
                };
                if let Ok(key) = key
                    && key.content_digest() == digest
                    && unchanged()
                    && how != media::Recognition::Automatic
                {
                    backend
                        .history
                        .media
                        .recognize_selected(key, how, &backend.config);
                    if !unchanged() {
                        backend.history.media.retire_ui();
                    }
                } else {
                    self.warning(WARNING, crate::t::dependency_failed())?;
                }
            }
            MEDIA_INVALIDATE => backend.history.media.retire_ui(),
            TOGGLE_PAUSE => d.controls().toggle_pause(),
            MENU => {
                #[cfg(target_os = "macos")]
                d.controls().refresh_menu();
            }
            NOTIFY => d.controls().notify(&string(&mut body)?),
            INVALIDATE => {
                d.invalidate_captures();
                backend.history.media.invalidate();
            }
            DROP => {
                let mut paths = Vec::new();
                while !body.is_empty() {
                    if paths.len() >= 65536 {
                        return Err(invalid().into());
                    }
                    paths.push(read_path(&mut body)?);
                }
                if let Err(e) = d.drop_files(paths) {
                    self.warning(WARNING, &e.to_string())?;
                }
            }
            COPY | GUARDED => {
                let content = if op == COPY {
                    let tag = byte(&mut body)?;
                    ClipboardCopy::Item(read_item(body)?, tag)
                } else {
                    let permit = CopyPermit {
                        peer: self.peer.clone(),
                        id: take(&mut body)?,
                    };
                    ClipboardCopy::Guarded(read_item(body)?, Box::new(move || permit.current()))
                };
                if let Err(e) = d.copy(content) {
                    self.warning(WARNING, &e.to_string())?;
                }
            }
            PASTE => {
                if let Err(e) = self.paste(d, body) {
                    self.paste_failed(e)?;
                }
            }
            200..=219 => self.private.request(&f, &backend.secrets, d)?,
            _ => return Err(invalid().into()),
        }
        Ok(Flow::Continue)
    }
    fn housekeep(&mut self, backend: &Backend) -> Result<()> {
        self.private.check_session(&backend.secrets);
        flush_paste(&self.peer.tx, &mut self.paste_result)?;
        let seq = Host::clipboard_sequence();
        if self.last_sequence != seq {
            self.send(status())?;
            self.last_sequence = seq;
        }
        if self
            .starting
            .is_some_and(|t| t.elapsed() >= Duration::from_secs(20))
            || self.process.try_wait()?.is_some()
        {
            return Err(Error::Stopped);
        }
        Ok(())
    }
}

struct CopyPermit {
    peer: Peer,
    id: u64,
}
impl CopyPermit {
    fn current(&self) -> bool {
        self.peer
            .request(frame_u64(AUTHORIZE, self.id), Duration::from_millis(400))
            .is_ok()
    }
}
impl Drop for CopyPermit {
    fn drop(&mut self) {
        let _ = send(&self.peer.tx, frame_u64(RELEASE, self.id));
    }
}

enum Flow {
    Continue,
    Retire(Option<crate::history::Bookmark>),
    Stop,
}

#[derive(Default)]
struct Session {
    bookmark: Option<crate::history::Bookmark>,
    protected: BTreeSet<i64>,
    rebind: BTreeSet<i64>,
    worker: Option<Worker>,
    worker_serial: u64,
    paused: bool,
    prune: Option<Instant>,
    checks: updates::Checks,
    next_check: Option<Instant>,
    available: Option<updates::Release>,
    conflict: Option<String>,
}
impl Session {
    fn disconnect(&mut self, backend: &Backend) {
        if let Some(mut worker) = self.worker.take() {
            // Reconcile after a crash between native registration and commit.
            // Keep a full writer queue from blocking the AppKit event loop.
            self.rebind.append(&mut worker.bindings);
            drop(worker);
            backend.history.media.retire_ui();
            let _ = backend.secrets.send(secrets::Command::Lock);
        }
    }
    fn reconcile(&mut self, jobs: &async_channel::Sender<Job>) {
        if !self.rebind.is_empty()
            && let Err(async_channel::TrySendError::Full(Job::SyncBindings(pending))) =
                jobs.try_send(Job::SyncBindings(std::mem::take(&mut self.rebind)))
        {
            self.rebind = pending;
        }
    }
    fn ensure_worker(
        &mut self,
        backend: &Backend,
        events: &mpsc::SyncSender<OwnerEvent>,
    ) -> Result<bool> {
        if self
            .worker
            .as_mut()
            .is_some_and(|w| !matches!(w.process.try_wait(), Ok(None)))
        {
            self.disconnect(backend);
        }
        let reused = self.worker.is_some();
        if !reused {
            self.worker_serial = self.worker_serial.wrapping_add(1);
            let worker = Worker::start(
                self.worker_serial,
                backend,
                self.paused,
                self.bookmark,
                events.clone(),
            )?;
            self.bookmark = None;
            if !self.protected.is_empty() {
                let mut f = frame(PROTECTED);
                for id in &self.protected {
                    number(&mut f, *id as u64);
                }
                worker.send(f)?;
            }
            if let Some(reason) = self.conflict.take() {
                worker.warning(HOTKEY_CONFLICT, &reason)?;
            }
            if let Some(release) = self.available.take() {
                worker.send(release_frame(&release))?;
            }
            self.worker = Some(worker);
        }
        Ok(reused)
    }
    fn activate(
        &mut self,
        backend: &Backend,
        event: Event,
        events: &mpsc::SyncSender<OwnerEvent>,
    ) -> Result<()> {
        let reused = self.ensure_worker(backend, events)?;
        let worker = self.worker.as_mut().ok_or(Error::Stopped)?;
        if let Err(e) = worker.open(event, reused) {
            if matches!(e, Error::Busy) {
                return Err(e);
            }
            if let Some(retry) = worker.pending.take() {
                self.disconnect(backend);
                return self.activate(backend, retry, events);
            }
            return Err(e);
        }
        Ok(())
    }
    fn forward(&self, f: Frame) -> Result<()> {
        if let Some(w) = &self.worker {
            w.send(f)?;
        }
        Ok(())
    }
    fn protect(&mut self, id: i64) -> Result<()> {
        // Sensitive OCR is never indexed. Keep the ID across UI restarts.
        if self.protected.insert(id) {
            self.forward(frame_u64(PROTECTED, id as u64))?;
        }
        Ok(())
    }
    fn notify(&self, d: &Daemon, msg: &str) -> Result<()> {
        if let Some(w) = &self.worker {
            w.warning(WARNING, msg)
        } else {
            d.controls().notify(msg);
            Ok(())
        }
    }
    fn message(
        &mut self,
        backend: &mut Backend,
        message: Message,
        events: &mpsc::SyncSender<OwnerEvent>,
    ) -> Result<bool> {
        let BackendDaemon::Local(d) = &backend.daemon else {
            return Err(Error::Stopped);
        };
        match message {
            Message::System(
                event @ (Event::Hotkey(_)
                | Event::Settings(_)
                | Event::Wake(_)
                | Event::TrayToggle { .. }
                | Event::QueueHotkey { .. }
                | Event::PlainHotkey { .. }
                | Event::ItemHotkey { .. }
                | Event::ImportDitto),
            ) => {
                self.activate(backend, event, events)?;
            }
            Message::System(Event::Stopped) => return Ok(false),
            Message::System(Event::SessionLocked) => {
                self.bookmark = None;
                if let Some(w) = &mut self.worker {
                    w.pending = None;
                    w.private.revoke();
                }
                backend.history.media.invalidate();
                let _ = backend.secrets.send(secrets::Command::Lock);
                self.forward(frame(LOCK))?;
            }
            Message::System(Event::Ignored(reason))
                if backend.config.policy.privacy.options().notify_skips =>
            {
                if let Some(category) = crate::t::privacy_rules::category(reason) {
                    let _ = backend
                        .ui
                        .try_send(Message::Notice(crate::t::privacy_rules::skipped(category)));
                }
            }
            Message::UpdateStatus(status) => {
                self.available = None;
                use crate::updates::Status;
                if let Some(w) = &self.worker {
                    w.send(frame(match status {
                        Status::Checking => UPDATE_CHECKING,
                        Status::Failed => UPDATE_FAILED,
                        Status::Current => UPDATE_CURRENT,
                    }))?;
                } else {
                    d.controls().notify(status.text());
                }
            }
            Message::Notice(text) => {
                if let Some(w) = &self.worker {
                    w.warning(NOTICE, &text)?;
                } else {
                    d.controls().notify(&text);
                }
            }
            Message::AutomaticCheck | Message::System(Event::CheckUpdates) => {
                let manual = matches!(message, Message::System(_));
                // The macOS menu has no notification surface when the UI is
                // unloaded. Show manual feedback in the HUD, keeping history hidden.
                #[cfg(target_os = "macos")]
                if manual {
                    self.ensure_worker(backend, events)?;
                }
                self.checks.request(
                    manual,
                    backend.config.check_for_updates,
                    &backend.paths.current,
                    &backend.ui,
                    None,
                );
            }
            Message::Checked(result) => {
                self.checks.complete(
                    result,
                    backend.config.check_for_updates,
                    &backend.paths.current,
                    &backend.ui,
                    None,
                );
            }
            Message::Available(release) => {
                if let Some(w) = &self.worker {
                    w.send(release_frame(&release))?;
                } else {
                    self.available = Some(release);
                }
            }
            Message::System(Event::Paused(paused)) => {
                if self.worker.is_none() {
                    d.controls().notify(crate::pause_label(paused));
                }
                self.paused = paused;
                self.forward(Frame::new(vec![PAUSED, paused.into()]))?;
            }
            Message::System(Event::PauseHotkey) => {
                if self.worker.is_some() {
                    self.forward(frame(PAUSE_KEY))?;
                } else {
                    d.controls().toggle_pause();
                }
            }
            Message::PreferenceFailed(id, reason) => self.forward(rejected(id, &reason))?,
            Message::System(Event::Configured(revision, cfg)) => {
                backend.history.media.invalidate();
                set_language(Host::resolve_language(cfg.language));
                #[cfg(target_os = "macos")]
                if cfg.language != backend.config.language {
                    d.controls().refresh_menu();
                }
                let _ = backend.secrets.send(secrets::Command::Configure(
                    cfg.ephemeral_ttl,
                    cfg.vault_timeout,
                ));
                if cfg.check_for_updates != backend.config.check_for_updates {
                    self.next_check = cfg
                        .check_for_updates
                        .then(|| Instant::now() + updates::FIRST_CHECK);
                }
                if !cfg.remember_history_position
                    || cfg.hide_pinned != backend.config.hide_pinned
                    || cfg.policy.privacy != backend.config.policy.privacy
                {
                    self.bookmark = None;
                }
                backend.config = *cfg;
                self.forward(configuration(backend, revision))?;
                self.prune = Some(Instant::now());
            }
            Message::System(Event::OpenLogs) => {
                let _ = Host::open_logs(&backend.paths.current);
            }
            Message::System(Event::Copied(tag)) => self.forward(Frame::new(vec![COPIED, tag]))?,
            Message::System(Event::Pasted { item, outcome, .. }) => {
                let mut f = frame(PASTED);
                number(&mut f, item.last_used_at_ms as u64);
                f.push(tag(&OUTCOMES, outcome)?);
                if let Some(w) = &mut self.worker {
                    w.finish_paste(f)?;
                }
            }
            Message::System(Event::PasteFailed(e)) => {
                if let Some(w) = &mut self.worker {
                    w.paste_failed(e)?;
                }
            }
            Message::System(Event::Warning(e)) => self.notify(d, &e.to_string())?,
            Message::Error(e) => self.notify(d, &e)?,
            Message::Private(secrets::Update::Error(reason)) => self.notify(d, &reason)?,
            Message::SecretCommand(cmd) => {
                if backend.secrets.send(cmd).is_err() {
                    self.notify(d, &Error::Stopped.to_string())?;
                }
            }
            Message::CopyOcrResult(copy) => {
                if let Err(e) = d.copy(copy.into_clipboard()) {
                    self.notify(d, &e.to_string())?;
                }
            }
            Message::Thumbnail(media::RowImage::Private(id)) => self.protect(id)?,
            Message::Private(update) => {
                if let Some(w) = &mut self.worker {
                    w.private.update(update, &w.peer.tx, d)?;
                }
            }
            Message::Captured(id, image) => {
                if image && backend.config.ocr_enabled && crate::capabilities().offline_ocr {
                    backend.history.media.recognize(
                        id,
                        media::Recognition::Automatic,
                        &backend.config,
                    );
                }
                let mut f = frame(REFRESH);
                number(&mut f, id as u64);
                self.forward(f)?;
                if self.prune.is_none() {
                    self.prune = Some(Instant::now() + Duration::from_millis(750));
                }
            }
            Message::Changed => self.forward(frame(REFRESH))?,
            Message::Recognized(result) => {
                if backend.jobs.try_send(Job::Index(result)).is_err() {
                    self.notify(d, &Error::Busy.to_string())?;
                }
            }
            Message::Indexed(id, empty, how) => {
                let mut f = frame(INDEXED);
                number(&mut f, id as u64);
                f.push(u8::from(empty));
                f.push(tag(&RECOGNITION, how)?);
                self.forward(f)?;
            }
            _ => {}
        }
        Ok(true)
    }
}

fn join_worker(worker: thread::JoinHandle<()>) -> thread::Result<()> {
    // A queued history job can be waiting for a synchronous Carbon callback.
    // The headless owner has no GPUI run loop to make progress for it.
    #[cfg(target_os = "macos")]
    while !worker.is_finished() && Host::drain_main_once() {}
    worker.join()
}

pub(crate) fn run(mut backend: Backend) -> gpui_kit::Result<()> {
    let BackendDaemon::Local(d) = &mut backend.daemon else {
        return Err(Error::Stopped.into());
    };
    d.stop_on_ctrl_c()?;
    crate::bridge(
        d,
        backend.ui.clone(),
        backend.ui.clone(),
        backend.paths.current.join("capture.log"),
    )?;
    let conflict = d.status().hotkey_error.take();
    if let Some(reason) = &conflict {
        d.controls().notify(reason);
    }
    let mut session = Session {
        conflict,
        next_check: backend
            .config
            .check_for_updates
            .then(|| Instant::now() + updates::FIRST_CHECK),
        prune: Some(Instant::now() + Duration::from_secs(2)),
        ..Default::default()
    };
    // IPC frames may contain entire clips. Apply backpressure at the pipe reader.
    let (tx, rx) = mpsc::sync_channel(super::transport::CAPACITY);
    let msg_tx = tx.clone();
    let messages = backend.messages.clone();
    thread::Builder::new()
        .name("owner-events".into())
        .spawn(move || {
            while let Ok(event) = messages.recv_blocking() {
                if msg_tx.send(OwnerEvent::Message(event)).is_err() {
                    break;
                }
            }
        })?;
    let mut next_age = Instant::now() + Duration::from_secs(900);
    let handle_worker_failure =
        |session: &mut Session, backend: &Backend, events: &mpsc::SyncSender<OwnerEvent>| {
            let retry = session.worker.as_mut().and_then(|w| w.pending.take());
            session.disconnect(backend);
            if let Some(wake) = retry
                && let Err(e) = session.activate(backend, wake, events)
                && let BackendDaemon::Local(d) = &backend.daemon
            {
                session.disconnect(backend);
                d.controls().notify(&e.to_string());
            }
        };
    loop {
        #[cfg(target_os = "macos")]
        Host::dispatch_cli_events();
        session.reconcile(&backend.jobs);
        if let Some(w) = &mut session.worker {
            match w.housekeep(&backend) {
                Ok(()) | Err(Error::Busy) => {}
                Err(_) => handle_worker_failure(&mut session, &backend, &tx),
            }
        }
        let now = Instant::now();
        if session.next_check.is_some_and(|at| now >= at) {
            session.next_check = Some(now + updates::DAY);
            let _ = backend.ui.try_send(Message::AutomaticCheck);
        }
        if now >= next_age {
            next_age = now + Duration::from_secs(900);
            session.prune = Some(now);
        }
        if session.prune.is_some_and(|due| due <= now) {
            let c = &backend.config;
            if session.worker.is_none() && (c.max_items != 0 || c.max_days != 0) {
                let _ = backend.jobs.try_send(Job::Prune(c.max_items, c.max_days));
            }
            session.prune = None;
        }
        // Native messages and IPC wake the owner directly. While a worker is
        // connected, also check its session, clipboard sequence and pending replies.
        let mut next_deadline = next_age;
        if let Some(at) = session.next_check {
            next_deadline = next_deadline.min(at);
        }
        if let Some(at) = session.prune {
            next_deadline = next_deadline.min(at);
        }
        if !session.rebind.is_empty() {
            next_deadline = next_deadline.min(now + Duration::from_millis(250));
        }
        if cfg!(target_os = "macos") {
            next_deadline = next_deadline.min(now + Duration::from_millis(10));
        } else if session.worker.is_some() {
            next_deadline = next_deadline.min(now + Duration::from_millis(250));
        }
        let wait = next_deadline.saturating_duration_since(now);
        match rx.recv_timeout(wait) {
            Ok(OwnerEvent::Message(message)) => match session.message(&mut backend, message, &tx) {
                Ok(false) => break,
                Err(e) => {
                    if !matches!(e, Error::Busy) {
                        session.disconnect(&backend);
                    }
                    if let BackendDaemon::Local(d) = &backend.daemon {
                        d.controls().notify(&e.to_string());
                    }
                }
                _ => {}
            },
            Ok(OwnerEvent::Frame(id, frame)) => {
                if let Some(w) = &mut session.worker
                    && w.id == id
                {
                    match w.handle(&mut backend, frame) {
                        Ok(Flow::Stop) => break,
                        Ok(Flow::Retire(_)) if session.checks.manual_pending() => {}
                        Ok(Flow::Retire(position)) => {
                            session.bookmark =
                                position.filter(|_| backend.config.remember_history_position);
                            w.close();
                            session.disconnect(&backend);
                        }
                        Ok(Flow::Continue) | Err(Error::Busy) => {}
                        Err(_) => handle_worker_failure(&mut session, &backend, &tx),
                    }
                }
            }
            Ok(OwnerEvent::WorkerClosed(id)) => {
                if session.worker.as_ref().is_some_and(|w| w.id == id) {
                    handle_worker_failure(&mut session, &backend, &tx);
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    // The owner is releasing all native registrations. Do not queue a new
    // binding reconciliation on the way out.
    if let Some(mut w) = session.worker.take() {
        w.private.revoke();
        w.close();
    }
    backend.history.media.invalidate();
    let _ = backend.secrets.send(secrets::Command::Lock);
    drop(backend.watcher);
    backend.history.stopping.store(true, Ordering::Release);
    drop(backend.daemon);
    drop(backend.secrets);
    drop(backend.stage);
    let prepared = join_worker(backend.preparer);
    backend.jobs.close();
    let private = backend
        .vault_thread
        .map(thread::JoinHandle::join)
        .transpose();
    prepared
        .and(private)
        .and(join_worker(backend.history.writer))
        .map_err(|_| Error::Stopped)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protected_ids_survive_large_batches_and_repeated_ocr_without_a_worker() -> Result<()> {
        let mut session = Session::default();
        for id in 1..=4097 {
            session.protect(id)?;
        }
        session.protect(4097)?;
        assert_eq!(session.protected, (1..=4097).collect());
        Ok(())
    }

    #[test]
    fn paste_completion_survives_a_full_ui_queue_exactly_once() -> Result<()> {
        let (tx, rx) = mpsc::sync_channel(1);
        for op in [PASTED, FAILED] {
            tx.send(frame(STATUS)).unwrap();
            let mut pending = Some(frame(op));
            flush_paste(&tx, &mut pending)?;
            assert_eq!(rx.try_recv().unwrap()[0], STATUS);
            flush_paste(&tx, &mut pending)?;
            flush_paste(&tx, &mut pending)?;
            assert_eq!(rx.try_recv().unwrap()[0], op);
            assert!(rx.try_recv().is_err());
        }
        Ok(())
    }

    #[test]
    fn disconnected_workers_reconcile_bindings_without_blocking_the_event_loop() {
        let (jobs, work) = async_channel::bounded(1);
        assert!(jobs.try_send(Job::Prune(10, 0)).is_ok());
        let mut session = Session::default();
        session.rebind.insert(11);
        session.reconcile(&jobs);
        session.rebind.insert(12);
        assert!(matches!(work.try_recv(), Ok(Job::Prune(10, 0))));
        session.reconcile(&jobs);
        assert!(
            matches!(work.try_recv(), Ok(Job::SyncBindings(ids)) if ids == BTreeSet::from([11, 12]))
        );
        assert!(session.rebind.is_empty());
    }
}
