//! Recovery publishes a pointer only after validation and a clean application restart.
use std::{
    env, fs,
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
};

use tempfile::{Builder, NamedTempFile, TempDir};

use crate::{Result, StoreError::Integrity, backup, i18n};

const MARKER: &str = ".active-profile";
const PREFIX: &str = "restored-";

/// Files that may be overwritten or appended to during import. New packs use create_new.
pub fn history_files(root: &Path) -> Result<Vec<PathBuf>> {
    let mut paths = vec![
        root.join("history.db"),
        root.join("history.db-wal"),
        root.join("history.db-shm"),
        root.join("history.db-journal"),
        root.join(crate::cjk_index::IMAGE),
    ];
    let blobs = root.join("blobs");
    if blobs.try_exists()? {
        for id in crate::pack::files(&blobs)? {
            paths.push(crate::pack::path(&blobs, id));
        }
    }
    Ok(paths)
}

/// Current file lengths, not logical clip sizes or filesystem allocation units.
/// Packs include their headers and any space waiting for compaction.
pub fn history_bytes(root: &Path) -> Result<u64> {
    fn bytes(metadata: std::io::Result<fs::Metadata>) -> Result<u64> {
        match metadata {
            Ok(m) if m.is_file() => Ok(m.len()),
            Ok(_) => Err(crate::StoreError::InvalidBlob),
            // A checkpoint or GC can retire a file while we measure it.
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(0),
            Err(e) => Err(e.into()),
        }
    }

    let mut total = 0;
    let blobs = root.join("blobs");
    if blobs.try_exists()? {
        if !blobs.symlink_metadata()?.is_dir() {
            return Err(crate::StoreError::InvalidBlob);
        }
        crate::blob::visit_loose(&blobs, |file, _, _| {
            total += bytes(file.metadata())?;
            Ok(())
        })?;
    }
    for path in history_files(root)? {
        total += bytes(path.symlink_metadata())?;
    }
    Ok(total)
}

pub fn configured_root() -> Option<PathBuf> {
    env::var_os("DITTORS_DATA_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

pub fn default_root() -> Result<PathBuf> {
    #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
    {
        let exe = env::current_exe()?;
        if exe.with_file_name("portable.flag").try_exists()? {
            return Ok(exe.with_file_name("data"));
        }
    }
    #[cfg(windows)]
    return env::var_os("LOCALAPPDATA")
        .map(|base| PathBuf::from(base).join("DittoRS"))
        .ok_or(Integrity(i18n::local_app_data()));
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        let absolute = |key| {
            env::var_os(key)
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
        };
        #[cfg(target_os = "linux")]
        let (dir, help) = (
            absolute("XDG_DATA_HOME")
                .or_else(|| absolute("HOME").map(|p| p.join(".local/share")))
                .map(|p| p.join("dittors")),
            "Set HOME or XDG_DATA_HOME to select a data directory.",
        );
        #[cfg(target_os = "macos")]
        let (dir, help) = (
            absolute("HOME").map(|p| p.join("Library/Application Support/DittoRs")),
            "Set HOME to select a data directory.",
        );
        Ok(dir.ok_or_else(|| std::io::Error::new(ErrorKind::NotFound, help))?)
    }
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    Ok(".dittors".into())
}

fn restored(root: &Path, name: &str) -> Result<PathBuf> {
    let path = root.join(name);
    if !name.starts_with(PREFIX)
        || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        || !path.symlink_metadata()?.is_dir()
        || !path.join("history.db").symlink_metadata()?.is_file()
    {
        return Err(Integrity(i18n::restored_profile()));
    }
    Ok(path)
}

pub fn active(root: &Path) -> Result<PathBuf> {
    match fs::read_to_string(root.join(MARKER)) {
        Ok(name) => restored(root, &name),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(root.to_owned()),
        Err(e) => Err(e.into()),
    }
}

pub fn stage(root: &Path, archive: &Path) -> Result<TempDir> {
    let dir = Builder::new().prefix(PREFIX).tempdir_in(root)?;
    backup::restore(archive, dir.path())?;
    Ok(dir)
}

pub fn activate(root: &Path, name: &str) -> Result<()> {
    restored(root, name)?;
    let mut marker = NamedTempFile::new_in(root)?;
    marker.write_all(name.as_bytes())?;
    marker.as_file().sync_all()?;
    marker.persist(root.join(MARKER)).map_err(|e| e.error)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Store;

    #[test]
    fn history_usage_includes_sidecars_packs_and_loose_objects_only() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path();
        fs::write(root.join("history.db"), [0; 111])?;
        assert_eq!(history_bytes(root)?, 111);
        for name in [
            "history.db-wal",
            "history.db-shm",
            "history.db-journal",
            crate::cjk_index::IMAGE,
        ] {
            fs::write(root.join(name), [0; 20])?;
        }
        let blobs = root.join("blobs");
        let hash = blake3::hash(b"synthetic");
        let loose = crate::blob::path(&blobs, &hash, "raw");
        fs::create_dir_all(loose.parent().unwrap())?;
        fs::write(&loose, [1; 50])?;
        fs::write(crate::pack::path(&blobs, 1), [2; 300])?;
        fs::write(crate::pack::path(&blobs, 2), [3; 100])?;
        for name in [
            "vault.db",
            "vault.db-wal",
            "config.toml",
            "backup.tar",
            "blobs/pack-temp.dtp",
        ] {
            fs::write(root.join(name), [4; 100])?;
        }
        fs::write(loose.with_file_name("other.raw"), [5; 100])?;
        assert_eq!(history_bytes(root)?, 111 + 4 * 20 + 50 + 300 + 100);
        fs::remove_file(root.join("history.db-wal"))?;
        fs::remove_file(loose)?;
        assert_eq!(history_bytes(root)?, 111 + 3 * 20 + 300 + 100);
        Ok(())
    }

    #[test]
    fn recovery_preserves_old_profile_and_rejects_invalid_pointers() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        drop(Store::open(root).unwrap());
        let archive = root.join("backup.tar");
        backup::export(root, &archive).unwrap();
        for _ in 0..2 {
            let before = active(root).unwrap();
            let staged = stage(root, &archive).unwrap();
            assert_eq!(active(root).unwrap(), before);
            let path = staged.keep();
            activate(root, path.file_name().unwrap().to_str().unwrap()).unwrap();
            assert_eq!(active(root).unwrap(), path);
            assert!(before.join("history.db").is_file());
            assert!(activate(root, "restored-../..").is_err());
            assert_eq!(active(root).unwrap(), path);
        }
        fs::write(root.join(MARKER), "../outside").unwrap();
        assert!(active(root).is_err());
    }
}
