//! Headless profile owner. No GPUI application, font system or renderer is
//! constructed here. Native events keep flowing while a worker warms up.
use super::{Link, private, proxy::BackendDaemon, supervisor, wire::*};
use crate::{
    Backend, ClipboardCopy, Daemon, Event, Host, Job, Message, PasteGuard, Stage, Target, media,
    secrets,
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

struct Worker {
    starting: Option<Instant>,
    pending: Option<Event>,
    bindings: BTreeSet<i64>,
    process: Child,
    peer: Peer,
    incoming: mpsc::Receiver<Frame>,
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
    fn start(backend: &Backend, paused: bool) -> Result<Self> {
        let (process, Link { tx, rx }) = supervisor::spawn(&backend.paths)?;
        let worker = Self {
            starting: Some(Instant::now()),
            pending: None,
            bindings: BTreeSet::new(),
            process,
            peer: Peer::new(tx),
            incoming: rx,
            targets: VecDeque::new(),
            serial: 0,
            private: private::Parent::default(),
            last_sequence: Host::clipboard_sequence(),
        };
        worker.send(status())?;
        worker.send(configuration(backend, None))?;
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
                let mut f = frame(IMPORT);
                number(&mut f, serial);
                self.send(f)?;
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
    fn warning(&self, op: u8, msg: &str) -> Result<()> {
        let mut f = frame(op);
        bytes(&mut f, msg.as_bytes());
        self.send(f)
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
            READY => self.starting = None,
            ACTIVATED => {
                if take(&mut body)? == self.serial {
                    self.pending = None;
                }
            }
            RETIRE => {
                if self.starting.is_none() && take(&mut body)? == self.serial {
                    return Ok(Flow::Retire);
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
                    backend.history.media.recognize_selected(
                        key,
                        how,
                        backend.config.sensitive_policy,
                    );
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
                    ClipboardCopy::Item(read_item(body)?)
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
                    self.warning(FAILED, &e.to_string())?;
                }
            }
            200..=219 => self.private.request(&f, &backend.secrets, d)?,
            _ => return Err(invalid().into()),
        }
        Ok(Flow::Continue)
    }
    fn pump(&mut self, backend: &mut Backend) -> Result<Flow> {
        self.private.check_session(&backend.secrets);
        let seq = Host::clipboard_sequence();
        if self.last_sequence != seq {
            self.send(status())?;
            self.last_sequence = seq;
        }
        for _ in 0..32 {
            match self.incoming.try_recv() {
                Ok(f) => match self.handle(backend, f)? {
                    Flow::Continue => {}
                    other => return Ok(other),
                },
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => return Err(Error::Stopped),
            }
        }
        if self
            .starting
            .is_some_and(|t| t.elapsed() >= Duration::from_secs(20))
            || self.process.try_wait()?.is_some()
        {
            return Err(Error::Stopped);
        }
        Ok(Flow::Continue)
    }
}

struct CopyPermit {
    peer: Peer,
    id: u64,
}
impl CopyPermit {
    fn current(&self) -> bool {
        let mut f = frame(AUTHORIZE);
        number(&mut f, self.id);
        self.peer.request(f, Duration::from_millis(400)).is_ok()
    }
}
impl Drop for CopyPermit {
    fn drop(&mut self) {
        let mut f = frame(RELEASE);
        number(&mut f, self.id);
        let _ = send(&self.peer.tx, f);
    }
}

enum Flow {
    Continue,
    Retire,
    Stop,
}

#[derive(Default)]
struct Session {
    protected: BTreeSet<i64>,
    worker: Option<Worker>,
    paused: bool,
    prune: Option<Instant>,
}
impl Session {
    fn disconnect(&mut self, backend: &Backend) {
        if let Some(mut worker) = self.worker.take() {
            let bindings = std::mem::take(&mut worker.bindings);
            drop(worker);
            backend.history.media.retire_ui();
            let _ = backend.secrets.send(secrets::Command::Lock);
            if !bindings.is_empty() {
                // Settle OS registrations against committed SQLite state even
                // if the UI died between native registration and the write.
                let _ = backend.jobs.send_blocking(Job::SyncBindings(bindings));
            }
        }
    }
    fn activate(&mut self, backend: &Backend, event: Event) -> Result<()> {
        if self
            .worker
            .as_mut()
            .is_some_and(|w| !matches!(w.process.try_wait(), Ok(None)))
        {
            self.disconnect(backend);
        }
        let reused = self.worker.is_some();
        if !reused {
            let worker = Worker::start(backend, self.paused)?;
            if !self.protected.is_empty() {
                let mut f = frame(PROTECTED);
                for id in &self.protected {
                    number(&mut f, *id as u64);
                }
                worker.send(f)?;
            }
            self.worker = Some(worker);
        }
        let worker = self.worker.as_mut().ok_or(Error::Stopped)?;
        if let Err(e) = worker.open(event, reused) {
            if matches!(e, Error::Busy) {
                return Err(e);
            }
            if let Some(retry) = worker.pending.take() {
                self.disconnect(backend);
                return self.activate(backend, retry);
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
    fn notify(&self, d: &Daemon, msg: &str) -> Result<()> {
        if let Some(w) = &self.worker {
            w.warning(WARNING, msg)
        } else {
            d.controls().notify(msg);
            Ok(())
        }
    }
    fn message(&mut self, backend: &mut Backend, message: Message) -> Result<bool> {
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
                self.activate(backend, event)?;
            }
            Message::System(Event::Stopped) => return Ok(false),
            Message::System(Event::SessionLocked) => {
                if let Some(w) = &mut self.worker {
                    w.pending = None;
                    w.private.revoke();
                }
                backend.history.media.invalidate();
                let _ = backend.secrets.send(secrets::Command::Lock);
                self.forward(frame(LOCK))?;
            }
            Message::System(Event::Paused(paused)) => {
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
                let _ = backend.secrets.send(secrets::Command::Configure(
                    cfg.ephemeral_ttl,
                    cfg.vault_timeout,
                ));
                backend.config = *cfg;
                self.forward(configuration(backend, revision))?;
                self.prune = Some(Instant::now());
            }
            Message::System(Event::OpenLogs) => {
                let _ = Host::open_logs(&backend.paths.current);
            }
            Message::System(Event::Copied) => self.forward(frame(COPIED))?,
            Message::System(Event::Pasted { item, outcome, .. }) => {
                let mut f = frame(PASTED);
                number(&mut f, item.last_used_at_ms as u64);
                f.push(tag(&OUTCOMES, outcome)?);
                self.forward(f)?;
            }
            Message::System(Event::PasteFailed(e)) => {
                if let Some(w) = &self.worker {
                    w.warning(FAILED, &e.to_string())?;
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
            Message::Thumbnail(media::RowImage::Private(id)) => {
                self.protected.insert(id);
                let mut f = frame(PROTECTED);
                number(&mut f, id as u64);
                self.forward(f)?;
            }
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
                        backend.config.sensitive_policy,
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
    if let Some(reason) = d.status().hotkey_error.take() {
        d.controls().notify(&reason);
    }
    let mut session = Session {
        prune: Some(Instant::now() + Duration::from_secs(2)),
        ..Default::default()
    };
    let (tx, rx) = mpsc::channel();
    let messages = backend.messages.clone();
    thread::Builder::new()
        .name("owner-events".into())
        .spawn(move || {
            while let Ok(event) = messages.recv_blocking() {
                if tx.send(event).is_err() {
                    break;
                }
            }
        })?;
    let mut age = Instant::now();
    loop {
        #[cfg(target_os = "macos")]
        Host::dispatch_cli_events();
        if let Some(w) = &mut session.worker {
            match w.pump(&mut backend) {
                Ok(Flow::Stop) => break,
                Ok(Flow::Retire) => {
                    w.close();
                    session.disconnect(&backend);
                }
                Ok(Flow::Continue) | Err(Error::Busy) => {}
                Err(_) => {
                    let retry = w.pending.take();
                    session.disconnect(&backend);
                    if let Some(wake) = retry
                        && let Err(e) = session.activate(&backend, wake)
                        && let BackendDaemon::Local(d) = &backend.daemon
                    {
                        session.disconnect(&backend);
                        d.controls().notify(&e.to_string());
                    }
                }
            }
        }
        if age.elapsed() >= Duration::from_secs(900) {
            age = Instant::now();
            session.prune = Some(age);
        }
        if session.prune.is_some_and(|due| due <= Instant::now()) {
            let c = &backend.config;
            if session.worker.is_none() && (c.max_items != 0 || c.max_days != 0) {
                let _ = backend.jobs.try_send(Job::Prune(c.max_items, c.max_days));
            }
            session.prune = None;
        }
        let wait = if session.worker.is_some() || cfg!(target_os = "macos") {
            10
        } else {
            250
        };
        match rx.recv_timeout(Duration::from_millis(wait)) {
            Ok(message) => match session.message(&mut backend, message) {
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
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    if let Some(w) = &mut session.worker {
        w.close();
    }
    session.disconnect(&backend);
    drop(backend.watcher);
    backend.history.stopping.store(true, Ordering::Release);
    drop(backend.daemon);
    drop(backend.stage);
    let prepared = backend.preparer.join();
    backend.jobs.close();
    prepared
        .and(backend.history.writer.join())
        .map_err(|_| Error::Stopped)?;
    Ok(())
}
