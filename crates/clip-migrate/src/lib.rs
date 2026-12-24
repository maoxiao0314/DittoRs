#![forbid(unsafe_code)]

mod copyq;
mod exchange;
mod foreign;
mod i18n;
mod intake;
mod source;

pub use exchange::export_jsonl;
pub use intake::{ImportKind, import, import_into, import_into_scheduled};

use std::{
    io::{self, Read},
    path::Path,
    sync::{
        OnceLock,
        atomic::{AtomicBool, Ordering},
    },
};

use clip_core::{
    formats,
    model::{ClipFormat, GroupNode},
};
use clip_store::{
    Store, StoreError,
    import::{ImportPreparation, PreparedClip, SourceRow},
};
use rusqlite::{ErrorCode, MAIN_DB};
use thiserror::Error;

use source::Source;

const PAGE_SIZE: usize = 500;
const PREFIX: usize = 64 * 1024;

#[derive(Debug, Default, Clone, Copy)]
pub struct Progress {
    pub batches: u64,
    /// Logical payload and metadata charge of the largest committed Ditto
    /// batch. Staged payloads live on disk, so this is not process RSS.
    pub peak_batch_bytes: u64,
    pub oversized_batches: u64,
    pub scanned: u64,
    pub imported: u64,
    pub existing: u64,
    pub skipped: u64,
    pub groups: u64,
    pub skipped_groups: u64,
    pub formats: u64,
    pub raw_bytes: u64,
    pub unique_bytes: u64,
    pub stored_bytes: u64,
    pub webp_bytes: u64,
    pub plain_bytes: u64,
}

#[derive(Debug, Error)]
pub enum ImportError {
    #[error("{}", i18n::cancelled())]
    Cancelled,
    #[error("{}", i18n::same_file())]
    SameFile,
    #[error("{}", i18n::pending_wal())]
    PendingWal,
    #[error("{}", i18n::pending_journal())]
    PendingJournal,
    #[error("{}: {}", i18n::lookup(), .0)]
    Lookup(#[source] rusqlite::Error),
    #[error("{}", i18n::invalid_path())]
    InvalidPath,
    #[error("{}: {}", i18n::schema(), .0)]
    Schema(&'static str),
    #[error("{}", i18n::payload())]
    InvalidPayload,
    #[error("{}: {}", i18n::file(), .0)]
    File(#[from] io::Error),
    #[error("{}: {}", i18n::sqlite(), .0)]
    Sql(#[from] rusqlite::Error),
    #[error(transparent)]
    Store(#[from] StoreError),
}

type Result<T> = std::result::Result<T, ImportError>;

fn bad_row(err: &rusqlite::Error) -> bool {
    use rusqlite::Error::*;
    matches!(
        err,
        FromSqlConversionFailure(..)
            | IntegralValueOutOfRange(..)
            | Utf8Error(..)
            | InvalidColumnType(..)
            | QueryReturnedNoRows
            | BlobSizeError
    ) || matches!(
        err.sqlite_error_code(),
        Some(ErrorCode::DatabaseCorrupt | ErrorCode::TooBig | ErrorCode::TypeMismatch)
    )
}

impl ImportError {
    fn skippable(&self) -> bool {
        match self {
            Self::InvalidPayload => true,
            Self::Sql(err) => bad_row(err),
            Self::Store(StoreError::SourceRead(err)) => {
                err.kind() == io::ErrorKind::UnexpectedEof
                    || err
                        .get_ref()
                        .and_then(|e| e.downcast_ref::<rusqlite::Error>())
                        .is_some_and(bad_row)
            }
            _ => false,
        }
    }
}

/// Read a fixed snapshot. Stage payloads on disk with bounded codec buffers. The callback observes committed batches only.
pub fn import_ditto(
    path: &Path,
    output: &Path,
    limit: Option<usize>,
    mut progress: impl FnMut(&Progress),
) -> Result<Progress> {
    let source = Source::open(path, output)?;
    let mut store = Store::open(output)?;
    stream(
        move |_| Ok(source),
        &mut store,
        limit,
        |report, _| {
            if let Some(report) = report
                && report.batches > 0
            {
                progress(report);
            }
            true
        },
    )
}

const PAGE_BYTES: usize = 8 * 1024 * 1024;

enum Record {
    Group(SourceRow, GroupNode, i64),
    Clip(SourceRow, Box<PreparedClip>),
}

impl Record {
    fn pending_bytes(&self) -> usize {
        match self {
            Self::Group(row, group, _) => row.pending_bytes().saturating_add(group.name.len()),
            Self::Clip(row, clip) => row.pending_bytes().saturating_add(clip.pending_bytes()),
        }
    }
}

#[derive(Default)]
struct Page {
    existing: u64,
    skipped: u64,
    bytes: usize,
    records: Vec<Record>,
    groups: bool,
    link: bool,
}

impl Page {
    fn is_empty(&self) -> bool {
        self.records.is_empty() && self.existing == 0 && self.skipped == 0
    }

    fn take(&mut self) -> Self {
        std::mem::replace(
            self,
            Self {
                groups: self.groups,
                ..Self::default()
            },
        )
    }

    fn commit(self, store: &mut Store, source: &str, report: &mut Progress) -> Result<()> {
        if self.groups {
            report.groups += self.existing;
            report.skipped_groups += self.skipped;
        } else {
            report.scanned += self.existing + self.skipped + self.records.len() as u64;
            report.existing += self.existing;
            report.skipped += self.skipped;
            report.batches += 1;
        }
        // Preserve progress and cancellation checkpoints on a healthy retry
        // without competing for the writer. Recheck links after a partial import.
        if self.records.is_empty() && (!self.link || !store.import_links_pending(source)?) {
            return Ok(());
        }
        let batch = store.import_batch(source)?;
        for record in self.records {
            match record {
                Record::Group(row, group, created) => {
                    batch.commit_group(row, &group, created)?;
                    report.groups += 1;
                }
                Record::Clip(row, clip) => {
                    let count = clip.format_count();
                    if let Some(bytes) = batch.commit_clip(row, *clip)? {
                        report.record(count, bytes);
                    } else {
                        report.existing += 1;
                    }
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

fn stream(
    open: impl FnOnce(&Path) -> Result<Source> + Send,
    store: &mut Store,
    limit: Option<usize>,
    mut checkpoint: impl FnMut(Option<&Progress>, &mut Store) -> bool,
) -> Result<Progress> {
    use std::{
        sync::mpsc::{RecvTimeoutError, sync_channel},
        thread,
        time::Duration,
    };
    let interrupt = OnceLock::new();
    let cancelled = AtomicBool::new(false);
    let dir = store.directory().to_owned();
    thread::scope(|scope| {
        let (tx, rx) = sync_channel(0);
        let (resume, ack) = sync_channel(1);
        let interrupt = &interrupt;
        let cancelled = &cancelled;
        let task = thread::Builder::new()
            .name("ditto-prepare".into())
            .spawn_scoped(scope, move || {
                let source = open(&dir)?;
                interrupt.get_or_init(|| source.db.get_interrupt_handle());
                let stage = ImportPreparation::open(&dir, &source.key)?;
                // One page may be in the writer while we prepare the next.
                // A drain (None) is also required before and after large rows.
                let mut pending = false;
                let mut handoff = |page: Option<Page>| -> Result<()> {
                    if pending {
                        ack.recv().map_err(|_| ImportError::Cancelled)?;
                    }
                    pending = page.is_some();
                    if let Some(page) = page {
                        tx.send((source.key.clone(), page))
                            .map_err(|_| ImportError::Cancelled)?;
                    }
                    Ok(())
                };
                let result = prepare(&source, &stage, limit, cancelled, &mut handoff);
                // Retain the staging lease until the writer consumes all
                // TempPaths, including on an error preparing the next page.
                handoff(None)?;
                result
            })?;
        let mut report = Progress::default();
        let result = (|| {
            loop {
                match rx.recv_timeout(Duration::from_millis(8)) {
                    Ok((key, page)) => {
                        page.commit(store, &key, &mut report)?;
                        if !checkpoint(Some(&report), store) {
                            return Err(ImportError::Cancelled);
                        }
                        resume.send(()).map_err(|_| ImportError::Cancelled)?;
                    }
                    Err(RecvTimeoutError::Timeout) => {
                        if !checkpoint(None, store) {
                            return Err(ImportError::Cancelled);
                        }
                    }
                    Err(RecvTimeoutError::Disconnected) => return Ok(()),
                }
            }
        })();
        if result.is_err() {
            cancelled.store(true, Ordering::Relaxed);
            if let Some(handle) = interrupt.get() {
                handle.interrupt();
            }
        }
        drop(rx);
        drop(resume);
        let prepared = task
            .join()
            .map_err(|_| io::Error::other(i18n::preparation_failed()))?;
        result?;
        prepared?;
        store.release_memory()?;
        Ok(report)
    })
}

fn prepare(
    source: &Source,
    stage: &ImportPreparation,
    limit: Option<usize>,
    cancelled: &AtomicBool,
    mut send: impl FnMut(Option<Page>) -> Result<()>,
) -> Result<()> {
    let limit = limit.map_or(-1, |n| i64::try_from(n).unwrap_or(i64::MAX));
    for groups in [true, false] {
        let mut stmt = source.db.prepare(if groups {
            &source.group_ids
        } else {
            &source.clip_ids
        })?;
        let mut rows = stmt.query_map(
            rusqlite::params_from_iter((!groups).then_some(limit)),
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1).ok())),
        )?;
        loop {
            let page = rows
                .by_ref()
                .take(PAGE_SIZE)
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let last = page.len() < PAGE_SIZE;
            let (existing, missing) =
                stage.existing(&page.iter().filter_map(|(_, id)| *id).collect::<Vec<_>>())?;
            let mut batch = Page {
                groups,
                ..Page::default()
            };
            for (row_id, id) in page {
                if cancelled.load(Ordering::Relaxed) {
                    return Err(ImportError::Cancelled);
                }
                if id.is_some_and(|id| existing.contains(&id)) {
                    batch.existing += 1;
                    continue;
                }
                let reserved = std::cell::Cell::new(0usize);
                let mut reserve = |n: usize| -> Result<()> {
                    let previous = reserved.get();
                    reserved.set(previous.saturating_add(n));
                    if reserved.get().saturating_add(batch.bytes) > PAGE_BYTES && !batch.is_empty()
                    {
                        send(Some(batch.take()))?;
                    }
                    if previous <= PAGE_BYTES && reserved.get() > PAGE_BYTES {
                        send(None)?;
                    }
                    Ok(())
                };
                let repair = id.is_some_and(|id| missing.contains(&id));
                let record =
                    match prepare_record(source, stage, row_id, groups, repair, &mut reserve) {
                        Ok(record) => record,
                        Err(e) if e.skippable() && repair => {
                            return Err(StoreError::InvalidBlob.into());
                        }
                        Err(e) if e.skippable() => {
                            batch.skipped += 1;
                            continue;
                        }
                        Err(e) => return Err(e),
                    };
                let size = record.pending_bytes();
                reserve(size.saturating_sub(reserved.get()))?;
                batch.records.push(record);
                batch.bytes += size;
                if batch.bytes >= PAGE_BYTES {
                    let full = batch.take();
                    let oversized = full.bytes > PAGE_BYTES;
                    send(Some(full))?;
                    if oversized {
                        send(None)?;
                    }
                }
            }
            batch.link = groups && last;
            if !batch.is_empty() || batch.link {
                send(Some(batch))?;
            }
            if last {
                break;
            }
        }
    }
    Ok(())
}

fn prepare_record(
    source: &Source,
    batch: &ImportPreparation,
    row_id: i64,
    groups: bool,
    repair: bool,
    reserve: &mut impl FnMut(usize) -> Result<()>,
) -> Result<Record> {
    let mut entry = source.entry(row_id, batch, reserve)?;
    if groups {
        let created = entry.item.created_at_ms;
        let (row, group) = entry.group();
        return Ok(Record::Group(row, group, created));
    }
    let id = entry.source.id;
    let mut stmt = source.formats()?;
    let parent = match entry.data_id {
        Some(legacy) if legacy != id && !stmt.exists([id])? => legacy,
        _ => id,
    };
    let mut rows = stmt.query([parent])?;
    let mut staged = Vec::new();
    let mut fallback = String::new();
    let mut next = rows.next()?;
    while let Some(row) = next {
        let name: String = row.get(1)?;
        if name.trim().is_empty()
            || name.contains('\0')
            || name.encode_utf16().count() > 255
            || row.get::<_, String>(2)? != "blob"
        {
            return Err(ImportError::InvalidPayload);
        }
        let mut blob = source
            .db
            .blob_open(MAIN_DB, "Data", "ooData", row.get(0)?, true)?;
        let size = blob.len();
        reserve(size)?;
        let mut prefix = vec![0; size.min(PREFIX)];
        blob.read_exact(&mut prefix)
            .map_err(StoreError::SourceRead)?;
        let win_id = formats::describe(&mut entry.item, &name, &prefix);
        if entry.item.preview_text.is_empty() {
            formats::fallback_text(&mut fallback, win_id, &prefix);
        }
        next = rows.next()?;
        // Repairs need staged bytes even when a legacy CAS payload could now be inline.
        if !repair
            && staged.is_empty()
            && next.is_none()
            && win_id == Some(13)
            && size == prefix.len()
        {
            entry.item.formats.push(ClipFormat {
                name,
                win_format_id: win_id,
                data: prefix,
                priority: 0,
            });
            break;
        }
        staged.push(batch.stage(name, win_id, size, prefix.as_slice().chain(blob))?);
    }
    if entry.item.preview_text.is_empty() {
        entry.item.preview_text = fallback;
    }
    if staged.is_empty() && entry.item.formats.is_empty() {
        return Err(ImportError::InvalidPayload);
    }
    Ok(Record::Clip(
        entry.source,
        Box::new(batch.clip(entry.item, staged)?),
    ))
}

impl Progress {
    fn record(&mut self, count: usize, bytes: clip_store::import::ImportBytes) {
        self.imported += 1;
        self.formats += count as u64;
        self.raw_bytes += bytes.raw_bytes;
        self.unique_bytes += bytes.unique_bytes;
        self.stored_bytes += bytes.stored_bytes;
        self.webp_bytes += bytes.webp_bytes;
        self.plain_bytes += bytes.plain_bytes;
    }
}
