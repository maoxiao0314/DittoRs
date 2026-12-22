use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

use blake3::Hash;
use clip_core::model::ClipFormat;
use rusqlite::{Connection, params};
use tempfile::NamedTempFile;

use crate::{Result, StoreError};

pub(crate) fn content_hash(formats: &[ClipFormat], hashes: &[Hash]) -> Hash {
    // Format enumeration order and priority are not part of the clipboard content.
    let mut parts: Vec<_> = formats
        .iter()
        .zip(hashes)
        .map(|(f, hash)| (f.name.as_str(), hash.as_bytes()))
        .collect();
    parts.sort_unstable();
    let mut combined = blake3::Hasher::new();
    for (name, digest) in parts {
        combined.update(&(name.len() as u64).to_le_bytes());
        combined.update(name.as_bytes());
        combined.update(digest);
    }
    combined.finalize()
}

fn shard_dir(root: &Path, hex: &str) -> PathBuf {
    root.join(&hex[..2]).join(&hex[2..4])
}

fn path(root: &Path, hash: &Hash) -> PathBuf {
    let hex = hash.to_hex();
    shard_dir(root, &hex).join(format!("{hex}.zst"))
}

pub(crate) fn put(db: &Connection, root: &Path, hash: &Hash, data: &[u8], now: i64) -> Result<()> {
    let hex = hash.to_hex();
    let known = db
        .prepare_cached("SELECT 1 FROM blobs WHERE hash = ?")?
        .exists([hex.as_str()])?;
    if known && read(root, &hex, data.len() as i64).is_ok() {
        return Ok(());
    }

    let compressed = zstd::bulk::compress(data, 3)?;
    let dir = shard_dir(root, &hex);
    fs::create_dir_all(&dir)?;
    let mut temp = NamedTempFile::new_in(dir)?;
    temp.write_all(&compressed)?;
    temp.persist(path(root, hash)).map_err(|err| err.error)?;
    db.prepare_cached(
        "INSERT INTO blobs(hash, raw_size, stored_size, created_at_ms) VALUES (?, ?, ?, ?)
         ON CONFLICT(hash) DO UPDATE SET raw_size = excluded.raw_size, stored_size = excluded.stored_size",
    )?
    .execute(params![
        hex.as_str(),
        data.len() as i64,
        compressed.len() as i64,
        now
    ])?;
    Ok(())
}

pub(crate) fn read(root: &Path, hex: &str, size: i64) -> Result<Vec<u8>> {
    let hash = Hash::from_hex(hex).map_err(|_| StoreError::InvalidBlob)?;
    let size = usize::try_from(size).map_err(|_| StoreError::InvalidBlob)?;
    let data = zstd::bulk::decompress(&fs::read(path(root, &hash))?, size)?;
    if data.len() != size || blake3::hash(&data) != hash {
        return Err(StoreError::InvalidBlob);
    }
    Ok(data)
}

fn shard(entry: &fs::DirEntry) -> std::io::Result<bool> {
    let name = entry.file_name();
    Ok(name.len() == 2
        && name.as_encoded_bytes().iter().all(u8::is_ascii_hexdigit)
        && entry.file_type()?.is_dir())
}

// The caller holds an IMMEDIATE transaction. This includes uncommitted files left
// by a failed batch or a crash between atomic publication and SQLite commit.
pub(crate) fn sweep(db: &Connection, root: &Path) -> Result<usize> {
    let mut known = db.prepare("SELECT 1 FROM blobs WHERE hash = ?")?;
    let mut removed = 0;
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
                let Some(hex) = name.to_str().and_then(|n| n.strip_suffix(".zst")) else {
                    continue;
                };
                let Ok(hash) = Hash::from_hex(hex) else {
                    continue;
                };
                if file.file_type()?.is_file()
                    && file.path() == path(root, &hash)
                    && !known.exists([hex])?
                {
                    fs::remove_file(file.path())?;
                    removed += 1;
                }
            }
        }
    }
    Ok(removed)
}
