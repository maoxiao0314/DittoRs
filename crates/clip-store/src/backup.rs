//! Versioned tar backups. Only the SQLite snapshots determine which CAS files belong.
use crate::{
    Result,
    StoreError::{Integrity, InvalidBlob},
    blob,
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

fn read_only(path: &Path) -> Result<Connection> {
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
        return Err(Integrity("SQLite integrity_check failed"));
    }
    if db.prepare("PRAGMA foreign_key_check")?.exists([])? {
        return Err(Integrity("foreign key mismatch"));
    }
    Ok(db)
}

fn audit(
    snapshot: &Path,
    data: &Path,
    mut include: impl FnMut(&Path) -> Result<()>,
) -> Result<Health> {
    let db = checked(&snapshot.join(HISTORY))?;
    let mode: String = db.query_row("PRAGMA journal_mode", [], |row| row.get(0))?;
    let clips = db.query_row("SELECT count(*) FROM clips", [], |row| row.get::<_, i64>(0))? as u64;
    if db.prepare(BAD_REFERENCES)?.exists([])? {
        return Err(Integrity("invalid CAS references or sizes"));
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
    let mut stmt =
        db.prepare("SELECT hash,raw_size,stored_size,compression FROM blobs ORDER BY hash")?;
    let mut rows = stmt.query([])?;
    let mut blobs = 0;
    let root = data.join("blobs");
    while let Some(row) = rows.next()? {
        let hex: String = row.get(0)?;
        let hash = Hash::from_hex(&hex).map_err(|_| InvalidBlob)?;
        let codec: String = row.get(3)?;
        let relative = blob::path(Path::new("blobs"), &hash, &codec);
        let meta = fs::symlink_metadata(data.join(&relative))?;
        if !meta.is_file()
            || meta.len() != row.get::<_, i64>(2)? as u64
            || hash.to_hex().as_str() != hex
        {
            return Err(InvalidBlob);
        }
        let size = usize::try_from(row.get::<_, i64>(1)?).map_err(|_| InvalidBlob)?;
        blob::verify(&root, &hash, &codec, size)?;
        include(&relative)?;
        blobs += 1;
    }
    Ok(Health {
        wal: mode.eq_ignore_ascii_case("wal"),
        orphans: if snapshot == data && root.try_exists()? {
            blob::orphans(&db, &root, |_| Ok(()))? as u64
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
    audit(dir, dir, |_| Ok(()))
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
        return Err(Integrity("backup source truncated"));
    }
    Ok(())
}

fn parent(path: &Path) -> &Path {
    path.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}

pub fn export(dir: &Path, archive: &Path) -> Result<Summary> {
    if archive.try_exists()? {
        return Err(Integrity("backup destination already exists"));
    }
    let tmp = tempdir_in(parent(archive))?;
    for name in [HISTORY, VAULT] {
        let src = dir.join(name);
        if name == VAULT && !src.try_exists()? {
            continue;
        }
        let db = read_only(&src)?;
        // Pin one read transaction across paged online backup, including uncheckpointed WAL.
        db.query_row("SELECT count(*) FROM sqlite_schema", [], |_| Ok(()))?;
        db.backup(MAIN_DB, tmp.path().join(name), NO_PROGRESS)?;
    }
    // Only prune the private snapshot. The live store may still be waiting for GC.
    // Enforce foreign keys so a damaged reference count cannot discard live data.
    Connection::open_with_flags(tmp.path().join(HISTORY), OpenFlags::SQLITE_OPEN_READ_WRITE)?
        .execute_batch(
            "PRAGMA trusted_schema=OFF; PRAGMA foreign_keys=ON; DELETE FROM blobs WHERE ref_count=0;",
        )?;
    let mut out = NamedTempFile::new_in(parent(archive))?;
    let mut builder = tar::Builder::new(out.as_file_mut());
    let mut manifest = Manifest::default();
    let mut add = |root: &Path, path: &Path| -> Result<()> {
        let file = File::open(root.join(path))?;
        let size = file.metadata()?.len();
        let name = path.to_string_lossy().replace('\\', "/");
        append(
            &mut builder,
            &name,
            size,
            manifest.payload(&name, size, file),
        )
    };
    if !dir.join(CONFIG).try_exists()? {
        fs::write(
            tmp.path().join(CONFIG),
            include_bytes!("../../../docs/windows-config.example.toml"),
        )?;
        add(tmp.path(), Path::new(CONFIG))?;
    } else {
        add(dir, Path::new(CONFIG))?;
    }
    add(tmp.path(), Path::new(HISTORY))?;
    if tmp.path().join(VAULT).try_exists()? {
        add(tmp.path(), Path::new(VAULT))?;
    }
    audit(tmp.path(), dir, |path| add(dir, path))?;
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
    let bad = || Integrity("unexpected archive path");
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
    file.seek(SeekFrom::End(-(TRAILER as i64)))?;
    let mut trailer = [0; TRAILER];
    file.read_exact(&mut trailer)?;
    if trailer != [0; TRAILER] {
        return Err(Integrity("unexpected data after checksum"));
    }
    file.rewind()?;
    let mut manifest = Manifest::default();
    let mut tar = tar::Archive::new(file);
    for entry in tar.entries()?.raw(true) {
        let mut entry = entry?;
        if !entry.header().entry_type().is_file() {
            return Err(Integrity("non-file member"));
        }
        let name = String::from_utf8(entry.path_bytes().into_owned())
            .map_err(|_| Integrity("invalid archive path"))?;
        let size = entry.size();
        if name == CHECKSUM {
            if size != 32 || total.checked_sub(entry.raw_file_position()) != Some(1536) {
                return Err(Integrity("invalid backup footer"));
            }
            let mut digest = [0; 32];
            entry.read_exact(&mut digest)?;
            if manifest.digest.finalize().as_bytes() != &digest {
                return Err(Integrity("backup checksum mismatch"));
            }
            fs::create_dir_all(dir.join("blobs"))?;
            if !dir.join(CONFIG).is_file() || inspect(dir)?.blobs != manifest.summary.blobs {
                return Err(Integrity("incomplete or unexpected backup contents"));
            }
            return Ok(manifest.summary);
        }
        let path = dir.join(safe_path(&name)?);
        fs::create_dir_all(parent(&path))?;
        let mut output = File::create_new(path)?;
        if io::copy(&mut manifest.payload(&name, size, entry), &mut output)? != size {
            return Err(Integrity("truncated backup"));
        }
    }
    Err(Integrity("missing backup footer"))
}

/// Stage on the destination volume. Never mix restored files into an existing profile.
pub fn restore(archive: &Path, dir: &Path) -> Result<Summary> {
    let existed = dir.try_exists()?;
    if existed && (!dir.symlink_metadata()?.is_dir() || fs::read_dir(dir)?.next().is_some()) {
        return Err(Integrity("restore destination must be empty"));
    }
    fs::create_dir_all(parent(dir))?;
    let tmp = tempdir_in(parent(dir))?;
    let summary = extract(File::open(archive)?, tmp.path())?;
    if existed {
        fs::remove_dir(dir)?;
    }
    fs::rename(tmp.path(), dir)?;
    Ok(summary)
}

#[cfg(test)]
mod tests;
