#![forbid(unsafe_code)]

mod copyq;
mod exchange;
mod foreign;
mod i18n;
mod intake;
mod source;

pub use exchange::export_jsonl;
pub use intake::{ImportKind, import, import_into};

use std::{
    io::{self, Read},
    path::Path,
};

use clip_core::{formats, model::ClipFormat};
use clip_store::{Store, StoreError, import::ImportBatch};
use rusqlite::{ErrorCode, MAIN_DB};
use thiserror::Error;

use source::Source;

const PAGE_SIZE: usize = 500;
const PREFIX: usize = 64 * 1024;

#[derive(Debug, Default, Clone, Copy)]
pub struct Progress {
    pub batches: u64,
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

/// Read a fixed snapshot. Only one record and bounded codec buffers
/// are live at a time. The callback observes committed batches only.
pub fn import_ditto(
    path: &Path,
    output: &Path,
    limit: Option<usize>,
    mut progress: impl FnMut(&Progress),
) -> Result<Progress> {
    let source = Source::open(path, output)?;
    let mut store = Store::open(output)?;
    stream(source, &mut store, limit, |report, _| {
        if report.batches > 0 {
            progress(report);
        }
        true
    })
}

fn stream(
    source: Source,
    store: &mut Store,
    limit: Option<usize>,
    mut checkpoint: impl FnMut(&Progress, &mut Store) -> bool,
) -> Result<Progress> {
    let mut report = Progress::default();
    let mut groups = source.db.prepare(&source.group_ids)?;
    let mut group_rows = groups.query_map([], |r| r.get::<_, i64>(0))?;
    loop {
        let batch = store.import_batch(&source.key)?;
        let mut count = 0;
        for id in group_rows.by_ref().take(PAGE_SIZE) {
            count += 1;
            let entry = match source.entry(id?, &batch) {
                Ok(entry) => entry,
                Err(e) if e.skippable() => {
                    report.skipped_groups += 1;
                    continue;
                }
                Err(e) => return Err(e),
            };
            if let Some(entry) = entry {
                let created = entry.item.created_at_ms;
                let (row, group) = entry.group();
                batch.group(row, &group, created)?;
            }
            report.groups += 1;
        }
        if count < PAGE_SIZE {
            batch.link_groups()?;
        }
        batch.commit()?;
        if !checkpoint(&report, store) {
            return Err(ImportError::Cancelled);
        }
        if count < PAGE_SIZE {
            break;
        }
    }
    let limit = limit.map_or(-1, |n| i64::try_from(n).unwrap_or(i64::MAX));
    let mut statement = source.db.prepare(&source.clip_ids)?;
    let mut rows = statement
        .query_map([limit], |r| r.get::<_, i64>(0))?
        .peekable();
    while rows.peek().is_some() {
        let batch = store.import_batch(&source.key)?;
        for row_id in rows.by_ref().take(PAGE_SIZE) {
            report.scanned += 1;
            match import_clip(&source, &batch, row_id?, &mut report) {
                Err(e) if e.skippable() => report.skipped += 1,
                Err(e) => return Err(e),
                Ok(()) => {}
            }
        }
        batch.commit()?;
        report.batches += 1;
        if !checkpoint(&report, store) {
            return Err(ImportError::Cancelled);
        }
    }
    store.release_memory()?;
    Ok(report)
}

fn import_clip(
    source: &Source,
    batch: &ImportBatch<'_>,
    row_id: i64,
    report: &mut Progress,
) -> Result<()> {
    let Some(mut entry) = source.entry(row_id, batch)? else {
        report.existing += 1;
        return Ok(());
    };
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
        let mut prefix = vec![0; size.min(PREFIX)];
        blob.read_exact(&mut prefix)
            .map_err(StoreError::SourceRead)?;
        let win_id = formats::describe(&mut entry.item, &name, &prefix);
        if entry.item.preview_text.is_empty() {
            formats::fallback_text(&mut fallback, win_id, &prefix);
        }
        next = rows.next()?;
        // The store checks byte-for-byte reconstruction before inlining. Keep the
        // streaming path for a partial prefix or any additional representations.
        if staged.is_empty() && next.is_none() && win_id == Some(13) && size == prefix.len() {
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
    let count = staged.len() + entry.item.formats.len();
    let bytes = if count == 0 {
        return Err(ImportError::InvalidPayload);
    } else if !staged.is_empty() {
        batch.clip(entry.source, entry.item, staged)?
    } else {
        batch.item(entry.source, entry.item)?
    };
    report.record(count, bytes);
    Ok(())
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
