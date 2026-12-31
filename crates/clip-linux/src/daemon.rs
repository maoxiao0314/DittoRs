use std::{
    io::Write,
    os::unix::net::UnixStream,
    path::PathBuf,
    sync::{
        Arc, Weak,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc::{self, Receiver, Sender},
    },
    thread::{self, JoinHandle},
    time::Instant,
};

use crate::{
    Event, Instance, Linux, MONITOR, Offer, Payload, SEQUENCE, TRAY, is_wayland, mime, selection,
    tray::{self, Tray},
    wayland,
    x11::{self, Hotkeys, Target},
};
use clip_core::privacy;
pub use clip_platform::engine::CapturePermit as Permit;
use clip_platform::engine::{
    CaptureGate, Engine, OsEffect, OsEvent, WorkerThread, dispatch, paste_event,
};
use clip_platform::{
    Captured, Clipboard, ClipboardCopy, Config, Desktop, Error, Foreground, Hotkey, PasteGuard,
    PasteMode, PasteOutcome, Permit as _, Platform, Result, Status,
};
use zeroize::Zeroize;

type Capture = clip_platform::CaptureSink<Linux>;
type Task = Box<dyn FnOnce(&Worker) -> Result<()> + Send>;

#[derive(Default)]
struct Gate {
    capture: CaptureGate,
    reading: AtomicBool,
    // Bound pre-classification work independently of permits held by history writers.
    queued: AtomicUsize,
}

struct Source {
    permit: Permit,
    config: Arc<Config>,
    app: String,
}

impl Source {
    fn new(gate: &CaptureGate, app: String) -> Result<Self> {
        let (permit, config) = gate.admit()?;
        Ok(Self {
            permit,
            config,
            app,
        })
    }
}

pub(super) struct Sink {
    gate: Arc<Gate>,
    engine: Engine,
    clock: Instant,
    incoming: Option<Source>,
    events: Sender<Event>,
    work: Sender<Job>,
    watch: bool,
    #[cfg(test)]
    raw: Option<Sender<Offer>>,
}

impl Sink {
    pub(super) fn changed(&mut self) -> u32 {
        self.finish();
        SEQUENCE.fetch_add(1, Ordering::AcqRel).wrapping_add(1)
    }
    pub(super) fn written(&mut self) -> u32 {
        let sequence = self.changed();
        self.engine
            .writes
            .record(self.clock.elapsed(), sequence, None);
        sequence
    }
    pub(super) fn begin(&mut self, sequence: u32, app: String) -> bool {
        let Ok(mut source) = Source::new(&self.gate.capture, app) else {
            if self.gate.capture.generation().is_some() {
                self.ignored("capture_backpressure");
            }
            return false;
        };
        let policy = &source.config.policy;
        // Check the original identity before redacting untrusted X11 metadata.
        if policy.capture_delay(&source.app, &[]).is_none() {
            self.ignored("source_policy");
            return false;
        }
        if source.app.chars().any(char::is_control) || policy.privacy.detect(&source.app).is_some()
        {
            source.app.zeroize();
            if policy.ignore_unknown_source {
                self.ignored("source_policy");
                return false;
            }
        }
        let generation = source.permit.generation;
        let effects = self.engine.handle(
            self.clock.elapsed(),
            OsEvent::Changed {
                sequence,
                generation,
            },
        );
        if !effects
            .iter()
            .any(|e| matches!(e, OsEffect::ReadClipboard { .. }))
        {
            return false;
        }
        self.incoming = Some(source);
        self.gate.reading.store(true, Ordering::Release);
        true
    }
    pub(super) fn enabled(&self) -> bool {
        self.incoming
            .as_ref()
            .is_some_and(|s| s.permit.is_current())
    }
    pub(super) fn respect_markers(&self) -> bool {
        self.incoming
            .as_ref()
            .is_none_or(|s| s.config.policy.privacy.options().system_markers)
    }
    pub(super) fn limits(&self) -> (usize, usize) {
        self.incoming
            .as_ref()
            .map(|s| {
                let policy = &s.config.policy;
                (policy.max_format_bytes, policy.max_total_bytes)
            })
            .unwrap_or_default()
    }
    pub(super) fn finish(&mut self) {
        self.incoming = None;
        self.gate.reading.store(false, Ordering::Release);
    }
    pub(super) fn receive(&mut self, seq: u32, data: Offer) {
        let data = Payload(data);
        if let Some(mut source) = self.incoming.take()
            && source.permit.is_current()
        {
            self.engine.handle(
                self.clock.elapsed(),
                OsEvent::Read {
                    sequence: seq,
                    generation: source.permit.generation,
                },
            );
            #[cfg(test)]
            if let Some(raw) = &self.raw {
                let mut data = data;
                let _ = raw.send(std::mem::take(&mut data.0));
                self.finish();
                return;
            }
            // UTF-8 can expand to two bytes per byte in UTF-16. Reserve the DROPFILES
            // header and terminators too, until decoding gives us the exact payload size.
            let bytes = data.0.values().map(Vec::len).sum::<usize>();
            source
                .permit
                .shrink(bytes.saturating_mul(2).saturating_add(24));
            if self
                .gate
                .queued
                .try_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                    (n < 8).then_some(n + 1)
                })
                .is_err()
            {
                self.ignored("capture_backpressure");
            } else if self.work.send(Job::Capture(seq, data, source)).is_err() {
                self.gate.queued.fetch_sub(1, Ordering::Release);
            }
        }
        self.finish();
    }
    pub(super) fn ignored(&self, reason: &'static str) {
        let _ = self.events.send(Event::Ignored(reason));
    }
    pub(super) fn failed(&mut self, message: String) {
        self.finish();
        MONITOR.store(false, Ordering::Release);
        self.warning(message);
        if self.watch {
            let _ = self.events.send(Event::Stopped);
        }
    }
    pub(super) fn warning(&self, message: String) {
        let _ = self.events.send(Event::Warning(Error::Native(message)));
    }
}

#[cfg(test)]
pub(super) fn test_sink() -> (Sink, Receiver<Offer>) {
    let (tx, rx) = mpsc::channel();
    let gate = Arc::<Gate>::default();
    let sink = Sink {
        engine: Engine::new(gate.capture.clone()),
        gate,
        clock: Instant::now(),
        incoming: None,
        events: mpsc::channel().0,
        work: mpsc::channel().0,
        watch: false,
        raw: Some(tx),
    };
    (sink, rx)
}

type Allowed = Arc<dyn Fn() -> bool + Send + Sync>;

pub(super) struct Publication {
    allowed: Allowed,
    expected: u32,
    guard: PasteGuard<Linux>,
}

impl Publication {
    // Called only by the transport owner, after draining earlier ownership changes.
    pub(super) fn claim(self) -> Result<u32> {
        if !(self.allowed)() || Linux::clipboard_sequence() != self.expected {
            return Err(Error::ClipboardChanged);
        }
        self.guard.begin_write(self.expected)?;
        // A remote claim may block while the desktop session changes.
        (self.allowed)()
            .then_some(self.expected)
            .ok_or(Error::ClipboardChanged)
    }
}

pub(super) type WriteRequest = (Payload, Publication, Sender<Result<u32>>);

/// Wake a blocking native event loop after enqueueing a request. Both the
/// selection and hotkey owners acknowledge a request before its caller returns.
pub(super) struct RequestQueue<J> {
    jobs: Sender<J>,
    wake: UnixStream,
    thread: Option<JoinHandle<()>>,
}

impl<J: Send + 'static> RequestQueue<J> {
    pub(super) fn start(
        name: &str,
        run: impl FnOnce(UnixStream, Receiver<J>) + Send + 'static,
    ) -> Result<Self> {
        let (jobs, rx) = mpsc::channel();
        let (wake, reader) = UnixStream::pair()?;
        let thread = thread::Builder::new()
            .name(name.into())
            .spawn(move || run(reader, rx))?;
        Ok(Self {
            jobs,
            wake,
            thread: Some(thread),
        })
    }

    pub(super) fn request<R>(&self, build: impl FnOnce(Sender<Result<R>>) -> J) -> Result<R> {
        let (tx, rx) = mpsc::channel();
        dispatch(&self.jobs, build(tx))?;
        (&self.wake).write_all(&[1])?;
        rx.recv().map_err(|_| Error::Stopped)?
    }
}

impl<J> Drop for RequestQueue<J> {
    fn drop(&mut self) {
        let _ = self.wake.shutdown(std::net::Shutdown::Write);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

pub(super) type Transport = RequestQueue<WriteRequest>;

impl Transport {
    #[cfg(test)]
    pub(super) fn publish(&self, formats: Offer, expected: u32) -> Result<u32> {
        self.send(
            Payload(formats),
            Publication {
                expected,
                guard: PasteGuard::replay(expected),
                allowed: Arc::new(|| true),
            },
        )
    }

    fn send(&self, formats: Payload, publication: Publication) -> Result<u32> {
        self.request(|tx| (formats, publication, tx))
    }
}

enum Job {
    Capture(u32, Payload, Source),
    Task(Task),
    Stop,
}
struct Worker {
    events: Sender<Event>,
    gate: Arc<Gate>,
    transport: Option<Transport>,
    capture: Option<Capture>,
    tray: Option<Tray>,
}
impl Worker {
    fn publish(&self, formats: Offer, publication: Publication) -> Result<u32> {
        let formats = Payload(formats);
        self.transport
            .as_ref()
            .ok_or(Error::Unsupported)?
            .send(formats, publication)
    }
    fn run(self, rx: Receiver<Job>) {
        while let Ok(job) = rx.recv() {
            match job {
                Job::Capture(seq, data, source) => {
                    self.gate.queued.fetch_sub(1, Ordering::Release);
                    if !self.capture(seq, data, source) {
                        let _ = self.events.send(Event::Stopped);
                        break;
                    }
                }
                Job::Task(task) => {
                    if let Err(e) = task(&self) {
                        let _ = self.events.send(Event::Warning(e));
                    }
                }
                Job::Stop => break,
            }
        }
    }
    fn capture(&self, sequence: u32, mut offer: Payload, source: Source) -> bool {
        let Source {
            app,
            mut permit,
            config,
        } = source;
        if !permit.is_current() {
            return true;
        }
        let Some(item) = mime::decode(std::mem::take(&mut offer.0), app, &config.policy) else {
            return self.events.send(Event::Ignored("format_or_size")).is_ok();
        };
        permit.shrink(item.formats.iter().map(|f| f.data.len()).sum());
        if permit.is_oversize() {
            let _ = self.events.send(Event::CaptureOversize);
        }
        clip_platform::CaptureSnapshot::new(permit, sequence, item, &config).deliver(
            &self.capture,
            &self.events,
            || false,
            "credential_policy",
        )
    }
}

#[derive(Clone)]
pub struct Controls {
    keys: Option<Weak<Hotkeys>>,
    gate: Arc<Gate>,
    work: Sender<Job>,
    events: Sender<Event>,
}

impl Controls {
    fn submit(&self, task: impl FnOnce(&Worker) -> Result<()> + Send + 'static) -> Result<()> {
        dispatch(&self.work, Job::Task(Box::new(task)))
    }
    fn refresh(&self) {
        let _ = self.submit(|w| {
            if let Some(tray) = &w.tray {
                tray.refresh();
            }
            Ok(())
        });
    }
}

impl clip_platform::Controls for Controls {
    fn bind(&self, id: i64, key: Option<Hotkey>) -> Result<()> {
        if let Some(key) = key {
            self.gate.capture.config().keymap.check(key)?;
        }
        self.keys
            .as_ref()
            .ok_or(Error::Unsupported)?
            .upgrade()
            .ok_or(Error::Stopped)?
            .bind(id, key)
    }
    fn reload(&self, config: Config) -> Result<()> {
        if let Some(keys) = &self.keys {
            keys.upgrade().ok_or(Error::Stopped)?.reload(&config)?;
        }
        self.gate.capture.configure(&config);
        self.refresh();
        Ok(())
    }
    fn toggle_pause(&self) {
        let paused = self.gate.capture.toggle();
        let _ = self.events.send(Event::Paused(paused));
        self.refresh();
    }
    fn notify(&self, text: &str) {
        let text = text.to_owned();
        let _ = self.submit(move |w| {
            if let Some(tray) = &w.tray {
                tray.notify(&text);
            } else {
                tray::notify(&text);
            }
            Ok(())
        });
    }
}

pub struct Daemon {
    controls: Controls,
    status: Status,
    worker: WorkerThread<Linux>,
    _keys: Option<Arc<Hotkeys>>,
    _instance: Option<Instance>,
}
impl Daemon {
    pub(super) fn launch(
        config: Config,
        mut instance: Option<Instance>,
        capture: Option<Capture>,
    ) -> Result<Self> {
        let (tx, events) = mpsc::channel();
        let (work, rx) = mpsc::channel();
        let gate = Arc::new(Gate {
            capture: CaptureGate::new(config.clone()),
            ..Default::default()
        });
        if let Some(owner) = &mut instance {
            owner.listen(tx.clone())?;
        }
        let sink = Sink {
            gate: gate.clone(),
            engine: Engine::new(gate.capture.clone()),
            clock: Instant::now(),
            incoming: None,
            events: tx.clone(),
            work: work.clone(),
            watch: instance.is_none(),
            #[cfg(test)]
            raw: None,
        };
        let (transport, keys, hotkey_error) = if is_wayland() {
            let transport = match wayland::start(sink) {
                Ok(s) => Some(s),
                Err(e) if instance.is_some() => {
                    Linux::show_error(&e.to_string());
                    let _ = tx.send(Event::Warning(e));
                    None
                }
                Err(e) => return Err(e),
            };
            (transport, None, None)
        } else {
            let session = selection::start(sink)?;
            let (keys, warning) = Hotkeys::start(&config, tx.clone())?;
            (Some(session), Some(Arc::new(keys)), warning)
        };
        let tray = instance
            .as_ref()
            .and_then(|_| Tray::start(tx.clone(), gate.capture.clone()));
        let status = Status {
            session: transport.is_some(),
            tray: tray.is_some(),
            hotkey_error,
        };
        TRAY.store(status.tray, Ordering::Release);
        MONITOR.store(status.session, Ordering::Release);
        let controls = Controls {
            keys: keys.as_ref().map(Arc::downgrade),
            gate: gate.clone(),
            work,
            events: tx.clone(),
        };
        let worker = Worker {
            events: tx,
            gate,
            transport,
            capture,
            tray,
        };
        let worker = WorkerThread::spawn("clipboard-worker", events, move || worker.run(rx))?;
        Ok(Self {
            controls,
            status,
            worker,
            _keys: keys,
            _instance: instance,
        })
    }
}

impl Clipboard<Linux> for Daemon {
    type Controls = Controls;
    fn start_app(
        config: Config,
        instance: Instance,
        capture: impl Fn(Captured<Linux>) -> bool + Send + 'static,
    ) -> Result<Self> {
        let mut daemon = Self::launch(config, Some(instance), Some(Box::new(capture)))?;
        daemon.stop_on_ctrl_c()?;
        Ok(daemon)
    }
    fn controls(&self) -> Controls {
        self.controls.clone()
    }
    fn status(&mut self) -> &mut Status {
        &mut self.status
    }
    fn take_events(&mut self) -> Result<Receiver<Event>> {
        self.worker.take_events()
    }
    fn invalidate_captures(&self) {
        self.controls.gate.capture.invalidate();
        self.controls.gate.capture.revoke_private();
    }
    fn after_captures(
        &self,
        submit: impl FnOnce(Result<()>) -> bool + Send + 'static,
    ) -> Result<()> {
        self.controls.submit(move |w| {
            let result = if w.gate.reading.load(Ordering::Acquire) {
                Err(Error::Busy)
            } else {
                Ok(())
            };
            if !submit(result) {
                let _ = w.events.send(Event::Stopped);
            }
            Ok(())
        })
    }
    fn drop_files(&self, paths: Vec<PathBuf>) -> Result<()> {
        let source = Source::new(&self.controls.gate.capture, String::new())?;
        self.controls.submit(move |w| {
            let data = Payload(mime::files(&paths)?);
            if !w.capture(Linux::clipboard_sequence(), data, source) {
                return Err(Error::Stopped);
            }
            Ok(())
        })
    }
    fn copy(&self, content: ClipboardCopy) -> Result<()> {
        let sequence = Linux::clipboard_sequence();
        let gate = self.controls.gate.capture.clone();
        let epoch = gate.revision();
        // Take the revocation snapshot before queueing, then check it again in
        // the transport actor after draining any pending owner changes.
        let allowed: Allowed = gate.publication().into();
        let valid = allowed.clone();
        let protected = move |check: Box<dyn Fn() -> bool + Send>| {
            PasteGuard::<Linux>::secret(
                sequence,
                Box::new(move || check() && valid() && epoch == gate.revision()),
            )
        };
        self.controls.submit(move |w| {
            let tag = content.tag();
            let (data, guard) = match content {
                ClipboardCopy::Guarded(mut item, check) => {
                    let guard = protected(check);
                    let encoded = guard
                        .check(Linux::clipboard_sequence())
                        .map_err(|_| Error::ClipboardChanged)
                        .and_then(|()| mime::encode(&item, PasteMode::AllFormats));
                    privacy::wipe(&mut item);
                    (encoded?, guard)
                }
                ClipboardCopy::Secret(text, check) => {
                    let guard = protected(check);
                    guard
                        .check(Linux::clipboard_sequence())
                        .map_err(|_| Error::ClipboardChanged)?;
                    (mime::text(text.as_bytes(), true), guard)
                }
                ClipboardCopy::Item(item, _) => (
                    mime::encode(&item, PasteMode::AllFormats)?,
                    PasteGuard::replay(sequence),
                ),
            };
            w.publish(
                data,
                Publication {
                    expected: sequence,
                    guard,
                    allowed,
                },
            )?;
            let _ = w.events.send(Event::Copied(tag));
            Ok(())
        })
    }
    fn paste(
        &self,
        target: Target,
        item: Box<clip_core::model::ClipItem>,
        guard: PasteGuard<Linux>,
        mode: PasteMode,
        hide: impl FnOnce() -> Result<()> + Send + 'static,
    ) -> Result<()> {
        let allowed: Allowed = self.controls.gate.capture.publication().into();
        self.controls.submit(move |w| {
            let config = w.gate.capture.config();
            let mode = mode.resolve(config.plain_text);
            let direct = guard.is_direct();
            let result = paste_event(
                item,
                mode == PasteMode::CopyOnly || !Linux::capabilities().auto_paste,
                |item| {
                    if !allowed() {
                        return Err(Error::Stopped);
                    }
                    w.publish(
                        mime::encode(item, mode)?,
                        Publication {
                            expected: Linux::clipboard_sequence(),
                            guard,
                            allowed: allowed.clone(),
                        },
                    )
                },
                hide,
                |sequence| {
                    if direct && !target.is_foreground() {
                        return Ok(PasteOutcome::FocusLost);
                    }
                    x11::send(&target, config.rule(target.app()), sequence, &*allowed)
                },
            );
            let _ = w.events.send(result.unwrap_or_else(Event::PasteFailed));
            Ok(())
        })
    }
    fn stop_on_ctrl_c(&mut self) -> Result<()> {
        self.worker.stop_on_ctrl_c(self.controls.events.clone())
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        self.worker.stop(
            || {
                let _ = self.controls.work.send(Job::Stop);
            },
            || false,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clip_platform::{Controls as _, InstanceResult};
    use std::time::Duration;

    #[test]
    fn session_revoked_during_remote_claim_cancels_publication() {
        let gate = CaptureGate::default();
        let expected = Linux::clipboard_sequence();
        let allowed = gate.publication().into();
        let guard = PasteGuard::remote(expected, false, move || {
            gate.revoke_private();
            true
        });
        let pending = Publication {
            expected,
            guard,
            allowed,
        };
        assert!(matches!(pending.claim(), Err(Error::ClipboardChanged)));
    }

    #[test]
    fn termination_signal_reaches_the_owner_once()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        use rustix::process::{Signal, getpid, kill_process};

        // Signal only a fresh test process, never the shared test harness or a desktop.
        const CHILD: &str = "DITTORS_TEST_SIGNAL_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let output = std::process::Command::new(std::env::current_exe()?)
                .args([
                    "--exact",
                    "daemon::tests::termination_signal_reaches_the_owner_once",
                ])
                .env(CHILD, "1")
                .output()?;
            assert!(output.status.success(), "{output:?}");
            assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
            return Ok(());
        }
        let (events, rx) = mpsc::channel();
        let mut owner = WorkerThread::<Linux>::spawn("test-worker", rx, || {})?;
        owner.stop_on_ctrl_c(events.clone())?;
        owner.stop_on_ctrl_c(events)?;
        let rx = owner.take_events()?;
        kill_process(getpid(), Signal::TERM)?;
        assert!(matches!(
            rx.recv_timeout(Duration::from_secs(3))?,
            Event::Stopped
        ));
        assert!(matches!(
            rx.recv_timeout(Duration::from_secs(3)),
            Err(mpsc::RecvTimeoutError::Disconnected)
        ));
        owner.stop(|| {}, || false);
        Ok(())
    }

    #[test]
    fn in_flight_offer_keeps_limits_and_is_revoked_by_config_or_pause() {
        let (mut sink, delivered) = test_sink();
        assert!(sink.begin(2, "editor".into()));
        let limits = sink.limits();
        let mut cfg = Config::default();
        cfg.policy.max_format_bytes = 32;
        sink.gate.capture.configure(&cfg);
        assert_eq!(sink.limits(), limits);
        assert!(!sink.enabled());
        sink.receive(2, mime::text(b"pending", false));
        assert!(delivered.try_recv().is_err());
        assert!(sink.begin(3, "editor".into()));
        assert_eq!(sink.limits().0, 32);
        assert!(sink.gate.capture.toggle());
        assert!(!sink.gate.capture.toggle());
        assert!(!sink.enabled());
        sink.receive(3, mime::text(b"stale", false));
        assert!(delivered.try_recv().is_err());
        assert!(sink.begin(4, "editor".into()));
        sink.receive(4, mime::text(b"current", false));
        assert_eq!(delivered.try_recv().unwrap()["UTF8_STRING"], b"current");
        assert!(!sink.begin(4, "editor".into()));
    }

    #[test]
    fn privacy_reload_revokes_inflight_offers_and_classifies_new_captures() -> Result<()> {
        let (mut sink, _) = test_sink();
        assert!(sink.begin(1, "editor".into()));
        let config = Config::parse(
            "[privacy]\nsystem_markers=false\nnotify_skips=true\nkeywords=['internal']",
        )?;
        sink.gate.capture.configure(&config);
        assert!(!sink.enabled());
        assert!(sink.respect_markers());
        assert!(sink.begin(2, "editor".into()));
        assert!(!sink.respect_markers());
        let (events, notices) = mpsc::channel();
        let worker = Worker {
            events,
            gate: sink.gate.clone(),
            transport: None,
            capture: None,
            tray: None,
        };
        let source = sink.incoming.take().unwrap();
        assert!(worker.capture(2, Payload(mime::text(b"internal", false)), source));
        assert!(matches!(notices.try_recv(), Ok(Event::Ignored("keywords"))));
        assert!(notices.try_recv().is_err());
        Ok(())
    }

    #[test]
    fn private_quota_never_overflows_into_history_and_releases_regular_permit() -> Result<()> {
        let (events, notices) = mpsc::channel();
        let (delivery, received) = mpsc::channel();
        let worker = Worker {
            events,
            gate: Arc::default(),
            transport: None,
            capture: Some(Box::new(move |clip| delivery.send(clip).is_ok())),
            tray: None,
        };
        let gate = &worker.gate.capture;
        gate.configure(&Config::parse("sensitive_policy='vault'")?);
        let capture = |text: &[u8]| -> Result<bool> {
            let source = Source::new(gate, "editor".into())?;
            Ok(worker.capture(1, Payload(mime::text(text, false)), source))
        };
        let full = gate
            .secret_budget()
            .reserve(clip_platform::engine::CAPTURE_BYTES, gate, gate.revision())
            .unwrap();
        assert!(capture(b"password=synthetic;")?);
        assert!(matches!(
            notices.try_recv(),
            Ok(Event::Ignored("secret_backpressure"))
        ));
        assert!(received.try_recv().is_err());
        assert!(capture(b"regular")?);
        assert!(matches!(received.try_recv(), Ok(Captured::Regular(..))));
        drop(full);
        assert!(capture(b"password=synthetic;")?);
        assert!(matches!(received.try_recv(), Ok(Captured::Sensitive(..))));
        Ok(())
    }

    #[test]
    fn x11_source_policy_blocks_before_redaction_and_rechecks_unknown() -> Result<()> {
        let (mut sink, _) = test_sink();
        let mut config = Config::parse("[privacy]\nkeywords=['internal']")?;
        config.policy.blocked_apps.push("internal-blocked".into());
        sink.gate.capture.configure(&config);
        assert!(!sink.begin(1, "Internal-Blocked".into()));
        let names = ["screen\nTool", "password=synthetic", "internal-tool"];
        for (seq, name) in (2..).zip(names) {
            assert!(sink.begin(seq, name.into()));
            assert!(sink.incoming.take().unwrap().app.is_empty());
        }
        config.policy.ignore_unknown_source = true;
        sink.gate.capture.configure(&config);
        for (seq, name) in (5..).zip(names) {
            assert!(!sink.begin(seq, name.into()));
        }
        assert!(sink.begin(8, "ScreenTool".into()));
        assert_eq!(sink.incoming.take().unwrap().app, "ScreenTool");
        Ok(())
    }

    #[test]
    fn capture_backpressure_preserves_control_queue_and_source_policy() {
        let (mut sink, _) = test_sink();
        let (tx, events) = mpsc::channel();
        let (jobs, work) = mpsc::channel();
        sink.events = tx.clone();
        sink.work = jobs.clone();
        sink.raw = None;
        let controls = Controls {
            keys: None,
            gate: sink.gate.clone(),
            work: jobs,
            events: tx,
        };
        let mut cfg = Config::default();
        cfg.policy.blocked_apps.push("private".to_owned());
        cfg.policy.ignore_unknown_source = true;
        controls.reload(cfg).unwrap();
        assert!(!sink.begin(0, "Private".to_owned()));
        assert!(!sink.begin(0, String::new()));
        for seq in 0..9 {
            assert!(sink.begin(seq, "terminal".to_owned()));
            sink.receive(seq, Offer::new());
        }
        controls.submit(|_| Ok(())).unwrap();
        let jobs = work.try_iter().collect::<Vec<_>>();
        assert_eq!(
            jobs.iter()
                .filter(|j| matches!(j, Job::Capture(..)))
                .count(),
            8
        );
        assert!(matches!(jobs.last(), Some(Job::Task(_))));
        assert!(matches!(
            events.try_iter().last(),
            Some(Event::Ignored("capture_backpressure"))
        ));
        sink.watch = true;
        sink.failed("disconnected".into());
        assert!(matches!(events.try_iter().last(), Some(Event::Stopped)));
    }

    #[test]
    #[ignore = "requires a disposable X11 display"]
    fn xvfb_wake_and_toggle_preserve_pause_and_guarded_writes()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        assert_eq!(std::env::var("DITTORS_TEST_X11").as_deref(), Ok("1"));
        let dir = tempfile::tempdir()?;
        let InstanceResult::Primary(instance) = Linux::acquire(dir.path())? else {
            panic!()
        };
        let (tx, captures) = mpsc::channel();
        let mut daemon = Daemon::start_app(Config::default(), instance, move |item| {
            tx.send(item).is_ok()
        })?;
        let events = daemon.take_events()?;
        let controls = daemon.controls();
        let wait = Duration::from_secs(3);
        let short = Duration::from_millis(200);
        let (other, received) = crate::test_sink();
        let other = selection::start(other)?;
        controls.toggle_pause();
        assert!(matches!(events.recv_timeout(wait)?, Event::Paused(true)));
        for toggle in [false, true] {
            assert!(matches!(
                Linux::acquire_with(dir.path(), toggle)?,
                InstanceResult::WokeExisting
            ));
            match (toggle, events.recv_timeout(wait)?) {
                (true, Event::TrayToggle { .. }) | (false, Event::Wake(_)) => {}
                _ => panic!("unexpected wake event"),
            }
            assert!(controls.gate.capture.generation().is_none());
        }
        other.publish(mime::text(b"paused", false), Linux::clipboard_sequence())?;
        assert!(matches!(
            captures.recv_timeout(short),
            Err(mpsc::RecvTimeoutError::Timeout)
        ));
        controls.toggle_pause();
        assert!(matches!(events.recv_timeout(wait)?, Event::Paused(false)));
        other.publish(mime::text(b"resumed", false), Linux::clipboard_sequence())?;
        let Captured::Regular(item, _, permit) = captures.recv_timeout(wait)? else {
            panic!()
        };
        assert!(permit.is_current());
        assert_eq!(item.preview_text, "resumed");
        daemon.copy(ClipboardCopy::Secret(
            "synthetic".to_owned().into(),
            Box::new(|| false),
        ))?;
        assert!(matches!(
            events.recv_timeout(wait)?,
            Event::Warning(Error::ClipboardChanged)
        ));
        daemon.copy(ClipboardCopy::Secret(
            "synthetic".to_owned().into(),
            Box::new(|| true),
        ))?;
        assert!(matches!(events.recv_timeout(wait)?, Event::Copied(0)));
        assert!(matches!(
            received.recv_timeout(short),
            Err(mpsc::RecvTimeoutError::Timeout)
        ));
        daemon.copy(ClipboardCopy::Item(item, 7))?;
        assert!(matches!(events.recv_timeout(wait)?, Event::Copied(7)));
        assert_eq!(received.recv_timeout(wait)?["UTF8_STRING"], b"resumed");
        assert!(captures.try_recv().is_err());
        Ok(())
    }
}
