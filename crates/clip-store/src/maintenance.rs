use std::{fs, io};

use clip_core::{
    model::ClipItem,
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
        self.cjk_cache.borrow_mut().take();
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

    fn edit_source(
        db: &rusqlite::Connection,
        root: &std::path::Path,
        id: i64,
        rules: &clip_core::policy::PrivacyRules,
    ) -> Result<(Option<i64>, String)> {
        if !db
            .prepare_cached(
                "SELECT 1 FROM clips WHERE id=? AND primary_kind IN ('text','html','rtf')",
            )?
            .exists([id])?
        {
            return Err(StoreError::Edit(i18n::no_text()));
        }
        let item = privacy::classify_with(
            Box::new(crate::replay::load_in(
                db,
                root,
                id,
                crate::ReplayMode::Original,
            )?),
            SensitivePolicy::Skip,
            rules,
        )
        .map_err(|_| StoreError::Edit(i18n::sensitive_edit()))?;
        let text = transform::plain_text(&item).map_err(|_| StoreError::Edit(i18n::no_text()))?;
        Ok((item.group_id, text))
    }

    pub fn editable_text(&self, id: i64) -> Result<String> {
        let root = self.dir.join("blobs");
        let _lease = blob::snapshot(&root)?;
        let tx = self.db.unchecked_transaction()?;
        let (_, text) = Self::edit_source(&tx, &root, id, &self.privacy)?;
        tx.commit()?;
        Ok(text)
    }

    pub fn edit_text(&mut self, id: i64, text: &str, as_new: bool) -> Result<i64> {
        if text.is_empty() || text.contains('\0') {
            return Err(StoreError::Edit(i18n::empty_text()));
        }
        if self.privacy.detect(text).is_some() {
            return Err(StoreError::Edit(i18n::sensitive_edit()));
        }
        let root = self.dir.join("blobs");
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (group, _) = {
            let _lease = blob::snapshot(&root)?;
            Self::edit_source(&tx, &root, id, &self.privacy)?
        };
        let mut item = ClipItem::text(text);
        item.group_id = group;
        let mut packs = crate::pack::Writer::default();
        let flags = crate::clip_flags(clip_core::model::FormatKind::Text, &item.preview_text);
        let saved = if let Some((digest, bytes)) = crate::inline_candidate(&item) {
            if as_new {
                crate::insert_row(
                    &tx,
                    &item,
                    rusqlite::types::ValueRef::Blob(digest.as_bytes()),
                    bytes,
                    self.privacy
                        .detect(&item.preview_text)
                        .map(|_| String::new()),
                )?
            } else {
                tx.execute("DELETE FROM clip_formats WHERE clip_id=?", [id])?;
                tx.execute(
                    "UPDATE clips SET primary_kind='text',content_hash=?,preview_text=?,index_text=?,total_bytes=?,
                   ocr_text='',file_paths='',image_width=NULL,image_height=NULL,thumbnail_hash=NULL,
                   flags=?5 | (4 - (flags & 4))
                   WHERE id=?6",
                    params![
                        digest.as_bytes(),
                        item.preview_text,
                        self.privacy
                            .detect(&item.preview_text)
                            .map(|_| String::new()),
                        bytes as i64,
                        flags,
                        id
                    ],
                )?;
                id
            }
        } else {
            let pending = stage_formats(&root, &item)?;
            if as_new {
                insert(&tx, &root, &item, pending, &self.privacy, &mut packs)?
            } else {
                tx.execute(
                    "UPDATE clips SET primary_kind='text',content_hash=?,preview_text=?,index_text=?,total_bytes=?,
                   ocr_text='',file_paths='',image_width=NULL,image_height=NULL,thumbnail_hash=NULL,
                   flags=?5 | (4 - (flags & 4))
                   WHERE id=?6",
                    params![
                        blob::content_hash(&pending).to_hex().as_str(),
                        item.preview_text,
                        super::index_text(&item, &self.privacy),
                        pending.iter().map(|f| f.raw_size as i64).sum::<i64>(),
                        flags,
                        id
                    ],
                )?;
                tx.execute("DELETE FROM clip_formats WHERE clip_id=?", [id])?;
                publish_formats(&tx, &root, id, pending, &mut packs)?;
                id
            }
        };
        packs.sync()?;
        crate::cjk_index::commit_cached(tx, &self.dir, &self.cjk_cache)?;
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
        crate::cjk_index::commit_cached(tx, &self.dir, &self.cjk_cache)?;
        // Commit reference changes before unlinking. Rolling back a failed sweep must
        // never resurrect clips whose files have already been removed.
        self.collect(false)?;
        Ok(removed)
    }

    pub fn gc(&mut self) -> Result<usize> {
        self.collect(true)
    }

    fn collect(&mut self, full: bool) -> Result<usize> {
        // Compaction retires old files. Its replacement map must survive power loss before
        // unlinking, even when ordinary WAL commits use synchronous=NORMAL.
        self.db.execute_batch("PRAGMA synchronous=FULL")?;
        let result = self.collect_durable(full);
        let restore = self.db.execute_batch("PRAGMA synchronous=NORMAL");
        match (result, restore) {
            (Err(err), _) => Err(err),
            (Ok(_), Err(err)) => Err(err.into()),
            (Ok(count), Ok(())) => Ok(count),
        }
    }

    fn collect_durable(&mut self, full: bool) -> Result<usize> {
        let root = self.dir.join("blobs");
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let Some(lease) = blob::try_collect(&root)? else {
            return Ok(0);
        };
        let mut packed = std::collections::BTreeSet::new();
        let mut loose = Vec::new();
        let mut removed = 0;
        {
            let mut stmt = tx.prepare_cached(
                "DELETE FROM blobs WHERE ref_count=0 RETURNING hash,compression,pack_id",
            )?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                if let Some(id) = row.get::<_, Option<i64>>(2)? {
                    packed.insert(u64::try_from(id).map_err(|_| StoreError::InvalidBlob)?);
                    removed += 1;
                } else if !full {
                    let hash = blob::parse_hash(&row.get::<_, String>(0)?)?;
                    loose.push(blob::path(&root, &hash, &row.get::<_, String>(1)?));
                }
            }
        }
        let mut retire = Vec::new();
        if full || !packed.is_empty() {
            use crate::pack;
            let slabs = pack::slabs(&tx)?;
            let mut next = slabs.last().map_or(1, |p| p.id + 1);
            if full {
                for id in pack::files(&root)? {
                    if !packed.contains(&id) && slabs.binary_search_by_key(&id, |p| p.id).is_err() {
                        retire.push(pack::path(&root, id));
                        removed += 1;
                    }
                }
            }
            for slab in slabs {
                let changed = packed.remove(&slab.id);
                if !full && !changed {
                    continue;
                }
                let file = pack::path(&root, slab.id);
                let len = fs::symlink_metadata(&file)?.len();
                if len < slab.end {
                    return Err(StoreError::InvalidBlob);
                }
                if u128::from(slab.live) * 5 < u128::from(len) * 3 {
                    next = slab.rewrite(&tx, &root, &root, next, true)? + 1;
                    retire.push(file);
                    if !changed {
                        removed += 1;
                    }
                }
            }
            retire.extend(packed.into_iter().map(|id| pack::path(&root, id)));
        }
        tx.commit()?;
        // Never unlink a slab while its old offset map could still be recovered on rollback.
        for file in retire {
            crate::pack::evict(&file);
            if let Err(e) = fs::remove_file(file)
                && e.kind() != io::ErrorKind::NotFound
            {
                return Err(e.into());
            }
        }
        if full {
            // An editor may now hold the SQLite writer and be waiting for a
            // shared lease. Reacquire in the same order as the first phase.
            drop(lease);
            let sweep_tx = self
                .db
                .transaction_with_behavior(TransactionBehavior::Immediate)?;
            let Some(_lease) = blob::try_collect(&root)? else {
                return Ok(removed);
            };
            removed += blob::sweep(&sweep_tx, &root)?;
            sweep_tx.commit()?;
        } else {
            for file in loose {
                match fs::remove_file(file) {
                    Ok(()) => removed += 1,
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                    Err(e) => return Err(e.into()),
                }
            }
        }
        Ok(removed)
    }
}
