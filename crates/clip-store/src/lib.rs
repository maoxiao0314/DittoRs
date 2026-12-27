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
mod recompress;
use index::index_text;
mod maintenance;
pub mod media;
mod organize;
pub mod profile;
mod replay;
mod search;
pub use capture::PreparedCapture;
pub use recompress::RecompressProgress;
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
use rusqlite::{
    Connection, OpenFlags, OptionalExtension, TransactionBehavior, params, types::ValueRef,
};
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
    cjk_cache: std::cell::RefCell<Option<cjk_index::Cached>>,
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
    pub inline_utf16_bytes: i64,
    pub inline_utf8_bytes: i64,
}

fn kind(name: &str) -> FormatKind {
    FormatKind::parse(name)
}

pub(crate) fn clip_flags(kind: FormatKind, preview: &str) -> i64 {
    if !kind.is_text() {
        return 0;
    }
    i64::from(clip_core::query::is_link(preview))
        | (i64::from(clip_core::query::is_code(preview)) << 1)
}

/// Power-of-2 placeholder buckets (`1..=512`) so `IN (?, ...)` queries reuse `prepare_cached`.
pub(crate) fn in_placeholders(len: usize) -> (usize, &'static str) {
    const P512: &str = "?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,\
                        ?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,\
                        ?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,\
                        ?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,\
                        ?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,\
                        ?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,\
                        ?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,\
                        ?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,\
                        ?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,\
                        ?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,\
                        ?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,\
                        ?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,\
                        ?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,\
                        ?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,\
                        ?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,\
                        ?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?";
    let bucket = len.max(1).next_power_of_two().min(512);
    (bucket, &P512[..bucket * 2 - 1])
}

pub(crate) fn is_canonical_unicode(format: &ClipFormat, text: &str) -> bool {
    format.name == "CF_UNICODETEXT"
        && format.win_format_id == Some(13)
        && format.priority == 0
        && format.data.len().is_multiple_of(2)
        && {
            let mut expected = text.encode_utf16().chain([0]);
            let mut actual = format
                .data
                .as_chunks::<2>()
                .0
                .iter()
                .copied()
                .map(u16::from_le_bytes);
            loop {
                match (expected.next(), actual.next()) {
                    (Some(a), Some(b)) if a == b => {}
                    (None, None) => break true,
                    _ => break false,
                }
            }
        }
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
        search::register(&db)?;
        if !index::current(&db)? {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            index::install(&tx, &dir.join("blobs"))?;
            cjk_index::commit(tx, &dir)?;
        }
        // Fast path: skip DDL parsing on already-upgraded profiles.
        let ready: bool = db.query_row(
            "SELECT count(*)=16 FROM sqlite_schema
             WHERE (type='trigger' AND name='clips_flags_au' AND tbl_name='clips' AND instr(sql,'content_hash')>0)
                OR (type='index' AND name IN (
                 'idx_blobs_pack','idx_clips_created','idx_clips_prunable','idx_clips_hotkey',
                 'idx_clips_kept','idx_clips_unflagged','idx_clips_link','idx_clips_code',
                 'idx_clips_kind','idx_clips_pinned','idx_clips_ocr','idx_clips_note',
                 'idx_clips_files','idx_clips_alias','idx_clips_exact'
             ))",
            [],
            |r| r.get(0),
        )?;
        let mut upgraded = false;
        if !ready {
            // Serialize the column check and ALTER with other v2 openers.
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let trigger = tx
                .query_row(
                    "SELECT instr(sql,'content_hash')>0 FROM sqlite_schema
                 WHERE type='trigger' AND name='clips_flags_au' AND tbl_name='clips'",
                    [],
                    |row| row.get::<_, bool>(0),
                )
                .optional()?;
            // Additive column & partial indexes also benefit existing v2 profiles without rewriting history.
            if !tx
                .prepare("SELECT 1 FROM pragma_table_info('clips') WHERE name='flags'")?
                .exists([])?
            {
                tx.execute_batch(
                    "ALTER TABLE clips ADD COLUMN flags INTEGER NOT NULL DEFAULT -1;",
                )?;
            } else if trigger.is_none() {
                // Edits made without the invalidation trigger may have stale bits.
                tx.execute("UPDATE clips SET flags=-1 WHERE flags >= 0", [])?;
            }
            if trigger != Some(true) {
                index::repair_import_flags(&tx, &dir.join("blobs"))?;
                tx.execute_batch("DROP TRIGGER IF EXISTS clips_flags_au;")?;
            }
            tx.execute_batch(
                "CREATE TRIGGER IF NOT EXISTS clips_flags_au AFTER UPDATE OF preview_text, primary_kind, content_hash ON clips
                 WHEN (old.preview_text <> new.preview_text OR old.primary_kind <> new.primary_kind OR old.content_hash <> new.content_hash)
                   AND (new.flags & 4) = (old.flags & 4) AND new.flags >= 0
                 BEGIN
                     UPDATE clips SET flags = -1 WHERE id = new.id;
                 END;
                 CREATE INDEX IF NOT EXISTS idx_blobs_pack ON blobs(pack_id,pack_offset) WHERE pack_id IS NOT NULL;
                 CREATE INDEX IF NOT EXISTS idx_clips_created ON clips(created_at_ms);
                 CREATE INDEX IF NOT EXISTS idx_clips_prunable ON clips(created_at_ms,id)
                     WHERE is_sticky=0 AND dont_auto_delete=0;
                 CREATE INDEX IF NOT EXISTS idx_clips_hotkey ON clips(id,custom_hotkey)
                     WHERE custom_hotkey IS NOT NULL;
                 CREATE INDEX IF NOT EXISTS idx_clips_kept ON clips(is_sticky,sticky_order,last_used_at_ms)
                     WHERE dont_auto_delete=1;
                 CREATE INDEX IF NOT EXISTS idx_clips_unflagged ON clips(id) WHERE flags < 0;
                 CREATE INDEX IF NOT EXISTS idx_clips_link ON clips(is_sticky,sticky_order,last_used_at_ms)
                     WHERE (flags & 1) != 0;
                 CREATE INDEX IF NOT EXISTS idx_clips_code ON clips(is_sticky,sticky_order,last_used_at_ms)
                     WHERE (flags & 2) != 0;
                 CREATE INDEX IF NOT EXISTS idx_clips_kind ON clips(primary_kind,is_sticky,sticky_order,last_used_at_ms)
                     WHERE primary_kind <> 'text';
                 CREATE INDEX IF NOT EXISTS idx_clips_pinned ON clips(sticky_order,last_used_at_ms)
                     WHERE is_sticky = 1;
                 CREATE INDEX IF NOT EXISTS idx_clips_ocr ON clips(is_sticky,sticky_order,last_used_at_ms)
                     WHERE ocr_text <> '';
                 CREATE INDEX IF NOT EXISTS idx_clips_note ON clips(is_sticky,sticky_order,last_used_at_ms)
                     WHERE note <> '';
                 CREATE INDEX IF NOT EXISTS idx_clips_files ON clips(is_sticky,sticky_order,last_used_at_ms)
                     WHERE file_paths <> '';
                 CREATE INDEX IF NOT EXISTS idx_clips_alias ON clips(is_sticky,sticky_order,last_used_at_ms,quick_paste_key)
                     WHERE quick_paste_key IS NOT NULL;
                 DROP INDEX IF EXISTS idx_clips_inline;
                 DROP INDEX IF EXISTS idx_clips_hash;
                 CREATE INDEX IF NOT EXISTS idx_clips_exact ON clips(content_hash);",
            )?;
            tx.commit()?;
            upgraded = true;
        }
        if db
            .prepare_cached("SELECT 1 FROM clips WHERE flags < 0 LIMIT 1")?
            .exists([])?
        {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            tx.execute(
                "UPDATE clips SET flags = CASE
                    WHEN primary_kind IN ('text','html','rtf') THEN
                        (CASE WHEN is_link(preview_text) THEN 1 ELSE 0 END) |
                        (CASE WHEN is_code(preview_text) THEN 2 ELSE 0 END)
                    ELSE 0
                 END WHERE flags < 0",
                [],
            )?;
            tx.commit()?;
            upgraded = true;
        }
        if upgraded {
            let _ = db.execute_batch("PRAGMA analysis_limit = 400; ANALYZE;");
        }
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        Ok(Self {
            privacy: Default::default(),
            db,
            dir,
            generation: NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            cjk_cache: Default::default(),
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
        if clips.is_empty() {
            return Ok(Vec::new());
        }
        let root = self.dir.join("blobs");
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let fts = index::BatchFts::begin(&tx)?;
        // Batch short_terms token rotation once per transaction instead of per row.
        let prev_token: Vec<u8> =
            tx.query_row("SELECT token FROM short_terms WHERE id=1", [], |r| r.get(0))?;
        tx.execute("DELETE FROM short_terms WHERE id=1", [])?;
        let mut packs = pack::Writer::default();
        let mut ids = Vec::with_capacity(clips.len());
        for item in clips {
            if let Some((digest, bytes)) = inline_candidate(item) {
                let id = insert_row(
                    &tx,
                    item,
                    ValueRef::Blob(digest.as_bytes()),
                    bytes,
                    crate::index::IndexedText::inline(item, &self.privacy),
                )?;
                ids.push(id);
            } else {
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
        }
        if ids.is_empty() {
            tx.execute(
                "INSERT INTO short_terms(id,token) VALUES (1,?)",
                [prev_token],
            )?;
        } else {
            tx.execute(
                "INSERT INTO short_terms(id,token) VALUES (1,randomblob(32))",
                [],
            )?;
        }
        fts.finish(&tx)?;
        packs.sync()?;
        cjk_index::commit_cached(tx, &self.dir, &self.cjk_cache)?;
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
        cjk_index::commit_cached(tx, &self.dir, &self.cjk_cache)?;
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

fn inline_candidate(item: &ClipItem) -> Option<(blake3::Hash, usize)> {
    if item.primary_kind == FormatKind::Text
        && let [f] = item.formats.as_slice()
        && can_inline(&item.preview_text, f.data.len() as i64)
        && is_canonical_unicode(f, &item.preview_text)
    {
        Some((unicode_digest(f), f.data.len()))
    } else {
        None
    }
}

fn insert_row(
    db: &Connection,
    item: &ClipItem,
    content_hash: ValueRef<'_>,
    bytes: usize,
    index::IndexedText {
        text: index_text,
        flags,
    }: index::IndexedText,
) -> Result<i64> {
    let preview = truncate_preview(&item.preview_text);
    let id = db
        .prepare_cached(
            "INSERT INTO clips(group_id, content_hash, primary_kind, preview_text, ocr_text,
            file_paths, note, quick_paste_key, source_app, source_title, image_width, image_height,
            total_bytes, is_sticky, sticky_order, dont_auto_delete, custom_hotkey, paste_count,
            created_at_ms, last_used_at_ms, index_text, flags)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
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
            index_text,
            flags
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
                    coalesce(sum(raw_size),0), coalesce(sum(stored_size),0),
                    coalesce(sum(raw_size) FILTER (WHERE hash IS NULL),0),
                    coalesce(sum(stored_size) FILTER (WHERE hash IS NULL),0) FROM (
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
                    inline_utf16_bytes: row.get(5)?,
                    inline_utf8_bytes: row.get(6)?,
                })
            },
        )?)
    }
}

#[cfg(test)]
mod tests;
