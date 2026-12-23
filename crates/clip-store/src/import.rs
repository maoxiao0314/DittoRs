//! Atomic import batches. Source-specific SQL and format interpretation live in clip-migrate.
use std::{io::Read, path::PathBuf};

use clip_core::model::{ClipFormat, ClipItem, FormatKind, GroupNode};
use rusqlite::{OptionalExtension, Transaction, TransactionBehavior, params};

pub use crate::blob::StagedFormat;
use crate::{Result, Store, insert, stage_formats};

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
    root: PathBuf,
    source: i64,
}

impl Store {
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
        Ok(ImportBatch {
            tx,
            root: self.dir.join("blobs"),
            source,
        })
    }
}

impl ImportBatch<'_> {
    pub fn contains(&self, id: i64) -> Result<bool> {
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
        for field in row.large_fields {
            let hash = field.hash.to_hex();
            let name = field.name.clone();
            field.publish(
                &self.tx,
                &self.root,
                jiff::Timestamp::now().as_millisecond(),
                &mut ImportBytes::default(),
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
        data: impl Read,
    ) -> Result<StagedFormat> {
        StagedFormat::stage(&self.root, name, win_id, 0, size, data)
    }

    pub fn item(&self, row: SourceRow, item: ClipItem) -> Result<ImportBytes> {
        // Only a canonical, complete UTF-16 payload may be reconstructed from the preview.
        // A title, truncated preview, alternate format ID, priority or extra NUL stays in CAS.
        if item.primary_kind == FormatKind::Text
            && let [f] = item.formats.as_slice()
            && crate::can_inline(&item.preview_text, f.data.len() as i64)
            && *f == ClipFormat::unicode(&item.preview_text)
        {
            let bytes = f.data.len();
            let stored = item.preview_text.len() as u64;
            let digest = crate::unicode_digest(f);
            let mut item = item;
            self.resolve_parent(row.parent, &mut item)?;
            let id = crate::insert_row(
                &self.tx,
                &item,
                digest.as_bytes().as_slice().into(),
                bytes,
                clip_core::policy::detect_sensitive(&item.preview_text).map(|_| String::new()),
            )?;
            self.record(row, None, Some(id))?;
            return Ok(ImportBytes {
                raw_bytes: bytes as u64,
                unique_bytes: bytes as u64,
                stored_bytes: stored,
                plain_bytes: stored,
                ..Default::default()
            });
        }
        let formats = stage_formats(&self.root, &item)?;
        self.clip(row, item, formats)
    }

    pub fn clip(
        &self,
        row: SourceRow,
        mut item: ClipItem,
        formats: Vec<StagedFormat>,
    ) -> Result<ImportBytes> {
        self.resolve_parent(row.parent, &mut item)?;
        let (id, sizes) = insert(&self.tx, &self.root, &item, formats)?;
        self.record(row, None, Some(id))?;
        Ok(sizes)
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
        Ok(self.tx.commit()?)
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
