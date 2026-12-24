use std::{
    path::PathBuf,
    sync::{
        Arc, RwLock,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, Sender},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use clip_core::{model::ClipItem, privacy};
use clip_platform::{
    Captured, Clipboard, ClipboardCopy, Config, Error, Foreground, Hotkey, PasteGuard, PasteMode,
    PasteOutcome, Permit as _, Result, Status, unix::Instance,
};
use futures_lite::{StreamExt, future};

use crate::{
    Event, MacOS, Target, desktop, hotkeys,
    pasteboard::{self, Content},
};

const POLL: Duration = Duration::from_millis(180);
type Capture = Box<dyn Fn(Captured<MacOS>) -> bool + Send>;
type Task = Box<dyn FnOnce(&Worker) -> Result<()> + Send>;

#[derive(Default)]
struct Gate {
    paused: AtomicBool,
    locked: AtomicBool,
    stopping: AtomicBool,
    epoch: AtomicU64,
    sequence: AtomicU32,
    config: RwLock<Arc<Config>>,
}

pub struct Permit {
    gate: Arc<Gate>,
    epoch: u64,
}

impl clip_platform::Permit for Permit {
    fn is_current(&self) -> bool {
        self.epoch == self.gate.epoch.load(Ordering::Acquire)
            && !self.gate.paused.load(Ordering::Acquire)
            && !self.gate.locked.load(Ordering::Acquire)
    }
}

impl Gate {
    fn permit(self: &Arc<Self>) -> Permit {
        Permit {
            gate: self.clone(),
            epoch: self.epoch.load(Ordering::Acquire),
        }
    }
    fn invalidate(&self) {
        self.epoch.fetch_add(1, Ordering::AcqRel);
    }
    pub(crate) fn set_locked(&self, locked: bool) {
        self.sequence
            .store(pasteboard::sequence(), Ordering::Release);
        self.locked.store(locked, Ordering::Release);
        self.invalidate();
    }
    fn config(&self) -> Result<Arc<Config>> {
        self.config
            .read()
            .map(|config| config.clone())
            .map_err(|_| Error::Stopped)
    }
    fn changed(&self, sequence: u32) -> bool {
        self.sequence.swap(sequence, Ordering::AcqRel) != sequence
            && !self.paused.load(Ordering::Acquire)
            && !self.locked.load(Ordering::Acquire)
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
        if self.gate.paused.load(Ordering::Acquire) || self.gate.locked.load(Ordering::Acquire) {
            return Ok(());
        }
        let sequence = pasteboard::sequence();
        if !self.gate.changed(sequence) {
            return Ok(());
        }
        let permit = self.gate.permit();
        let config = self.gate.config()?;
        let source = Target::snapshot()?;
        if config.policy.capture_delay(source.app(), &[]).is_none() {
            self.send(Event::Ignored("source_policy"))
        } else if let Some(item) = pasteboard::capture(&config, source.app(), sequence)? {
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
        permit: Permit,
        config: &Config,
    ) -> Result<()> {
        let classified = privacy::classify(Box::new(item), config.sensitive_policy);
        if !permit.is_current() {
            if let Ok(mut item) = classified {
                privacy::wipe(&mut item);
            }
            return Ok(());
        }
        let saved = match (&self.capture, classified) {
            (Some(save), Ok(item)) => save(Captured::Regular(
                item,
                config.policy.max_total_bytes,
                permit,
            )),
            (Some(save), Err(Some(secret))) => save(Captured::Sensitive(secret, permit)),
            (None, Ok(item)) => {
                return self.send(Event::Captured {
                    sequence,
                    item,
                    permit,
                });
            }
            (_, Err(_)) => return self.send(Event::Ignored("credential_policy")),
        };
        if saved { Ok(()) } else { Err(Error::Stopped) }
    }

    fn write(
        &self,
        content: Content<'_>,
        authorize: impl FnOnce(u32) -> Result<()>,
    ) -> Result<u32> {
        let sequence = pasteboard::write(content, authorize)?;
        self.gate.sequence.store(sequence, Ordering::Release);
        Ok(sequence)
    }
}

#[derive(Clone)]
pub struct Controls {
    gate: Arc<Gate>,
    events: Sender<Event>,
    work: Sender<Option<Task>>,
}

impl Controls {
    pub fn refresh_menu(&self) {
        hotkeys::refresh(self.gate.paused.load(Ordering::Acquire));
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
            self.gate.config()?.keymap.check(key)?;
        }
        hotkeys::bind(id, key)
    }
    fn reload(&self, config: Config) -> Result<()> {
        hotkeys::reload(&config)?;
        let mut current = self.gate.config.write().map_err(|_| Error::Stopped)?;
        if current.policy != config.policy || current.sensitive_policy != config.sensitive_policy {
            self.gate.invalidate();
        }
        *current = Arc::new(config);
        Ok(())
    }
    fn toggle_pause(&self) {
        // A copy made while paused must not be picked up by the next poll after resume.
        self.gate
            .sequence
            .store(pasteboard::sequence(), Ordering::Release);
        let paused = !self.gate.paused.fetch_xor(true, Ordering::AcqRel);
        self.gate.invalidate();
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
        let initial = pasteboard::sequence();
        let gate = Arc::new(Gate {
            sequence: AtomicU32::new(initial),
            config: RwLock::new(Arc::new(config.clone())),
            ..Gate::default()
        });
        let lock_gate = gate.clone();
        let (registration, status) =
            hotkeys::Registration::start(&config, tx.clone(), instance.is_some(), move |locked| {
                lock_gate.set_locked(locked)
            })?;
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
        self.controls.gate.invalidate();
    }
    fn after_captures(
        &self,
        submit: impl FnOnce(Result<()>) -> bool + Send + 'static,
    ) -> Result<()> {
        self.controls.submit(move |w| {
            if !submit(w.poll()) {
                w.send(Event::Stopped)?;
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
            let config = w.gate.config()?;
            w.deliver(
                pasteboard::dropped(paths, &config)?,
                pasteboard::sequence(),
                permit,
                &config,
            )
        })
    }
    fn copy(&self, content: ClipboardCopy) -> Result<()> {
        let expected = pasteboard::sequence();
        let epoch = self.controls.gate.epoch.load(Ordering::Acquire);
        self.controls.submit(move |w| {
            let authorize = |current: u32, check: Option<&dyn Fn() -> bool>| {
                if current == 0
                    || current != expected
                    || (check.is_some() && epoch != w.gate.epoch.load(Ordering::Acquire))
                    || check.is_some_and(|c| !c())
                {
                    return Err(Error::ClipboardChanged);
                }
                Ok(())
            };
            match content {
                ClipboardCopy::Secret(text, check) => w
                    .write(Content::Secret(&text), |current| {
                        authorize(current, Some(&*check))
                    })?,
                ClipboardCopy::Guarded(mut item, check) => {
                    let res = w.write(Content::Clip(&item, false), |current| {
                        authorize(current, Some(&*check))
                    });
                    privacy::wipe(&mut item);
                    res?;
                }
                ClipboardCopy::Item(item) => {
                    w.write(Content::Clip(&item, false), |current| {
                        authorize(current, None)
                    })?;
                }
            };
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
        self.controls.submit(move |w| {
            let write = || {
                if w.gate.stopping.load(Ordering::Acquire) {
                    return Err(Error::Stopped);
                }
                let config = w.gate.config()?;
                let mode = mode.resolve(config.plain_text);
                let sequence = w.write(
                    Content::Clip(&item, mode == PasteMode::PlainText),
                    |current| guard.begin_write(current),
                )?;
                hide()?;
                let outcome = if mode == PasteMode::CopyOnly || !desktop::trusted() {
                    PasteOutcome::Copied
                } else if guard.is_direct() && !target.is_foreground() {
                    PasteOutcome::FocusLost
                } else {
                    desktop::send_paste(&target, &config, sequence)
                };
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
        let gate = Arc::new(Gate::default());
        let ticket = gate.permit();
        assert!(gate.changed(17));
        assert!(!gate.changed(17));
        gate.sequence.store(18, Ordering::Release);
        assert!(!gate.changed(18));
        gate.paused.store(true, Ordering::Release);
        gate.invalidate();
        assert!(!gate.changed(19));
        gate.paused.store(false, Ordering::Release);
        assert!(!gate.changed(19));
        assert!(!ticket.is_current());
        assert!(gate.changed(20));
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
