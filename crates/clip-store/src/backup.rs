//! Versioned tar backups. Only the SQLite snapshots determine which CAS files belong.
use crate::{
    Result,
    StoreError::{Integrity, InvalidBlob},
    blob, i18n, pack,
};
use blake3::{Hash, Hasher};
use rusqlite::{Connection, MAIN_DB, OpenFlags, backup::NO_PROGRESS};
use std::{
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
};
use tempfile::{NamedTempFile, tempdir_in};

const CHECKSUM: &str = "DittoRS-v1.blake3";
const CONFIG: &str = "config.toml";
const HISTORY: &str = "history.db";
const VAULT: &str = "vault.db";
const BAD_REFERENCES: &str = "SELECT 1 FROM blobs b WHERE ref_count !=
         (SELECT count(*) FROM clip_formats WHERE blob_hash=b.hash)
       + (SELECT count(*) FROM clips WHERE thumbnail_hash=b.hash)
       + (SELECT count(*) FROM import_fields WHERE blob_hash=b.hash)
     UNION ALL SELECT 1 FROM clip_formats f JOIN blobs b ON b.hash=f.blob_hash
     WHERE f.raw_size!=b.raw_size LIMIT 1";

#[derive(Default, Debug, PartialEq, Eq)]
pub struct Summary {
    pub blobs: u64,
    pub bytes: u64,
    pub vault: bool,
}

#[derive(Debug)]
pub struct Health {
    pub wal: bool,
    pub clips: u64,
    pub blobs: u64,
    pub orphans: u64,
    pub vault: bool,
}

pub(crate) fn read_only(path: &Path) -> Result<Connection> {
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    db.execute_batch(
        "PRAGMA trusted_schema=OFF; PRAGMA foreign_keys=ON; PRAGMA busy_timeout=5000; BEGIN;",
    )?;
    Ok(db)
}

fn checked(path: &Path) -> Result<Connection> {
    let db = read_only(path)?;
    let status: String = db.query_row("PRAGMA integrity_check(1)", [], |row| row.get(0))?;
    if status != "ok" {
        return Err(Integrity(i18n::sqlite_check()));
    }
    if db.prepare("PRAGMA foreign_key_check")?.exists([])? {
        return Err(Integrity(i18n::foreign_key()));
    }
    Ok(db)
}

// A CAS clip must account for every format before an exporter trusts its byte budget.
// NULL from an empty SUM rejects missing formats, including a lost inline digest.
pub(super) fn check_payloads(db: &Connection) -> Result<()> {
    if db
        .prepare(
            "SELECT 1 FROM clips c WHERE
         CASE WHEN typeof(content_hash)='blob' THEN
            primary_kind!='text' OR total_bytes NOT BETWEEN 2 AND 4096
            OR octet_length(preview_text)>8000 OR length(content_hash)!=32
            OR EXISTS(SELECT 1 FROM clip_formats WHERE clip_id=c.id)
         ELSE total_bytes IS NOT (
            SELECT CASE WHEN min(raw_size)>=0 THEN sum(raw_size) END
            FROM clip_formats WHERE clip_id=c.id)
         END",
        )?
        .exists([])?
    {
        return Err(InvalidBlob);
    }
    Ok(())
}

type IncludeBlob<'a> = &'a mut dyn FnMut(&Path, Option<&[u8]>) -> Result<()>;

fn audit(
    snapshot: &Path,
    data: &Path,
    count_orphans: bool,
    mut include: Option<IncludeBlob<'_>>,
) -> Result<Health> {
    const INLINE_VERIFY_MAX: u64 = 8 * 1024 * 1024;
    let db = checked(&snapshot.join(HISTORY))?;
    let mode: String = db.query_row("PRAGMA journal_mode", [], |row| row.get(0))?;
    let clips = db.query_row("SELECT count(*) FROM clips", [], |row| row.get::<_, i64>(0))? as u64;
    if db.prepare(BAD_REFERENCES)?.exists([])? {
        return Err(Integrity(i18n::cas()));
    }
    check_payloads(&db)?;
    let mut inline = db.prepare(
        "SELECT preview_text,total_bytes,content_hash FROM clips WHERE typeof(content_hash)='blob'",
    )?;
    let mut text = inline.query([])?;
    while let Some(row) = text.next()? {
        crate::verified_unicode(
            &row.get::<_, String>(0)?,
            row.get(1)?,
            &row.get::<_, Vec<u8>>(2)?,
        )?;
    }
    let vault = snapshot.join(VAULT).try_exists()?;
    if vault {
        let vault_db = checked(&snapshot.join(VAULT))?;
        vault_db.query_row(
            "SELECT salt, nonce, verifier FROM header WHERE id=1",
            [],
            |_| Ok(()),
        )?;
        vault_db.prepare("SELECT id,nonce,ciphertext FROM entries")?;
    }
    let packed = pack::supported(&db)?;
    let mut stmt=db.prepare(if packed {
        "SELECT hash,compression,raw_size,pack_id,pack_offset,stored_size FROM blobs ORDER BY pack_id,pack_offset"
    } else {
        "SELECT hash,compression,raw_size,NULL,NULL,stored_size FROM blobs ORDER BY hash"
    })?;
    let mut rows = stmt.query([])?;
    let mut blobs = 0;
    let mut scan = pack::Scan::default();
    let root = data.join("blobs");
    let mut buf = Vec::new();
    while let Some(row) = rows.next()? {
        let hex: String = row.get(0)?;
        let hash = blob::parse_hash(&hex)?;
        if hash.to_hex().as_str() != hex {
            return Err(InvalidBlob);
        }
        let meta = blob::Metadata::from_row(row, 1)?;
        if let Some(loc) = meta.location {
            let input = scan.open(&root, loc, &hash, &meta.codec, meta.raw)?;
            blob::verify_reader(input, &meta.codec, meta.raw, &hash, meta.stored)?;
        } else if let Some(include) = include.as_deref_mut() {
            let rel = blob::path(Path::new("blobs"), &hash, &meta.codec);
            if meta.stored <= INLINE_VERIFY_MAX {
                buf.clear();
                meta.open(&root, &hash)?
                    .take(meta.stored + 1)
                    .read_to_end(&mut buf)?;
                if buf.len() as u64 != meta.stored {
                    return Err(InvalidBlob);
                }
                blob::verify_reader(&buf[..], &meta.codec, meta.raw, &hash, meta.stored)?;
                include(&rel, Some(&buf))?;
            } else {
                meta.verify(&root, &hash)?;
                include(&rel, None)?;
            }
        } else {
            meta.verify(&root, &hash)?;
        }
        blobs += 1;
    }
    Ok(Health {
        wal: mode.eq_ignore_ascii_case("wal"),
        orphans: if count_orphans && root.try_exists()? {
            let mut orphans = blob::orphans(&db, &root, |_| Ok(()))? as u64;
            if packed {
                let slabs = pack::slabs(&db)?;
                orphans += pack::files(&root)?
                    .into_iter()
                    .filter(|id| slabs.binary_search_by_key(id, |p| p.id).is_err())
                    .count() as u64;
            }
            orphans
        } else {
            0
        },
        clips,
        blobs,
        vault,
    })
}

/// Never use Store::open for diagnostics: it can create tables and change journal mode.
pub fn inspect(dir: &Path) -> Result<Health> {
    let root = dir.join("blobs");
    let lease = blob::read_snapshot(&root)?;
    let report = audit(dir, dir, true, None);
    // Legacy stores have no lease file. Retry under its lock if the first GC raced us.
    if lease.is_none()
        && let Some(_lease) = blob::read_snapshot(&root)?
    {
        return audit(dir, dir, true, None);
    }
    report
}

// Hash the canonical path, length and actual bytes together. The footer detects corruption,
// not provenance. Recovery never passes untrusted archive paths to tar's unpacker.
struct Payload<'a, R> {
    input: R,
    digest: &'a mut Hasher,
}
impl<R: Read> Read for Payload<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.input.read(buf)?;
        self.digest.update(&buf[..n]);
        Ok(n)
    }
}

#[derive(Default)]
struct Manifest {
    digest: Hasher,
    summary: Summary,
}
impl Manifest {
    fn payload<'a, R: Read>(&'a mut self, name: &str, size: u64, input: R) -> Payload<'a, R> {
        self.digest
            .update(name.as_bytes())
            .update(&[0])
            .update(&size.to_le_bytes());
        self.summary.bytes += size;
        if name.starts_with("blobs/") {
            self.summary.blobs += 1;
        }
        self.summary.vault |= name == VAULT;
        Payload {
            input,
            digest: &mut self.digest,
        }
    }
}

fn append(
    builder: &mut tar::Builder<&mut File>,
    name: &str,
    size: u64,
    input: impl Read,
) -> Result<()> {
    let mut header = tar::Header::new_gnu();
    header.set_mode(0o600);
    header.set_size(size);
    let mut limited = input.take(size);
    builder.append_data(&mut header, name, &mut limited)?;
    if limited.limit() != 0 {
        return Err(Integrity(i18n::source_truncated()));
    }
    Ok(())
}

fn parent(path: &Path) -> &Path {
    path.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}

fn flush_and_close(db: Connection) -> Result<()> {
    let (busy, _, _): (i64, i64, i64) =
        db.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })?;
    if busy != 0 {
        return Err(Integrity(i18n::sqlite_check()));
    }
    db.close().map_err(|(_, e)| e)?;
    Ok(())
}

fn snapshot(dir: &Path, destination: &Path) -> Result<File> {
    let lease = blob::snapshot(&dir.join("blobs"))?;
    for name in [HISTORY, VAULT] {
        let src = dir.join(name);
        if name == VAULT && !src.try_exists()? {
            continue;
        }
        let db = read_only(&src)?;
        // Pin one read transaction across paged online backup, including uncheckpointed WAL.
        db.query_row("SELECT count(*) FROM sqlite_schema", [], |_| Ok(()))?;
        db.backup(MAIN_DB, destination.join(name), NO_PROGRESS)?;
    }
    // Only prune the private snapshot. The live store may still be waiting for GC.
    // Enforce foreign keys so a damaged reference count cannot discard live data.
    let db =
        Connection::open_with_flags(destination.join(HISTORY), OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    db.execute_batch(
        "PRAGMA trusted_schema=OFF; PRAGMA foreign_keys=ON; DELETE FROM blobs WHERE ref_count=0;",
    )?;
    flush_and_close(db)?;
    Ok(lease)
}

pub fn export(dir: &Path, archive: &Path) -> Result<Summary> {
    if archive.try_exists()? {
        return Err(Integrity(i18n::backup_exists()));
    }
    let tmp = tempdir_in(parent(archive))?;
    let _lease = snapshot(dir, tmp.path())?;
    let mut out = NamedTempFile::new_in(parent(archive))?;
    let mut builder = tar::Builder::new(out.as_file_mut());
    let mut manifest = Manifest::default();
    let mut add = |root: &Path, path: &Path, cached: Option<&[u8]>| -> Result<()> {
        let name = path.to_string_lossy().replace('\\', "/");
        if let Some(bytes) = cached {
            let size = bytes.len() as u64;
            return append(
                &mut builder,
                &name,
                size,
                manifest.payload(&name, size, bytes),
            );
        }
        let file = File::open(root.join(path))?;
        let size = file.metadata()?.len();
        append(
            &mut builder,
            &name,
            size,
            manifest.payload(&name, size, file),
        )
    };
    if !dir.join(CONFIG).try_exists()? {
        #[cfg(target_os = "macos")]
        let defaults = include_bytes!("../../../docs/macos-config.example.toml");
        #[cfg(target_os = "linux")]
        let defaults = include_bytes!("../../../docs/linux-config.example.toml");
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        let defaults = include_bytes!("../../../docs/windows-config.example.toml");
        fs::write(tmp.path().join(CONFIG), defaults)?;
    } else {
        // Copy live config into the staging dir so concurrent edits cannot truncate tar output.
        fs::copy(dir.join(CONFIG), tmp.path().join(CONFIG))?;
    }
    add(tmp.path(), Path::new(CONFIG), None)?;

    if tmp.path().join(VAULT).try_exists()? {
        add(tmp.path(), Path::new(VAULT), None)?;
    }
    let mut emit_blob = |path: &Path, bytes: Option<&[u8]>| add(dir, path, bytes);
    let report = audit(tmp.path(), dir, false, Some(&mut emit_blob))?;

    // Copy only the committed prefix of densely packed files. If history has gaps, rebuild
    // that slab in the disposable snapshot so deleted or concurrent data never enters tar.
    let staged = tmp.path().join("blobs");
    let root = dir.join("blobs");
    let mut output = Vec::new();
    {
        let mut db = Connection::open_with_flags(
            tmp.path().join(HISTORY),
            OpenFlags::SQLITE_OPEN_READ_WRITE,
        )?;
        db.execute_batch("PRAGMA trusted_schema=OFF")?;
        let tx = db.transaction()?;
        let slabs = pack::slabs(&tx)?;
        let mut next = slabs.last().map_or(1, |p| p.id + 1);
        for slab in slabs {
            let (source, id) = if slab.live == slab.end {
                (&root, slab.id)
            } else {
                fs::create_dir_all(&staged)?;
                let id = slab.rewrite(&tx, &root, &staged, next, false)?;
                next = id + 1;
                (&staged, id)
            };
            output.push((pack::path(source, id), id, slab.live));
        }
        tx.commit()?;
        flush_and_close(db)?;
    }
    add(tmp.path(), Path::new(HISTORY), None)?;
    for (file, id, size) in output {
        let name = format!("blobs/pack-{id:06}.dtp");
        append(
            &mut builder,
            &name,
            size,
            manifest.payload(&name, size, File::open(file)?),
        )?;
    }
    manifest.summary.blobs = report.blobs;
    append(
        &mut builder,
        CHECKSUM,
        32,
        manifest.digest.finalize().as_bytes().as_slice(),
    )?;
    builder.into_inner()?.sync_all()?;
    out.persist_noclobber(archive).map_err(|e| e.error)?;
    Ok(manifest.summary)
}

fn safe_path(name: &str) -> Result<PathBuf> {
    if matches!(name, CONFIG | HISTORY | VAULT) {
        return Ok(name.into());
    }
    if name
        .strip_prefix("blobs/")
        .and_then(pack::pack_id)
        .is_some()
    {
        return Ok(name.into());
    }
    let bad = || Integrity(i18n::unexpected_path());
    let (hex, ext) = name
        .rsplit('/')
        .next()
        .and_then(|s| s.split_once('.'))
        .ok_or_else(bad)?;
    let hash = Hash::from_hex(hex).map_err(|_| bad())?;
    let path = blob::path(Path::new("blobs"), &hash, ext);
    if path.to_string_lossy().replace('\\', "/") != name {
        return Err(bad());
    }
    Ok(path)
}

fn extract(mut file: File, dir: &Path) -> Result<Summary> {
    let total = file.metadata()?.len();
    // A final 32-byte digest, its block padding and the two tar end markers.
    const TRAILER: usize = 3 * 512 - 32;
    if total < TRAILER as u64 {
        return Err(Integrity(i18n::truncated()));
    }
    file.seek(SeekFrom::End(-(TRAILER as i64)))?;
    let mut trailer = [0; TRAILER];
    file.read_exact(&mut trailer)?;
    if trailer != [0; TRAILER] {
        return Err(Integrity(i18n::extra_data()));
    }
    file.rewind()?;
    let mut manifest = Manifest::default();
    let mut tar = tar::Archive::new(file);
    for entry in tar.entries()?.raw(true) {
        let mut entry = entry?;
        if !entry.header().entry_type().is_file() {
            return Err(Integrity(i18n::non_file()));
        }
        let name = String::from_utf8(entry.path_bytes().into_owned())
            .map_err(|_| Integrity(i18n::invalid_path()))?;
        let size = entry.size();
        if name == CHECKSUM {
            if size != 32 || total.checked_sub(entry.raw_file_position()) != Some(1536) {
                return Err(Integrity(i18n::invalid_footer()));
            }
            let mut digest = [0; 32];
            entry.read_exact(&mut digest)?;
            if manifest.digest.finalize().as_bytes() != &digest {
                return Err(Integrity(i18n::checksum()));
            }
            fs::create_dir_all(dir.join("blobs"))?;
            let report = audit(dir, dir, false, None)?;
            let db = read_only(&dir.join(HISTORY))?;
            let slabs = pack::slabs(&db)?;
            let mut files = report.blobs;
            if pack::supported(&db)? {
                files = db.query_row(
                    "SELECT count(*) FROM blobs WHERE pack_id IS NULL",
                    [],
                    |r| r.get::<_, i64>(0),
                )? as u64
                    + slabs.len() as u64;
                for slab in slabs {
                    if slab.live != slab.end
                        || fs::metadata(pack::path(&dir.join("blobs"), slab.id))?.len() != slab.end
                    {
                        return Err(Integrity(i18n::contents()));
                    }
                }
            }
            if !dir.join(CONFIG).is_file() || files != manifest.summary.blobs {
                return Err(Integrity(i18n::contents()));
            }
            manifest.summary.blobs = report.blobs;
            return Ok(manifest.summary);
        }
        let path = dir.join(safe_path(&name)?);
        fs::create_dir_all(parent(&path))?;
        let mut output = File::create_new(path)?;
        if io::copy(&mut manifest.payload(&name, size, entry), &mut output)? != size {
            return Err(Integrity(i18n::truncated()));
        }
    }
    Err(Integrity(i18n::missing_footer()))
}

/// Stage on the destination volume. Never mix restored files into an existing profile.
pub fn restore(archive: &Path, dir: &Path) -> Result<Summary> {
    let existed = dir.try_exists()?;
    if existed && (!dir.symlink_metadata()?.is_dir() || fs::read_dir(dir)?.next().is_some()) {
        return Err(Integrity(i18n::restore_destination()));
    }
    fs::create_dir_all(parent(dir))?;
    let tmp = tempdir_in(parent(dir))?;
    let summary = extract(File::open(archive)?, tmp.path())?;
    if existed {
        fs::remove_dir(dir)?;
    }
    if let Err(err) = fs::rename(tmp.path(), dir) {
        if existed {
            let _ = fs::create_dir(dir);
        }
        return Err(err.into());
    }
    let _ = tmp.keep();
    Ok(summary)
}

#[cfg(test)]
mod tests;
