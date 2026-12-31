use std::{
    borrow::Cow,
    cell::RefCell,
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

thread_local! {
    static ZSTD_ENC: RefCell<Option<zstd::bulk::Compressor<'static>>> = const { RefCell::new(None) };
    static ZSTD_DEC: RefCell<Option<zstd::bulk::Decompressor<'static>>> = const { RefCell::new(None) };
}

fn zstd_compress(src: &[u8]) -> io::Result<Vec<u8>> {
    ZSTD_ENC.with(|cell| {
        let mut slot = cell.borrow_mut();
        let enc = match slot.as_mut() {
            Some(c) => c,
            None => slot.insert(zstd::bulk::Compressor::new(3)?),
        };
        enc.compress(src)
    })
}

fn zstd_decompress_bounded(src: &[u8], capacity: usize) -> io::Result<Vec<u8>> {
    ZSTD_DEC.with(|cell| {
        let mut slot = cell.borrow_mut();
        let dec = match slot.as_mut() {
            Some(d) => d,
            None => slot.insert(zstd::bulk::Decompressor::new()?),
        };
        dec.decompress(src, capacity)
    })
}

use blake3::Hash;
use rusqlite::{Connection, params};
use tempfile::{NamedTempFile, TempPath};

use crate::{
    Result, StoreError, dib,
    import::ImportBytes,
    pack::{Location, Record, Writer},
};

/// Until all formats of a record are readable, the files remain private and auto-deleting.
pub struct StagedFormat {
    pub(crate) name: String,
    pub(crate) win_format_id: Option<u32>,
    pub(crate) priority: i32,
    pub(crate) hash: Hash,
    pub(crate) raw_size: usize,
    codec: &'static str,
    text_prefix: Option<Vec<u8>>,
    payload: Payload,
}

enum Payload {
    Memory(Vec<u8>),
    File(TempPath),
}

impl Payload {
    fn spill(root: &Path, bytes: &[u8]) -> io::Result<Self> {
        let mut temp = NamedTempFile::new_in(root)?;
        temp.write_all(bytes)?;
        Ok(Self::File(temp.into_temp_path()))
    }

    fn open(&self) -> io::Result<(Box<dyn Read + '_>, u64)> {
        Ok(match self {
            Self::Memory(bytes) => (Box::new(bytes.as_slice()), bytes.len() as u64),
            Self::File(path) => {
                let file = File::open(path)?;
                let len = file.metadata()?.len();
                (Box::new(file), len)
            }
        })
    }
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
const CHUNK: usize = 64 * 1024;
const IN_MEMORY: usize = 1024 * 1024;

fn is_plain(name: &str) -> bool {
    clip_core::formats::PLAIN_TEXT
        .iter()
        .any(|plain| name.eq_ignore_ascii_case(plain))
}

pub(crate) fn text_prefix(path: &Path, codec: &str) -> io::Result<Vec<u8>> {
    prefix_from(File::open(path)?, codec)
}

pub(super) fn prefix_from(file: impl Read, codec: &str) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    match codec {
        "raw" => file
            .take(TEXT_PREFIX_BYTES as u64)
            .read_to_end(&mut bytes)?,
        "zstd" => zstd::stream::read::Decoder::new(file)?
            .take(TEXT_PREFIX_BYTES as u64)
            .read_to_end(&mut bytes)?,
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "unsupported text codec",
            ));
        }
    };
    Ok(bytes)
}

fn precompressed_image(name: &str) -> bool {
    let bare = name
        .get(..6)
        .filter(|p| p.eq_ignore_ascii_case("image/"))
        .map_or(name, |_| &name[6..]);
    ["png", "jpeg", "webp", "gif"]
        .iter()
        .any(|kind| bare.eq_ignore_ascii_case(kind))
}

fn incompressible(sample: &[u8]) -> io::Result<bool> {
    Ok(zstd_compress(sample)?.len() >= sample.len())
}

impl StagedFormat {
    pub(crate) fn text_prefix(&self) -> io::Result<Cow<'_, [u8]>> {
        if let Some(bytes) = &self.text_prefix {
            return Ok(Cow::Borrowed(bytes));
        }
        prefix_from(self.payload.open()?.0, self.codec).map(Cow::Owned)
    }

    /// Scanner-side tails can contain arbitrarily many small formats in one clip.
    /// Keep just their file paths until a worker can process the complete record.
    pub(crate) fn spill(mut self, root: &Path) -> Result<Self> {
        if let Payload::Memory(bytes) = &self.payload {
            self.payload = Payload::spill(root, bytes)?;
        }
        self.text_prefix = None;
        Ok(self)
    }

    pub(crate) fn owned(root: &Path, f: clip_core::model::ClipFormat) -> Result<Self> {
        let clip_core::model::ClipFormat {
            name,
            win_format_id,
            priority,
            data,
        } = f;
        // Owned import formats already fit the scanner's page budget. Avoid a
        // staging file for ordinary HTML, RTF and private Office formats.
        if data.len() <= IN_MEMORY || Self::buffered(&name, win_format_id, data.len()) {
            Self::from_bytes(root, name, win_format_id, priority, data)
        } else {
            Self::stage(root, name, win_format_id, priority, data.len(), &data[..])
        }
    }

    fn bitmap(name: &str, win_id: Option<u32>) -> bool {
        matches!(
            win_id.or_else(|| clip_core::formats::standard_id(name)),
            Some(8 | 17)
        )
    }

    fn buffered(name: &str, win_id: Option<u32>, size: usize) -> bool {
        size <= CHUNK
            || (size <= dib::MAX_DIB_BYTES && Self::bitmap(name, win_id))
            || (size <= IN_MEMORY && precompressed_image(name))
    }

    fn from_bytes(
        root: &Path,
        name: String,
        win_format_id: Option<u32>,
        priority: i32,
        raw: Vec<u8>,
    ) -> Result<Self> {
        let raw_size = raw.len();
        let hash = blake3::hash(&raw);
        let image_raw = precompressed_image(&name);
        let text_prefix = is_plain(&name).then(|| raw[..raw_size.min(TEXT_PREFIX_BYTES)].to_vec());
        let bitmap = Self::bitmap(&name, win_format_id);
        let (codec, mut encoded) =
            if image_raw && raw_size > CHUNK && incompressible(&raw[..CHUNK])? {
                ("raw", raw)
            } else {
                let compressed = zstd_compress(&raw)?;
                // Repeated UI regions compress well as byte runs. Skip pixel conversion
                // when Zstd already saves 98%, otherwise compare both lossless codecs.
                if bitmap
                    && compressed.len() > raw_size / 50
                    && let Some(webp) = dib::encode(&raw)
                    && webp.len() < compressed.len().min(raw_size)
                {
                    ("webp", webp)
                } else if compressed.len() >= raw_size {
                    ("raw", raw)
                } else {
                    ("zstd", compressed)
                }
            };
        // Large bitmaps can exceed the import batch budget even when encoded.
        let payload = if encoded.len() > IN_MEMORY {
            Payload::spill(root, &encoded)?
        } else {
            if encoded.capacity() > CHUNK {
                encoded.shrink_to_fit();
            }
            Payload::Memory(encoded)
        };
        Ok(Self {
            name,
            win_format_id,
            priority,
            hash,
            raw_size,
            codec,
            text_prefix,
            payload,
        })
    }

    pub(crate) fn stage(
        root: &Path,
        name: String,
        win_format_id: Option<u32>,
        priority: i32,
        raw_size: usize,
        mut input: impl Read,
    ) -> Result<Self> {
        if Self::buffered(&name, win_format_id, raw_size) {
            let mut raw = vec![0; raw_size];
            input.read_exact(&mut raw).map_err(StoreError::SourceRead)?;
            return Self::from_bytes(root, name, win_format_id, priority, raw);
        }
        let image_raw = precompressed_image(&name);
        let mut text_prefix =
            is_plain(&name).then(|| Vec::with_capacity(raw_size.min(TEXT_PREFIX_BYTES)));
        let mut hash = blake3::Hasher::new();
        let mut buffer = [0; CHUNK];
        let mut temp = NamedTempFile::new_in(root)?;
        // Probe compressibility on the first 64 KiB of pre-compressed images so
        // screenshots stream directly as raw in one pass without decompressing a second temp file.
        // Unbuffered payloads always exceed CHUNK.
        input
            .read_exact(&mut buffer)
            .map_err(StoreError::SourceRead)?;
        let raw_stream = image_raw && incompressible(&buffer)?;
        let mut stream = |out: &mut dyn Write| -> Result<()> {
            let mut remaining = raw_size;
            while remaining != 0 {
                let n = remaining.min(CHUNK);
                let part = &mut buffer[..n];
                if remaining != raw_size {
                    input.read_exact(part).map_err(StoreError::SourceRead)?;
                }
                hash.update(part);
                if let Some(prefix) = &mut text_prefix {
                    prefix.extend_from_slice(&part[..n.min(TEXT_PREFIX_BYTES - prefix.len())]);
                }
                out.write_all(part)?;
                remaining -= n;
            }
            Ok(())
        };
        let codec = if raw_stream {
            stream(&mut temp)?;
            "raw"
        } else {
            let mut encoder = zstd::stream::write::Encoder::new(&mut temp, 3)?;
            stream(&mut encoder)?;
            encoder.finish()?;
            if temp.as_file().metadata()?.len() >= raw_size as u64 {
                // The source may be a streaming SQLite reader. Keep peak memory bounded.
                let mut raw = NamedTempFile::new_in(root)?;
                zstd::stream::copy_decode(temp.reopen()?, &mut raw)?;
                temp = raw;
                "raw"
            } else {
                "zstd"
            }
        };
        Ok(Self {
            name,
            win_format_id,
            priority,
            hash: hash.finalize(),
            raw_size,
            codec,
            text_prefix,
            payload: Payload::File(temp.into_temp_path()),
        })
    }

    pub(crate) fn publish(
        self,
        db: &Connection,
        root: &Path,
        now: i64,
        sizes: &mut ImportBytes,
        packs: &mut Writer,
    ) -> Result<()> {
        let hex = self.hash.to_hex();
        sizes.raw_bytes += self.raw_size as u64;
        if packs.has_written(&self.hash, self.raw_size) {
            return Ok(());
        }
        let known = metadata(db, &self.hash)?;
        if let Some(old) = &known
            && old.raw == self.raw_size
            && old.verify(root, &self.hash).is_ok()
        {
            return Ok(());
        }
        let (mut input, stored) = self.payload.open()?;
        let location = if known
            .as_ref()
            .is_some_and(|old| old.location.is_none() && old.codec == self.codec)
        {
            // Existing loose snapshots reference this path. An exact repair at the
            // same codec is safe for those readers even if the new clip is revoked.
            let dest = path(root, &self.hash, self.codec);
            let dir = dest.parent().ok_or(StoreError::InvalidBlob)?;
            fs::create_dir_all(dir)?;
            let mut temp = NamedTempFile::new_in(dir)?;
            copy_exact(&mut input, &mut temp, stored)?;
            temp.as_file().sync_data()?;
            temp.persist(dest).map_err(|e| e.error)?;
            None
        } else {
            Some(packs.append(
                db,
                root,
                Record {
                    hash: &self.hash,
                    codec: self.codec,
                    raw: self.raw_size,
                    stored,
                },
                |out| match &self.payload {
                    Payload::Memory(bytes) => {
                        out.write_all(bytes)?;
                        Ok(stored)
                    }
                    Payload::File(_) => io::copy(&mut input.take(stored), out),
                },
            )?)
        };
        db.prepare_cached(
            "INSERT INTO blobs(hash,raw_size,stored_size,compression,created_at_ms,pack_id,pack_offset) VALUES (?,?,?,?,?,?,?)
             ON CONFLICT(hash) DO UPDATE SET raw_size=excluded.raw_size, stored_size=excluded.stored_size, compression=excluded.compression,
                pack_id=excluded.pack_id,pack_offset=excluded.pack_offset"
        )?.execute(params![hex.as_str(), self.raw_size as i64, stored as i64, self.codec, now,location.map(|l|l.id as i64),location.map(|l|l.offset as i64)])?;
        if known.is_none() {
            sizes.unique_bytes += self.raw_size as u64;
            sizes.stored_bytes += stored;
            if self.codec == "webp" {
                sizes.webp_bytes += stored;
            } else if self.codec == "raw" {
                sizes.plain_bytes += stored;
            }
        }
        Ok(())
    }
}

pub(crate) struct Metadata {
    pub codec: String,
    pub raw: usize,
    pub stored: u64,
    pub location: Option<Location>,
}

impl Metadata {
    /// Columns starting at base are (compression,raw_size,pack_id,pack_offset,stored_size).
    pub(crate) fn from_row(row: &rusqlite::Row<'_>, base: usize) -> Result<Self> {
        Ok(Self {
            codec: row.get(base)?,
            raw: usize::try_from(row.get::<_, i64>(base + 1)?)
                .map_err(|_| StoreError::InvalidBlob)?,
            location: Location::from_row(row, base + 2)?,
            stored: u64::try_from(row.get::<_, i64>(base + 4)?)
                .map_err(|_| StoreError::InvalidBlob)?,
        })
    }

    pub(crate) fn open(&self, root: &Path, hash: &Hash) -> Result<Box<dyn Read>> {
        if let Some(location) = self.location {
            let segment = location.open(root, hash, &self.codec, self.raw)?;
            return Ok(Box::new(segment));
        }
        if !has_file(root, hash, &self.codec, self.stored as i64) {
            return Err(StoreError::InvalidBlob);
        }
        Ok(Box::new(File::open(path(root, hash, &self.codec))?))
    }
    pub(crate) fn verify(&self, root: &Path, hash: &Hash) -> Result<()> {
        let input = self.open(root, hash)?;
        verify_reader(input, &self.codec, self.raw, hash, self.stored)
    }
}

pub(crate) fn metadata(db: &Connection, hash: &Hash) -> Result<Option<Metadata>> {
    let mut stmt = db.prepare_cached(
        "SELECT compression,raw_size,pack_id,pack_offset,stored_size FROM blobs WHERE hash=?",
    )?;
    let mut rows = stmt.query([hash.to_hex().as_str()])?;
    rows.next()?.map(|r| Metadata::from_row(r, 0)).transpose()
}

fn copy_exact(input: impl Read, mut out: impl Write, size: u64) -> Result<()> {
    if io::copy(&mut input.take(size + 1), &mut out)? != size {
        return Err(StoreError::InvalidBlob);
    }
    Ok(())
}

fn decode(
    input: impl Read,
    codec: &str,
    size: usize,
    stored: u64,
    mut out: impl Write,
) -> Result<()> {
    match codec {
        "webp" if stored <= dib::MAX_DIB_BYTES as u64 => {
            let mut encoded = Vec::with_capacity(stored as usize);
            copy_exact(input, &mut encoded, stored)?;
            out.write_all(&dib::decode(&encoded, size).ok_or(StoreError::InvalidBlob)?)?;
        }
        "raw" if stored == size as u64 => copy_exact(input, out, stored)?,
        "zstd" if size <= IN_MEMORY && stored <= IN_MEMORY as u64 => {
            let mut compressed = Vec::with_capacity(stored as usize);
            copy_exact(input, &mut compressed, stored)?;
            let plain = zstd_decompress_bounded(&compressed, size)?;
            if plain.len() != size {
                return Err(StoreError::InvalidBlob);
            }
            out.write_all(&plain)?;
        }
        "zstd" => copy_exact(zstd::stream::read::Decoder::new(input)?, out, size as u64)?,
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
    decode(input, codec, size, stored, &mut digest)?;
    if digest.finalize() != *expected {
        return Err(StoreError::InvalidBlob);
    }
    Ok(())
}

struct HashingWriter<W> {
    data: W,
    hasher: blake3::Hasher,
}

impl<W: Write> Write for HashingWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.data.write(buf)?;
        self.hasher.update(&buf[..n]);
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.data.flush()
    }
}

pub(crate) fn decode_verified(
    input: impl Read,
    meta: &Metadata,
    expected: &Hash,
    output: &mut dyn Write,
) -> Result<u64> {
    let mut out = HashingWriter {
        data: output,
        hasher: blake3::Hasher::new(),
    };
    decode(input, &meta.codec, meta.raw, meta.stored, &mut out)?;
    if out.hasher.finalize() != *expected {
        return Err(StoreError::InvalidBlob);
    }
    Ok(meta.raw as u64)
}

pub(crate) fn read(
    root: &Path,
    hex: &str,
    size: i64,
    codec: &str,
    location: Option<crate::pack::Location>,
) -> Result<Vec<u8>> {
    let hash = parse_hash(hex)?;
    let size = usize::try_from(size).map_err(|_| StoreError::InvalidBlob)?;
    let mut out = HashingWriter {
        data: Vec::with_capacity(size.min(16 << 20)),
        hasher: blake3::Hasher::new(),
    };
    if let Some(location) = location {
        let segment = location.open(root, &hash, codec, size)?;
        decode(segment, codec, size, location.stored, &mut out)?;
    } else {
        let file = File::open(path(root, &hash, codec))?;
        let stored = file.metadata()?.len();
        decode(file, codec, size, stored, &mut out)?;
    }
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
    let mut known = db.prepare(if crate::pack::supported(db)? {
        "SELECT 1 FROM blobs WHERE hash=? AND compression=? AND pack_id IS NULL"
    } else {
        "SELECT 1 FROM blobs WHERE hash=? AND compression=?"
    })?;
    let mut count = 0;
    visit_loose(root, |file, hex, codec| {
        if !known.exists([hex, codec])? {
            visit(file.path())?;
            count += 1;
        }
        Ok(())
    })?;
    Ok(count)
}

pub(crate) fn visit_loose(
    root: &Path,
    mut visit: impl FnMut(&fs::DirEntry, &str, &str) -> Result<()>,
) -> Result<()> {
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
                if file.file_type()?.is_file() && file.path() == path(root, &hash, codec) {
                    visit(&file, hex, codec)?;
                }
            }
        }
    }
    Ok(())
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn staged_bitmaps_keep_repeated_pixels_and_never_expand_small_payloads() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut dib = vec![0; 40 + 512 * 512 * 4];
        dib[..4].copy_from_slice(&40_u32.to_le_bytes());
        dib[4..8].copy_from_slice(&512_u32.to_le_bytes());
        dib[8..12].copy_from_slice(&512_u32.to_le_bytes());
        dib[12] = 1;
        dib[14] = 32;
        dib[40..].as_chunks_mut::<4>().0.fill([23, 34, 45, 0]);
        for (bytes, codec) in [(&dib[..], "zstd"), (&dib[..7], "raw")] {
            let staged =
                StagedFormat::stage(dir.path(), "CF_DIB".into(), Some(8), 0, bytes.len(), bytes)?;
            assert_eq!(staged.codec, codec);
            let (input, stored) = staged.payload.open()?;
            assert!(stored <= bytes.len() as u64);
            verify_reader(input, codec, bytes.len(), &blake3::hash(bytes), stored)?;
        }
        Ok(())
    }

    #[test]
    fn named_bitmaps_without_windows_ids_use_the_same_lossless_candidates() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut dib = vec![0u8; 40 + 768 * 512 * 3];
        for (chunk, word) in
            dib.as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip([40u32, 768, 512, 0x0018_0001])
        {
            chunk.copy_from_slice(&word.to_le_bytes());
        }
        for (i, pixel) in dib[40..].as_chunks_mut::<3>().0.iter_mut().enumerate() {
            let (x, y) = ((i % 768) as u8, (i / 768) as u8);
            pixel.copy_from_slice(&[x, y, x.wrapping_add(y)]);
        }
        for (name, id) in [("CF_DIB", Some(8)), ("cf_dib", None), ("cf_dibv5", None)] {
            let staged = StagedFormat::stage(dir.path(), name.into(), id, 0, dib.len(), &dib[..])?;
            assert_eq!(staged.codec, "webp");
            let (input, stored) = staged.payload.open()?;
            verify_reader(input, staged.codec, dib.len(), &blake3::hash(&dib), stored)?;
        }
        Ok(())
    }

    #[test]
    fn owned_office_formats_stay_within_the_page_without_a_staging_file() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let data = b"<tr><td>sample</td></tr>".repeat(10000);
        let hash = blake3::hash(&data);
        let size = data.len();
        let staged = StagedFormat::owned(
            dir.path(),
            clip_core::model::ClipFormat {
                name: "HTML Format".into(),
                win_format_id: None,
                priority: 0,
                data,
            },
        )?;
        assert!(matches!(staged.payload, Payload::Memory(_)));
        let (input, stored) = staged.payload.open()?;
        verify_reader(input, staged.codec, size, &hash, stored)
    }

    #[test]
    fn streaming_keeps_the_prefix_and_digest_without_consuming_the_next_record() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let len = TEXT_PREFIX_BYTES + CHUNK + 7;
        let bytes: Vec<u8> = (0..len + 1).map(|n| (n % 251) as u8).collect();
        let mut source = &bytes[..];
        let staged =
            StagedFormat::stage(dir.path(), "CF_TEXT".into(), Some(1), 3, len, &mut source)?;
        assert_eq!(source, &bytes[len..]);
        assert_eq!(staged.hash, blake3::hash(&bytes[..len]));
        assert_eq!(&*staged.text_prefix()?, &bytes[..TEXT_PREFIX_BYTES]);
        let spilled = staged.spill(dir.path())?;
        assert_eq!(&*spilled.text_prefix()?, &bytes[..TEXT_PREFIX_BYTES]);
        assert!(matches!(
            StagedFormat::stage(dir.path(), "CF_TEXT".into(), Some(1), 3, len, &bytes[..len-1]),
            Err(StoreError::SourceRead(e)) if e.kind() == io::ErrorKind::UnexpectedEof
        ));
        Ok(())
    }

    #[test]
    fn streaming_image_round_trips_for_both_probe_decisions() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut bytes = vec![0; IN_MEMORY + 17];
        let mut state = 23_u64;
        for codec in ["zstd", "raw"] {
            if codec == "raw" {
                for b in &mut bytes {
                    state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
                    *b = (state >> 56) as u8;
                }
            }
            let staged = StagedFormat::stage(
                dir.path(),
                "ImAgE/PnG".into(),
                None,
                0,
                bytes.len(),
                &bytes[..],
            )?;
            assert_eq!(staged.codec, codec);
            let (input, stored) = staged.payload.open()?;
            verify_reader(input, codec, bytes.len(), &blake3::hash(&bytes), stored)?;
        }
        Ok(())
    }
}
