use std::{
    path::PathBuf,
    sync::{
        Arc, Mutex, RwLock, Weak,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
        mpsc::{self, Receiver, Sender},
    },
    thread::{self, JoinHandle},
};

use crate::{
    Event, Instance, Linux, MONITOR, Offer, SEQUENCE, TRAY, is_wayland, mime, selection,
    tray::{self, Tray},
    wayland,
    x11::{self, Hotkeys, Target},
};
use clip_core::privacy;
use clip_platform::{
    Captured, Clipboard, ClipboardCopy, Config, Desktop, Error, Foreground, Hotkey, PasteGuard,
    PasteMode, PasteOutcome, Permit as _, Platform, Result, Status,
};
use futures_lite::{StreamExt, future};

type Capture = Box<dyn Fn(Captured<Linux>) -> bool + Send>;
type Task = Box<dyn FnOnce(&Worker) -> Result<()> + Send>;

#[derive(Default)]
struct Gate {
    paused: Arc<AtomicBool>,
    generation: AtomicU64,
    reading: AtomicBool,
    queued: AtomicUsize,
    config: RwLock<Config>,
}
pub struct Permit {
    gate: Arc<Gate>,
    generation: u64,
}
impl clip_platform::Permit for Permit {
    fn is_current(&self) -> bool {
        self.generation == self.gate.generation.load(Ordering::Acquire)
            && !self.gate.paused.load(Ordering::Acquire)
    }
}

impl Gate {
    fn permit(self: &Arc<Self>) -> Permit {
        Permit {
            gate: self.clone(),
            generation: self.generation.load(Ordering::Acquire),
        }
    }
    fn invalidate(&self) {
        self.generation.fetch_add(1, Ordering::AcqRel);
    }
}

struct Source {
    permit: Permit,
    app: String,
}

pub(super) struct Sink {
    gate: Arc<Gate>,
    incoming: Mutex<Option<Source>>,
    events: Sender<Event>,
    work: Sender<Job>,
    watch: bool,
    #[cfg(test)]
    raw: Option<Sender<Offer>>,
}

impl Sink {
    pub(super) fn changed(&self) -> u32 {
        self.gate.reading.store(false, Ordering::Release);
        self.incoming
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        SEQUENCE.fetch_add(1, Ordering::AcqRel).wrapping_add(1)
    }
    pub(super) fn begin(&self, app: String) -> bool {
        let permit = self.gate.permit();
        if !permit.is_current() {
            return false;
        }
        if !self
            .gate
            .config
            .read()
            .is_ok_and(|cfg| cfg.policy.capture_delay(&app, &[]).is_some())
        {
            self.ignored("source_policy");
            return false;
        }
        *self.incoming.lock().unwrap_or_else(|e| e.into_inner()) = Some(Source { permit, app });
        self.gate.reading.store(true, Ordering::Release);
        true
    }
    pub(super) fn enabled(&self) -> bool {
        self.incoming
            .lock()
            .is_ok_and(|p| p.as_ref().is_some_and(|s| s.permit.is_current()))
    }
    pub(super) fn limits(&self) -> (usize, usize) {
        self.gate
            .config
            .read()
            .map(|c| (c.policy.max_format_bytes, c.policy.max_total_bytes))
            .unwrap_or_default()
    }
    pub(super) fn finish(&self) {
        self.gate.reading.store(false, Ordering::Release);
    }
    pub(super) fn receive(&self, seq: u32, mut data: Offer) {
        let source = self
            .incoming
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        let wipe_offer = |offer: &mut Offer| {
            use zeroize::Zeroize;
            for bytes in offer.values_mut() {
                bytes.zeroize();
            }
        };
        if let Some(source) = source
            && source.permit.is_current()
        {
            #[cfg(test)]
            if let Some(raw) = &self.raw {
                let _ = raw.send(data);
                self.finish();
                return;
            }
            // Bound clipboard traffic without starving paste or after-capture barriers.
            if self
                .gate
                .queued
                .try_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                    (n < 8).then_some(n + 1)
                })
                .is_err()
            {
                wipe_offer(&mut data);
                self.ignored("capture_backpressure");
            } else if let Err(mpsc::SendError(Job::Capture(_, mut data, _))) =
                self.work.send(Job::Capture(seq, data, source))
            {
                wipe_offer(&mut data);
                self.gate.queued.fetch_sub(1, Ordering::Release);
            }
        } else {
            wipe_offer(&mut data);
        }
        self.finish();
    }
    pub(super) fn ignored(&self, reason: &'static str) {
        let _ = self.events.send(Event::Ignored(reason));
    }
    pub(super) fn failed(&self, message: String) {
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
    let sink = Sink {
        gate: Arc::default(),
        incoming: Mutex::new(None),
        events: mpsc::channel().0,
        work: mpsc::channel().0,
        watch: false,
        raw: Some(tx),
    };
    (sink, rx)
}

enum Transport {
    X11(selection::Session),
    Wayland(wayland::Session),
    Unavailable,
}
impl Transport {
    fn publish(&self, formats: Offer, expected: u32) -> Result<u32> {
        match self {
            Self::X11(s) => s.publish(formats, expected),
            Self::Wayland(s) => s.publish(formats, expected),
            Self::Unavailable => Err(Error::Unsupported),
        }
    }
}

enum Job {
    Capture(u32, Offer, Source),
    Task(Task),
    Stop,
}
struct Worker {
    events: Sender<Event>,
    gate: Arc<Gate>,
    transport: Transport,
    capture: Option<Capture>,
    tray: Option<Tray>,
}
impl Worker {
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
    fn capture(&self, sequence: u32, mut offer: Offer, source: Source) -> bool {
        let Source { app, permit } = source;
        if !permit.is_current() {
            use zeroize::Zeroize;
            for bytes in offer.values_mut() {
                bytes.zeroize();
            }
            return true;
        }
        let (item, policy, limit) = {
            let Ok(c) = self.gate.config.read() else {
                return false;
            };
            (
                mime::decode(offer, app, &c.policy),
                c.sensitive_policy,
                c.policy.max_total_bytes,
            )
        };
        let Some(item) = item else {
            return self.events.send(Event::Ignored("format_or_size")).is_ok();
        };
        match privacy::classify(item, policy) {
            Ok(item) if permit.is_current() => match &self.capture {
                Some(save) => save(Captured::Regular(item, limit, permit)),
                None => self
                    .events
                    .send(Event::Captured {
                        sequence,
                        item,
                        permit,
                    })
                    .is_ok(),
            },
            Ok(mut item) => {
                privacy::wipe(&mut item);
                true
            }
            Err(Some(secret)) if permit.is_current() && self.capture.is_some() => self
                .capture
                .as_ref()
                .is_some_and(|save| save(Captured::Sensitive(secret, permit))),
            Err(_) => self
                .events
                .send(Event::Ignored("credential_policy"))
                .is_ok(),
        }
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
        self.work
            .send(Job::Task(Box::new(task)))
            .map_err(|_| Error::Stopped)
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
            self.gate
                .config
                .read()
                .map_err(|_| Error::Stopped)?
                .keymap
                .check(key)?;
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
        let mut active = self.gate.config.write().map_err(|_| Error::Stopped)?;
        if active.policy != config.policy || active.sensitive_policy != config.sensitive_policy {
            self.gate.invalidate();
        }
        *active = config;
        drop(active);
        self.refresh();
        Ok(())
    }
    fn toggle_pause(&self) {
        let paused = !self.gate.paused.fetch_xor(true, Ordering::AcqRel);
        self.gate.invalidate();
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
    events: Option<Receiver<Event>>,
    worker: Option<JoinHandle<()>>,
    signals: Option<async_channel::Sender<()>>,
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
            config: RwLock::new(config.clone()),
            ..Default::default()
        });
        if let Some(owner) = &mut instance {
            owner.listen(tx.clone())?;
        }
        let sink = Sink {
            gate: gate.clone(),
            incoming: Mutex::new(None),
            events: tx.clone(),
            work: work.clone(),
            watch: instance.is_none(),
            #[cfg(test)]
            raw: None,
        };
        let (transport, keys, hotkey_error) = if is_wayland() {
            let transport = match wayland::Session::start(sink) {
                Ok(s) => Transport::Wayland(s),
                Err(e) if instance.is_some() => {
                    Linux::show_error(&e.to_string());
                    let _ = tx.send(Event::Warning(e));
                    Transport::Unavailable
                }
                Err(e) => return Err(e),
            };
            (transport, None, None)
        } else {
            let session = selection::Session::start(sink)?;
            let (keys, warning) = Hotkeys::start(&config, tx.clone())?;
            (Transport::X11(session), Some(Arc::new(keys)), warning)
        };
        let tray = instance
            .as_ref()
            .and_then(|_| Tray::start(tx.clone(), gate.paused.clone()));
        let status = Status {
            session: !matches!(transport, Transport::Unavailable),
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
        let worker = thread::Builder::new()
            .name("clipboard-worker".into())
            .spawn(move || worker.run(rx))?;
        Ok(Self {
            controls,
            status,
            events: Some(events),
            worker: Some(worker),
            signals: None,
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
        Self::launch(config, Some(instance), Some(Box::new(capture)))
    }
    fn controls(&self) -> Controls {
        self.controls.clone()
    }
    fn status(&mut self) -> &mut Status {
        &mut self.status
    }
    fn take_events(&mut self) -> Result<Receiver<Event>> {
        self.events.take().ok_or(Error::Stopped)
    }
    fn invalidate_captures(&self) {
        self.controls.gate.invalidate();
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
        let permit = self.controls.gate.permit();
        if !permit.is_current() {
            return Err(Error::Busy);
        }
        self.controls.submit(move |w| {
            let data = mime::files(&paths)?;
            if !w.capture(
                Linux::clipboard_sequence(),
                data,
                Source {
                    app: String::new(),
                    permit,
                },
            ) {
                return Err(Error::Stopped);
            }
            Ok(())
        })
    }
    fn copy(&self, content: ClipboardCopy) -> Result<()> {
        let sequence = Linux::clipboard_sequence();
        let generation = self.controls.gate.generation.load(Ordering::Acquire);
        self.controls.submit(move |w| {
            if sequence != Linux::clipboard_sequence() {
                return Err(Error::ClipboardChanged);
            }
            let data = match content {
                ClipboardCopy::Guarded(mut item, check) => {
                    let valid = check() && generation == w.gate.generation.load(Ordering::Acquire);
                    let encoded = valid
                        .then(|| mime::encode(&item, PasteMode::AllFormats))
                        .transpose();
                    privacy::wipe(&mut item);
                    encoded?.ok_or(Error::ClipboardChanged)?
                }
                ClipboardCopy::Secret(text, check) => {
                    if !check() || generation != w.gate.generation.load(Ordering::Acquire) {
                        return Err(Error::ClipboardChanged);
                    }
                    mime::text(text.as_bytes(), true)
                }
                ClipboardCopy::Item(item) => mime::encode(&item, PasteMode::AllFormats)?,
            };
            w.transport.publish(data, sequence)?;
            let _ = w.events.send(Event::Copied);
            Ok(())
        })
    }
    fn paste(
        &self,
        target: Target,
        mut item: Box<clip_core::model::ClipItem>,
        guard: PasteGuard<Linux>,
        mode: PasteMode,
        hide: impl FnOnce() -> Result<()> + Send + 'static,
    ) -> Result<()> {
        self.controls.submit(move |w| {
            let write = || {
                let (mode, rule) = {
                    let config = w.gate.config.read().map_err(|_| Error::Stopped)?;
                    (mode.resolve(config.plain_text), config.rule(target.app()))
                };
                let offer = mime::encode(&item, mode)?;
                let expected = Linux::clipboard_sequence();
                guard.begin_write(expected)?;
                let sequence = w.transport.publish(offer, expected)?;
                hide()?;
                let outcome = if mode == PasteMode::CopyOnly || !Linux::capabilities().auto_paste {
                    PasteOutcome::Copied
                } else if guard.is_direct() && !target.is_foreground() {
                    PasteOutcome::FocusLost
                } else {
                    x11::send(&target, rule, sequence)?
                };
                item.last_used_at_ms = jiff::Timestamp::now().as_millisecond();
                item.paste_count = item.paste_count.saturating_add(1);
                Ok(Event::Pasted {
                    sequence,
                    item,
                    outcome,
                })
            };
            let _ = w.events.send(write().unwrap_or_else(Event::PasteFailed));
            Ok(())
        })
    }
    fn stop_on_ctrl_c(&mut self) -> Result<()> {
        let mut signals = async_signal::Signals::new([async_signal::Signal::Int])?;
        let (tx, rx) = async_channel::bounded::<()>(1);
        let events = self.controls.events.clone();
        thread::Builder::new()
            .name("clipboard-stop".into())
            .spawn(move || {
                future::block_on(future::race(
                    async {
                        if signals.next().await.is_some() {
                            let _ = events.send(Event::Stopped);
                        }
                    },
                    async {
                        let _ = rx.recv().await;
                    },
                ))
            })?;
        self.signals = Some(tx);
        Ok(())
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        self.signals.take();
        let _ = self.controls.work.send(Job::Stop);
        if let Some(thread) = self.worker.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clip_platform::{Controls as _, InstanceResult};
    use std::time::Duration;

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
        assert!(!sink.begin("Private".to_owned()));
        assert!(!sink.begin(String::new()));
        for seq in 0..9 {
            assert!(sink.begin("terminal".to_owned()));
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
        let other = selection::Session::start(other)?;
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
            assert!(!controls.gate.permit().is_current());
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
        assert!(matches!(events.recv_timeout(wait)?, Event::Copied));
        assert!(matches!(
            received.recv_timeout(short),
            Err(mpsc::RecvTimeoutError::Timeout)
        ));
        daemon.copy(ClipboardCopy::Item(item))?;
        assert!(matches!(events.recv_timeout(wait)?, Event::Copied));
        assert_eq!(received.recv_timeout(wait)?["UTF8_STRING"], b"resumed");
        assert!(captures.try_recv().is_err());
        Ok(())
    }
}
