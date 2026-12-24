use std::{fs, io};

use clip_core::{
    model::ClipItem,
    policy::detect_sensitive,
    privacy::{self, SensitivePolicy},
    transform,
};
use rusqlite::{OptionalExtension, TransactionBehavior, params};

use crate::{Result, Store, StoreError, blob, i18n, insert, publish_formats, stage_formats};

impl crate::Reader {
    pub fn release_memory(&self) -> Result<()> {
        Ok(self.db.release_memory()?)
    }
}

impl Store {
    pub fn release_memory(&self) -> Result<()> {
        // Never wait for a live reader during idle maintenance. A busy WAL can retry next time.
        let timeout: u32 = self.db.query_row("PRAGMA busy_timeout", [], |r| r.get(0))?;
        self.db.busy_timeout(std::time::Duration::ZERO)?;
        let checkpoint = self
            .db
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()));
        self.db
            .busy_timeout(std::time::Duration::from_millis(timeout.into()))?;
        checkpoint?;
        Ok(self.db.release_memory()?)
    }

    pub fn latest_id(&self) -> Result<Option<i64>> {
        Ok(self
            .db
            .query_row(
                "SELECT id FROM clips ORDER BY created_at_ms DESC,id DESC LIMIT 1",
                [],
                |row| row.get(0),
            )
            .optional()?)
    }

    fn edit_source(&self, id: i64) -> Result<(Option<i64>, String)> {
        if !self
            .db
            .prepare_cached(
                "SELECT 1 FROM clips WHERE id=? AND primary_kind IN ('text','html','rtf')",
            )?
            .exists([id])?
        {
            return Err(StoreError::Edit(i18n::no_text()));
        }
        let item = privacy::classify(Box::new(self.load(id)?), SensitivePolicy::Skip)
            .map_err(|_| StoreError::Edit(i18n::sensitive_edit()))?;
        let text = transform::plain_text(&item).map_err(|_| StoreError::Edit(i18n::no_text()))?;
        Ok((item.group_id, text))
    }

    pub fn editable_text(&self, id: i64) -> Result<String> {
        let _lease = blob::snapshot(&self.dir.join("blobs"))?;
        let tx = self.db.unchecked_transaction()?;
        let (_, text) = self.edit_source(id)?;
        tx.commit()?;
        Ok(text)
    }

    pub fn edit_text(&mut self, id: i64, text: &str, as_new: bool) -> Result<i64> {
        if text.is_empty() || text.contains('\0') {
            return Err(StoreError::Edit(i18n::empty_text()));
        }
        if detect_sensitive(text).is_some() {
            return Err(StoreError::Edit(i18n::sensitive_edit()));
        }
        let root = self.dir.join("blobs");
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (group, _) = {
            let _lease = blob::snapshot(&root)?;
            if !tx
                .prepare_cached(
                    "SELECT 1 FROM clips WHERE id=? AND primary_kind IN ('text','html','rtf')",
                )?
                .exists([id])?
            {
                return Err(StoreError::Edit(i18n::no_text()));
            }
            let item = crate::replay::load_in(&tx, &root, id, crate::ReplayMode::Original)?;
            let item = privacy::classify(Box::new(item), SensitivePolicy::Skip)
                .map_err(|_| StoreError::Edit(i18n::sensitive_edit()))?;
            let existing =
                transform::plain_text(&item).map_err(|_| StoreError::Edit(i18n::no_text()))?;
            (item.group_id, existing)
        };
        let mut item = ClipItem::text(text);
        item.group_id = group;
        let pending = stage_formats(&root, &item)?;
        let saved = if as_new {
            insert(&tx, &root, &item, pending, drop)?
        } else {
            tx.execute(
                "UPDATE clips SET primary_kind='text',content_hash=?,preview_text=?,index_text=?,total_bytes=?,
               ocr_text='',file_paths='',image_width=NULL,image_height=NULL,thumbnail_hash=NULL
               WHERE id=?",
                params![
                    blob::content_hash(&pending).to_hex().as_str(),
                    item.preview_text,
                    super::index_text(&item),
                    pending.iter().map(|f| f.raw_size as i64).sum::<i64>(),
                    id
                ],
            )?;
            tx.execute("DELETE FROM clip_formats WHERE clip_id=?", [id])?;
            publish_formats(&tx, &root, id, pending, drop)?;
            id
        };
        tx.commit()?;
        Ok(saved)
    }

    /// Limits apply to ordinary clips only. Zero disables that limit.
    pub fn prune(&mut self, max_items: usize, max_days: u32, now_ms: i64) -> Result<usize> {
        if max_items == 0 && max_days == 0 {
            return Ok(0);
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut removed = 0;
        // Covering partial index over prunable rows: both expiry and count caps skip
        // pinned/protected entries completely without visiting the main table.
        if max_days != 0 {
            let cutoff = now_ms.saturating_sub(i64::from(max_days) * 86_400_000);
            removed += tx.execute(
                "DELETE FROM clips INDEXED BY idx_clips_prunable
                 WHERE is_sticky=0 AND dont_auto_delete=0 AND created_at_ms<?",
                [cutoff],
            )?;
        }
        if max_items != 0
            && let Ok(max_items) = i64::try_from(max_items)
            && tx.query_row(
                "SELECT count(*) FROM clips INDEXED BY idx_clips_prunable
                 WHERE is_sticky=0 AND dont_auto_delete=0",
                [],
                |r| r.get::<_, i64>(0),
            )? > max_items
        {
            removed += tx.execute(
                "DELETE FROM clips WHERE id IN (
                SELECT id FROM clips INDEXED BY idx_clips_prunable
                WHERE is_sticky=0 AND dont_auto_delete=0
                ORDER BY created_at_ms DESC,id DESC LIMIT -1 OFFSET ?)",
                [max_items],
            )?;
        }
        tx.commit()?;
        // Commit reference changes before unlinking. Rolling back a failed sweep must
        // never resurrect clips whose files have already been removed.
        self.collect(false)?;
        Ok(removed)
    }

    pub fn gc(&mut self) -> Result<usize> {
        self.collect(true)
    }

    fn collect(&mut self, full: bool) -> Result<usize> {
        let root = self.dir.join("blobs");
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let Some(_lease) = blob::try_collect(&root)? else {
            return Ok(0);
        };
        let removed = if full {
            tx.execute("DELETE FROM blobs WHERE ref_count=0", [])?;
            blob::sweep(&tx, &root)?
        } else {
            // Automatic retention must not walk the whole CAS tree after each copy.
            let mut stmt = tx
                .prepare_cached("DELETE FROM blobs WHERE ref_count=0 RETURNING hash,compression")?;
            let mut rows = stmt.query([])?;
            let mut count = 0;
            while let Some(row) = rows.next()? {
                let hash = blob::parse_hash(&row.get::<_, String>(0)?)?;
                match fs::remove_file(blob::path(&root, &hash, &row.get::<_, String>(1)?)) {
                    Ok(()) => count += 1,
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                    Err(e) => return Err(e.into()),
                }
            }
            count
        };
        tx.commit()?;
        Ok(removed)
    }
}
