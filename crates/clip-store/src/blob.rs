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
    text_prefix: Option<Vec<u8>>,
    path: TempPath,
}

pub(crate) fn parse_hash(hex: &str) -> Result<Hash> {
    Hash::from_hex(hex).map_err(|_| StoreError::InvalidBlob)
}

pub(crate) fn has_file(root: &Path, hash: &Hash, codec: &str, stored: i64) -> bool {
    u64::try_from(stored).is_ok_and(|expected| {
        fs::symlink_metadata(path(root, hash, codec))
            .is_ok_and(|m| m.is_file() && m.len() == expected)
    })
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
const TEXT_PREFIX_BYTES: usize = 4 * clip_core::model::INDEX_CHARS;

pub(crate) fn text_prefix(path: &Path, codec: &str) -> io::Result<Vec<u8>> {
    let file = File::open(path)?;
    let mut bytes = Vec::new();
    match codec {
        "raw" => {
            file.take(TEXT_PREFIX_BYTES as u64)
                .read_to_end(&mut bytes)?;
        }
        "zstd" => {
            zstd::stream::read::Decoder::new(file)?
                .take(TEXT_PREFIX_BYTES as u64)
                .read_to_end(&mut bytes)?;
        }
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "unsupported text codec",
            ));
        }
    }
    Ok(bytes)
}

fn precompressed_image(name: &str) -> bool {
    name.eq_ignore_ascii_case("PNG")
        || name.eq_ignore_ascii_case("image/png")
        || name.eq_ignore_ascii_case("JPEG")
        || name.eq_ignore_ascii_case("image/jpeg")
        || name.eq_ignore_ascii_case("WEBP")
        || name.eq_ignore_ascii_case("image/webp")
        || name.eq_ignore_ascii_case("GIF")
        || name.eq_ignore_ascii_case("image/gif")
}

impl StagedFormat {
    pub(crate) fn text_prefix(&self) -> io::Result<std::borrow::Cow<'_, [u8]>> {
        if let Some(bytes) = &self.text_prefix {
            return Ok(std::borrow::Cow::Borrowed(bytes));
        }
        text_prefix(&self.path, self.codec).map(std::borrow::Cow::Owned)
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
        let image_raw = precompressed_image(&name);
        let dib = matches!(win_format_id, Some(8 | 17)) && raw_size <= dib::MAX_DIB_BYTES;
        let capture_prefix = clip_core::formats::PLAIN_TEXT
            .iter()
            .any(|plain| name.eq_ignore_ascii_case(plain));
        let mut prefix =
            capture_prefix.then(|| Vec::with_capacity(raw_size.min(TEXT_PREFIX_BYTES)));

        if raw_size <= 64 * 1024 || dib {
            let mut raw = vec![0; raw_size];
            input.read_exact(&mut raw).map_err(StoreError::SourceRead)?;
            hash.update(&raw);
            if let Some(buf) = &mut prefix {
                buf.extend_from_slice(&raw[..raw.len().min(TEXT_PREFIX_BYTES)]);
            }
            if dib && let Some(webp) = dib::encode(&raw) {
                temp.write_all(&webp)?;
                codec = "webp";
            } else {
                let compressed = zstd::bulk::compress(&raw, 3)?;
                if image_raw && compressed.len() >= raw.len() {
                    codec = "raw";
                    temp.write_all(&raw)?;
                } else {
                    temp.write_all(&compressed)?;
                }
            }
        } else {
            let mut buffer = [0; 64 * 1024];
            let mut remaining = raw_size;
            // Probe compressibility on the first 64 KiB of pre-compressed images so
            // screenshots stream directly as raw in one pass without decompressing a second temp file.
            let mut raw_stream = false;
            let first = remaining.min(buffer.len());
            input
                .read_exact(&mut buffer[..first])
                .map_err(StoreError::SourceRead)?;
            hash.update(&buffer[..first]);
            if let Some(buf) = &mut prefix {
                buf.extend_from_slice(&buffer[..first.min(TEXT_PREFIX_BYTES)]);
            }
            remaining -= first;
            if image_raw && zstd::bulk::compress(&buffer[..first], 3)?.len() >= first {
                raw_stream = true;
                codec = "raw";
                temp.write_all(&buffer[..first])?;
            }
            if raw_stream {
                while remaining > 0 {
                    let n = remaining.min(buffer.len());
                    input
                        .read_exact(&mut buffer[..n])
                        .map_err(StoreError::SourceRead)?;
                    hash.update(&buffer[..n]);
                    temp.write_all(&buffer[..n])?;
                    remaining -= n;
                }
            } else {
                let mut encoder = zstd::stream::write::Encoder::new(&mut temp, 3)?;
                encoder.write_all(&buffer[..first])?;
                while remaining > 0 {
                    let n = remaining.min(buffer.len());
                    input
                        .read_exact(&mut buffer[..n])
                        .map_err(StoreError::SourceRead)?;
                    hash.update(&buffer[..n]);
                    if let Some(buf) = &mut prefix {
                        let space = TEXT_PREFIX_BYTES.saturating_sub(buf.len());
                        if space > 0 {
                            buf.extend_from_slice(&buffer[..n.min(space)]);
                        }
                    }
                    encoder.write_all(&buffer[..n])?;
                    remaining -= n;
                }
                encoder.finish()?;
                if image_raw && temp.as_file().metadata()?.len() >= raw_size as u64 {
                    // The source may be a streaming SQLite reader. Keep peak memory bounded.
                    let mut raw = NamedTempFile::new_in(root)?;
                    zstd::stream::copy_decode(temp.reopen()?, &mut raw)?;
                    temp = raw;
                    codec = "raw";
                }
            }
        }
        Ok(Self {
            name,
            win_format_id,
            priority,
            hash: hash.finalize(),
            raw_size,
            codec,
            text_prefix: prefix,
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

pub(crate) fn verify_reader(
    input: impl Read,
    codec: &str,
    size: usize,
    expected: &Hash,
    stored: u64,
) -> Result<()> {
    let mut digest = blake3::Hasher::new();
    match codec {
        "webp" if stored <= dib::MAX_DIB_BYTES as u64 => {
            let mut encoded = Vec::with_capacity(stored as usize);
            input
                .take(dib::MAX_DIB_BYTES as u64 + 1)
                .read_to_end(&mut encoded)?;
            digest.update(&dib::decode(&encoded, size).ok_or(StoreError::InvalidBlob)?);
        }
        "raw" => {
            if io::copy(&mut input.take(size as u64 + 1), &mut digest)? != size as u64 {
                return Err(StoreError::InvalidBlob);
            }
        }
        "zstd" => {
            let mut decoder = zstd::stream::read::Decoder::new(input)?.take(size as u64 + 1);
            if io::copy(&mut decoder, &mut digest)? != size as u64 {
                return Err(StoreError::InvalidBlob);
            }
        }
        _ => return Err(StoreError::InvalidBlob),
    }
    if digest.finalize() != *expected {
        return Err(StoreError::InvalidBlob);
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
    if !has_file(root, hash, codec, stored) {
        return Err(StoreError::InvalidBlob);
    }
    verify_reader(
        File::open(path(root, hash, codec))?,
        codec,
        size,
        hash,
        stored as u64,
    )
}

struct HashingVec {
    data: Vec<u8>,
    hasher: blake3::Hasher,
}

impl Write for HashingVec {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.data.extend_from_slice(buf);
        self.hasher.update(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub(crate) fn read(root: &Path, hex: &str, size: i64, codec: &str) -> Result<Vec<u8>> {
    let hash = parse_hash(hex)?;
    let size = usize::try_from(size).map_err(|_| StoreError::InvalidBlob)?;
    let mut out = HashingVec {
        data: Vec::with_capacity(size.min(16 << 20)),
        hasher: blake3::Hasher::new(),
    };
    decode(root, &hash, codec, size, &mut out)?;
    if out.hasher.finalize() != hash {
        return Err(StoreError::InvalidBlob);
    }
    Ok(out.data)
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
