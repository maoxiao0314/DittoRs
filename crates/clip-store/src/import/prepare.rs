//! Private, same-volume staging. No write transaction or live read snapshot
//! is held while the producer is reading or compressing the source.
use super::{ImportBatch, ImportBytes, Result, StagedFormat};
use crate::{StoreError, blob};
use rusqlite::{Connection, OpenFlags, params, params_from_iter};
use std::{
    collections::HashSet,
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
};
use tempfile::{NamedTempFile, TempDir};

const MARKER: &[u8] = b"DittoRS import workspace v1";

pub struct ImportPreparation {
    db: Connection,
    source: String,
    blobs: PathBuf,
    _owner: File,
    dir: TempDir,
}

/// CPU workers share only the leased staging directory, never a SQLite connection.
#[derive(Clone, Copy)]
pub struct ImportStager<'a>(&'a Path);

impl ImportStager<'_> {
    pub fn clip(
        &self,
        item: clip_core::model::ClipItem,
        formats: Vec<StagedFormat>,
    ) -> Result<super::PreparedClip> {
        self.clip_with_rules(item, formats, clip_core::policy::PrivacyRules::standard())
    }

    pub fn clip_with_rules(
        &self,
        item: clip_core::model::ClipItem,
        formats: Vec<StagedFormat>,
        rules: &clip_core::policy::PrivacyRules,
    ) -> Result<super::PreparedClip> {
        super::PreparedClip::new(self.0, item, formats, rules)
    }

    pub fn stage(
        &self,
        name: String,
        win_id: Option<u32>,
        size: usize,
        data: impl Read,
    ) -> Result<StagedFormat> {
        StagedFormat::stage(self.0, name, win_id, 0, size, data)
    }
}

impl ImportPreparation {
    pub fn open(profile: &Path, source: &str) -> Result<Self> {
        let db = Connection::open_with_flags(
            profile.join("history.db"),
            OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?;
        db.execute_batch(crate::PRAGMAS)?;
        let root = profile.join("import-staging");
        fs::create_dir_all(&root)?;
        if !fs::symlink_metadata(&root)?.is_dir() {
            return Err(StoreError::InvalidBlob);
        }
        for entry in fs::read_dir(&root)?.flatten() {
            if !entry.file_name().to_string_lossy().starts_with("ditto-")
                || !entry.file_type().is_ok_and(|t| t.is_dir())
            {
                continue;
            }
            let marker = entry.path().join("owner");
            let mut signature = [0; MARKER.len()];
            let stale = fs::symlink_metadata(&marker)
                .is_ok_and(|m| m.is_file() && m.len() == MARKER.len() as u64)
                && File::options()
                    .read(true)
                    .write(true)
                    .open(&marker)
                    .ok()
                    .is_some_and(|mut file| {
                        file.try_lock().is_ok()
                            && file.read_exact(&mut signature).is_ok()
                            && signature == MARKER
                    });
            // Drop the lock handle before removing the directory so Windows can delete it cleanly.
            if stale {
                let _ = fs::remove_dir_all(entry.path());
            }
        }
        let dir = tempfile::Builder::new().prefix("ditto-").tempdir_in(root)?;
        // Publish the marker only after locking it. A concurrent sweep must
        // never be able to claim a just-created workspace.
        let mut marker = NamedTempFile::new_in(dir.path())?;
        marker.write_all(MARKER)?;
        marker.as_file().lock()?;
        let owner = marker
            .persist(dir.path().join("owner"))
            .map_err(|e| e.error)?;
        Ok(Self {
            db,
            source: source.to_owned(),
            blobs: profile.join("blobs"),
            dir,
            _owner: owner,
        })
    }

    pub fn stager(&self) -> ImportStager<'_> {
        ImportStager(self.dir.path())
    }

    pub fn clip(
        &self,
        item: clip_core::model::ClipItem,
        formats: Vec<StagedFormat>,
    ) -> Result<super::PreparedClip> {
        self.stager().clip(item, formats)
    }

    pub fn stage(
        &self,
        name: String,
        win_id: Option<u32>,
        size: usize,
        data: impl Read,
    ) -> Result<StagedFormat> {
        self.stager()
            .stage(name, win_id, size, data)?
            .spill(self.dir.path())
    }

    /// Temporary, profile-local spool. Removed with the import workspace.
    pub fn group_file(&self) -> Result<File> {
        Ok(File::create_new(self.dir.path().join("groups.jsonl"))?)
    }

    /// Mapped rows, including repairs, cannot be the first new clip of a retry.
    pub fn mapped(&self, id: i64) -> Result<bool> {
        Ok(self
            .db
            .prepare_cached(
                "SELECT 1 FROM import_map WHERE source=(SELECT id FROM import_sources WHERE name=?)
              AND original_id=?",
            )?
            .exists(params![self.source, id])?)
    }

    /// Check a page of identities before touching source formats. Missing or
    /// truncated files put a mapped record back on the preparation path.
    pub fn existing(&self, ids: &[i64]) -> Result<(HashSet<i64>, HashSet<i64>)> {
        if ids.is_empty() {
            return Ok(Default::default());
        }
        let mut existing = HashSet::with_capacity(ids.len());
        let mut missing = HashSet::new();
        let mut seen_ok: HashSet<blake3::Hash> = HashSet::new();
        let mut seen_bad: HashSet<blake3::Hash> = HashSet::new();
        for chunk in ids.chunks(256) {
            let (bucket, args) = crate::in_placeholders(chunk.len());
            let sql = format!(
                "WITH page AS MATERIALIZED (
                   SELECT source,original_id,clip_id FROM import_map
                   WHERE source=(SELECT id FROM import_sources WHERE name=?)
                     AND original_id IN ({args})
                 ), objects AS (
                   SELECT p.original_id,f.blob_hash FROM page p LEFT JOIN clip_formats f USING(clip_id)
                   UNION ALL
                   SELECT p.original_id,f.blob_hash FROM page p JOIN import_fields f USING(source,original_id)
                 )
                 SELECT o.original_id,o.blob_hash,b.compression,b.raw_size,b.pack_id,b.pack_offset,b.stored_size FROM objects o
                 LEFT JOIN blobs b ON b.hash=o.blob_hash"
            );
            let mut stmt = self.db.prepare_cached(&sql)?;
            let mut rows = stmt.query(params_from_iter(
                std::iter::once(&self.source as &dyn rusqlite::ToSql).chain(
                    chunk
                        .iter()
                        .chain(std::iter::repeat_n(&chunk[0], bucket - chunk.len()))
                        .map(|id| id as &dyn rusqlite::ToSql),
                ),
            ))?;
            while let Some(row) = rows.next()? {
                let id = row.get(0)?;
                existing.insert(id);
                if let Some(hash) = row.get::<_, Option<String>>(1)? {
                    let hash = blob::parse_hash(&hash)?;
                    if seen_ok.contains(&hash) {
                        continue;
                    }
                    if seen_bad.contains(&hash) {
                        missing.insert(id);
                        continue;
                    }
                    if blob::Metadata::from_row(row, 2)?
                        .open(&self.blobs, &hash)
                        .is_err()
                    {
                        seen_bad.insert(hash);
                        missing.insert(id);
                    } else {
                        seen_ok.insert(hash);
                    }
                }
            }
        }
        existing.retain(|id| !missing.contains(id));
        Ok((existing, missing))
    }
}

impl ImportBatch<'_> {
    /// A parallel writer may have imported or edited this record. Never
    /// change its fields or mappings. Restore only content named by the
    /// current references and matching the source byte-for-byte.
    pub(super) fn repair(
        &self,
        id: i64,
        formats: impl Iterator<Item = StagedFormat>,
    ) -> Result<()> {
        let mut stmt = self.tx.prepare_cached(
            "SELECT DISTINCT b.hash,b.compression,b.raw_size,b.pack_id,b.pack_offset,b.stored_size FROM (
               SELECT f.blob_hash FROM import_map m JOIN clip_formats f USING(clip_id)
               WHERE m.source=?1 AND m.original_id=?2
               UNION ALL SELECT blob_hash FROM import_fields WHERE source=?1 AND original_id=?2
            ) o JOIN blobs b ON b.hash=o.blob_hash",
        )?;
        let mut rows = stmt.query(params![self.source, id])?;
        let mut files = Vec::new();
        while let Some(r) = rows.next()? {
            let hash = blob::parse_hash(&r.get::<_, String>(0)?)?;
            let metadata = blob::Metadata::from_row(r, 1)?;
            if metadata.open(&self.root, &hash).is_err() {
                files.push((hash, metadata.raw));
            }
        }
        drop(rows);
        let mut formats: Vec<_> = formats.collect();
        for (hash, raw) in files {
            let pos = formats
                .iter()
                .position(|f| f.hash == hash && f.raw_size == raw)
                .ok_or(StoreError::InvalidBlob)?;
            formats.swap_remove(pos).publish(
                &self.tx,
                &self.root,
                jiff::Timestamp::now().as_millisecond(),
                &mut ImportBytes::default(),
                &mut self.packs.borrow_mut(),
            )?;
            self.packs.borrow_mut().flush()?;
            blob::metadata(&self.tx, &hash)?
                .ok_or(StoreError::InvalidBlob)?
                .verify(&self.root, &hash)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Store, import::SourceRow};
    use clip_core::model::ClipItem;

    #[test]
    fn cleanup_only_reclaims_abandoned_owners() -> Result<()> {
        let profile = tempfile::tempdir()?;
        let store = Store::open(profile.path())?;
        let active = ImportPreparation::open(store.directory(), "a")?;
        let old = ImportPreparation::open(store.directory(), "b")?;
        let stale = old.dir.keep();
        drop(old._owner);
        let other = stale.with_file_name("ditto-unrelated");
        fs::create_dir(&other)?;
        fs::write(other.join("owner"), b"unrelated file")?;
        let _next = ImportPreparation::open(store.directory(), "c")?;
        assert!(!stale.exists());
        assert!(active.dir.path().exists());
        assert!(other.exists());
        Ok(())
    }

    #[test]
    fn full_destination_rolls_back_mappings_and_accepts_the_next_retry() -> Result<()> {
        let profile = tempfile::tempdir()?;
        let mut store = Store::open(profile.path())?;
        let page_count: i64 = store.db.query_row("PRAGMA page_count", [], |r| r.get(0))?;
        store
            .db
            .execute_batch(&format!("PRAGMA max_page_count={page_count}"))?;
        let prep = ImportPreparation::open(store.directory(), "a")?;
        let commit = |store: &mut Store| -> Result<()> {
            let row = SourceRow {
                id: 42,
                parent: None,
                metadata: "a".repeat(1024 * 1024),
                large_fields: vec![],
            };
            let item = prep.clip(ClipItem::text("retry"), vec![])?;
            let batch = store.import_batch("a")?;
            batch.commit_clip(row, item)?;
            batch.commit()
        };
        assert!(
            matches!(commit(&mut store),Err(StoreError::Database(e)) if e.sqlite_error_code()==Some(rusqlite::ErrorCode::DiskFull))
        );
        assert_eq!(store.reader()?.stats()?.clips, 0);
        assert!(!store.import_batch("a")?.contains(42)?);
        store.db.execute_batch("PRAGMA max_page_count=100000")?;
        commit(&mut store)?;
        assert!(store.import_batch("a")?.contains(42)?);
        assert_eq!(store.reader()?.stats()?.clips, 1);
        Ok(())
    }

    #[test]
    fn deferred_fts_is_atomic_and_legacy_inserts_still_index_each_row() -> Result<()> {
        let profile = tempfile::tempdir()?;
        let mut store = Store::open(profile.path())?;
        let observer = Connection::open(profile.path().join("history.db"))?;
        let matches = |term: &str| -> rusqlite::Result<i64> {
            observer.query_row(
                "SELECT count(*) FROM clips_fts WHERE clips_fts MATCH ?",
                [term],
                |r| r.get(0),
            )
        };
        let row = |id| SourceRow {
            id,
            parent: None,
            metadata: "{}".to_owned(),
            large_fields: Vec::new(),
        };
        // Roll back the first attempted upgrade together with the failed batch.
        assert!(
            store
                .insert_batch(&[ClipItem::text("abandoned"), ClipItem::default()])
                .is_err()
        );
        assert_eq!(matches("abandoned")?, 0);
        assert!(
            !observer
                .prepare("SELECT 1 FROM sqlite_schema WHERE name='fts_batch'")?
                .exists([])?
        );
        // A legacy rebuild may have restored clips_ai while keeping the marker table.
        observer.execute_batch("CREATE TABLE fts_batch(id INTEGER PRIMARY KEY CHECK(id=1))")?;
        store.insert_batch(&[ClipItem::text("previous")])?;
        let batch = store.import_batch("mixed")?;
        batch.item(row(91), ClipItem::text("abandoned"))?;
        drop(batch);
        assert_eq!(matches("abandoned")?, 0);
        assert!(!observer.prepare("SELECT 1 FROM fts_batch")?.exists([])?);

        observer.execute_batch("BEGIN")?;
        assert_eq!(matches("previous")?, 1);
        let batch = store.import_batch("mixed")?;
        for id in [91, 23, 8, 25] {
            assert!(!batch.contains(id)?);
            let mut item = ClipItem::text("committed");
            item.ocr_text = "transcribed".into();
            item.note = "annotation".into();
            item.quick_paste_key = Some("shortcut".into());
            item.file_paths = vec!["example.png".into()];
            item.source_app = Some("application".into());
            batch.item(row(id), item)?;
            assert!(batch.contains(id)?);
        }
        assert_eq!(matches("committed")?, 0);
        batch.commit()?;
        assert_eq!(matches("committed")?, 0);
        observer.execute_batch("COMMIT")?;
        for term in [
            "committed",
            "transcribed",
            "annotation",
            "shortcut",
            "example",
            "application",
        ] {
            assert_eq!(matches(term)?, 4, "{term}");
        }
        let batch = store.import_batch("mixed")?;
        for id in [91, 23, 8, 25] {
            assert!(batch.contains(id)?);
        }
        assert!(!batch.contains(17)?);
        batch.commit()?;
        // A previous client rotates the short-index token without setting the FTS marker.
        observer.execute_batch(
            "BEGIN IMMEDIATE;
             DELETE FROM short_terms WHERE id=1;
             INSERT INTO clips(content_hash, primary_kind, preview_text, created_at_ms, last_used_at_ms)
             VALUES ('legacy', 'text', 'legacywriter', 1, 1);
             INSERT INTO short_terms VALUES(1, randomblob(32));
             COMMIT;",
        )?;
        assert_eq!(matches("legacywriter")?, 1);
        observer.execute(
            "INSERT INTO clips_fts(clips_fts,rank) VALUES('integrity-check',1)",
            [],
        )?;
        Ok(())
    }

    #[test]
    fn custom_fts_insert_trigger_is_not_replaced() -> Result<()> {
        let profile = tempfile::tempdir()?;
        let mut store = Store::open(profile.path())?;
        store.db.execute_batch(
            "CREATE TABLE audit(id INTEGER PRIMARY KEY);
             DROP TRIGGER clips_ai;
             CREATE TRIGGER clips_ai AFTER INSERT ON clips BEGIN
                 INSERT INTO audit VALUES(new.id);
                 INSERT INTO clips_fts(rowid, search_body) VALUES(new.id, new.search_body);
             END;",
        )?;
        store.insert_batch(&[ClipItem::text("customized")])?;
        assert!(store.db.prepare("SELECT 1 FROM audit")?.exists([])?);
        assert!(
            !store
                .db
                .prepare("SELECT 1 FROM sqlite_schema WHERE name='fts_batch'")?
                .exists([])?
        );
        store.db.execute(
            "INSERT INTO clips_fts(clips_fts,rank) VALUES('integrity-check',1)",
            [],
        )?;
        Ok(())
    }

    #[test]
    fn second_writer_preserves_committed_mapping() -> Result<()> {
        let profile = tempfile::tempdir()?;
        let mut store = Store::open(profile.path())?;
        let prep = ImportPreparation::open(store.directory(), "a")?;
        let pending = prep.clip(ClipItem::text("late"), vec![])?;
        let row = || SourceRow {
            id: 42,
            parent: None,
            metadata: "{}".to_owned(),
            large_fields: Vec::new(),
        };
        let batch = store.import_batch("a")?;
        batch.item(row(), ClipItem::text("first"))?;
        batch.commit()?;
        let batch = store.import_batch("a")?;
        assert!(batch.commit_clip(row(), pending)?.is_none());
        batch.commit()?;
        assert_eq!(store.reader()?.stats()?.clips, 1);
        assert_eq!(store.load(1)?.preview_text, "first");
        Ok(())
    }
}
