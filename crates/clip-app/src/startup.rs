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
