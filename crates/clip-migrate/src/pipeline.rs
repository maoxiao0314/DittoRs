//! One sequential source cursor, a bounded pool that never touches SQLite, and one
//! ordered writer. The scanner can read ahead one page while its predecessor runs.
use std::{
    io,
    path::Path,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, RecvTimeoutError, SyncSender, sync_channel},
    },
    thread,
    time::Duration,
};

use clip_core::{
    model::{ClipItem, GroupNode},
    policy::PrivacyRules,
};
use clip_store::{
    Store,
    import::{ImportPreparation, ImportStager, PreparedClip, SourceRow, StagedFormat},
};

use crate::{
    Ditto, HistorySource, ImportError, PAGE_BYTES, Progress, Result, i18n,
    intake::{self, Opened},
};

pub(super) enum Pending {
    Group(SourceRow, GroupNode, i64),
    // Only the exchange formats and third-party sources require the ordinary-history
    // privacy filter. Ditto preserves original data and suppresses sensitive index text.
    Ditto(SourceRow, Box<ClipItem>, Vec<StagedFormat>),
    Exchange {
        row: SourceRow,
        item: Box<ClipItem>,
        repair: bool,
    },
}

impl Pending {
    pub(super) fn pending_bytes(&self) -> usize {
        match self {
            Self::Group(row, group, _) => {
                row.pending_bytes()
                    + group.name.len()
                    + group.color.as_ref().map_or(0, String::len)
                    + group.hotkey.as_ref().map_or(0, String::len)
            }
            Self::Ditto(row, item, _) | Self::Exchange { row, item, .. } => {
                row.pending_bytes()
                    + intake::metadata(item).map(str::len).sum::<usize>()
                    + item.preview_text.len()
                    + item.ocr_text.len()
                    + item.file_paths.len() * size_of::<String>()
                    + item
                        .formats
                        .iter()
                        .map(|f| size_of_val(f) + f.name.len() + f.data.len())
                        .sum::<usize>()
            }
        }
    }

    fn prepare(self, stage: ImportStager<'_>, rules: &PrivacyRules) -> Result<Record> {
        Ok(match self {
            Self::Group(row, group, created) => Record::Group(row, group, created),
            Self::Ditto(row, item, staged) => {
                Record::Clip(row, Box::new(stage.clip_with_rules(*item, staged, rules)?))
            }
            Self::Exchange { row, item, repair } => {
                let Some(mut item) = intake::ordinary(item, rules) else {
                    return Ok(Record::Skipped);
                };
                // Verify every original format before draining it. Repairs need
                // the original CAS bytes even for text now eligible for inlining.
                let mut staged = Vec::new();
                if repair {
                    for f in item.formats.drain(..) {
                        staged.push(stage.stage(
                            f.name,
                            f.win_format_id,
                            f.data.len(),
                            f.data.as_slice(),
                        )?);
                    }
                }
                Record::Clip(row, Box::new(stage.clip_with_rules(*item, staged, rules)?))
            }
        })
    }
}

enum Record {
    Group(SourceRow, GroupNode, i64),
    Clip(SourceRow, Box<PreparedClip>),
    Skipped,
}

#[derive(Default)]
pub(super) struct Page {
    pub existing: u64,
    pub skipped: u64,
    pub skipped_groups: u64,
    pub missing_assets: u64,
    pub corrupt_assets: u64,
    pub privacy_skipped: u64,
    pub bytes: usize,
    pub records: Vec<Pending>,
    pub groups: bool,
    pub link: bool,
}

impl Page {
    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
            && self.existing == 0
            && self.skipped == 0
            && self.skipped_groups == 0
    }

    pub fn take(&mut self) -> Self {
        std::mem::replace(
            self,
            Self {
                groups: self.groups,
                ..Self::default()
            },
        )
    }

    // Ditto checks identity before fetching payloads. Streaming exchange readers
    // learn the id with the payload, so check their mappings once per page here.
    fn skip_existing(&mut self, prep: &ImportPreparation) -> Result<()> {
        let ids: Vec<_> = self
            .records
            .iter()
            .filter_map(|record| match record {
                Pending::Exchange { row, .. } => Some(row.id),
                Pending::Group(row, _, _) if !self.groups => Some(row.id),
                _ => None,
            })
            .collect();
        if ids.is_empty() {
            return Ok(());
        }
        let (existing, missing) = prep.existing(&ids)?;
        self.records.retain_mut(|record| match record {
            Pending::Exchange { row, item, repair } => {
                if existing.contains(&row.id) {
                    clip_core::privacy::wipe(item);
                    self.existing += 1;
                    return false;
                }
                *repair = missing.contains(&row.id);
                true
            }
            Pending::Group(row, _, _) if !self.groups => !existing.contains(&row.id),
            _ => true,
        });
        Ok(())
    }

    fn dispatch(&mut self, workers: &[SyncSender<Job>]) -> Result<Vec<Receiver<Chunk>>> {
        let mut records = std::mem::take(&mut self.records).into_iter();
        let count = records.len().div_ceil(workers.len());
        let mut replies = Vec::with_capacity(workers.len());
        for worker in workers {
            if records.len() == 0 {
                break;
            }
            let (reply, result) = sync_channel(1);
            worker
                .send(Job {
                    records: records.by_ref().take(count).collect(),
                    reply,
                })
                .map_err(|_| failure())?;
            replies.push(result);
        }
        Ok(replies)
    }

    fn commit(
        self,
        records: Vec<Record>,
        store: &mut Store,
        source: &str,
        report: &mut Progress,
    ) -> Result<()> {
        if self.groups {
            report.groups += self.existing;
            report.skipped_groups += self.skipped;
        } else {
            report.scanned += self.existing + self.skipped;
            report.existing += self.existing;
            report.skipped += self.skipped;
            report.skipped_groups += self.skipped_groups;
            report.missing_assets += self.missing_assets;
            report.corrupt_assets += self.corrupt_assets;
            report.privacy_skipped += self.privacy_skipped;
            report.batches += 1;
        }
        // A healthy retry does not need to compete with an active writer.
        if records.is_empty() && (!self.link || !store.import_links_pending(source)?) {
            return Ok(());
        }
        let batch = store.import_batch(source)?;
        for record in records {
            match record {
                Record::Group(row, group, created) => {
                    batch.commit_group(row, &group, created)?;
                    report.groups += 1;
                }
                Record::Clip(row, clip) => {
                    report.scanned += 1;
                    let count = clip.format_count();
                    if let Some(bytes) = batch.commit_clip(row, *clip)? {
                        report.record(count, bytes);
                    } else {
                        report.existing += 1;
                    }
                }
                Record::Skipped => {
                    report.scanned += 1;
                    report.skipped += 1;
                    report.privacy_skipped += 1;
                }
            }
        }
        if self.link {
            batch.link_groups()?;
        }
        batch.commit()?;
        report.peak_batch_bytes = report.peak_batch_bytes.max(self.bytes as u64);
        report.oversized_batches += u64::from(self.bytes > PAGE_BYTES);
        Ok(())
    }
}

type Chunk = Result<Vec<Record>>;
struct Job {
    records: Vec<Pending>,
    reply: SyncSender<Chunk>,
}
struct InFlight {
    key: Arc<str>,
    page: Page,
    replies: Vec<Receiver<Chunk>>,
}

fn failure() -> ImportError {
    io::Error::other(i18n::preparation_failed()).into()
}

fn scan(
    source: &mut dyn HistorySource<Batch = Option<Page>>,
    prep: &ImportPreparation,
    rules: &PrivacyRules,
    limit: Option<usize>,
    cancelled: &AtomicBool,
    tx: SyncSender<InFlight>,
    ack: Receiver<()>,
) -> Result<()> {
    let key: Arc<str> = source.key().into();
    let stage = prep.stager();
    thread::scope(|scope| {
        // The writer acknowledgement limits read-ahead to one ordinary page.
        // Let idle workers start that page even if a previous image is still encoding.
        let count = thread::available_parallelism().map_or(1, |n| n.get().min(4));
        let mut workers = Vec::with_capacity(count);
        let mut handles = Vec::with_capacity(count);
        for index in 0..count {
            let (jobs, work) = sync_channel::<Job>(1);
            let handle = thread::Builder::new()
                .name(format!("import-prepare-{index}"))
                .spawn_scoped(scope, move || {
                    for job in work {
                        let result = job
                            .records
                            .into_iter()
                            .map(|row| {
                                if cancelled.load(Ordering::Relaxed) {
                                    return Err(ImportError::Cancelled);
                                }
                                row.prepare(stage, rules)
                            })
                            .collect();
                        if job.reply.send(result).is_err() {
                            break;
                        }
                    }
                })?;
            workers.push(jobs);
            handles.push(handle);
        }
        let mut pending = false;
        let mut handoff = |page: Option<Page>| -> Result<()> {
            if cancelled.load(Ordering::Relaxed) {
                return Err(ImportError::Cancelled);
            }
            // Prepare the next ordinary page while the writer commits its
            // predecessor. A drain or oversized page always waits first.
            let mut page = page;
            if let Some(p) = &mut page {
                p.skip_existing(prep)?;
                // Consecutive single-bitmap pages must not queue on the same worker.
                workers.rotate_left(1);
            }
            let ready = match &mut page {
                Some(p) if p.bytes <= PAGE_BYTES => Some(p.dispatch(&workers)?),
                _ => None,
            };
            if pending {
                ack.recv().map_err(|_| ImportError::Cancelled)?;
                pending = false;
            }
            if let Some(mut page) = page {
                let replies = match ready {
                    Some(replies) => replies,
                    None => page.dispatch(&workers)?,
                };
                let oversized = page.bytes > PAGE_BYTES;
                tx.send(InFlight {
                    key: key.clone(),
                    page,
                    replies,
                })
                .map_err(|_| ImportError::Cancelled)?;
                if oversized {
                    ack.recv().map_err(|_| ImportError::Cancelled)?;
                } else {
                    pending = true;
                }
            }
            Ok(())
        };
        let result = source.scan(limit, &mut handoff);
        // Even when scanning failed, allow the previous page to finish while its
        // temporary files and the staging lease are still alive.
        let drained = handoff(None);
        drop(workers);
        for handle in handles {
            handle.join().map_err(|_| failure())?;
        }
        result.and(drained)
    })
}

fn receive<T>(rx: &Receiver<T>, mut checkpoint: impl FnMut() -> bool) -> Result<Option<T>> {
    loop {
        match rx.recv_timeout(Duration::from_millis(8)) {
            Ok(value) => return Ok(Some(value)),
            Err(RecvTimeoutError::Disconnected) => return Ok(None),
            Err(RecvTimeoutError::Timeout) if !checkpoint() => return Err(ImportError::Cancelled),
            Err(RecvTimeoutError::Timeout) => {}
        }
    }
}

// Drain contiguous chunks in source order. Never start a write transaction
// before every worker succeeds.
fn collect(replies: Vec<Receiver<Chunk>>, mut checkpoint: impl FnMut() -> bool) -> Chunk {
    let mut records = Vec::new();
    for reply in replies {
        records.extend(receive(&reply, &mut checkpoint)?.ok_or_else(failure)??);
    }
    Ok(records)
}

pub(super) fn stream(
    open: impl FnOnce(&Path) -> Result<Opened> + Send,
    store: &mut Store,
    limit: Option<usize>,
    mut checkpoint: impl FnMut(Option<&Progress>, &mut Store) -> bool,
) -> Result<Progress> {
    struct CancelGuard<'a> {
        cancelled: &'a AtomicBool,
        interrupt: &'a OnceLock<rusqlite::InterruptHandle>,
        armed: bool,
    }
    impl Drop for CancelGuard<'_> {
        fn drop(&mut self) {
            if self.armed {
                self.cancelled.store(true, Ordering::Relaxed);
                if let Some(handle) = self.interrupt.get() {
                    handle.interrupt();
                }
            }
        }
    }

    let interrupt = OnceLock::new();
    let cancelled = AtomicBool::new(false);
    let dir = store.directory().to_owned();
    thread::scope(|scope| {
        let (tx, rx) = sync_channel(0);
        let (resume, ack) = sync_channel(1);
        let interrupt = &interrupt;
        let cancelled = &cancelled;
        let task = thread::Builder::new()
            .name("import-scan".into())
            .spawn_scoped(scope, move || {
                let mut input = open(&dir)?;
                if let Some(handle) = input.interrupt() {
                    interrupt.get_or_init(|| handle);
                }
                let (key, rules) = match &input {
                    Opened::Ditto(source) => (source.key.as_str(), PrivacyRules::default()),
                    Opened::Other(other) => (other.key.as_str(), other.rules.clone()),
                };
                let stage = ImportPreparation::open(&dir, key)?;
                let mut ditto;
                let mut reader;
                let source: &mut dyn HistorySource<Batch = Option<Page>> = match &mut input {
                    Opened::Ditto(source) => {
                        ditto = Ditto {
                            source,
                            stage: &stage,
                            cancelled,
                        };
                        &mut ditto
                    }
                    Opened::Other(input) => {
                        reader = intake::Reader {
                            input,
                            stage: &stage,
                        };
                        &mut reader
                    }
                };
                scan(source, &stage, &rules, limit, cancelled, tx, ack)
            })?;
        // Arm a drop guard so even a panic inside `checkpoint` interrupts `import-scan`
        // before `thread::scope` joins it.
        let mut guard = CancelGuard {
            cancelled,
            interrupt,
            armed: true,
        };
        let mut report = Progress::default();
        let result = (|| {
            while let Some(InFlight { key, page, replies }) =
                receive(&rx, || checkpoint(None, store))?
            {
                let records = collect(replies, || checkpoint(None, store))?;
                page.commit(records, store, &key, &mut report)?;
                if !checkpoint(Some(&report), store) {
                    return Err(ImportError::Cancelled);
                }
                resume.send(()).map_err(|_| ImportError::Cancelled)?;
            }
            Ok(())
        })();
        if result.is_ok() {
            guard.armed = false;
        }
        drop(guard);
        drop(rx);
        drop(resume);
        let prepared = task.join().map_err(|_| failure())?;
        result?;
        prepared?;
        store.release_memory()?;
        // Only the writer knows how many rows survived privacy filtering and deduplication.
        if report.imported == 0 && (report.missing_assets > 0 || report.corrupt_assets > 0) {
            return Err(ImportError::InvalidAssets {
                missing: report.missing_assets,
                corrupt: report.corrupt_assets,
                private: report.privacy_skipped,
            });
        }
        Ok(report)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reversed_chunk_completion_preserves_source_order() -> Result<()> {
        let mut page = Page::default();
        for id in 1..=11 {
            let row = SourceRow {
                id,
                parent: None,
                metadata: String::new(),
                large_fields: vec![],
            };
            page.records
                .push(Pending::Group(row, GroupNode::default(), id));
        }
        let (workers, jobs): (Vec<_>, Vec<_>) = (0..4).map(|_| sync_channel(1)).unzip();
        let replies = page.dispatch(&workers)?;
        drop(workers);
        for job in jobs.into_iter().rev() {
            let Job { records, reply } = job.recv().map_err(|_| failure())?;
            let chunk = records
                .into_iter()
                .map(|pending| {
                    let Pending::Group(row, group, created) = pending else {
                        return Err(failure());
                    };
                    Ok(Record::Group(row, group, created))
                })
                .collect();
            reply.send(chunk).map_err(|_| failure())?;
        }
        let records = collect(replies, || true)?;
        let ids = records.into_iter().filter_map(|r| match r {
            Record::Group(row, ..) => Some(row.id),
            _ => None,
        });
        assert!(ids.eq(1..=11));
        Ok(())
    }

    #[test]
    fn missing_worker_reply_aborts_batch() {
        let (sender, receiver) = sync_channel(1);
        drop(sender);
        assert!(matches!(
            collect(vec![receiver], || true),
            Err(ImportError::File(_))
        ));
    }

    #[test]
    fn reject_exchange_file_inside_swept_staging_directory() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let staging = dir.path().join("import-staging");
        std::fs::create_dir(&staging)?;
        let source = staging.join("input.jsonl");
        let bytes = b"{}\n";
        std::fs::write(&source, bytes)?;
        assert!(matches!(
            crate::import(crate::ImportKind::Jsonl, &source, dir.path(), None, |_| {}),
            Err(ImportError::SameFile)
        ));
        assert_eq!(std::fs::read(source)?, bytes);
        Ok(())
    }
}
