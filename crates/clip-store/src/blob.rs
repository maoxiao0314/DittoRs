use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

use blake3::Hash;
use rusqlite::{Connection, OptionalExtension, params};
use tempfile::{NamedTempFile, TempPath};

use crate::{Result, StoreError, dib, import::ImportBytes};

/// Until all formats of a record are readable, the files remain private and auto-deleting.
pub struct StagedFormat {
    pub(crate) name: String,
    pub(crate) win_format_id: Option<u32>,
    pub(crate) priority: i32,
    pub(crate) hash: Hash,
    pub(crate) raw_size: usize,
    codec: &'static str,
    path: TempPath,
}

pub(crate) fn content_hash(formats: &[StagedFormat]) -> Hash {
    // The order in which formats were enumerated is not part of the clip identity.
    hash_parts(formats.iter().map(|f| (f.name.as_str(), &f.hash)))
}

pub(crate) fn hash_parts<'a>(parts: impl Iterator<Item = (&'a str, &'a Hash)>) -> Hash {
    let mut parts: Vec<_> = parts.map(|(name, h)| (name, h.as_bytes())).collect();
    parts.sort_unstable();
    let mut combined = blake3::Hasher::new();
    for (name, digest) in parts {
        combined.update(&(name.len() as u64).to_le_bytes());
        combined.update(name.as_bytes());
        combined.update(digest);
    }
    combined.finalize()
}

pub(crate) fn path(root: &Path, hash: &Hash, codec: &str) -> PathBuf {
    let hex = hash.to_hex();
    let ext = match codec {
        "webp" => "webp",
        "raw" => "raw",
        _ => "zst",
    };
    root.join(&hex[..2])
        .join(&hex[2..4])
        .join(format!("{hex}.{ext}"))
}

// A Unicode scalar can occupy up to four bytes in either UTF-16 or UTF-8.
pub(crate) fn text_prefix(path: &Path) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    zstd::stream::read::Decoder::new(File::open(path)?)?
        .take((4 * clip_core::model::INDEX_CHARS) as u64)
        .read_to_end(&mut bytes)?;
    Ok(bytes)
}

impl StagedFormat {
    pub(crate) fn text_prefix(&self) -> io::Result<Vec<u8>> {
        text_prefix(&self.path)
    }

    pub(crate) fn stage(
        root: &Path,
        name: String,
        win_format_id: Option<u32>,
        priority: i32,
        raw_size: usize,
        mut input: impl Read,
    ) -> Result<Self> {
        let mut temp = NamedTempFile::new_in(root)?;
        let mut hash = blake3::Hasher::new();
        let mut codec = "zstd";
        let png = name.eq_ignore_ascii_case("PNG") || name.eq_ignore_ascii_case("image/png");
        let dib = matches!(win_format_id, Some(8 | 17)) && raw_size <= dib::MAX_DIB_BYTES;
        if raw_size <= 64 * 1024 || dib {
            let mut raw = vec![0; raw_size];
            input.read_exact(&mut raw).map_err(StoreError::SourceRead)?;
            hash.update(&raw);
            if dib && let Some(webp) = dib::encode(&raw) {
                temp.write_all(&webp)?;
                codec = "webp";
            } else {
                let compressed = zstd::bulk::compress(&raw, 3)?;
                if png && compressed.len() >= raw.len() {
                    codec = "raw";
                    temp.write_all(&raw)?;
                } else {
                    temp.write_all(&compressed)?;
                }
            }
        } else {
            let mut encoder = zstd::stream::write::Encoder::new(&mut temp, 3)?;
            let mut buffer = [0; 64 * 1024];
            let mut remaining = raw_size;
            while remaining > 0 {
                let n = remaining.min(buffer.len());
                input
                    .read_exact(&mut buffer[..n])
                    .map_err(StoreError::SourceRead)?;
                hash.update(&buffer[..n]);
                encoder.write_all(&buffer[..n])?;
                remaining -= n;
            }
            encoder.finish()?;
            if png && temp.as_file().metadata()?.len() >= raw_size as u64 {
                // The source may be a streaming SQLite reader. Keep peak memory bounded.
                let mut raw = NamedTempFile::new_in(root)?;
                zstd::stream::copy_decode(temp.reopen()?, &mut raw)?;
                temp = raw;
                codec = "raw";
            }
        }
        Ok(Self {
            name,
            win_format_id,
            priority,
            hash: hash.finalize(),
            raw_size,
            codec,
            path: temp.into_temp_path(),
        })
    }

    pub(crate) fn publish(
        self,
        db: &Connection,
        root: &Path,
        now: i64,
        sizes: &mut ImportBytes,
    ) -> Result<Option<PathBuf>> {
        let hex = self.hash.to_hex();
        sizes.raw_bytes += self.raw_size as u64;
        let known: Option<(String, i64, i64)> = db
            .prepare_cached("SELECT compression,raw_size,stored_size FROM blobs WHERE hash=?")?
            .query_row([hex.as_str()], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })
            .optional()?;
        if let Some((codec, raw, stored)) = &known
            && *raw == self.raw_size as i64
            && verify(root, &self.hash, codec, self.raw_size, *stored).is_ok()
        {
            return Ok(None);
        }
        let storage = path(root, &self.hash, self.codec);
        let stored = self.path.metadata()?.len();
        if let Some(dir) = storage.parent() {
            fs::create_dir_all(dir)?;
        }
        self.path.persist(&storage).map_err(|error| error.error)?;
        db.prepare_cached(
            "INSERT INTO blobs(hash,raw_size,stored_size,compression,created_at_ms) VALUES (?,?,?,?,?)
             ON CONFLICT(hash) DO UPDATE SET raw_size=excluded.raw_size, stored_size=excluded.stored_size, compression=excluded.compression"
        )?.execute(params![hex.as_str(), self.raw_size as i64, stored as i64, self.codec, now])?;
        if known.is_none() {
            sizes.unique_bytes += self.raw_size as u64;
            sizes.stored_bytes += stored;
            if self.codec == "webp" {
                sizes.webp_bytes += stored;
            } else if self.codec == "raw" {
                sizes.plain_bytes += stored;
            }
        }
        // Only a repair at the existing codec's path belongs to an older snapshot.
        Ok(known
            .is_none_or(|(codec, _, _)| codec != self.codec)
            .then_some(storage))
    }
}

fn decode(root: &Path, hash: &Hash, codec: &str, size: usize, mut out: impl Write) -> Result<()> {
    let file = File::open(path(root, hash, codec))?;
    match codec {
        "webp" if file.metadata()?.len() <= dib::MAX_DIB_BYTES as u64 => {
            let mut encoded = Vec::new();
            file.take(dib::MAX_DIB_BYTES as u64 + 1)
                .read_to_end(&mut encoded)?;
            out.write_all(&dib::decode(&encoded, size).ok_or(StoreError::InvalidBlob)?)?;
        }
        "raw" => {
            if io::copy(&mut file.take(size as u64 + 1), &mut out)? != size as u64 {
                return Err(StoreError::InvalidBlob);
            }
        }
        "zstd" => {
            let mut decoder = zstd::stream::read::Decoder::new(file)?.take(size as u64 + 1);
            if io::copy(&mut decoder, &mut out)? != size as u64 {
                return Err(StoreError::InvalidBlob);
            }
        }
        _ => return Err(StoreError::InvalidBlob),
    }
    Ok(())
}

pub(crate) fn verify(
    root: &Path,
    hash: &Hash,
    codec: &str,
    size: usize,
    stored: i64,
) -> Result<()> {
    let meta = fs::symlink_metadata(path(root, hash, codec))?;
    if !meta.is_file() || meta.len() != stored as u64 {
        return Err(StoreError::InvalidBlob);
    }
    let mut digest = blake3::Hasher::new();
    decode(root, hash, codec, size, &mut digest)?;
    if digest.finalize() != *hash {
        return Err(StoreError::InvalidBlob);
    }
    Ok(())
}

pub(crate) fn read(root: &Path, hex: &str, size: i64, codec: &str) -> Result<Vec<u8>> {
    let hash = Hash::from_hex(hex).map_err(|_| StoreError::InvalidBlob)?;
    let size = usize::try_from(size).map_err(|_| StoreError::InvalidBlob)?;
    let mut data = Vec::new();
    decode(root, &hash, codec, size, &mut data)?;
    if blake3::hash(&data) != hash {
        return Err(StoreError::InvalidBlob);
    }
    Ok(data)
}

fn shard(entry: &fs::DirEntry) -> io::Result<bool> {
    let name = entry.file_name();
    Ok(name.len() == 2
        && name.as_encoded_bytes().iter().all(u8::is_ascii_hexdigit)
        && entry.file_type()?.is_dir())
}

// Hold an IMMEDIATE transaction throughout so a concurrent writer cannot publish mid-sweep.
pub(crate) fn sweep(db: &Connection, root: &Path) -> Result<usize> {
    orphans(db, root, fs::remove_file)
}

pub(crate) fn orphans(
    db: &Connection,
    root: &Path,
    mut visit: impl FnMut(PathBuf) -> io::Result<()>,
) -> Result<usize> {
    let mut known = db.prepare("SELECT 1 FROM blobs WHERE hash = ? AND compression = ?")?;
    let mut count = 0;
    for first in fs::read_dir(root)? {
        let first = first?;
        if !shard(&first)? {
            continue;
        }
        for second in fs::read_dir(first.path())? {
            let second = second?;
            if !shard(&second)? {
                continue;
            }
            for file in fs::read_dir(second.path())? {
                let file = file?;
                let name = file.file_name();
                let Some((hex, ext)) = name.to_str().and_then(|n| n.rsplit_once('.')) else {
                    continue;
                };
                let codec = match ext {
                    "zst" => "zstd",
                    "webp" => "webp",
                    "raw" => "raw",
                    _ => continue,
                };
                let Ok(hash) = Hash::from_hex(hex) else {
                    continue;
                };
                if file.file_type()?.is_file()
                    && file.path() == path(root, &hash, codec)
                    && !known.exists([hex, codec])?
                {
                    visit(file.path())?;
                    count += 1;
                }
            }
        }
    }
    Ok(count)
}

// WAL protects database pages, but a reader may still need a blob after its final
// reference is deleted. Hold a separate file handle for each snapshot, across processes.
const SNAPSHOTS: &str = ".snapshots";

fn lease_file(root: &Path) -> io::Result<File> {
    File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(root.join(SNAPSHOTS))
}

pub(crate) fn snapshot(root: &Path) -> io::Result<File> {
    let lease = lease_file(root)?;
    lease.lock_shared()?;
    Ok(lease)
}

pub(crate) fn read_snapshot(root: &Path) -> io::Result<Option<File>> {
    match File::open(root.join(SNAPSHOTS)) {
        Ok(file) => {
            file.lock_shared()?;
            Ok(Some(file))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

pub(crate) fn try_collect(root: &Path) -> io::Result<Option<File>> {
    let lease = lease_file(root)?;
    match lease.try_lock() {
        Ok(()) => Ok(Some(lease)),
        Err(fs::TryLockError::WouldBlock) => Ok(None),
        Err(fs::TryLockError::Error(error)) => Err(error),
    }
}
