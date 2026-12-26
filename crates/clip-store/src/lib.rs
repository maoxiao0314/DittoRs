#![forbid(unsafe_code)]

pub mod backup;
mod blob;
mod capture;
mod cjk_index;
#[cfg(test)]
#[path = "../../tests/xorshift.rs"]
mod corpus;
mod dib;
mod i18n;
pub mod import;
mod index;
mod pack;
use index::index_text;
mod maintenance;
pub mod media;
mod organize;
pub mod profile;
mod replay;
mod search;
pub use capture::PreparedCapture;
pub use replay::{ReplayKey, ReplayMode};
pub mod vault;

use std::{
    fs,
    path::{Path, PathBuf},
};

use blob::StagedFormat;
use clip_core::model::{
    ClipFormat, ClipItem, FormatKind, GroupNode, PREVIEW_CHARS, truncate_preview,
};
use import::ImportBytes;
use jiff::Timestamp;
use rusqlite::{Connection, OpenFlags, TransactionBehavior, params, types::ValueRef};
use thiserror::Error;

pub use organize::{Group, Sticky};
pub use search::{HistoryExtent, HistoryRow, Scope, SearchHit, SearchPlan, SearchResult};

#[derive(Debug, Error)]
pub enum StoreError {
    #[error("{}", i18n::history_changed())]
    HistoryChanged,
    #[error("{}: {}", i18n::integrity(), .0)]
    Integrity(&'static str),
    #[error("{0}")]
    Edit(&'static str),
    #[error("{}: {}", i18n::database(), .0)]
    Database(#[from] rusqlite::Error),
    #[error("{}: {}", i18n::image(), .0)]
    Image(#[from] image::ImageError),
    #[error("{}: {}", i18n::blobs(), blob_error(.0))]
    Io(#[from] std::io::Error),
    #[error("{}", i18n::invalid_clip())]
    InvalidClip,
    #[error("{}", i18n::invalid_blob())]
    InvalidBlob,
    #[error("{}: {}", i18n::source_read(), .0)]
    SourceRead(std::io::Error),
}

// The compact Zstd build keeps error codes but drops native strings. Preserve
// the original io::Error as the source, including errors from the backing file.
fn blob_error(error: &std::io::Error) -> String {
    use zstd::zstd_safe::zstd_sys::ZSTD_ErrorCode::*;
    let Some(codec) = error
        .get_ref()
        .and_then(|e| e.downcast_ref::<zstd::Error>())
    else {
        return error.to_string();
    };
    if codec.is(ZSTD_error_checksum_wrong) || codec.is(ZSTD_error_corruption_detected) {
        i18n::corrupt_frame()
    } else if codec.is(ZSTD_error_prefix_unknown) || codec.is(ZSTD_error_srcSize_wrong) {
        i18n::bad_frame()
    } else {
        i18n::codec_error()
    }
    .to_owned()
}

pub type Result<T> = std::result::Result<T, StoreError>;

const PRAGMAS: &str = include_str!("pragmas.sql");

pub struct Store {
    privacy: clip_core::policy::PrivacyRules,
    generation: u64,
    db: Connection,
    dir: PathBuf,
}

pub struct Reader {
    cjk: std::cell::RefCell<cjk_index::Cache>,
    generation: u64,
    db: Connection,
    blobs: PathBuf,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Stats {
    pub clips: i64,
    pub blobs: i64,
    pub references: i64,
    pub raw_bytes: i64,
    pub stored_bytes: i64,
}

fn kind(name: &str) -> FormatKind {
    FormatKind::parse(name)
}

pub(crate) fn in_read_tx<T>(db: &Connection, read: impl FnOnce() -> Result<T>) -> Result<T> {
    if db.is_autocommit() {
        let tx = db.unchecked_transaction()?;
        let out = read()?;
        tx.commit()?;
        Ok(out)
    } else {
        read()
    }
}

impl Store {
    pub fn open(dir: impl AsRef<Path>) -> Result<Self> {
        let dir = std::path::absolute(dir)?;
        fs::create_dir_all(dir.join("blobs"))?;
        let mut db = Connection::open(dir.join("history.db"))?;
        db.execute_batch(PRAGMAS)?;
        organize::register_alias_fold(&db)?;
        if !index::current(&db)? {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            index::install(&tx, &dir.join("blobs"))?;
            cjk_index::commit(tx, &dir)?;
        }
        // Additive indexes also benefit existing v1 profiles without rewriting their history.
        db.execute_batch(
            "CREATE INDEX IF NOT EXISTS idx_blobs_pack ON blobs(pack_id,pack_offset) WHERE pack_id IS NOT NULL;
             CREATE INDEX IF NOT EXISTS idx_clips_created ON clips(created_at_ms);
             CREATE INDEX IF NOT EXISTS idx_clips_prunable ON clips(created_at_ms,id)
                 WHERE is_sticky=0 AND dont_auto_delete=0;
             CREATE INDEX IF NOT EXISTS idx_clips_hotkey ON clips(id,custom_hotkey)
                 WHERE custom_hotkey IS NOT NULL;
             CREATE INDEX IF NOT EXISTS idx_clips_kept ON clips(is_sticky,sticky_order,last_used_at_ms)
                 WHERE dont_auto_delete=1;"
        )?;
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        Ok(Self {
            privacy: Default::default(),
            db,
            dir,
            generation: NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
        })
    }

    pub fn set_privacy_rules(&mut self, rules: clip_core::policy::PrivacyRules) {
        self.privacy = rules;
    }

    pub fn privacy_rules(&self) -> &clip_core::policy::PrivacyRules {
        &self.privacy
    }

    pub fn directory(&self) -> &Path {
        &self.dir
    }

    pub fn reader(&self) -> Result<Reader> {
        self.reader_factory()()
    }

    /// Create the connection on its owning thread, only on first use.
    pub fn reader_factory(&self) -> impl Fn() -> Result<Reader> + Send + use<> {
        let dir = self.dir.clone();
        let generation = self.generation;
        move || {
            let db = Connection::open_with_flags(
                dir.join("history.db"),
                OpenFlags::SQLITE_OPEN_READ_ONLY,
            )?;
            db.execute_batch(PRAGMAS)?;
            organize::register_alias_fold(&db)?;
            search::register(&db)?;
            Ok(Reader {
                cjk: Default::default(),
                generation,
                db,
                blobs: dir.join("blobs"),
            })
        }
    }

    pub fn add_group(&self, group: &GroupNode) -> Result<i64> {
        Ok(self
            .db
            .prepare_cached(
                "INSERT INTO groups(parent_id, name, sort_order, color, hotkey, created_at_ms)
             VALUES (?, ?, ?, ?, ?, ?)",
            )?
            .insert(params![
                group.parent_id,
                organize::name(&group.name)?,
                group.sort_order,
                group.color,
                group.hotkey,
                Timestamp::now().as_millisecond()
            ])?)
    }

    pub fn insert_batch(&mut self, clips: &[ClipItem]) -> Result<Vec<i64>> {
        let root = self.dir.join("blobs");
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut packs = pack::Writer::default();
        let mut ids = Vec::with_capacity(clips.len());
        for item in clips {
            let formats = stage_formats(&root, item)?;
            ids.push(insert(
                &tx,
                &root,
                item,
                formats,
                &self.privacy,
                &mut packs,
            )?);
        }
        packs.sync()?;
        cjk_index::commit(tx, &self.dir)?;
        Ok(ids)
    }

    pub fn formats(&self, clip_id: i64) -> Result<Vec<ClipFormat>> {
        self.read_formats(clip_id, &[])
    }

    fn read_formats(&self, id: i64, preferred: &[&str]) -> Result<Vec<ClipFormat>> {
        replay::formats(&self.db, &self.dir.join("blobs"), id, preferred)
    }

    pub fn merge_source(&self, id: i64) -> Result<ClipItem> {
        self.load_mode(id, ReplayMode::Merge)
    }

    pub fn load(&self, id: i64) -> Result<ClipItem> {
        self.load_mode(id, ReplayMode::Original)
    }

    pub fn load_for_paste(&self, id: i64, plain: bool) -> Result<ClipItem> {
        self.load_mode(
            id,
            if plain {
                ReplayMode::Plain
            } else {
                ReplayMode::Original
            },
        )
    }

    pub fn delete(&self, id: i64) -> Result<bool> {
        let tx = rusqlite::Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)?;
        let deleted = tx.execute("DELETE FROM clips WHERE id = ?", [id])? != 0;
        cjk_index::commit(tx, &self.dir)?;
        Ok(deleted)
    }
}

fn stage_formats(root: &Path, item: &ClipItem) -> Result<Vec<StagedFormat>> {
    item.formats
        .iter()
        .map(|f| {
            StagedFormat::stage(
                root,
                f.name.clone(),
                f.win_format_id,
                f.priority,
                f.data.len(),
                f.data.as_slice(),
            )
        })
        .collect()
}

fn insert(
    db: &Connection,
    root: &Path,
    item: &ClipItem,
    pending: Vec<StagedFormat>,
    privacy: &clip_core::policy::PrivacyRules,
    packs: &mut pack::Writer,
) -> Result<i64> {
    if pending.is_empty() || pending.iter().any(|f| f.name.is_empty()) {
        return Err(StoreError::InvalidClip);
    }
    let content_hash = blob::content_hash(&pending);
    let bytes: usize = pending.iter().map(|f| f.raw_size).sum();
    let id = insert_row(
        db,
        item,
        ValueRef::Text(content_hash.to_hex().as_bytes()),
        bytes,
        index::index_text(item, privacy),
    )?;
    publish_formats(db, root, id, pending, packs)?;
    Ok(id)
}

fn insert_row(
    db: &Connection,
    item: &ClipItem,
    content_hash: ValueRef<'_>,
    bytes: usize,
    index_text: Option<String>,
) -> Result<i64> {
    let preview = truncate_preview(&item.preview_text);
    let id = db
        .prepare_cached(
            "INSERT INTO clips(group_id, content_hash, primary_kind, preview_text, ocr_text,
            file_paths, note, quick_paste_key, source_app, source_title, image_width, image_height,
            total_bytes, is_sticky, sticky_order, dont_auto_delete, custom_hotkey, paste_count,
            created_at_ms, last_used_at_ms, index_text)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )?
        .insert(params![
            item.group_id,
            content_hash,
            item.primary_kind.as_str(),
            preview,
            item.ocr_text,
            item.file_paths.join("\n"),
            item.note,
            item.quick_paste_key,
            item.source_app,
            item.source_title,
            item.image_width,
            item.image_height,
            bytes as i64,
            item.is_sticky,
            item.sticky_order,
            item.dont_auto_delete,
            item.custom_hotkey,
            item.paste_count,
            item.created_at_ms,
            item.last_used_at_ms,
            index_text
        ])?;
    Ok(id)
}

fn unicode_digest(format: &ClipFormat) -> blake3::Hash {
    blob::hash_parts(std::iter::once((
        &*format.name,
        &blake3::hash(&format.data),
    )))
}

fn can_inline(text: &str, bytes: i64) -> bool {
    (2..=4096).contains(&bytes) && !text.contains('\0') && text.chars().nth(PREVIEW_CHARS).is_none()
}

fn verified_unicode(text: &str, bytes: i64, digest: &[u8]) -> Result<ClipFormat> {
    if !can_inline(text, bytes) {
        return Err(StoreError::InvalidBlob);
    }
    let format = ClipFormat::unicode(text);
    if format.data.len() as i64 != bytes || unicode_digest(&format).as_bytes() != digest {
        return Err(StoreError::InvalidBlob);
    }
    Ok(format)
}

fn inline_format(db: &Connection, id: i64) -> Result<Option<ClipFormat>> {
    let mut stmt = db.prepare_cached(
        "SELECT preview_text,total_bytes,content_hash,primary_kind='text' AND
            NOT EXISTS(SELECT 1 FROM clip_formats WHERE clip_id=c.id)
         FROM clips c WHERE id=? AND typeof(content_hash)='blob'",
    )?;
    let mut rows = stmt.query([id])?;
    let Some(row) = rows.next()? else {
        return Ok(None);
    };
    if !row.get::<_, bool>(3)? {
        return Err(StoreError::InvalidBlob);
    }
    let (ValueRef::Text(text), ValueRef::Blob(hash)) = (row.get_ref(0)?, row.get_ref(2)?) else {
        return Err(StoreError::InvalidBlob);
    };
    let text = std::str::from_utf8(text).map_err(|_| StoreError::InvalidBlob)?;
    verified_unicode(text, row.get(1)?, hash).map(Some)
}

fn publish_formats(
    db: &Connection,
    root: &Path,
    id: i64,
    pending: Vec<StagedFormat>,
    packs: &mut pack::Writer,
) -> Result<ImportBytes> {
    let mut formats = db.prepare_cached(
        "INSERT INTO clip_formats(clip_id, format_name, win_format_id, blob_hash, raw_size, priority)
         VALUES (?, ?, ?, ?, ?, ?)"
    )?;
    let now = Timestamp::now().as_millisecond();
    let mut sizes = ImportBytes::default();
    for format in pending {
        let hash = format.hash.to_hex();
        let name = format.name.clone();
        let (win_id, size, priority) = (format.win_format_id, format.raw_size, format.priority);
        format.publish(db, root, now, &mut sizes, packs)?;
        formats.execute(params![
            id,
            name,
            win_id,
            hash.as_str(),
            size as i64,
            priority
        ])?;
    }
    Ok(sizes)
}

impl Reader {
    pub fn stats(&self) -> Result<Stats> {
        Ok(self.db.query_row(
            "SELECT (SELECT count(*) FROM clips), count(hash), coalesce(sum(ref_count),0),
                    coalesce(sum(raw_size),0), coalesce(sum(stored_size),0) FROM (
                SELECT hash,ref_count,raw_size,stored_size FROM blobs
                UNION ALL
                SELECT NULL,0,total_bytes,octet_length(preview_text) FROM clips WHERE typeof(content_hash)='blob'
             )",
            [],
            |row| {
                Ok(Stats {
                    clips: row.get(0)?,
                    blobs: row.get(1)?,
                    references: row.get(2)?,
                    raw_bytes: row.get(3)?,
                    stored_bytes: row.get(4)?,
                })
            },
        )?)
    }
}

#[cfg(test)]
mod tests;
