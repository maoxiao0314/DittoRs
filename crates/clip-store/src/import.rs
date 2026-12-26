//! Atomic import batches. Source-specific SQL and format interpretation live in clip-migrate.
mod prepare;
pub use prepare::{ImportPreparation, ImportStager};
use std::path::{Path, PathBuf};

use clip_core::model::{ClipFormat, ClipItem, FormatKind, GroupNode};
use rusqlite::{OptionalExtension, Transaction, TransactionBehavior, params};

pub use crate::blob::StagedFormat;
use crate::{Result, Store, StoreError, blob, index};

#[derive(Default)]
pub struct ImportBytes {
    pub raw_bytes: u64,
    pub unique_bytes: u64,
    pub stored_bytes: u64,
    pub webp_bytes: u64,
    pub plain_bytes: u64,
}

pub struct SourceRow {
    pub id: i64,
    pub parent: Option<i64>,
    pub metadata: String,
    pub large_fields: Vec<StagedFormat>,
}

pub struct ImportBatch<'a> {
    tx: Transaction<'a>,
    packs: std::cell::RefCell<crate::pack::Writer>,
    root: PathBuf,
    source: i64,
    max_id: std::cell::Cell<Option<i64>>,
    prev_token: Vec<u8>,
    wrote_clips: std::cell::Cell<bool>,
}

// Drive this lookup from groups. Starting at the source key scans every
// imported clip, including large metadata fields, even with no groups.
pub(super) const GROUP_LINKS_PENDING: &str =
    "SELECT 1 FROM groups g CROSS JOIN import_map m ON m.group_id=g.id
     LEFT JOIN import_map p ON p.source=m.source AND p.original_id=m.original_parent
     LEFT JOIN moved_groups moved ON moved.group_id=g.id
     WHERE m.source=(SELECT id FROM import_sources WHERE name=?)
       AND m.group_id IS NOT NULL AND moved.group_id IS NULL
       AND g.parent_id IS NOT p.group_id";

impl Store {
    /// A resumed import can have all group mappings but still lack their
    /// links. Only acquire the writer if link_groups could change a parent.
    pub fn import_links_pending(&self, source: &str) -> Result<bool> {
        Ok(self
            .db
            .prepare_cached(GROUP_LINKS_PENDING)?
            .exists([source])?)
    }

    pub fn import_batch(&mut self, source: &str) -> Result<ImportBatch<'_>> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "INSERT INTO import_sources(name) VALUES(?) ON CONFLICT(name) DO NOTHING",
            [source],
        )?;
        let source = tx.query_row(
            "SELECT id FROM import_sources WHERE name=?",
            [source],
            |r| r.get(0),
        )?;
        // The row triggers normally rotate the cache key on every edit. All
        // changes in this transaction become visible together. Rotate only
        // once at commit if clips actually changed; otherwise restore prev_token.
        let prev_token: Vec<u8> = tx.query_row(
            "SELECT token FROM short_terms WHERE id=1",
            [],
            |r| r.get(0),
        )?;
        tx.execute("DELETE FROM short_terms WHERE id=1", [])?;
        // BEGIN IMMEDIATE excludes a racing importer. Increasing source IDs
        // above this watermark are known new without another query per clip.
        let max_id = tx.query_row(
            "SELECT max(original_id) FROM import_map WHERE source=?",
            [source],
            |row| row.get(0),
        )?;
        Ok(ImportBatch {
            max_id: std::cell::Cell::new(max_id),
            packs: Default::default(),
            tx,
            root: self.dir.join("blobs"),
            source,
            prev_token,
            wrote_clips: std::cell::Cell::new(false),
        })
    }
}

impl ImportBatch<'_> {
    pub fn contains(&self, id: i64) -> Result<bool> {
        if self.max_id.get().is_none_or(|max| id > max) {
            return Ok(false);
        }
        Ok(self
            .tx
            .prepare_cached("SELECT 1 FROM import_map WHERE source=? AND original_id=?")?
            .exists(params![self.source, id])?)
    }

    fn record(&self, row: SourceRow, group: Option<i64>, clip: Option<i64>) -> Result<()> {
        self.tx.prepare_cached(
            "INSERT INTO import_map(source,original_id,original_parent,metadata,group_id,clip_id)
             VALUES (?,?,?,?,?,?)")?
            .execute(params![self.source, row.id, row.parent, row.metadata, group, clip])?;
        self.max_id.set(self.max_id.get().max(Some(row.id)));
        for field in row.large_fields {
            let hash = field.hash.to_hex();
            let name = field.name.clone();
            field.publish(
                &self.tx,
                &self.root,
                jiff::Timestamp::now().as_millisecond(),
                &mut ImportBytes::default(),
                &mut self.packs.borrow_mut(),
            )?;
            self.tx
                .prepare_cached(
                    "INSERT INTO import_fields(source,original_id,name,blob_hash) VALUES(?,?,?,?)",
                )?
                .execute(params![self.source, row.id, name, hash.as_str()])?;
        }
        Ok(())
    }

    pub fn group(&self, row: SourceRow, group: &GroupNode, created_at_ms: i64) -> Result<()> {
        let id = self.tx.prepare_cached(
            "INSERT INTO groups(name, sort_order, color, hotkey, created_at_ms) VALUES (?,?,?,?,?)"
        )?.insert(params![group.name, group.sort_order, group.color, group.hotkey, created_at_ms])?;
        self.record(row, Some(id), None)
    }

    /// Resolve parents after all batches. Only link paths reaching a root in the
    /// combined hierarchy — local edits since a partial import can form cycles too.
    pub fn link_groups(&self) -> Result<()> {
        self.tx.execute(
            "WITH RECURSIVE proposed(id, parent) AS MATERIALIZED (
                SELECT g.id, CASE WHEN m.group_id IS NULL OR moved.group_id IS NOT NULL
                                  THEN g.parent_id ELSE p.group_id END
                FROM groups g
                LEFT JOIN import_map m ON m.group_id=g.id AND m.source=?1
                LEFT JOIN import_map p ON p.source=?1 AND p.original_id=m.original_parent
                LEFT JOIN moved_groups moved ON moved.group_id=g.id
             ), tree(id, parent) AS (
                SELECT id,parent FROM proposed WHERE parent IS NULL
                UNION ALL
                SELECT g.id,g.parent FROM proposed g JOIN tree t ON g.parent=t.id
             )
             UPDATE groups SET parent_id=tree.parent FROM tree
             WHERE groups.id=tree.id AND groups.parent_id IS NOT tree.parent",
            [self.source],
        )?;
        Ok(())
    }

    pub fn stage(
        &self,
        name: String,
        win_id: Option<u32>,
        size: usize,
        data: impl std::io::Read,
    ) -> Result<StagedFormat> {
        StagedFormat::stage(&self.root, name, win_id, 0, size, data)
    }

    pub fn clip(
        &self,
        row: SourceRow,
        item: ClipItem,
        formats: Vec<StagedFormat>,
    ) -> Result<ImportBytes> {
        if formats.is_empty() {
            return Err(StoreError::InvalidClip);
        }
        self.insert_prepared(row, PreparedClip::new(&self.root, item, formats)?)
    }

    pub fn item(&self, row: SourceRow, item: ClipItem) -> Result<ImportBytes> {
        self.insert_prepared(row, PreparedClip::new(&self.root, item, Vec::new())?)
    }

    pub fn commit_group(&self, row: SourceRow, group: &GroupNode, created: i64) -> Result<()> {
        if self.contains(row.id)? {
            return self.repair(row.id, row.large_fields.into_iter());
        }
        self.group(row, group, created)
    }

    pub fn commit_clip(&self, row: SourceRow, clip: PreparedClip) -> Result<Option<ImportBytes>> {
        if self.contains(row.id)? {
            self.repair(row.id, row.large_fields.into_iter().chain(clip.formats))?;
            return Ok(None);
        }
        self.insert_prepared(row, clip).map(Some)
    }

    fn insert_prepared(&self, row: SourceRow, mut clip: PreparedClip) -> Result<ImportBytes> {
        self.resolve_parent(row.parent, &mut clip.item)?;
        let hex = clip.digest.to_hex();
        let inline = clip.formats.is_empty();
        let digest = if inline {
            rusqlite::types::ValueRef::Blob(clip.digest.as_bytes())
        } else {
            rusqlite::types::ValueRef::Text(hex.as_bytes())
        };
        let id = crate::insert_row(&self.tx, &clip.item, digest, clip.bytes, clip.index_text)?;
        self.wrote_clips.set(true);
        let bytes = if inline {
            let stored = clip.item.preview_text.len() as u64;
            ImportBytes {
                raw_bytes: clip.bytes as u64,
                unique_bytes: clip.bytes as u64,
                stored_bytes: stored,
                plain_bytes: stored,
                ..Default::default()
            }
        } else {
            crate::publish_formats(
                &self.tx,
                &self.root,
                id,
                clip.formats,
                &mut self.packs.borrow_mut(),
            )?
        };
        self.record(row, None, Some(id))?;
        Ok(bytes)
    }

    fn resolve_parent(&self, parent: Option<i64>, item: &mut ClipItem) -> Result<()> {
        if let Some(parent) = parent {
            item.group_id = self.tx.prepare_cached(
                "SELECT group_id FROM import_map WHERE source=? AND original_id=? AND group_id IS NOT NULL"
            )?.query_row(params![self.source, parent], |r| r.get(0)).optional()?;
        }
        Ok(())
    }

    pub fn commit(self) -> Result<()> {
        if self.wrote_clips.get() {
            self.tx.execute(
                "INSERT INTO short_terms(id,token) VALUES (1,randomblob(32))",
                [],
            )?;
        } else {
            self.tx.execute(
                "INSERT INTO short_terms(id,token) VALUES (1,?)",
                [self.prev_token],
            )?;
        }
        self.packs.into_inner().sync()?;
        let dir = self.root.parent().ok_or(StoreError::InvalidBlob)?;
        crate::cjk_index::commit(self.tx, dir)
    }
}

pub struct PreparedClip {
    item: ClipItem,
    formats: Vec<StagedFormat>,
    digest: blake3::Hash,
    index_text: Option<String>,
    bytes: usize,
}

fn is_canonical_unicode(format: &ClipFormat, text: &str) -> bool {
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

impl PreparedClip {
    fn new(root: &Path, mut item: ClipItem, mut formats: Vec<StagedFormat>) -> Result<Self> {
        // Preserve non-canonical text and any additional representations in CAS.
        if formats.is_empty()
            && item.primary_kind == FormatKind::Text
            && let [f] = item.formats.as_slice()
            && crate::can_inline(&item.preview_text, f.data.len() as i64)
            && is_canonical_unicode(f, &item.preview_text)
        {
            let bytes = f.data.len();
            let digest = crate::unicode_digest(f);
            let index_text =
                clip_core::policy::detect_sensitive(&item.preview_text).map(|_| String::new());
            item.formats.clear();
            return Ok(Self {
                item,
                formats,
                digest,
                index_text,
                bytes,
            });
        }
        let index_text = index::staged(&item, &formats)?;
        if formats.is_empty() {
            formats = item
                .formats
                .drain(..)
                .map(|f| StagedFormat::owned(root, f))
                .collect::<Result<Vec<_>>>()?;
        }
        if formats.is_empty() || formats.iter().any(|f| f.name.is_empty()) {
            return Err(StoreError::InvalidClip);
        }
        let bytes = formats.iter().map(|f| f.raw_size).sum();
        let digest = blob::content_hash(&formats);
        item.formats.clear();
        Ok(Self {
            item,
            formats,
            digest,
            index_text,
            bytes,
        })
    }

    pub fn pending_bytes(&self) -> usize {
        self.bytes
            .saturating_add(self.item.preview_text.len())
            .saturating_add(self.item.note.len())
            .saturating_add(self.item.quick_paste_key.as_ref().map_or(0, String::len))
            .saturating_add(self.index_text.as_ref().map_or(0, String::len))
    }

    pub fn format_count(&self) -> usize {
        self.formats.len().max(1)
    }
}

impl SourceRow {
    pub fn pending_bytes(&self) -> usize {
        self.large_fields
            .iter()
            .fold(self.metadata.len(), |n, f| n.saturating_add(f.raw_size))
    }
}

pub enum HistoryEntry {
    Group(i64, GroupNode, i64),
    Clip(i64, Box<ClipItem>),
}

/// Hold the read transaction and the GC lease across the entire ordinary-history export.
pub fn visit_history(
    dir: &std::path::Path,
    max_payload: u64,
    mut emit: impl FnMut(HistoryEntry) -> std::io::Result<()>,
) -> Result<()> {
    let _lease = crate::blob::snapshot(&dir.join("blobs"))?;
    let store = Store {
        privacy: Default::default(),
        generation: 0,
        db: crate::backup::read_only(&dir.join("history.db"))?,
        dir: dir.to_owned(),
    };
    crate::backup::check_payloads(&store.db)?;
    let mut groups = store.db.prepare(
        "SELECT id, parent_id, name, sort_order, color, hotkey, created_at_ms FROM groups ORDER BY id",
    )?;
    let mut rows = groups.query([])?;
    while let Some(r) = rows.next()? {
        emit(HistoryEntry::Group(
            r.get(0)?,
            GroupNode {
                parent_id: r.get(1)?,
                name: r.get(2)?,
                sort_order: r.get(3)?,
                color: r.get(4)?,
                hotkey: r.get(5)?,
            },
            r.get(6)?,
        ))?;
    }
    let mut ids = store
        .db
        .prepare("SELECT id, total_bytes FROM clips ORDER BY id")?;
    let mut rows = ids.query([])?;
    while let Some(row) = rows.next()? {
        let id = row.get(0)?;
        if row.get::<_, i64>(1)? as u64 > max_payload {
            return Err(std::io::Error::from(std::io::ErrorKind::FileTooLarge).into());
        }
        emit(HistoryEntry::Clip(id, Box::new(store.load(id)?)))?;
    }
    Ok(())
}
