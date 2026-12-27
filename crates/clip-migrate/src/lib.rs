#![forbid(unsafe_code)]

mod copyq;
mod exchange;
mod foreign;
mod i18n;
mod intake;
mod pipeline;
mod source;

pub use exchange::{export_jsonl, export_jsonl_with_rules};
pub use intake::{ImportKind, import, import_into, import_into_scheduled, import_with_rules};

use std::{
    io::{self, Read},
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

use clip_core::{formats, model::ClipFormat};
use clip_store::{StoreError, import::ImportPreparation};
use rusqlite::{ErrorCode, MAIN_DB};
use thiserror::Error;

use pipeline::{Page, Pending};
use source::Source;

const PAGE_SIZE: usize = 500;
const PREFIX: usize = 64 * 1024;

#[derive(Debug, Default, Clone, Copy)]
pub struct Progress {
    pub batches: u64,
    /// Logical payload and metadata charge of the largest committed import
    /// batch. Staged payloads live on disk, so this is not process RSS.
    pub peak_batch_bytes: u64,
    pub oversized_batches: u64,
    pub scanned: u64,
    pub imported: u64,
    pub existing: u64,
    pub skipped: u64,
    pub missing_assets: u64,
    pub corrupt_assets: u64,
    pub privacy_skipped: u64,
    pub groups: u64,
    pub skipped_groups: u64,
    pub formats: u64,
    pub raw_bytes: u64,
    pub unique_bytes: u64,
    pub stored_bytes: u64,
    pub webp_bytes: u64,
    pub plain_bytes: u64,
    pub inline_utf16_bytes: u64,
    pub inline_utf8_bytes: u64,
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
    #[error("{} {}", i18n::jsonl_version(), .0)]
    JsonlVersion(i64),
    #[error(
        "{} missing_assets={missing} corrupt_assets={corrupt} privacy_skipped={private}",
        i18n::invalid_assets()
    )]
    InvalidAssets {
        missing: u64,
        corrupt: u64,
        private: u64,
    },
    #[error("{}: {}", i18n::file(), .0)]
    File(#[from] io::Error),
    #[error("{}: {}", i18n::sqlite(), .0)]
    Sql(#[from] rusqlite::Error),
    #[error(transparent)]
    Store(#[from] StoreError),
}

type Result<T> = std::result::Result<T, ImportError>;

/// A read-only source owns its cursor. Emit in source order, stopping immediately
/// on a consumer error. An oversized record travels alone, never in an unbounded batch.
pub trait HistorySource {
    type Batch: Send;
    fn key(&self) -> &str;
    fn scan(
        &mut self,
        limit: Option<usize>,
        emit: &mut dyn FnMut(Self::Batch) -> Result<()>,
    ) -> Result<()>;
}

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
    progress: impl FnMut(&Progress),
) -> Result<Progress> {
    import(ImportKind::Ditto, path, output, limit, progress)
}

const PAGE_BYTES: usize = 8 * 1024 * 1024;

struct Ditto<'a> {
    source: &'a Source,
    stage: &'a ImportPreparation,
    cancelled: &'a AtomicBool,
}

impl HistorySource for Ditto<'_> {
    type Batch = Option<Page>;

    fn key(&self) -> &str {
        &self.source.key
    }

    fn scan(
        &mut self,
        limit: Option<usize>,
        send: &mut dyn FnMut(Self::Batch) -> Result<()>,
    ) -> Result<()> {
        let Self {
            source,
            stage,
            cancelled,
        } = *self;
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
                        if reserved.get().saturating_add(batch.bytes) > PAGE_BYTES
                            && !batch.is_empty()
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
                    let size = record.pending_bytes().max(reserved.get());
                    reserve(size.saturating_sub(reserved.get()))?;
                    batch.records.push(record);
                    batch.bytes = batch.bytes.saturating_add(size);
                    // Fill the bounded page before paying for a pack sync and index publication.
                    if batch.bytes >= PAGE_BYTES {
                        let oversized = batch.bytes > PAGE_BYTES;
                        send(Some(batch.take()))?;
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
}

fn prepare_record(
    source: &Source,
    batch: &ImportPreparation,
    row_id: i64,
    groups: bool,
    repair: bool,
    reserve: &mut impl FnMut(usize) -> Result<()>,
) -> Result<Pending> {
    let mut entry = source.entry(row_id, batch, reserve)?;
    if groups {
        let created = entry.item.created_at_ms;
        let (row, group) = entry.group();
        return Ok(Pending::Group(row, group, created));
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
    let mut buffered = 0usize;
    while let Some(row) = rows.next()? {
        let name = row
            .get_ref(1)?
            .as_str()
            .map_err(|_| ImportError::InvalidPayload)?;
        if !intake::valid_format_name(name) || !row.get::<_, bool>(2)? {
            return Err(ImportError::InvalidPayload);
        }
        // Keep up to one page of ordinary formats for the pool. Oversized
        // tails and repairs stream to staging, retaining physical canonical text.
        let inline = row
            .get_ref(3)?
            .as_blob_or_null()
            .map_err(|_| ImportError::InvalidPayload)?;
        let mut charge = |size| -> Result<bool> {
            reserve(size)?;
            buffered = buffered.saturating_add(size);
            Ok(!repair && buffered <= PAGE_BYTES)
        };
        let (size, in_memory, owned, blob) = if let Some(bytes) = inline {
            let in_memory = charge(bytes.len())?;
            (
                bytes.len(),
                in_memory,
                if in_memory {
                    Some(bytes.to_vec())
                } else {
                    None
                },
                None,
            )
        } else {
            let mut blob = source
                .db
                .blob_open(MAIN_DB, "Data", "ooData", row.get(0)?, true)?;
            let size = blob.len();
            let in_memory = charge(size)?;
            let mut bytes = vec![0; if in_memory { size } else { size.min(PREFIX) }];
            blob.read_exact(&mut bytes)
                .map_err(StoreError::SourceRead)?;
            (size, in_memory, Some(bytes), Some(blob))
        };
        let slice = owned.as_deref().or(inline).unwrap_or_default();
        let prefix = &slice[..size.min(PREFIX)];
        let win_id = formats::describe(&mut entry.item, name, prefix);
        if entry.item.preview_text.is_empty() {
            formats::fallback_text(&mut fallback, win_id, prefix);
        }
        let name = name.to_owned();
        if in_memory {
            entry.item.formats.push(ClipFormat {
                name,
                win_format_id: win_id,
                data: owned.unwrap_or_default(),
                priority: 0,
            });
        } else {
            for f in entry.item.formats.drain(..) {
                staged.push(batch.stage(
                    f.name,
                    f.win_format_id,
                    f.data.len(),
                    f.data.as_slice(),
                )?);
            }
            staged.push(match blob {
                Some(blob) => batch.stage(name, win_id, size, prefix.chain(blob))?,
                None => batch.stage(name, win_id, size, slice)?,
            });
        }
    }
    if entry.item.preview_text.is_empty() {
        entry.item.preview_text = fallback;
    }
    if staged.is_empty() && entry.item.formats.is_empty() {
        return Err(ImportError::InvalidPayload);
    }
    Ok(Pending::Ditto(entry.source, Box::new(entry.item), staged))
}

impl Progress {
    /// Codec savings on newly stored blobs. Inline Unicode reuses the UTF-8
    /// preview and involves no compression, regardless of the script.
    pub fn compression_saved(&self) -> f64 {
        saved(
            self.unique_bytes.saturating_sub(self.inline_utf16_bytes),
            self.stored_bytes.saturating_sub(self.inline_utf8_bytes),
        )
    }

    pub fn dedup_saved(&self) -> f64 {
        saved(
            self.raw_bytes.saturating_sub(self.inline_utf16_bytes),
            self.unique_bytes.saturating_sub(self.inline_utf16_bytes),
        )
    }

    pub fn total_saved(&self) -> f64 {
        saved(self.raw_bytes, self.stored_bytes)
    }

    fn record(&mut self, count: usize, bytes: clip_store::import::ImportBytes) {
        self.imported += 1;
        self.formats += count as u64;
        self.raw_bytes += bytes.raw_bytes;
        self.unique_bytes += bytes.unique_bytes;
        self.stored_bytes += bytes.stored_bytes;
        self.webp_bytes += bytes.webp_bytes;
        self.plain_bytes += bytes.plain_bytes;
        self.inline_utf16_bytes += bytes.inline_utf16_bytes;
        self.inline_utf8_bytes += bytes.inline_utf8_bytes;
    }
}

fn saved(before: u64, after: u64) -> f64 {
    if before == 0 {
        0.0
    } else {
        100.0 * (1.0 - after as f64 / before as f64)
    }
}
