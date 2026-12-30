//! Only pending, relevant commands delay a read. The UI never waits on the
//! writer and a failed prerequisite cannot fall through to an adjacent clip.
use super::{Job, Paste, WorkerReader, recv_idle};
use crate::CapturePermit;
use crate::{Message, i18n as t};
use async_channel::{Receiver, Sender};
use clip_core::{model::ClipItem, transform};
use clip_platform::{PasteMode, Permit as _};
use clip_store::{PreparedCapture, Reader, ReplayKey, ReplayMode, Store, StoreError};
use gpui_kit::Result;
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
};

#[derive(Clone)]
struct Dependency {
    sequence: u64,
    affected: Option<i64>,
    done: Receiver<()>,
    committed: Arc<AtomicBool>,
}

#[derive(Default)]
pub struct Writes {
    sequence: u64,
    pending: Vec<Dependency>,
}

impl Writes {
    pub fn submit(&mut self, jobs: &Sender<Job>, job: Job, ui: &Sender<Message>) -> bool {
        self.pending.retain(|d| !d.done.is_closed());
        let Some(affected) = (match &job {
            Job::Edit(edit) => edit.replay_change(),
            Job::Prune(..) => Some(None),
            _ => None,
        }) else {
            return accepted(jobs.try_send(job).is_ok(), ui);
        };
        self.sequence += 1;
        let (tx, done) = async_channel::bounded(1);
        let committed = Arc::<AtomicBool>::default();
        if !accepted(
            jobs.try_send(Job::Ordered(Box::new(job), tx, committed.clone()))
                .is_ok(),
            ui,
        ) {
            return false;
        }
        self.pending.push(Dependency {
            sequence: self.sequence,
            affected,
            done,
            committed,
        });
        true
    }

    pub fn request(
        &self,
        operation: u64,
        source: Source,
        paste: Paste,
        separator: String,
    ) -> Request {
        let dependencies = self
            .pending
            .iter()
            .filter(|d| {
                !d.done.is_closed()
                    && d.sequence <= self.sequence
                    && d.affected.is_none_or(|id| source.contains(id))
            })
            .cloned()
            .collect();
        Request {
            operation,
            source,
            paste,
            separator,
            dependencies,
        }
    }
}

fn accepted(ok: bool, ui: &Sender<Message>) -> bool {
    if !ok {
        let _ = ui.try_send(Message::Error(t::busy().into()));
    }
    ok
}

pub enum Source {
    Selection(Vec<ReplayKey>),
    ImageDrop(ReplayKey, clip_core::policy::PrivacyRules),
    Hotkey(i64),
    Latest,
}

impl Source {
    fn contains(&self, id: i64) -> bool {
        match self {
            Self::Selection(keys) => keys.iter().any(|k| k.id == id),
            Self::ImageDrop(key, _) => key.id == id,
            Self::Hotkey(key) => *key == id,
            Self::Latest => true,
        }
    }

    pub fn ids(&self) -> Vec<i64> {
        match self {
            Self::Selection(keys) => keys.iter().map(|k| k.id).collect(),
            Self::ImageDrop(key, _) => vec![key.id],
            Self::Hotkey(id) => vec![*id],
            Self::Latest => vec![],
        }
    }
}

pub struct Request {
    pub operation: u64,
    pub source: Source,
    pub paste: Paste,
    separator: String,
    dependencies: Vec<Dependency>,
}

impl Request {
    pub fn failure(&self, error: clip_platform::Error) -> Message {
        Message::Loaded {
            operation: self.operation,
            mode: self.paste.mode,
            ids: Vec::new(),
            item: Err(error.into()),
            drag_file: None,
        }
    }

    fn run(&self, reader: &Reader) -> Result<Box<ClipItem>> {
        for dep in &self.dependencies {
            // Waiting for channel close also covers a writer that terminated
            // before it could acknowledge this command.
            let _ = dep.done.recv_blocking();
            if !dep.committed.load(Ordering::Acquire) {
                return Err(clip_platform::Error::Invalid(t::dependency_failed()).into());
            }
        }
        match &self.source {
            Source::Selection(keys) => load(reader, keys, self.paste, &self.separator),
            Source::ImageDrop(key, _) => load(reader, &[*key], self.paste, &self.separator),
            Source::Hotkey(id) => load(reader, &[reader.key(*id)?], self.paste, &self.separator),
            Source::Latest => Err(clip_platform::Error::Invalid(t::no_history()).into()),
        }
    }
}

pub(super) fn load(
    db: &Reader,
    keys: &[ReplayKey],
    paste: Paste,
    separator: &str,
) -> Result<Box<ClipItem>> {
    if keys.len() == 1 && paste.transform.is_none() {
        let mode = if paste.mode == PasteMode::PlainText {
            ReplayMode::Plain
        } else {
            ReplayMode::Original
        };
        return Ok(Box::new(
            db.replay(keys, mode)?
                .next()
                .ok_or(StoreError::InvalidClip)??,
        ));
    }
    let items = db
        .replay(keys, ReplayMode::Merge)?
        .map(|item| -> Result<_> { Ok(item?) });
    Ok(Box::new(transform::try_combine(
        items,
        separator,
        paste.reverse,
        paste.transform.as_slice(),
    )?))
}

#[derive(Clone)]
pub struct Loader(mpsc::SyncSender<Request>);

impl Loader {
    pub fn start(db: &Store, ui: Sender<Message>) -> Result<Self> {
        let mut db = WorkerReader::new(db);
        let (tx, rx) = mpsc::sync_channel::<Request>(2);
        thread::Builder::new()
            .name("history-paste".into())
            .spawn(move || {
                while let Some(request) = recv_idle(&rx, Duration::from_secs(4), || db.close()) {
                    let item = db
                        .get()
                        .map_err(Into::into)
                        .and_then(|reader| request.run(reader));
                    let drag_file = match (&request.source, &item) {
                        (Source::ImageDrop(key, rules), Ok(clip)) => db
                            .get()
                            .ok()
                            .and_then(|reader| crate::media::drag_file(reader, *key, clip, rules)),
                        _ => None,
                    };
                    let message = Message::Loaded {
                        operation: request.operation,
                        mode: request.paste.mode,
                        ids: request.source.ids(),
                        item,
                        drag_file,
                    };
                    if ui.try_send(message).is_err() {
                        break;
                    }
                }
            })?;
        Ok(Self(tx))
    }

    pub fn send(&self, request: Request, ui: &Sender<Message>) {
        if let Err(e) = self.0.try_send(request) {
            let request = match e {
                mpsc::TrySendError::Full(r) | mpsc::TrySendError::Disconnected(r) => r,
            };
            let _ = ui.try_send(request.failure(clip_platform::Error::Invalid(t::busy())));
        }
    }
}

pub enum Stage {
    Barrier(mpsc::Sender<bool>),
    Capture(Box<ClipItem>, usize, Option<CapturePermit>),
    Latest(Loader, Request),
}

// One producer preserves classification order. Capacity and byte permits
// remain attached to each capture until commit, cancellation or failure.
pub fn stager(
    dir: PathBuf,
    jobs: Sender<Job>,
) -> Result<(mpsc::SyncSender<Stage>, thread::JoinHandle<()>)> {
    let (tx, rx) = mpsc::sync_channel(4);
    let thread = thread::Builder::new()
        .name("capture-prepare".into())
        .spawn(move || {
            for next in rx {
                let job = match next {
                    Stage::Capture(mut item, limit, permit) => {
                        let result = if permit.as_ref().is_some_and(|p| !p.is_current()) {
                            clip_core::privacy::wipe(&mut item);
                            Err(StoreError::HistoryChanged)
                        } else {
                            PreparedCapture::new(&dir, item, limit)
                        };
                        Job::Capture(result.map(Box::new), permit)
                    }
                    Stage::Barrier(done) => Job::Barrier(done),
                    Stage::Latest(loader, request) => Job::Latest(loader, request),
                };
                if jobs.send_blocking(job).is_err() {
                    break;
                }
            }
        })?;
    Ok((tx, thread))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn request(writes: &Writes, n: u64, key: ReplayKey) -> Request {
        writes.request(
            n,
            Source::Selection(vec![key]),
            Paste::new(PasteMode::Original),
            String::new(),
        )
    }

    #[test]
    fn queued_failure_blocks_only_dependent_ids_and_overflow_is_reported() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut db = Store::open(dir.path())?;
        let ids = db.insert_batch(&["first", "other"].map(ClipItem::text))?;
        let reader = db.reader()?;
        let mut writes = Writes::default();
        let (ui, rx) = async_channel::unbounded();
        let (jobs, work) = async_channel::bounded(1);
        assert!(writes.submit(&jobs, Job::Edit(crate::history::Edit::Remove(ids[0])), &ui));
        assert!(!writes.submit(&jobs, Job::Edit(crate::history::Edit::Remove(ids[1])), &ui));
        assert!(matches!(rx.try_recv(), Ok(Message::Error(_))));
        assert_eq!(
            request(&writes, 1, reader.key(ids[1])?)
                .run(&reader)?
                .preview_text,
            "other"
        );
        let dependent = request(&writes, 2, reader.key(ids[0])?);
        drop(work.try_recv()?);
        assert!(dependent.run(&reader).is_err());
        Ok(())
    }

    #[test]
    fn held_import_and_full_writer_queue_do_not_block_replay() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut db = Store::open(dir.path())?;
        let item = ClipItem::text(&"a".repeat(2047));
        let id = db.insert_batch(std::slice::from_ref(&item))?[0];
        let key = db.reader()?.key(id)?;
        let (ui, events) = async_channel::unbounded();
        let loader = Loader::start(&db, ui.clone())?;
        let (jobs, _work) = async_channel::bounded(8);
        for _ in 0..8 {
            assert!(jobs.try_send(Job::Used(vec![id], 1)).is_ok());
        }
        let writes = Writes::default();
        let (held, started) = mpsc::channel();
        let writer = thread::spawn(move || -> clip_store::Result<()> {
            let batch = db.import_batch("synthetic")?;
            held.send(()).unwrap();
            thread::sleep(Duration::from_millis(500));
            batch.commit()
        });
        started.recv()?;
        let mut samples = Vec::new();
        for n in 0..100 {
            let start = Instant::now();
            loader.send(request(&writes, n, key), &ui);
            let Message::Loaded {
                operation,
                item: result,
                ..
            } = events.recv_blocking()?
            else {
                panic!()
            };
            samples.push(start.elapsed().as_micros());
            assert_eq!(operation, n);
            assert!(result?.formats == item.formats);
            if n == 0 {
                assert!(!writer.is_finished());
            }
        }
        writer.join().unwrap()?;
        samples.sort_unstable();
        eprintln!(
            "replay_4KiB samples=100 p50_us={} p95_us={} max_us={} within_30ms={}",
            samples[49],
            samples[94],
            samples[99],
            samples.iter().filter(|&&n| n <= 30000).count()
        );
        Ok(())
    }
}
