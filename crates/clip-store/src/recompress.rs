//! Re-encode on a shared snapshot, followed by a short, conditional
//! publication. Readers and writers keep using the original pack until commit.
use crate::{Result, Store, StoreError, blob, dib, pack};
use blake3::Hash;
use rusqlite::{Connection, TransactionBehavior, params};
use std::{
    fs,
    io::{self, BufWriter, Read, Seek, Write},
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};
use tempfile::NamedTempFile;

#[derive(Clone, Copy, Debug, Default)]
pub struct RecompressProgress {
    pub total: u64,
    pub scanned: u64,
    pub improved: u64,
    /// Encoded payload savings, excluding record headers and dead space.
    pub saved_bytes: u64,
    /// Net decrease in pack and loose file lengths, including reclaimed gaps.
    pub reclaimed_bytes: u64,
    /// Objects to retry, or one work item for a compaction-only pack.
    pub deferred: u64,
    pub cancelled: bool,
}

impl Store {
    /// Revisit active CAS objects without changing their hashes or replay bytes.
    /// A cancelled run keeps finished packs and discards the current staging file.
    pub fn recompress(
        &mut self,
        cancel: &AtomicBool,
        mut progress: impl FnMut(RecompressProgress),
    ) -> Result<RecompressProgress> {
        progress(RecompressProgress::default());
        self.db.execute_batch("PRAGMA synchronous=FULL")?;
        let result = run(&mut self.db, &self.dir.join("blobs"), cancel, &mut progress);
        let restored = self.db.execute_batch("PRAGMA synchronous=NORMAL");
        let report = result?;
        restored?;
        progress(report);
        Ok(report)
    }
}

const LEVEL: i32 = 10;

struct Object {
    hash: Hash,
    before: blob::Metadata,
}

impl Object {
    fn open(&self, root: &Path, scan: &mut pack::Scan) -> Result<Box<dyn Read>> {
        let meta = &self.before;
        match meta.location {
            Some(loc) => Ok(Box::new(scan.open(
                root,
                loc,
                &self.hash,
                &meta.codec,
                meta.raw,
            )?)),
            None => meta.open(root, &self.hash),
        }
    }
}

struct Change {
    object: Object,
    offset: u64,
    codec: String,
    stored: u64,
}

fn run(
    db: &mut Connection,
    root: &Path,
    cancel: &AtomicBool,
    progress: &mut impl FnMut(RecompressProgress),
) -> Result<RecompressProgress> {
    if cancel.load(Ordering::Relaxed) {
        return Ok(RecompressProgress {
            cancelled: true,
            ..Default::default()
        });
    }
    let packs = db
        .prepare("SELECT pack_id,count(*) FILTER (WHERE ref_count>0) FROM blobs GROUP BY pack_id")?
        .query_map([], |r| {
            Ok((r.get::<_, Option<i64>>(0)?, r.get::<_, i64>(1)? as u64))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut report = RecompressProgress {
        total: packs.iter().map(|(_, n)| n).sum(),
        ..Default::default()
    };
    progress(report);
    let mut encoders = Encoders {
        standard: zstd::bulk::Compressor::new(LEVEL)?,
        dense: zstd::bulk::Compressor::new(16)?,
    };
    'packs: for (id, mut remaining) in packs {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        if let Some(id) = id
            && remaining == 0
        {
            if let Some(bytes) = retire_empty(db, root, id, cancel)? {
                report.reclaimed_bytes += bytes;
            } else if !cancel.load(Ordering::Relaxed) {
                report.deferred += 1;
            }
            continue;
        }
        let mut cursor = String::new();
        while remaining > 0 {
            if cancel.load(Ordering::Relaxed) {
                break 'packs;
            }
            let lease = blob::snapshot(root)?;
            let batch = objects(db, id, &cursor, remaining)?;
            let count = batch.len() as u64;
            if count == 0 || (id.is_some() && count != remaining) {
                report.deferred += remaining;
                break;
            }
            if let Some(last) = batch.last() {
                cursor = last.hash.to_hex().to_string();
            }
            remaining -= count;
            let mut staged = NamedTempFile::new_in(root)?;
            let mut out = BufWriter::with_capacity(64 * 1024, staged.as_file_mut());
            let mut scan = pack::Scan::default();
            let mut changes = Vec::with_capacity(batch.len());
            let mut offset = 0;
            let mut saved = 0;
            let mut unchanged = Vec::new();
            for object in batch {
                if cancel.load(Ordering::Relaxed) {
                    break 'packs;
                }
                let result = stage(root, &mut scan, &object, &mut encoders, &mut out, cancel);
                if cancel.load(Ordering::Relaxed) {
                    break 'packs;
                }
                if let Some((codec, stored)) = result? {
                    saved += object.before.stored - stored;
                    changes.push(Change {
                        object,
                        offset,
                        codec,
                        stored,
                    });
                    offset += pack::HEADER + stored;
                } else if id.is_some() {
                    unchanged.push(object);
                }
                report.scanned += 1;
                progress(report);
            }
            if cancel.load(Ordering::Relaxed) {
                break 'packs;
            }
            if changes.is_empty() {
                let Some(id) = id else { continue };
                let live: u64 = unchanged
                    .iter()
                    .map(|o| pack::HEADER + o.before.stored)
                    .sum();
                if fs::symlink_metadata(pack::path(root, id as u64))?.len() <= live {
                    continue;
                }
            }
            let improved = changes.len() as u64;
            // Copy unchanged neighbours only after finding a smaller encoding or a gap.
            for object in unchanged {
                if cancel.load(Ordering::Relaxed) {
                    break 'packs;
                }
                let old = &object.before;
                let stored = old.stored;
                let codec = old.codec.clone();
                out.write_all(
                    &pack::Record {
                        hash: &object.hash,
                        codec: &codec,
                        raw: old.raw,
                        stored,
                    }
                    .header()?,
                )?;
                let copied = io::copy(&mut object.open(root, &mut scan)?, &mut out)?;
                if copied != stored {
                    return Err(StoreError::InvalidBlob);
                }
                changes.push(Change {
                    object,
                    offset,
                    codec,
                    stored,
                });
                offset += pack::HEADER + stored;
            }
            drop(scan);
            out.flush()?;
            drop(out);
            staged.as_file().sync_all()?;
            drop(lease);
            if cancel.load(Ordering::Relaxed) {
                break 'packs;
            }
            if let Some(reclaimed) = publish(db, root, id, staged, &changes, cancel)? {
                report.improved += improved;
                report.saved_bytes += saved;
                report.reclaimed_bytes += reclaimed;
            } else if !cancel.load(Ordering::Relaxed) {
                report.deferred += improved.max(1);
            }
            progress(report);
        }
    }
    report.cancelled = cancel.load(Ordering::Relaxed);
    Ok(report)
}

// A concurrent capture can revive a zero-reference object or append to its pack.
// Check again with the writer held, before retiring the file under the GC lease.
fn retire_empty(
    db: &mut Connection,
    root: &Path,
    id: i64,
    cancel: &AtomicBool,
) -> Result<Option<u64>> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if tx.execute(
        "DELETE FROM blobs WHERE pack_id=?1 AND ref_count=0
         AND NOT EXISTS (SELECT 1 FROM blobs WHERE pack_id=?1 AND ref_count<>0)",
        [id],
    )? == 0
    {
        return Ok(None);
    }
    let Some(_lease) = blob::try_collect(root)? else {
        return Ok(None);
    };
    if cancel.load(Ordering::Relaxed) {
        return Ok(None);
    }
    let file = pack::path(root, id as u64);
    let len = match fs::symlink_metadata(&file) {
        Ok(meta) if meta.is_file() => meta.len(),
        Ok(_) => return Err(StoreError::InvalidBlob),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            tx.commit()?;
            return Ok(Some(0));
        }
        Err(e) => return Err(e.into()),
    };
    tx.commit()?;
    pack::evict(&file);
    fs::remove_file(file)?;
    Ok(Some(len))
}

fn objects(db: &Connection, id: Option<i64>, cursor: &str, remaining: u64) -> Result<Vec<Object>> {
    let mut stmt = db.prepare_cached(if id.is_some() {
        "SELECT hash,compression,raw_size,pack_id,pack_offset,stored_size
         FROM blobs WHERE pack_id=?1 AND ref_count>0 ORDER BY pack_offset LIMIT ?2"
    } else {
        "SELECT hash,compression,raw_size,pack_id,pack_offset,stored_size
         FROM blobs WHERE pack_id IS NULL AND ref_count>0 AND hash>?1 ORDER BY hash LIMIT ?2"
    })?;
    let mut rows = match id {
        Some(id) => stmt.query(params![id, (remaining as i64).saturating_add(1)])?,
        None => stmt.query(params![cursor, remaining.min(128) as i64])?,
    };
    let mut objects = Vec::new();
    let mut size = 0u64;
    while let Some(row) = rows.next()? {
        let before = blob::Metadata::from_row(row, 1)?;
        size = size
            .saturating_add(before.stored)
            .saturating_add(pack::HEADER);
        if id.is_none() && size > pack::LIMIT && !objects.is_empty() {
            break;
        }
        objects.push(Object {
            hash: blob::parse_hash(&row.get::<_, String>(0)?)?,
            before,
        });
    }
    Ok(objects)
}

struct Interruptible<'a, W>(&'a mut W, &'a AtomicBool);
impl<W: Write> Write for Interruptible<'_, W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.1.load(Ordering::Relaxed) {
            return Err(io::Error::other("cancelled"));
        }
        self.0.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

struct Encoders {
    standard: zstd::bulk::Compressor<'static>,
    dense: zstd::bulk::Compressor<'static>,
}

fn stage(
    root: &Path,
    scan: &mut pack::Scan,
    object: &Object,
    encoders: &mut Encoders,
    out: &mut impl Write,
    cancel: &AtomicBool,
) -> Result<Option<(String, u64)>> {
    let old = &object.before;
    let hash = &object.hash;
    let mut open = || object.open(root, scan);
    let raw_size = old.raw as u64;
    let (mut codec, mut stored) = (old.codec.as_str(), old.stored);
    let mut candidate: Option<Box<dyn Read>> = None;
    if old.raw <= dib::MAX_DIB_BYTES {
        let mut raw = Vec::with_capacity(old.raw);
        blob::decode_verified(open()?, old, hash, &mut raw)?;
        let mut best = encoders.standard.compress(&raw)?;
        // A 1920×1080 BGRA screenshot takes nearly 8 MiB before compression.
        // Extend the dense pass only for highly repetitive inputs such as UI captures.
        let dense_limit = if best.len() <= raw.len() / 10 {
            12 << 20
        } else {
            4 << 20
        };
        if best.len() >= 1024
            && raw.len() <= dense_limit
            && best.len() < raw.len() - raw.len() / 16
            && old.codec != "webp"
            && !cancel.load(Ordering::Relaxed)
        {
            let dense = encoders.dense.compress(&raw)?;
            if dense.len() < best.len() {
                best = dense;
            }
        }
        let mut algorithm = "zstd";
        if old.codec != "webp"
            && let Some(image) = dib::encode(&raw)
            && image.len() < best.len()
        {
            best = image;
            algorithm = "webp";
        }
        if raw.len() < best.len() {
            best = raw;
            algorithm = "raw";
        }
        if (best.len() as u64) < stored {
            stored = best.len() as u64;
            codec = algorithm;
            blob::verify_reader(best.as_slice(), codec, old.raw, hash, stored)?;
            candidate = Some(Box::new(io::Cursor::new(best)));
        }
    } else {
        let mut file = tempfile::tempfile_in(root)?;
        let mut stream = zstd::stream::write::Encoder::new(&mut file, LEVEL)?;
        blob::decode_verified(open()?, old, hash, &mut Interruptible(&mut stream, cancel))?;
        stream.finish()?;
        let len = file.stream_position()?;
        if len < stored && len < raw_size {
            file.rewind()?;
            stored = len;
            codec = "zstd";
            blob::verify_reader(&mut file, codec, old.raw, hash, stored)?;
            file.rewind()?;
            candidate = Some(Box::new(file));
        } else if raw_size < stored {
            stored = raw_size;
            codec = "raw";
        }
    }
    // Loose objects gain a header when packed. Keep them loose unless the whole
    // record is strictly smaller than the original file.
    if stored == old.stored
        || (old.location.is_none() && stored.saturating_add(pack::HEADER) >= old.stored)
    {
        return Ok(None);
    }
    let header = pack::Record {
        hash,
        codec,
        raw: old.raw,
        stored,
    }
    .header()?;
    out.write_all(&header)?;
    let mut writer = Interruptible(out, cancel);
    let copied = if let Some(mut bytes) = candidate {
        io::copy(&mut bytes, &mut writer)?
    } else {
        blob::decode_verified(open()?, old, hash, &mut writer)?
    };
    if copied != stored {
        return Err(StoreError::InvalidBlob);
    }
    Ok(Some((codec.to_owned(), stored)))
}

fn publish(
    db: &mut Connection,
    root: &Path,
    source: Option<i64>,
    staged: NamedTempFile,
    changes: &[Change],
    cancel: &AtomicBool,
) -> Result<Option<u64>> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if let Some(id) = source {
        let count: i64 = tx.query_row(
            "SELECT count(*) FROM blobs WHERE pack_id=? AND ref_count>0",
            [id],
            |r| r.get(0),
        )?;
        if count != changes.len() as i64 {
            return Ok(None);
        }
    }
    let mut next: i64 = tx.query_row(
        "SELECT coalesce(max(pack_id),0) FROM blobs WHERE pack_id IS NOT NULL",
        [],
        |r| r.get(0),
    )?;
    let destination = loop {
        next = next.checked_add(1).ok_or(StoreError::InvalidBlob)?;
        let path = pack::path(root, next as u64);
        if !path.try_exists()? {
            break path;
        }
    };
    let mut update = tx.prepare_cached(
        "UPDATE blobs SET compression=?,stored_size=?,pack_id=?,pack_offset=?
         WHERE hash=? AND compression=? AND raw_size=? AND stored_size=?
           AND pack_id IS ? AND pack_offset IS ? AND ref_count>0",
    )?;
    for change in changes {
        let old = &change.object.before;
        if cancel.load(Ordering::Relaxed)
            || update.execute(params![
                change.codec,
                change.stored as i64,
                next,
                change.offset as i64,
                change.object.hash.to_hex().as_str(),
                old.codec,
                old.raw as i64,
                old.stored as i64,
                source,
                old.location.map(|loc| loc.offset as i64)
            ])? != 1
        {
            return Ok(None);
        }
    }
    drop(update);
    if let Some(id) = source {
        tx.execute("DELETE FROM blobs WHERE pack_id=? AND ref_count=0", [id])?;
        // Corrupt reference counts can hide rows from both the live scan and deletion.
        if tx
            .prepare_cached("SELECT 1 FROM blobs WHERE pack_id=?")?
            .exists([id])?
        {
            return Err(StoreError::InvalidBlob);
        }
    }
    // Readers remain free to paste throughout metadata revalidation. Only
    // publishing the durable map and retiring its predecessor are exclusive.
    // Use the same lock order as GC. Never wait for an active backup or paste.
    let Some(_lease) = blob::try_collect(root)? else {
        return Ok(None);
    };
    if cancel.load(Ordering::Relaxed) {
        return Ok(None);
    }
    // An in-flight append may have rolled back since the initial size check.
    let before = match source {
        Some(id) => fs::symlink_metadata(pack::path(root, id as u64))?.len(),
        None => changes.iter().map(|c| c.object.before.stored).sum(),
    };
    let after = staged.as_file().metadata()?.len();
    if after >= before {
        return Ok(None);
    }
    staged.persist_noclobber(destination).map_err(|e| e.error)?;
    #[cfg(unix)]
    fs::File::open(root)?.sync_all()?;
    tx.commit()?;
    // A crash before retirement can only leave an orphan, swept by normal GC.
    if let Some(id) = source {
        let path = pack::path(root, id as u64);
        pack::evict(&path);
        fs::remove_file(path)?;
    } else {
        for change in changes {
            fs::remove_file(blob::path(
                root,
                &change.object.hash,
                &change.object.before.codec,
            ))?;
        }
    }
    Ok(Some(before - after))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{cas_text, loose_fixture};
    use clip_core::model::{ClipFormat, ClipItem, FormatKind};

    // Simulate a precompressed format whose 64 KiB fast-path probe misses
    // compressible trailing metadata. This is already raw, not an expanded pack.
    fn sample(length: usize) -> ClipItem {
        let mut data = vec![0; length];
        blake3::Hasher::new()
            .finalize_xof()
            .fill(&mut data[..65536]);
        ClipItem {
            primary_kind: FormatKind::Image,
            formats: vec![ClipFormat {
                name: "PNG".into(),
                win_format_id: None,
                priority: 0,
                data,
            }],
            ..Default::default()
        }
    }

    #[test]
    fn recompress_preserves_shared_hashes_and_never_grows_a_pack_or_loose_file() -> Result<()> {
        for loose in [false, true] {
            let dir = tempfile::tempdir()?;
            let mut store = Store::open(dir.path())?;
            let items = [cas_text("A"), sample(256 * 1024), sample(256 * 1024)];
            let ids = store.insert_batch(&items)?;
            if loose {
                loose_fixture(&store)?;
            }
            let before = store.reader()?.stats()?.stored_bytes;
            let stop = AtomicBool::new(false);
            let report = store.recompress(&stop, |_| {})?;
            let after = store.reader()?.stats()?.stored_bytes;
            assert_eq!(
                (
                    report.total,
                    report.scanned,
                    report.improved,
                    report.deferred
                ),
                (2, 2, 1, 0)
            );
            assert!(report.saved_bytes > 180_000);
            assert_eq!(report.saved_bytes, (before - after) as u64);
            assert_eq!(
                report.reclaimed_bytes,
                report.saved_bytes - if loose { pack::HEADER } else { 0 }
            );
            assert_eq!(store.recompress(&stop, |_| {})?.improved, 0);
            store.gc()?;
            let store = Store::open(dir.path())?;
            for (id, item) in ids.into_iter().zip(items) {
                assert!(store.formats(id)? == item.formats);
            }
        }
        Ok(())
    }

    #[test]
    fn recompress_recovers_gaps_and_torn_tail_without_reencoding_live_bytes() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().join("blobs");
        let mut store = Store::open(dir.path())?;
        let ids = store.insert_batch(&["abc", "def", "ghi", "jkl"].map(cas_text))?;
        let file = pack::path(&root, 1);
        store.delete(ids[1])?;
        store.gc()?; // Regular GC leaves a pack with 75% live data in place.
        fs::File::options()
            .append(true)
            .open(&file)?
            .write_all(b"tail")?;
        let before = fs::metadata(&file)?.len();
        let stop = AtomicBool::new(false);
        let lease = blob::snapshot(&root)?;
        let paused = store.recompress(&stop, |_| {})?;
        assert_eq!((paused.deferred, paused.reclaimed_bytes), (1, 0));
        drop(lease);
        let report = store.recompress(&stop, |_| {})?;
        assert_eq!((report.improved, report.saved_bytes), (0, 0));
        let new = pack::path(&root, 2);
        assert!(!file.exists());
        assert_eq!(report.reclaimed_bytes, before - fs::metadata(&new)?.len());
        assert_eq!(report.reclaimed_bytes, (before - 4) / 4 + 4);
        assert_eq!(store.recompress(&stop, |_| {})?.reclaimed_bytes, 0);
        assert!(new.exists());
        for (id, expected) in [(ids[0], "abc"), (ids[2], "ghi"), (ids[3], "jkl")] {
            assert!(store.formats(id)? == cas_text(expected).formats);
        }
        Ok(())
    }

    #[test]
    fn recompress_never_retires_a_pack_with_inconsistent_reference_counts() -> Result<()> {
        for count in [-1, 0] {
            let dir = tempfile::tempdir()?;
            let mut store = Store::open(dir.path())?;
            let items = [cas_text("live"), cas_text("also live")];
            let ids = store.insert_batch(&items)?;
            let root = dir.path().join("blobs");
            let file = pack::path(&root, 1);
            let original = fs::read(&file)?;
            store.db.execute(
                "UPDATE blobs SET ref_count=? WHERE hash=(SELECT blob_hash FROM clip_formats WHERE clip_id=?)",
                params![count, ids[1]],
            )?;
            let error = store.recompress(&false.into(), |_| {}).unwrap_err();
            if count < 0 {
                assert!(matches!(error, StoreError::InvalidBlob));
            } else {
                assert!(matches!(error, StoreError::Database(_)));
            }
            assert_eq!(pack::files(&root)?, vec![1]);
            assert_eq!(fs::read(&file)?, original);
            for (id, item) in ids.into_iter().zip(items) {
                assert!(store.formats(id)? == item.formats);
            }
        }
        Ok(())
    }

    #[test]
    fn recompress_rechecks_dead_pack_revival_and_defers_for_readers() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().join("blobs");
        let file = pack::path(&root, 1);
        let mut store = Store::open(dir.path())?;
        let item = cas_text("abc");
        let id = store.insert_batch(std::slice::from_ref(&item))?[0];
        let size = fs::metadata(&file)?.len();
        store.delete(id)?;
        let stop = AtomicBool::new(false);
        let lease = blob::snapshot(&root)?;
        let paused = store.recompress(&stop, |_| {})?;
        assert_eq!((paused.deferred, paused.reclaimed_bytes), (1, 0));
        drop(lease);
        let revived = store.insert_batch(std::slice::from_ref(&item))?[0];
        assert!(retire_empty(&mut store.db, &root, 1, &stop)?.is_none());
        assert!(store.formats(revived)? == item.formats);
        store.delete(revived)?;
        let report = store.recompress(&stop, |_| {})?;
        assert_eq!((report.saved_bytes, report.reclaimed_bytes), (0, size));
        assert!(!file.exists());
        assert_eq!(store.recompress(&stop, |_| {})?.reclaimed_bytes, 0);
        Ok(())
    }

    #[test]
    fn only_missing_unreferenced_packs_can_be_forgotten() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut store = Store::open(dir.path())?;
        let id = store.insert_batch(&[cas_text("abc")])?[0];
        let file = pack::path(&dir.path().join("blobs"), 1);
        fs::remove_file(&file)?;
        let stop = AtomicBool::new(false);
        assert!(store.recompress(&stop, |_| {}).is_err());
        store.delete(id)?;
        let report = store.recompress(&stop, |_| {})?;
        assert_eq!((report.reclaimed_bytes, report.deferred), (0, 0));
        assert!(!store.db.prepare("SELECT 1 FROM blobs")?.exists([])?);
        Ok(())
    }

    #[test]
    fn dense_pass_reaches_full_size_ui_bitmaps() -> Result<()> {
        // Repeated stripes with different small glyphs in each row of a 5 MiB DIB.
        let (width, height) = (1280u32, 1024u32);
        let mut data = vec![0; 40];
        data[..4].copy_from_slice(&40u32.to_le_bytes());
        data[4..8].copy_from_slice(&width.to_le_bytes());
        data[8..12].copy_from_slice(&height.to_le_bytes());
        data[12] = 1;
        data[14] = 32;
        let mut rng = blake3::Hasher::new().finalize_xof();
        let mut glyphs = [0; 320];
        for y in 0..height {
            if y % 20 == 0 {
                rng.fill(&mut glyphs);
            }
            for glyph in glyphs {
                let shade = if y % 20 < 12 && glyph & 1 != 0 {
                    23
                } else {
                    250
                };
                for _ in 0..4 {
                    data.extend_from_slice(&[shade, shade, shade, 255]);
                }
            }
        }
        let dense = zstd::bulk::Compressor::new(16)?.compress(&data)?;
        let dir = tempfile::tempdir()?;
        let mut store = Store::open(dir.path())?;
        let item = ClipItem {
            primary_kind: FormatKind::Image,
            formats: vec![ClipFormat {
                name: "CF_DIB".into(),
                win_format_id: Some(8),
                priority: 0,
                data,
            }],
            ..Default::default()
        };
        let id = store.insert_batch(std::slice::from_ref(&item))?[0];
        store.recompress(&false.into(), |_| {})?;
        assert!(store.reader()?.stats()?.stored_bytes <= dense.len() as i64);
        assert!(store.formats(id)? == item.formats);
        Ok(())
    }

    #[test]
    fn dense_table_competes_with_standard_zstd_and_round_trips() -> Result<()> {
        let mut bytes = vec![0; 32_000];
        blake3::Hasher::new().finalize_xof().fill(&mut bytes);
        let data = bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|r| {
                format!(
                    "<tr><td class=\"c{}\">Project {}</td><td>{}</td></tr>\n",
                    r[0],
                    r[1],
                    u16::from_le_bytes([r[2], r[3]])
                )
            })
            .collect::<String>()
            .into_bytes();
        let standard = zstd::bulk::Compressor::new(LEVEL)?.compress(&data)?;
        let dense = zstd::bulk::Compressor::new(16)?.compress(&data)?;
        assert!(dense.len() < standard.len());
        let dir = tempfile::tempdir()?;
        let mut store = Store::open(dir.path())?;
        let item = ClipItem {
            primary_kind: FormatKind::Html,
            formats: vec![ClipFormat {
                name: "HTML Format".into(),
                win_format_id: None,
                priority: 1,
                data,
            }],
            ..Default::default()
        };
        let id = store.insert_batch(std::slice::from_ref(&item))?[0];
        let report = store.recompress(&false.into(), |_| {})?;
        assert_eq!(report.improved, 1);
        assert_eq!(store.reader()?.stats()?.stored_bytes, dense.len() as i64);
        assert!(store.formats(id)? == item.formats);
        assert_eq!(store.recompress(&false.into(), |_| {})?.reclaimed_bytes, 0);
        Ok(())
    }

    #[test]
    fn recompress_improves_an_existing_zstd_frame_without_changing_replay() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut store = Store::open(dir.path())?;
        let text = (0..10_000)
            .map(|n| {
                format!(
                    "record {} with field {:05} and nested row {}\n",
                    n % 719,
                    n * 17 % 937,
                    n % 83
                )
            })
            .collect::<String>();
        let item = cas_text(&text);
        let id = store.insert_batch(std::slice::from_ref(&item))?[0];
        let hash = blake3::hash(&item.formats[0].data);
        let before = blob::metadata(&store.db, &hash)?.unwrap();
        assert_eq!(before.codec, "zstd");
        assert!(before.stored < before.raw as u64);
        let report = store.recompress(&AtomicBool::new(false), |_| {})?;
        let after = blob::metadata(&store.db, &hash)?.unwrap();
        assert!(after.stored < before.stored);
        assert_eq!(report.saved_bytes, before.stored - after.stored);
        assert!(store.formats(id)? == item.formats);
        Ok(())
    }

    #[test]
    fn recompress_publish_failure_keeps_the_old_map_and_skips_orphan_names() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut store = Store::open(dir.path())?;
        let item = sample(200_000);
        let id = store.insert_batch(std::slice::from_ref(&item))?[0];
        let root = dir.path().join("blobs");
        let collision = pack::path(&root, 2);
        fs::write(&collision, b"other pack")?;
        store.db.execute_batch("CREATE TEMP TRIGGER fail_mapping BEFORE UPDATE OF pack_id ON blobs BEGIN SELECT RAISE(ABORT,'synthetic failure'); END;")?;
        let stop = AtomicBool::new(false);
        assert!(store.recompress(&stop, |_| {}).is_err());
        assert_eq!(pack::files(&root)?.len(), 2);
        assert!(store.formats(id)? == item.formats);
        store.db.execute_batch("DROP TRIGGER fail_mapping")?;
        assert_eq!(store.recompress(&stop, |_| {})?.improved, 1);
        assert!(store.formats(id)? == item.formats);
        assert_eq!(fs::read(&collision)?, b"other pack");
        Ok(())
    }

    #[test]
    fn recompress_streams_large_objects() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut store = Store::open(dir.path())?;
        let item = sample(dib::MAX_DIB_BYTES + 1);
        let id = store.insert_batch(std::slice::from_ref(&item))?[0];
        let report = store.recompress(&AtomicBool::new(false), |_| {})?;
        assert!(report.saved_bytes > 24 << 20);
        assert!(store.formats(id)? == item.formats);
        Ok(())
    }

    #[test]
    fn recompress_defers_changed_pack_while_capture_paste_and_gc_run() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut store = Store::open(dir.path())?;
        let item = sample(200_000);
        let id = store.insert_batch(std::slice::from_ref(&item))?[0];
        let path = dir.path().to_owned();
        let (start, go) = std::sync::mpsc::channel();
        let (done, updated) = std::sync::mpsc::channel();
        let writer = std::thread::spawn(move || -> Result<i64> {
            let mut other = Store::open(path)?;
            go.recv().unwrap();
            assert!(other.formats(id)? == item.formats);
            let concurrent = other.insert_batch(&[cas_text("in-flight capture")])?[0];
            assert_eq!(other.gc()?, 0);
            done.send(()).unwrap();
            Ok(concurrent)
        });
        let mut fired = false;
        let stop = AtomicBool::new(false);
        let report = store.recompress(&stop, |p| {
            if p.scanned == 1 && !fired {
                fired = true;
                start.send(()).unwrap();
                updated
                    .recv_timeout(std::time::Duration::from_secs(5))
                    .unwrap();
            }
        })?;
        let concurrent = writer.join().unwrap()?;
        assert_eq!((report.deferred, report.improved), (1, 0));
        assert_eq!(store.recompress(&stop, |_| {})?.improved, 1);
        assert!(store.formats(id)? == sample(200_000).formats);
        assert!(store.formats(concurrent)? == cas_text("in-flight capture").formats);
        Ok(())
    }

    #[test]
    fn recompress_cancellation_backup_and_corruption_leave_original_intact() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut store = Store::open(dir.path())?;
        let item = sample(200_000);
        let id = store.insert_batch(&[item.clone(), cas_text("tail")])?[0];
        let root = dir.path().join("blobs");
        let original = pack::path(&root, 1);
        let before = fs::read(&original)?;
        let stop = AtomicBool::new(false);
        let report = store.recompress(&stop, |p| {
            if p.scanned == 1 {
                stop.store(true, Ordering::Relaxed);
            }
        })?;
        assert!(report.cancelled);
        assert_eq!((report.scanned, report.improved), (1, 0));
        stop.store(false, Ordering::Relaxed);
        let lease = blob::snapshot(&root)?;
        assert_eq!(store.recompress(&stop, |_| {})?.deferred, 1);
        drop(lease);
        assert!(fs::read(&original)? == before);
        let mut corrupt = before.clone();
        corrupt[pack::HEADER as usize] ^= 1;
        fs::write(&original, &corrupt)?;
        assert!(matches!(
            store.recompress(&stop, |_| {}),
            Err(StoreError::InvalidBlob)
        ));
        assert_eq!(pack::files(&root)?, vec![1]);
        fs::write(&original, &before)?;
        assert!(store.formats(id)? == item.formats);
        Ok(())
    }
}
