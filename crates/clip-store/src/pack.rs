//! Records start at pack_offset. All integer fields are little-endian, and the
//! referenced payload follows the 53-byte header (magic, raw, stored, codec, BLAKE3).
use crate::{Result, StoreError, blob};
use blake3::Hash;
use rusqlite::{Connection, params};
use std::{
    cell::RefCell,
    collections::VecDeque,
    fs::{self, File},
    io::{self, BufWriter, Read, Write},
    path::{Path, PathBuf},
    rc::Rc,
};

#[derive(Debug, Clone, Copy)]
pub(crate) struct Location {
    pub id: u64,
    pub offset: u64,
    pub stored: u64,
}

impl Location {
    /// Columns at base are (pack_id, pack_offset, stored_size). Only a NULL pair is loose.
    pub(crate) fn from_row(row: &rusqlite::Row<'_>, base: usize) -> Result<Option<Self>> {
        match (
            row.get::<_, Option<i64>>(base)?,
            row.get::<_, Option<i64>>(base + 1)?,
        ) {
            (None, None) => Ok(None),
            (Some(id), Some(offset)) if id > 0 && offset >= 0 => Ok(Some(Self {
                id: id as u64,
                offset: offset as u64,
                stored: u64::try_from(row.get::<_, i64>(base + 2)?)
                    .map_err(|_| StoreError::InvalidBlob)?,
            })),
            _ => Err(StoreError::InvalidBlob),
        }
    }
}

pub(crate) const HEADER: u64 = 53;
pub(crate) const LIMIT: u64 = 64 << 20;
const MAGIC: &[u8; 4] = b"DTP2";

pub(crate) fn path(root: &Path, id: u64) -> PathBuf {
    root.join(format!("pack-{id:06}.dtp"))
}

pub(crate) fn pack_id(name: &str) -> Option<u64> {
    let id: u64 = name
        .strip_prefix("pack-")?
        .strip_suffix(".dtp")?
        .parse()
        .ok()?;
    (id > 0 && id <= i64::MAX as u64 && path(Path::new(""), id) == Path::new(name)).then_some(id)
}

// A per-thread MRU avoids a global lock on replay and thumbnail workers. Never reuse
// a stale descriptor after a profile is restored or another process compacts a slab.
type Pool = VecDeque<(PathBuf, Rc<File>)>;
thread_local! { static POOL: RefCell<Pool> = const { RefCell::new(VecDeque::new()) }; }

#[cfg(unix)]
fn same_file(file: &File, _path: &Path, new: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    file.metadata()
        .is_ok_and(|old| (old.dev(), old.ino()) == (new.dev(), new.ino()))
}

#[cfg(not(unix))]
fn same_file(file: &File, path: &Path, _new: &fs::Metadata) -> bool {
    let Ok(cloned) = file.try_clone() else {
        return false;
    };
    let (Ok(old), Ok(new)) = (
        same_file::Handle::from_file(cloned),
        same_file::Handle::from_path(path),
    ) else {
        return false;
    };
    old == new
}

pub(crate) fn evict(path: &Path) {
    POOL.with_borrow_mut(|pool| {
        if let Some(idx) = pool.iter().position(|(p, _)| p == path) {
            pool.remove(idx);
        }
    });
}

fn pooled(path: PathBuf, end: u64) -> Result<Rc<File>> {
    let meta = fs::symlink_metadata(&path)?;
    if !meta.is_file() || meta.len() < end {
        return Err(StoreError::InvalidBlob);
    }
    POOL.with_borrow_mut(|pool| {
        let cached = pool
            .iter()
            .position(|(p, _)| *p == path)
            .and_then(|idx| pool.remove(idx))
            .filter(|(_, f)| same_file(f, &path, &meta));
        let file = match cached {
            Some((_, file)) => file,
            None => Rc::new(File::open(&path)?),
        };
        if pool.len() >= 8 {
            pool.pop_back();
        }
        pool.push_front((path, file.clone()));
        Ok(file)
    })
}

#[derive(Clone)]
pub(crate) struct Segment {
    file: Rc<File>,
    position: u64,
    end: u64,
}

impl Read for Segment {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let len = (self.end - self.position).min(buf.len() as u64) as usize;
        if len == 0 {
            return Ok(0);
        }
        #[cfg(unix)]
        let n = std::os::unix::fs::FileExt::read_at(&*self.file, &mut buf[..len], self.position)?;
        #[cfg(windows)]
        let n =
            std::os::windows::fs::FileExt::seek_read(&*self.file, &mut buf[..len], self.position)?;
        #[cfg(not(any(unix, windows)))]
        let n = {
            use std::io::{Seek, SeekFrom};
            let mut f = &*self.file;
            f.seek(SeekFrom::Start(self.position))?;
            f.read(&mut buf[..len])?
        };
        if n == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        self.position += n as u64;
        Ok(n)
    }
}

/// A snapshot scans records in pack order. Keep its handle local so Windows
/// can rename the staged restore directory immediately after verification.
#[derive(Default)]
pub(crate) struct Scan {
    current: Option<(u64, Rc<File>, u64)>,
}

impl Scan {
    pub(crate) fn open(
        &mut self,
        root: &Path,
        loc: Location,
        hash: &Hash,
        codec: &str,
        raw: usize,
    ) -> Result<Segment> {
        if self.current.as_ref().is_none_or(|(id, _, _)| *id != loc.id) {
            let path = path(root, loc.id);
            let meta = fs::symlink_metadata(&path)?;
            if !meta.is_file() {
                return Err(StoreError::InvalidBlob);
            }
            self.current = Some((loc.id, Rc::new(File::open(path)?), meta.len()));
        }
        let (_, file, len) = self.current.as_ref().ok_or(StoreError::InvalidBlob)?;
        let end = loc.end()?;
        if *len < end {
            return Err(StoreError::InvalidBlob);
        }
        loc.segment(file.clone(), end, hash, codec, raw)
    }
}

impl Location {
    pub(crate) fn open(self, root: &Path, hash: &Hash, codec: &str, raw: usize) -> Result<Segment> {
        let end = self.end()?;
        self.segment(pooled(path(root, self.id), end)?, end, hash, codec, raw)
    }

    fn end(self) -> Result<u64> {
        self.offset
            .checked_add(HEADER)
            .and_then(|n| n.checked_add(self.stored))
            .ok_or(StoreError::InvalidBlob)
    }

    fn segment(
        self,
        file: Rc<File>,
        end: u64,
        hash: &Hash,
        codec: &str,
        raw: usize,
    ) -> Result<Segment> {
        let mut segment = Segment {
            file,
            position: self.offset,
            end,
        };
        let mut bytes = [0; HEADER as usize];
        segment.read_exact(&mut bytes)?;
        let record = Record {
            hash,
            codec,
            raw,
            stored: self.stored,
        };
        if bytes != record.header()? {
            return Err(StoreError::InvalidBlob);
        }
        Ok(segment)
    }
}

struct Output {
    id: u64,
    len: u64,
    file: BufWriter<File>,
}

/// One writer per IMMEDIATE transaction. SQLite serializes appenders across processes.
/// Physical EOF can exceed the last committed record after an interrupted write. Appending
/// at EOF leaves that gap unreachable, while a truncated referenced extent requires a new slab.
#[derive(Default)]
pub(crate) struct Writer {
    active: Option<Output>,
    starts: Vec<(PathBuf, u64)>,
    written: std::collections::HashSet<(Hash, usize)>,
}

impl Writer {
    fn start(&mut self, db: &Connection, root: &Path, size: u64) -> Result<()> {
        let mut stmt = db.prepare_cached(
            "SELECT pack_id,pack_offset,stored_size FROM blobs WHERE pack_id IS NOT NULL
             ORDER BY pack_id DESC,pack_offset DESC LIMIT 1",
        )?;
        let mut next = 1;
        if let Some(row) = stmt.query([])?.next()? {
            let loc = Location::from_row(row, 0)?.ok_or(StoreError::InvalidBlob)?;
            next = loc.id + 1;
            let end = loc.end()?;
            let p = path(root, loc.id);
            if let Ok(meta) = fs::symlink_metadata(&p)
                && meta.is_file()
                && meta.len() >= end
                && meta.len().saturating_add(size) <= LIMIT
            {
                let file =
                    BufWriter::with_capacity(64 * 1024, File::options().append(true).open(&p)?);
                self.starts.push((p, meta.len()));
                self.active = Some(Output {
                    id: loc.id,
                    len: meta.len(),
                    file,
                });
                return Ok(());
            }
        }
        self.create(root, next)
    }

    fn create(&mut self, root: &Path, mut id: u64) -> Result<()> {
        #[cfg(windows)]
        let mut denied = 0u32;
        while id <= i64::MAX as u64 {
            let p = path(root, id);
            match File::create_new(&p) {
                Ok(file) => {
                    self.starts.push((p, 0));
                    self.active = Some(Output {
                        id,
                        len: 0,
                        file: BufWriter::with_capacity(64 * 1024, file),
                    });
                    return Ok(());
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => id += 1,
                // On Windows, a retired pack held open by a pooled reader stays
                // DELETE_PENDING and causes create_new to fail with ACCESS_DENIED.
                #[cfg(windows)]
                Err(e) if e.kind() == io::ErrorKind::PermissionDenied && denied < 64 => {
                    denied += 1;
                    id += 1;
                }
                Err(e) => return Err(e.into()),
            }
        }
        Err(StoreError::InvalidBlob)
    }

    pub(crate) fn has_written(&self, hash: &Hash, raw: usize) -> bool {
        self.written.contains(&(*hash, raw))
    }

    pub(crate) fn append(
        &mut self,
        db: &Connection,
        root: &Path,
        record: Record<'_>,
        write: impl FnOnce(&mut dyn Write) -> io::Result<u64>,
    ) -> Result<Location> {
        let size = HEADER
            .checked_add(record.stored)
            .ok_or(StoreError::InvalidBlob)?;
        if let Some(active) = &mut self.active {
            if active.len != 0 && active.len.saturating_add(size) > LIMIT {
                active.file.flush()?;
                active.file.get_ref().sync_data()?;
                let next_id = active.id + 1;
                self.create(root, next_id)?;
            }
        } else {
            self.start(db, root, size)?;
        }
        let out = self.active.as_mut().ok_or(StoreError::InvalidBlob)?;
        let location = Location {
            id: out.id,
            offset: out.len,
            stored: record.stored,
        };
        out.file.write_all(&record.header()?)?;
        if write(&mut out.file)? != record.stored {
            return Err(StoreError::InvalidBlob);
        }
        out.len += size;
        self.written.insert((*record.hash, record.raw));
        Ok(location)
    }

    pub(crate) fn flush(&mut self) -> Result<()> {
        if let Some(out) = &mut self.active {
            out.file.flush()?;
        }
        Ok(())
    }

    pub(crate) fn sync(&mut self) -> Result<()> {
        if let Some(out) = &mut self.active {
            out.file.flush()?;
            out.file.get_ref().sync_data()?;
        }
        #[cfg(unix)]
        if let Some((p, _)) = self.starts.iter().find(|(_, start)| *start == 0)
            && let Some(parent) = p.parent()
        {
            File::open(parent)?.sync_all()?;
        }
        Ok(())
    }

    /// Only for unpublished, explicitly revoked captures. The transaction still owns
    /// the SQLite writer lock, so no other writer can have appended behind this tail.
    pub(crate) fn revoke(mut self) -> Result<()> {
        self.active = None;
        for (p, start) in self.starts {
            if start == 0 {
                fs::remove_file(p)?;
            } else {
                let f = File::options().write(true).open(p)?;
                f.set_len(start)?;
                f.sync_data()?;
            }
        }
        Ok(())
    }
}

pub(crate) struct Record<'a> {
    pub hash: &'a Hash,
    pub codec: &'a str,
    pub raw: usize,
    pub stored: u64,
}

impl Record<'_> {
    pub(crate) fn header(&self) -> Result<[u8; HEADER as usize]> {
        let mut bytes = [0; HEADER as usize];
        bytes[..4].copy_from_slice(MAGIC);
        bytes[4..12].copy_from_slice(&(self.raw as u64).to_le_bytes());
        bytes[12..20].copy_from_slice(&self.stored.to_le_bytes());
        bytes[20] = match self.codec {
            "raw" if self.raw as u64 == self.stored => 0,
            "zstd" => 1,
            "webp" => 2,
            _ => return Err(StoreError::InvalidBlob),
        };
        bytes[21..].copy_from_slice(self.hash.as_bytes());
        Ok(bytes)
    }
}

pub(crate) fn supported(db: &Connection) -> Result<bool> {
    Ok(db
        .prepare("SELECT 1 FROM pragma_table_info('blobs') WHERE name='pack_id'")?
        .exists([])?)
}

/// Only these extents belong to the SQLite snapshot. Holes can be deleted records,
/// failed transactions or a torn tail. They must never be included in a backup.
#[derive(Default)]
pub(crate) struct Slab {
    pub id: u64,
    pub live: u64,
    pub end: u64,
}

pub(crate) fn slabs(db: &Connection) -> Result<Vec<Slab>> {
    if !supported(db)? {
        return Ok(Vec::new());
    }
    let mut result: Vec<Slab> = Vec::new();
    let mut stmt=db.prepare("SELECT pack_id,pack_offset,stored_size FROM blobs WHERE pack_id IS NOT NULL ORDER BY pack_id,pack_offset")?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let loc = Location::from_row(row, 0)?.ok_or(StoreError::InvalidBlob)?;
        if result.last().is_none_or(|p| p.id != loc.id) {
            result.push(Slab {
                id: loc.id,
                ..Slab::default()
            });
        }
        let slab = result.last_mut().ok_or(StoreError::InvalidBlob)?;
        if loc.offset < slab.end {
            return Err(StoreError::InvalidBlob);
        }
        slab.end = loc.end()?;
        slab.live += slab.end - loc.offset;
        if slab.end > LIMIT && loc.offset != 0 {
            return Err(StoreError::InvalidBlob);
        }
    }
    Ok(result)
}

impl Slab {
    /// Copy into a fresh file, publish the offset map atomically in the caller's transaction.
    /// The original must survive until commit. A crash can only orphan complete new files.
    pub(crate) fn rewrite(
        &self,
        db: &Connection,
        root: &Path,
        destination: &Path,
        next: u64,
        verify: bool,
    ) -> Result<u64> {
        let mut writer = Writer::default();
        writer.create(destination, next)?;
        let id = writer.active.as_ref().ok_or(StoreError::InvalidBlob)?.id;
        let mut query = db.prepare(
            "SELECT hash,compression,raw_size,pack_id,pack_offset,stored_size FROM blobs
            WHERE pack_id=? AND pack_offset>? ORDER BY pack_offset LIMIT 256",
        )?;
        let mut update = db.prepare("UPDATE blobs SET pack_id=?,pack_offset=? WHERE hash=?")?;
        let mut offset = -1i64;
        let mut scan = Scan::default();
        loop {
            let mut rows = query.query(params![self.id as i64, offset])?;
            let mut page = Vec::new();
            while let Some(row) = rows.next()? {
                let hex: String = row.get(0)?;
                page.push((hex, blob::Metadata::from_row(row, 1)?));
            }
            drop(rows);
            if page.is_empty() {
                break;
            }
            for (hex, m) in page {
                let hash = blob::parse_hash(&hex)?;
                let old = m.location.ok_or(StoreError::InvalidBlob)?;
                offset = old.offset as i64;
                let input = scan.open(root, old, &hash, &m.codec, m.raw)?;
                if verify {
                    blob::verify_reader(input.clone(), &m.codec, m.raw, &hash, m.stored)?;
                }
                let new = writer.append(
                    db,
                    destination,
                    Record {
                        hash: &hash,
                        codec: &m.codec,
                        raw: m.raw,
                        stored: m.stored,
                    },
                    |out| io::copy(&mut input.take(m.stored), out),
                )?;
                if new.id != id {
                    return Err(StoreError::InvalidBlob);
                }
                update.execute(params![id as i64, new.offset as i64, hex])?;
            }
        }
        writer.sync()?;
        Ok(id)
    }
}

pub(crate) fn files(root: &Path) -> Result<Vec<u64>> {
    let mut result = Vec::new();
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        if let Some(id) = entry.file_name().to_str().and_then(pack_id)
            && entry.file_type()?.is_file()
        {
            result.push(id);
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Store, backup, tests::cas_text};

    #[test]
    fn torn_tail_is_not_replayed_or_archived_and_full_slabs_rotate() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let src = dir.path().join("src");
        let mut store = Store::open(&src)?;
        let a = cas_text("a");
        let b = cas_text("b");
        let first = store.insert_batch(std::slice::from_ref(&a))?[0];
        let pack = path(&src.join("blobs"), 1);
        let committed = fs::metadata(&pack)?.len();
        drop(store);
        File::options()
            .append(true)
            .open(&pack)?
            .write_all(b"DTP2torn-tail")?;
        let mut store = Store::open(&src)?;
        let second = store.insert_batch(std::slice::from_ref(&b))?[0];
        assert!(store.formats(first)? == a.formats && store.formats(second)? == b.formats);
        let archive = dir.path().join("copy.tar");
        let summary = backup::export(&src, &archive)?;
        assert_eq!(summary.blobs, 2);
        let restored = dir.path().join("restored");
        assert_eq!(backup::restore(&archive, &restored)?, summary);
        let reopened = Store::open(&restored)?;
        assert!(reopened.formats(first)? == a.formats && reopened.formats(second)? == b.formats);
        assert!(slabs(&reopened.db)?.iter().all(|s| s.live == s.end));
        assert!(committed < fs::metadata(&pack)?.len());
        File::options().write(true).open(&pack)?.set_len(LIMIT)?;
        let third = store.insert_batch(&[cas_text("rotated")])?[0];
        assert!(path(&src.join("blobs"), 2).exists());
        assert_eq!(store.load(third)?.preview_text, "rotated");
        Ok(())
    }

    #[test]
    fn exclusive_compaction_preserves_leased_snapshot_and_reclaims_only_dead_bytes() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().join("blobs");
        let mut store = Store::open(dir.path())?;
        let ids = store.insert_batch(&["abc", "def", "ghi"].map(cas_text))?;
        let original = path(&root, 1);
        let before = fs::metadata(&original)?.len();
        let lease = blob::snapshot(&root)?;
        store.delete(ids[0])?;
        store.delete(ids[1])?;
        assert_eq!(store.gc()?, 0);
        assert_eq!(fs::metadata(&original)?.len(), before);
        drop(lease);
        assert_eq!(store.gc()?, 2);
        assert!(!original.exists());
        let active = slabs(&store.db)?;
        assert_eq!(active.len(), 1);
        assert!(active[0].live < before && active[0].live == active[0].end);
        assert_eq!(store.load(ids[2])?.preview_text, "ghi");
        assert_eq!(backup::inspect(dir.path())?.orphans, 0);
        Ok(())
    }

    #[test]
    fn sparse_mixed_backup_filters_deleted_payloads_without_editing_live_layout() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let src = dir.path().join("live");
        let mut store = Store::open(&src)?;
        let loose = store.insert_batch(&[cas_text("legacy")])?[0];
        crate::tests::loose_fixture(&store)?;
        let ids = store.insert_batch(&["one", "dead", "three"].map(cas_text))?;
        store.delete(ids[1])?;
        let before = fs::read(path(&src.join("blobs"), 1))?;
        let archive = dir.path().join("copy.tar");
        let summary = backup::export(&src, &archive)?;
        assert_eq!(summary.blobs, 3);
        let dst = dir.path().join("out");
        assert_eq!(backup::restore(&archive, &dst)?, summary);
        let copy = Store::open(&dst)?;
        for id in [loose, ids[0], ids[2]] {
            assert!(copy.formats(id)? == store.formats(id)?);
        }
        assert_eq!(
            copy.db.query_row(
                "SELECT count(*) FROM blobs WHERE pack_id IS NULL",
                [],
                |r| r.get::<_, i64>(0)
            )?,
            1
        );
        assert_eq!(backup::inspect(&dst)?.blobs, 3);
        assert_eq!(fs::read(path(&src.join("blobs"), 1))?, before);
        assert!(slabs(&copy.db)?.iter().all(|s| s.live == s.end));
        Ok(())
    }

    #[test]
    fn every_header_field_is_checked_against_metadata_before_decoding() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut store = Store::open(dir.path())?;
        let id = store.insert_batch(&[cas_text("payload")])?[0];
        let p = path(&dir.path().join("blobs"), 1);
        let original = fs::read(&p)?;
        for offset in [0, 4, 12, 20, 21, 52] {
            let mut bad = original.clone();
            bad[offset] ^= 1;
            fs::write(&p, bad)?;
            assert!(store.formats(id).is_err());
            assert!(backup::inspect(dir.path()).is_err());
        }
        fs::write(&p, &original)?;
        assert_eq!(store.load(id)?.preview_text, "payload");
        fs::remove_file(&p)?;
        assert!(store.formats(id).is_err());
        store.insert_batch(&[cas_text("payload")])?;
        assert_eq!(store.load(id)?.preview_text, "payload");
        Ok(())
    }

    #[test]
    fn independent_positional_reads_do_not_share_a_cursor() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut store = Store::open(dir.path())?;
        let items: Vec<_> = (0..80).map(|i| cas_text(&format!("line-{i}"))).collect();
        let ids = store.insert_batch(&items)?;
        std::thread::scope(|scope| {
            for n in 0..4 {
                let ids = &ids;
                let items = &items;
                let dir = dir.path();
                scope.spawn(move || {
                    let reader = Store::open(dir).unwrap();
                    for i in 0..80 {
                        let k = (i * 13 + n) % 80;
                        assert!(reader.formats(ids[k]).unwrap() == items[k].formats);
                    }
                });
            }
        });
        Ok(())
    }

    // Build the former always-Zstd layout independently of current codec selection.
    fn legacy_expanded_pack(store: &mut Store, dir: &Path) -> Result<(i64, Vec<u8>, u64)> {
        let clip = cas_text("abc");
        let id = store.insert_batch(&[clip.clone(), clip.clone()])?[0];
        let raw = clip.formats[0].data.clone();
        let encoded = zstd::encode_all(raw.as_slice(), 3)?;
        let record = Record {
            hash: &blake3::hash(&raw),
            codec: "zstd",
            raw: raw.len(),
            stored: encoded.len() as u64,
        };
        let mut bytes = record.header()?.to_vec();
        bytes.extend_from_slice(&encoded);
        fs::write(path(&dir.join("blobs"), 1), bytes)?;
        store.db.execute(
            "UPDATE blobs SET compression='zstd',stored_size=?",
            [encoded.len() as i64],
        )?;
        let extra = (encoded.len() - raw.len()) as u64;
        Ok((id, raw, extra))
    }

    #[test]
    fn online_recompression_repairs_legacy_expansion_and_preserves_references() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut store = Store::open(dir.path())?;
        let (id, raw, extra) = legacy_expanded_pack(&mut store, dir.path())?;
        let dense = cas_text(&"repetitive".repeat(300));
        let other = store.insert_batch(std::slice::from_ref(&dense))?[0];
        let root = dir.path().join("blobs");
        let before = fs::metadata(path(&root, 1))?.len();
        assert_eq!(store.gc()?, 0);
        let lease = blob::snapshot(&root)?;
        assert!(store.recompress(&false.into(), |_| {})?.deferred > 0);
        assert_eq!(fs::metadata(path(&root, 1))?.len(), before);
        drop(lease);
        let report = store.recompress(&false.into(), |_| {})?;
        assert_eq!((report.improved, report.saved_bytes), (1, extra));
        assert!(!path(&root, 1).exists());
        assert_eq!(fs::metadata(path(&root, 2))?.len(), before - extra);
        assert_eq!(store.formats(id)?[0].data, raw);
        assert!(store.formats(other)? == dense.formats);
        assert_eq!(store.reader()?.stats()?.references, 3);
        assert_eq!(store.recompress(&false.into(), |_| {})?.improved, 0);
        assert_eq!(backup::inspect(dir.path())?.orphans, 0);
        Ok(())
    }

    #[test]
    fn recompression_rejects_a_corrupt_source_and_keeps_the_committed_map() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut store = Store::open(dir.path())?;
        let (id, raw, _) = legacy_expanded_pack(&mut store, dir.path())?;
        let original = path(&dir.path().join("blobs"), 1);
        let mut bytes = fs::read(&original)?;
        let last = bytes.len() - 1;
        bytes[last] ^= 1;
        fs::write(&original, &bytes)?;
        assert!(store.recompress(&false.into(), |_| {}).is_err());
        assert_eq!(slabs(&store.db)?[0].id, 1);
        assert_eq!(fs::read(&original)?, bytes);
        bytes[last] ^= 1;
        fs::write(&original, bytes)?;
        assert_eq!(store.formats(id)?[0].data, raw);
        assert_eq!(store.recompress(&false.into(), |_| {})?.improved, 1);
        assert_eq!(backup::inspect(dir.path())?.orphans, 0);
        Ok(())
    }

    #[test]
    fn invalid_offset_does_not_partially_publish_a_compaction() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut store = Store::open(dir.path())?;
        let legacy = cas_text("unreferenced loose object");
        let loose = store.insert_batch(std::slice::from_ref(&legacy))?[0];
        crate::tests::loose_fixture(&store)?;
        let hash = blake3::hash(&legacy.formats[0].data);
        let codec = blob::metadata(&store.db, &hash)?.unwrap().codec;
        let loose_path = blob::path(&dir.path().join("blobs"), &hash, &codec);
        assert!(loose_path.is_file());
        store.delete(loose)?;
        let ids = store.insert_batch(&["one", "two", "three"].map(cas_text))?;
        store.delete(ids[0])?;
        store.delete(ids[1])?;
        store.db.execute(
            "UPDATE blobs SET pack_offset=?1,stored_size=?1 WHERE ref_count>0",
            [i64::MAX],
        )?;
        assert!(store.gc().is_err());
        assert!(loose_path.exists());
        assert!(store.insert_batch(&[cas_text("later")]).is_err());
        assert!(path(&dir.path().join("blobs"), 1).exists());
        assert_eq!(
            store
                .db
                .query_row("SELECT count(*) FROM clips", [], |r| r.get::<_, i64>(0))?,
            1
        );
        assert_eq!(
            store
                .db
                .query_row("SELECT count(*) FROM blobs", [], |r| r.get::<_, i64>(0))?,
            4
        );
        Ok(())
    }
}

#[cfg(test)]
#[path = "pack_fuzz_tests.rs"]
mod fuzz_tests;
