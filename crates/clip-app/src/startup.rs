//! Opt-in, content-free startup trace. Times are cumulative microseconds since main.
use std::{
    fs::File,
    io::{self, Write},
    path::PathBuf,
    sync::{Mutex, OnceLock},
    time::{Instant, SystemTime},
};

struct Trace {
    start: Instant,
    epoch_us: u128,
    file: PathBuf,
    events: Mutex<Vec<(&'static str, u128)>>,
}

static TRACE: OnceLock<Trace> = OnceLock::new();

pub fn begin() {
    let start = Instant::now();
    let epoch = SystemTime::now();
    if let Some(file) = std::env::var_os("DITTORS_STARTUP_TRACE") {
        let _ = TRACE.set(Trace {
            start,
            epoch_us: epoch
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap_or_default()
                .as_micros(),
            file: file.into(),
            events: Mutex::new(Vec::with_capacity(20)),
        });
    }
}

pub fn mark(stage: &'static str) {
    if let Some(trace) = TRACE.get()
        && let Ok(mut events) = trace.events.lock()
    {
        events.push((stage, trace.start.elapsed().as_micros()));
    }
}

pub fn finish() {
    if let Some(trace) = TRACE.get() {
        mark("ready");
        let _ = std::thread::Builder::new()
            .name("startup-trace".into())
            .spawn(move || -> io::Result<()> {
                let mut file = io::BufWriter::new(File::create_new(&trace.file)?);
                writeln!(file, "entry_unix_us={}", trace.epoch_us)?;
                if let Ok(events) = trace.events.lock() {
                    for (stage, us) in events.iter() {
                        writeln!(file, "{stage}={us}")?;
                    }
                }
                file.flush()
            });
    }
}

// Opt-in timing only. The UI never opens a trace file or waits for I/O.
// A platform frame callback is a scheduling milestone, not a GPU fence.
#[derive(Clone, Default)]
pub struct Interaction {
    sender: Option<std::sync::mpsc::SyncSender<(u64, &'static str, u128)>>,
    current: Option<(u64, Instant)>,
    selectable: bool,
}

impl Interaction {
    pub fn new() -> Self {
        let Some(path) = std::env::var_os("DITTORS_INTERACTION_TRACE") else {
            return Self::default();
        };
        let (sender, receiver) = std::sync::mpsc::sync_channel(256);
        let _ = std::thread::Builder::new()
            .name("interaction-trace".into())
            .spawn(move || -> io::Result<()> {
                let mut file = File::create_new(path)?;
                for (id, stage, us) in receiver {
                    writeln!(file, "{id},{stage},{us}")?;
                }
                Ok(())
            });
        Self {
            sender: Some(sender),
            ..Default::default()
        }
    }
    pub fn open(&mut self, id: u64, start: Instant) {
        self.current = Some((id, start));
        self.selectable = false;
        if let Some(tx) = &self.sender {
            let _ = tx.try_send((id, "request", 0));
        }
    }
    pub fn mark(&self, stage: &'static str) {
        if let (Some(tx), Some((id, start))) = (&self.sender, self.current) {
            let _ = tx.try_send((id, stage, start.elapsed().as_micros()));
        }
    }
    pub fn enabled(&self) -> bool {
        self.sender.is_some()
    }
    pub fn selection(&mut self, available: bool) {
        if !self.selectable && available {
            self.mark("selectable");
            self.selectable = true;
        }
    }
}
