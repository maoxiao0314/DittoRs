use std::{
    path::PathBuf,
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, Sender},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use clip_core::{model::ClipItem, privacy};
use clip_platform::{
    Captured, Clipboard, ClipboardCopy, Config, Error, Foreground, Hotkey, PasteGuard, PasteMode,
    PasteOutcome, Permit as _, Result, Status,
    engine::{CaptureGate, CapturePermit, Engine, OsEffect, OsEvent},
    execute_paste,
    unix::Instance,
};
use futures_lite::{StreamExt, future};

use crate::{
    Event, MacOS, Target, desktop, hotkeys,
    pasteboard::{self, Content},
};

const POLL: Duration = Duration::from_millis(180);
type Capture = Box<dyn Fn(Captured<MacOS>) -> bool + Send>;
type Task = Box<dyn FnOnce(&Worker) -> Result<()> + Send>;

// Wipe guarded payloads even when the queue disconnects before running the task.
struct PendingCopy(ClipboardCopy);
impl Drop for PendingCopy {
    fn drop(&mut self) {
        if let ClipboardCopy::Guarded(item, _) = &mut self.0 {
            privacy::wipe(item);
        }
    }
}

struct Gate {
    capture: CaptureGate,
    engine: Mutex<Engine>,
    clock: Instant,
    stopping: AtomicBool,
}

impl Gate {
    fn new(config: Config, initial: u32) -> Self {
        let capture = CaptureGate::new(config);
        let mut engine = Engine::new(capture.clone());
        engine.reads.accepted(initial);
        Self {
            capture,
            engine: Mutex::new(engine),
            clock: Instant::now(),
            stopping: AtomicBool::new(false),
        }
    }

    fn engine(&self) -> MutexGuard<'_, Engine> {
        self.engine.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn set_locked(&self, locked: bool) {
        // On unlock, skip any clipboard contents from the locked interval. Never
        // hold the engine lock across an XPC call to the pasteboard server.
        let baseline = (!locked).then(pasteboard::sequence);
        let mut engine = self.engine();
        if let Some(sequence) = baseline {
            engine.reads.accepted(sequence);
        }
        engine.handle(self.clock.elapsed(), OsEvent::SessionLocked(locked));
    }

    fn changed(&self, sequence: u32, generation: u32) -> bool {
        let mut engine = self.engine();
        // The general pasteboard starts at zero before the first publication.
        if sequence == 0 && engine.reads.last == Some(0) {
            return false;
        }
        let now = self.clock.elapsed();
        let effects = engine.handle(
            now,
            OsEvent::Changed {
                sequence,
                generation,
            },
        );
        if effects
            .iter()
            .any(|e| matches!(e, OsEffect::ReadClipboard { .. }))
        {
            // Consume each poll once, including a rejected or private selection.
            engine.reads.accepted(sequence);
            return true;
        }
        false
    }
}

struct Worker {
    gate: Arc<Gate>,
    events: Sender<Event>,
    capture: Option<Capture>,
}

impl Worker {
    fn run(self, rx: Receiver<Option<Task>>) {
        let mut deadline = Instant::now() + POLL;
        loop {
            if Instant::now() >= deadline {
                if let Err(e) = self.poll() {
                    if matches!(e, Error::Stopped) {
                        break;
                    }
                    let _ = self.events.send(Event::Warning(e));
                }
                deadline = Instant::now() + POLL;
            }
            match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(Some(task)) => {
                    if let Err(err) = task(&self) {
                        let _ = self.events.send(Event::Warning(err));
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                _ => break,
            }
        }
    }

    fn poll(&self) -> Result<()> {
        let Some((generation, config)) = self.gate.capture.snapshot() else {
            return Ok(());
        };
        let sequence = pasteboard::sequence();
        if !self.gate.changed(sequence, generation) {
            return Ok(());
        }
        let Some(permit) = self
            .gate
            .capture
            .reserve(config.policy.max_total_bytes, generation)
        else {
            self.gate.engine().reads.failed = true;
            return self.send(Event::Ignored("capture_backpressure"));
        };
        let source = Target::snapshot()?;
        if config.policy.capture_delay(source.app(), &[]).is_none() {
            self.send(Event::Ignored("source_policy"))
        } else if let Some(item) = pasteboard::capture(&config, source.app(), sequence, &permit)? {
            self.deliver(item, sequence, permit, &config)
        } else {
            self.send(Event::Ignored("private_or_unsupported"))
        }
    }

    fn send(&self, event: Event) -> Result<()> {
        self.events.send(event).map_err(|_| Error::Stopped)
    }

    fn deliver(
        &self,
        item: ClipItem,
        sequence: u32,
        mut permit: CapturePermit,
        config: &Config,
    ) -> Result<()> {
        permit.shrink(item.formats.iter().map(|format| format.data.len()).sum());
        if permit.is_oversize() {
            self.send(Event::CaptureOversize)?;
        }
        let snapshot = clip_platform::CaptureSnapshot {
            item: Box::new(item),
            permit,
            sequence,
            max_total_bytes: config.policy.max_total_bytes,
            policy: config.sensitive_policy,
        };
        if snapshot.deliver(&self.capture, &self.events, || false, "credential_policy") {
            Ok(())
        } else {
            Err(Error::Stopped)
        }
    }

    fn write(
        &self,
        content: Content<'_>,
        authorize: impl FnOnce(u32) -> Result<()>,
    ) -> Result<u32> {
        let sequence = pasteboard::write(content, authorize)?;
        let mut engine = self.gate.engine();
        engine
            .writes
            .record(self.gate.clock.elapsed(), sequence, None);
        engine.reads.accepted(sequence);
        Ok(sequence)
    }
}

#[derive(Clone)]
pub struct Controls {
    gate: Arc<Gate>,
    events: Sender<Event>,
    work: Sender<Option<Task>>,
    registry: Arc<hotkeys::Registry>,
}

impl Controls {
    pub fn refresh_menu(&self) {
        hotkeys::refresh(self.gate.capture.paused());
    }
    fn submit(&self, task: impl FnOnce(&Worker) -> Result<()> + Send + 'static) -> Result<()> {
        self.work
            .send(Some(Box::new(task)))
            .map_err(|_| Error::Stopped)
    }
}

impl clip_platform::Controls for Controls {
    fn bind(&self, id: i64, key: Option<Hotkey>) -> Result<()> {
        if let Some(key) = key {
            self.gate.capture.config().keymap.check(key)?;
        }
        self.registry.bind(id, key)
    }
    fn reload(&self, config: Config) -> Result<()> {
        self.registry.reload(&config)?;
        self.gate
            .engine()
            .handle(self.gate.clock.elapsed(), OsEvent::Reload(Box::new(config)));
        Ok(())
    }
    fn toggle_pause(&self) {
        let baseline = (!self.gate.capture.locked()).then(pasteboard::sequence);
        let paused = {
            let mut engine = self.gate.engine();
            if let Some(sequence) = baseline {
                engine.reads.accepted(sequence);
            }
            engine.handle(self.gate.clock.elapsed(), OsEvent::TogglePause);
            engine.gate.paused()
        };
        let _ = self.events.send(Event::Paused(paused));
        self.refresh_menu();
    }
    fn notify(&self, text: &str) {
        <MacOS as clip_platform::Desktop>::show_error(text);
    }
}

pub struct Daemon {
    status: Status,
    controls: Controls,
    events: Option<Receiver<Event>>,
    signals: Option<async_channel::Sender<()>>,
    worker: Option<JoinHandle<()>>,
    _registration: hotkeys::Registration,
    _instance: Option<Instance>,
}

impl Daemon {
    pub(crate) fn launch(
        config: Config,
        mut instance: Option<Instance>,
        capture: Option<Capture>,
    ) -> Result<Self> {
        let (tx, events) = mpsc::channel();
        let (work, rx) = mpsc::channel();
        let gate = Arc::new(Gate::new(config.clone(), pasteboard::sequence()));
        let registry = Arc::new(hotkeys::Registry::default());
        let lock_gate = gate.clone();
        let (registration, status) = hotkeys::Registration::start(
            &registry,
            &config,
            tx.clone(),
            instance.is_some(),
            move |locked| lock_gate.set_locked(locked),
        )?;
        if let Some(owner) = &mut instance {
            owner.listen(tx.clone())?;
        }
        let state = Worker {
            gate: gate.clone(),
            events: tx.clone(),
            capture,
        };
        let worker = thread::Builder::new()
            .name("NSPasteboard".into())
            .spawn(move || state.run(rx))?;
        Ok(Self {
            status,
            controls: Controls {
                gate,
                events: tx,
                work,
                registry,
            },
            events: Some(events),
            signals: None,
            worker: Some(worker),
            _registration: registration,
            _instance: instance,
        })
    }
}

impl Clipboard<MacOS> for Daemon {
    type Controls = Controls;
    fn start_app(
        config: Config,
        instance: Instance,
        capture: impl Fn(Captured<MacOS>) -> bool + Send + 'static,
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
        self.controls.gate.capture.invalidate();
    }
    fn after_captures(
        &self,
        submit: impl FnOnce(Result<()>) -> bool + Send + 'static,
    ) -> Result<()> {
        self.controls.submit(move |w| {
            let result = w.poll().and_then(|()| {
                if w.gate.engine().reads.blocked() {
                    Err(Error::ClipboardChanged)
                } else {
                    Ok(())
                }
            });
            if !submit(result) {
                w.send(Event::Stopped)?;
            }
            Ok(())
        })
    }
    fn drop_files(&self, paths: Vec<PathBuf>) -> Result<()> {
        let gate = &self.controls.gate.capture;
        let (generation, config) = gate.snapshot().ok_or(Error::Busy)?;
        let permit = gate
            .reserve(config.policy.max_total_bytes, generation)
            .ok_or(Error::Busy)?;
        self.controls.submit(move |w| {
            if !permit.is_current() {
                return Ok(());
            }
            w.deliver(
                pasteboard::dropped(paths, &config)?,
                pasteboard::sequence(),
                permit,
                &config,
            )
        })
    }
    fn copy(&self, content: ClipboardCopy) -> Result<()> {
        let content = PendingCopy(content);
        let epoch = self.controls.gate.capture.revision();
        let expected = pasteboard::sequence();
        self.controls.submit(move |w| {
            let authorize = |current: u32, check: Option<&(dyn Fn() -> bool + Send)>| {
                if current == 0
                    || current != expected
                    || w.gate.stopping.load(Ordering::Acquire)
                    || w.gate.capture.locked()
                    || (check.is_some() && epoch != w.gate.capture.revision())
                    || check.is_some_and(|c| !c())
                {
                    return Err(Error::ClipboardChanged);
                }
                Ok(())
            };
            let (data, check) = match &content.0 {
                ClipboardCopy::Secret(text, check) => (Content::Secret(text), Some(&**check)),
                ClipboardCopy::Guarded(item, check) => (Content::Clip(item, false), Some(&**check)),
                ClipboardCopy::Item(item) => (Content::Clip(item, false), None),
            };
            w.write(data, |current| authorize(current, check))?;
            w.send(Event::Copied)
        })
    }
    fn paste(
        &self,
        target: Target,
        mut item: Box<ClipItem>,
        guard: PasteGuard<MacOS>,
        mode: PasteMode,
        hide: impl FnOnce() -> Result<()> + Send + 'static,
    ) -> Result<()> {
        let allowed = self.controls.gate.capture.protect(Box::new(|| true));
        self.controls.submit(move |w| {
            let write = || {
                if w.gate.stopping.load(Ordering::Acquire) {
                    return Err(Error::Stopped);
                }
                let config = w.gate.capture.config();
                let mode = mode.resolve(config.plain_text);
                let current = || !w.gate.stopping.load(Ordering::Acquire) && allowed();
                let (sequence, outcome) = execute_paste(
                    mode == PasteMode::CopyOnly || !desktop::trusted(),
                    || {
                        w.write(
                            Content::Clip(&item, mode == PasteMode::PlainText),
                            |sequence| {
                                if !current() {
                                    return Err(Error::Stopped);
                                }
                                guard.begin_write(sequence)
                            },
                        )
                    },
                    hide,
                    |sequence| {
                        if guard.is_direct() && !target.is_foreground() {
                            return Ok(PasteOutcome::FocusLost);
                        }
                        desktop::send_paste(&target, &config, sequence, current)
                    },
                )?;
                item.last_used_at_ms = jiff::Timestamp::now().as_millisecond();
                item.paste_count = item.paste_count.saturating_add(1);
                Ok(Event::Pasted {
                    sequence,
                    item,
                    outcome,
                })
            };
            w.send(write().unwrap_or_else(Event::PasteFailed))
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
        self.controls.gate.stopping.store(true, Ordering::Release);
        self.signals.take();
        let _ = self.controls.work.send(None);
        if let Some(worker) = self.worker.take() {
            // Pump the main runloop if dropping on the main thread so an in-flight
            // worker dispatch_sync(main_queue) completes instead of deadlocking join().
            while !worker.is_finished() && desktop::drain_main_once() {}
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clip_platform::InstanceResult;

    #[test]
    fn pause_invalidates_inflight_read_and_skips_own_publication() {
        let gate = Gate::new(Config::default(), 16);
        let ticket = gate.capture.reserve(1, 0).unwrap();
        assert!(gate.changed(17, 0));
        assert!(!gate.changed(17, 0));
        gate.engine().writes.record(gate.clock.elapsed(), 18, None);
        assert!(!gate.changed(18, 0));
        gate.capture.toggle();
        assert!(!gate.changed(19, 0));
        gate.engine().reads.accepted(19);
        gate.capture.toggle();
        assert!(!gate.changed(19, 2));
        assert!(!ticket.is_current());
        assert!(gate.changed(20, 2));
    }

    #[test]
    fn lock_revokes_a_stale_read_and_rejects_paste_without_polling() {
        let gate = Gate::new(Config::default(), 0);
        let granted = gate.capture.protect(Box::new(|| true));
        assert!(!gate.changed(0, 0));
        gate.set_locked(true);
        assert!(gate.capture.snapshot().is_none());
        assert!(!gate.changed(1, 0));
        assert!(!granted());
    }

    #[test]
    fn profile_wake_and_toggle_never_emit_a_resume_command() -> Result<()> {
        let root = tempfile::tempdir()?;
        let dir = root.path();
        let InstanceResult::Primary(mut instance) = MacOS::acquire_with(dir, false)? else {
            panic!()
        };
        let (tx, rx) = mpsc::channel::<Event>();
        instance.listen(tx)?;
        for toggle in [false, true] {
            assert!(matches!(
                MacOS::acquire_with(dir, toggle)?,
                InstanceResult::WokeExisting
            ));
            let event = rx
                .recv_timeout(Duration::from_secs(3))
                .map_err(crate::native)?;
            assert!(matches!(
                (toggle, event),
                (false, Event::Wake(_)) | (true, Event::TrayToggle { .. })
            ));
        }
        drop(instance);
        assert!(matches!(
            rx.try_recv(),
            Err(mpsc::TryRecvError::Disconnected)
        ));
        Ok(())
    }
}
