#![forbid(unsafe_code)]

pub mod backup;
mod blob;
mod capture;
mod dib;
mod i18n;
pub mod import;
mod index;
use index::index_text;
mod maintenance;
pub mod media;
mod organize;
pub mod profile;
mod search;
pub mod vault;

use std::{
    fs,
    path::{Path, PathBuf},
};

use blob::StagedFormat;
use clip_core::model::{ClipFormat, ClipItem, FormatKind, GroupNode, PREVIEW_CHARS};
use import::ImportBytes;
use jiff::Timestamp;
use rusqlite::{Connection, OpenFlags, TransactionBehavior, params, types::ValueRef};
use thiserror::Error;

pub use organize::{Group, Sticky};
pub use search::{HistoryRow, Scope, SearchHit, SearchPlan, SearchResult};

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
    #[error("{}: {}", i18n::blobs(), .0)]
    Io(#[from] std::io::Error),
    #[error("{}", i18n::invalid_clip())]
    InvalidClip,
    #[error("{}", i18n::invalid_blob())]
    InvalidBlob,
    #[error("{}: {}", i18n::source_read(), .0)]
    SourceRead(std::io::Error),
}

pub type Result<T> = std::result::Result<T, StoreError>;

const PRAGMAS: &str = include_str!("pragmas.sql");

pub struct Store {
    db: Connection,
    dir: PathBuf,
}

pub struct Reader {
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
    match name {
        "text" => FormatKind::Text,
        "html" => FormatKind::Html,
        "rtf" => FormatKind::Rtf,
        "image" => FormatKind::Image,
        "files" => FormatKind::Files,
        _ => FormatKind::Custom,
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
            tx.commit()?;
        }
        // Additive indexes also benefit existing v1 profiles without rewriting their history.
        db.execute_batch(
            "CREATE INDEX IF NOT EXISTS idx_clips_created ON clips(created_at_ms);
             CREATE INDEX IF NOT EXISTS idx_clips_hotkey ON clips(id,custom_hotkey)
                 WHERE custom_hotkey IS NOT NULL;
             CREATE INDEX IF NOT EXISTS idx_clips_kept ON clips(is_sticky,sticky_order,last_used_at_ms)
                 WHERE dont_auto_delete=1;"
        )?;
        Ok(Self { db, dir })
    }

    pub fn directory(&self) -> &Path {
        &self.dir
    }

    pub fn reader(&self) -> Result<Reader> {
        let db = Connection::open_with_flags(
            self.dir.join("history.db"),
            OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?;
        db.execute_batch(PRAGMAS)?;
        organize::register_alias_fold(&db)?;
        search::register(&db)?;
        Ok(Reader {
            db,
            blobs: self.dir.join("blobs"),
        })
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
        let mut ids = Vec::with_capacity(clips.len());
        for item in clips {
            let formats = stage_formats(&root, item)?;
            ids.push(insert(&tx, &root, item, formats)?.0);
        }
        tx.commit()?;
        Ok(ids)
    }

    pub fn formats(&self, clip_id: i64) -> Result<Vec<ClipFormat>> {
        self.read_formats(clip_id, &[])
    }

    // Choose the preferred representation before touching any CAS payload. Priority
    // orders multiple copies of the same format, not Unicode vs legacy text.
    fn read_formats(&self, id: i64, preferred: &[&str]) -> Result<Vec<ClipFormat>> {
        if let Some(format) = inline_format(&self.db, id)? {
            return Ok(vec![format]);
        }
        let root = self.dir.join("blobs");
        let _lease = blob::snapshot(&root)?;
        let mut stmt = self.db.prepare_cached(
            "SELECT f.format_name,f.win_format_id,f.priority,f.blob_hash,f.raw_size,b.compression
             FROM clip_formats f LEFT JOIN blobs b ON b.hash=f.blob_hash
                AND f.raw_size=b.raw_size AND typeof(b.stored_size)='integer' AND b.stored_size>=0
             WHERE f.clip_id=?1 AND (?2 IS NULL OR f.format_name=?2 COLLATE NOCASE)
             ORDER BY f.priority DESC, f.id",
        )?;
        let read = |row: &rusqlite::Row<'_>| -> Result<ClipFormat> {
            Ok(ClipFormat {
                name: row.get(0)?,
                win_format_id: row.get(1)?,
                priority: row.get(2)?,
                data: blob::read(
                    &root,
                    &row.get::<_, String>(3)?,
                    row.get(4)?,
                    &row.get::<_, String>(5)?,
                )?,
            })
        };
        if preferred.is_empty() {
            return stmt
                .query_and_then(params![id, rusqlite::types::Null], read)?
                .collect();
        }
        for name in preferred {
            if let Some(format) = stmt.query_and_then(params![id, name], read)?.next() {
                return Ok(vec![format?]);
            }
        }
        Ok(Vec::new())
    }

    /// Load only representations consumed by the merge pipeline, skipping large Office and image blobs.
    pub fn merge_source(&self, id: i64) -> Result<ClipItem> {
        let primary_kind = self
            .db
            .prepare_cached("SELECT primary_kind FROM clips WHERE id=?")?
            .query_row([id], |row| Ok(kind(&row.get::<_, String>(0)?)))?;
        let formats = match primary_kind {
            FormatKind::Files => self.read_formats(id, &["CF_HDROP"])?,
            kind if kind.is_text() => self.read_formats(id, &clip_core::formats::PLAIN_TEXT)?,
            _ => Vec::new(),
        };
        Ok(ClipItem {
            primary_kind,
            formats,
            ..Default::default()
        })
    }

    pub fn load(&self, id: i64) -> Result<ClipItem> {
        self.load_for_paste(id, false)
    }

    pub fn load_for_paste(&self, id: i64, plain: bool) -> Result<ClipItem> {
        let mut item = self
            .db
            .prepare_cached(
                "SELECT group_id, primary_kind, preview_text, ocr_text, file_paths, note,
                    quick_paste_key, source_app, source_title, image_width, image_height,
                    is_sticky, sticky_order, dont_auto_delete, custom_hotkey, paste_count,
                    created_at_ms, last_used_at_ms FROM clips WHERE id = ?",
            )?
            .query_row([id], |row| {
                Ok(ClipItem {
                    group_id: row.get(0)?,
                    primary_kind: kind(&row.get::<_, String>(1)?),
                    preview_text: row.get(2)?,
                    ocr_text: row.get(3)?,
                    file_paths: row
                        .get::<_, String>(4)?
                        .lines()
                        .map(str::to_owned)
                        .collect(),
                    note: row.get(5)?,
                    quick_paste_key: row.get(6)?,
                    source_app: row.get(7)?,
                    source_title: row.get(8)?,
                    image_width: row.get(9)?,
                    image_height: row.get(10)?,
                    is_sticky: row.get(11)?,
                    sticky_order: row.get(12)?,
                    dont_auto_delete: row.get(13)?,
                    custom_hotkey: row.get(14)?,
                    paste_count: row.get(15)?,
                    created_at_ms: row.get(16)?,
                    last_used_at_ms: row.get(17)?,
                    formats: Vec::new(),
                })
            })?;
        if plain && item.primary_kind.is_text() {
            item.formats = self.read_formats(id, &clip_core::formats::PLAIN_TEXT)?;
        }
        if item.formats.is_empty() {
            item.formats = self.formats(id)?;
        }
        Ok(item)
    }

    pub fn delete(&self, id: i64) -> Result<bool> {
        Ok(self.db.execute("DELETE FROM clips WHERE id = ?", [id])? != 0)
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
) -> Result<(i64, ImportBytes)> {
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
        index::staged(item, &pending)?,
    )?;
    Ok((id, publish_formats(db, root, id, pending)?))
}

fn insert_row(
    db: &Connection,
    item: &ClipItem,
    content_hash: ValueRef<'_>,
    bytes: usize,
    index_text: Option<String>,
) -> Result<i64> {
    let preview: String = item.preview_text.chars().take(PREVIEW_CHARS).collect();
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
        format.publish(db, root, now, &mut sizes)?;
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
