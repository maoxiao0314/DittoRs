use super::*;
use crate::{Store, tests::cas_text, vault::Vault};
use std::time::Duration;
use tempfile::tempdir;

#[test]
fn audit_uses_indexes_for_each_blob_reference() -> Result<()> {
    let dir = tempdir()?;
    let store = Store::open(dir.path())?;
    let mut stmt = store
        .db
        .prepare(&format!("EXPLAIN QUERY PLAN {BAD_REFERENCES}"))?;
    let plan = stmt
        .query_map([], |row| row.get::<_, String>(3))?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .join("\n");
    for index in [
        "idx_clip_formats_blob",
        "idx_clips_thumbnail",
        "idx_import_fields_blob",
    ] {
        assert!(
            plan.lines()
                .any(|line| line.starts_with("SEARCH ") && line.contains(index)),
            "{plan}"
        );
    }
    Ok(())
}

#[test]
fn diagnostics_lock_only_existing_snapshot_files() -> Result<()> {
    let dir = tempdir()?;
    let _store = Store::open(dir.path())?;
    let root = dir.path().join("blobs");
    assert!(blob::read_snapshot(&root)?.is_none());
    assert_eq!(inspect(dir.path())?.clips, 0);
    assert!(blob::read_snapshot(&root)?.is_none());
    drop(blob::snapshot(&root)?);
    let guard = blob::read_snapshot(&root)?.unwrap();
    assert!(blob::try_collect(&root)?.is_none());
    drop(guard);
    assert!(blob::try_collect(&root)?.is_some());
    Ok(())
}

#[test]
fn doctor_reports_orphans_without_collecting_them() -> Result<()> {
    let dir = tempdir()?;
    let mut store = Store::open(dir.path())?;
    let stray = blob::path(&dir.path().join("blobs"), &blake3::hash(b"orphan"), "zstd");
    fs::create_dir_all(parent(&stray))?;
    fs::write(&stray, b"orphan")?;
    assert_eq!(inspect(dir.path())?.orphans, 1);
    assert_eq!(fs::read(stray)?, b"orphan");
    assert_eq!(store.gc()?, 1);
    assert_eq!(inspect(dir.path())?.orphans, 0);
    Ok(())
}

#[test]
fn snapshots_include_live_wal_shared_blobs_and_only_encrypted_vault() -> Result<()> {
    let root = tempdir()?;
    let dir = root.path().join("source");
    let mut db = Store::open(&dir)?;
    db.db
        .execute_batch("PRAGMA wal_autocheckpoint=0; PRAGMA wal_checkpoint(TRUNCATE)")?;
    let main = fs::read(dir.join(HISTORY))?;
    let ids = db.insert_batch(&[cas_text("多份引用"), cas_text("多份引用")])?;
    let config = "theme = 'dark'\npreview = true\n";
    fs::write(dir.join(CONFIG), config)?;
    let ttl = Duration::from_secs(100);
    let mut vault = Vault::create(&dir, b"test-password", ttl).unwrap();
    vault.lock();
    let secret = b"test-only-private-content";
    let id = vault.seal(secret).unwrap();
    let health = inspect(&dir)?;
    assert!(health.wal && health.vault);
    assert_eq!((health.clips, health.blobs), (2, 1));
    let archive = root.path().join("backup.tar");
    let summary = export(&dir, &archive)?;
    assert_eq!(summary.blobs, 1);
    assert!(summary.vault && summary.bytes > 0);
    assert_eq!(main, fs::read(dir.join(HISTORY))?);
    assert!(
        !fs::read(&archive)?
            .windows(secret.len())
            .any(|w| w == secret)
    );
    db.insert_batch(&[cas_text("not in snapshot")])?;
    let dest = root.path().join("restored");
    fs::create_dir(&dest)?;
    assert_eq!(restore(&archive, &dest)?, summary);
    assert_eq!(fs::read_to_string(dest.join(CONFIG))?, config);
    let restored = Store::open(&dest)?;
    assert_eq!(restored.reader()?.stats()?.clips, 2);
    assert_eq!(restored.load(ids[1])?.preview_text, "多份引用");
    let mut locked = Vault::open(&dest).unwrap();
    assert!(locked.with_entry(id, |_| ()).is_err());
    locked.unlock(b"test-password", ttl).unwrap();
    locked
        .with_entry(id, |data| assert_eq!(data, secret))
        .unwrap();
    assert!(restore(&archive, &dest).is_err());
    assert!(export(&dir, &archive).is_err());
    Ok(())
}

#[test]
fn backup_skips_deleted_payloads_without_collecting_the_live_store() -> Result<()> {
    let tmp = tempdir()?;
    let dir = tmp.path().join("live");
    let mut db = Store::open(&dir)?;
    let removed = cas_text("deleted before export");
    let hash = blake3::hash(&removed.formats[0].data);
    let ids = db.insert_batch(&[cas_text("shared"), removed, cas_text("shared")])?;
    crate::tests::loose_fixture(&db)?;
    let codec = blob::metadata(&db.db, &hash)?.unwrap().codec;
    db.delete(ids[0])?;
    db.delete(ids[1])?;
    let archive = tmp.path().join("history.tar");
    assert_eq!(export(&dir, &archive)?.blobs, 1);
    assert_eq!(db.reader()?.stats()?.blobs, 2);
    assert!(blob::path(&dir.join("blobs"), &hash, &codec).is_file());
    let restored = tmp.path().join("restored");
    restore(&archive, &restored)?;
    assert_eq!(inspect(&restored)?.blobs, 1);
    assert!(!blob::path(&restored.join("blobs"), &hash, &codec).exists());
    assert_eq!(Store::open(restored)?.load(ids[2])?.preview_text, "shared");
    Ok(())
}

#[test]
fn missing_history_and_corrupt_cas_never_create_or_publish() -> Result<()> {
    let root = tempdir()?;
    let dir = root.path().join("missing");
    assert!(inspect(&dir).is_err());
    assert!(!dir.exists());
    let mut db = Store::open(&dir)?;
    let item = cas_text("example");
    let hash = blake3::hash(&item.formats[0].data);
    db.insert_batch(&[item])?;
    let archive = root.path().join("backup.tar");
    let summary = export(&dir, &archive)?;
    let restored = root.path().join("restored");
    assert_eq!(restore(&archive, &restored)?, summary);
    assert!(restored.join(CONFIG).is_file());
    assert!(!restored.join(VAULT).exists());
    db.db.execute("UPDATE blobs SET ref_count=77", [])?;
    assert!(matches!(inspect(&dir), Err(Integrity(_))));
    db.db.execute("UPDATE blobs SET ref_count=0", [])?;
    let bad = root.path().join("inconsistent.tar");
    assert!(export(&dir, &bad).is_err());
    assert!(!bad.exists());
    db.db.execute("UPDATE blobs SET ref_count=1", [])?;
    crate::tests::loose_fixture(&db)?;
    let codec = blob::metadata(&db.db, &hash)?.unwrap().codec;
    let path = blob::path(&dir.join("blobs"), &hash, &codec);
    let mut bytes = fs::read(&path)?;
    bytes[0] ^= 1;
    fs::write(&path, bytes)?;
    assert!(inspect(&dir).is_err());
    fs::remove_file(path)?;
    let bad = root.path().join("missing.tar");
    assert!(export(&dir, &bad).is_err());
    assert!(!bad.exists());
    Ok(())
}

#[test]
fn tampering_or_truncation_leaves_empty_destination_unchanged() -> Result<()> {
    let root = tempdir()?;
    let dir = root.path();
    let _db = Store::open(dir)?;
    fs::write(dir.join(CONFIG), "theme = 'dark'")?;
    let archive = dir.join("backup.tar");
    export(dir, &archive)?;
    let mut bytes = fs::read(&archive)?;
    let dest = dir.join("empty");
    fs::create_dir(&dest)?;
    bytes[512] ^= 1;
    fs::write(&archive, &bytes)?;
    assert!(restore(&archive, &dest).is_err());
    bytes[512] ^= 1;
    fs::write(&archive, &bytes[..bytes.len() - 1])?;
    assert!(restore(&archive, &dest).is_err());
    assert_eq!(fs::read_dir(dest)?.count(), 0);
    Ok(())
}

#[test]
fn rejects_traversal_links_and_duplicate_members() -> Result<()> {
    let root = tempdir()?;
    for path in [
        "../outside",
        "/outside",
        "C:/outside",
        "blobs/00/00/../attack",
        "config.toml:extra",
    ] {
        assert!(safe_path(path).is_err());
    }
    for kind in [
        tar::EntryType::Symlink,
        tar::EntryType::Link,
        tar::EntryType::Regular,
    ] {
        let path = root.path().join("test.tar");
        let mut tar = tar::Builder::new(File::create(&path)?);
        let mut h = tar::Header::new_gnu();
        h.set_entry_type(kind);
        h.set_size(1);
        if !kind.is_file() {
            h.set_link_name("../outside")?;
        }
        for _ in 0..2 {
            tar.append_data(&mut h, CONFIG, &[0u8][..])?;
        }
        tar.finish()?;
        let dest = root.path().join("restored");
        let error = restore(&path, &dest).unwrap_err();
        if kind.is_file() {
            assert!(
                matches!(error, crate::StoreError::Io(e) if e.kind()==io::ErrorKind::AlreadyExists)
            );
        } else {
            assert!(matches!(error, Integrity(msg) if msg == crate::i18n::non_file()));
        }
        assert!(!dest.exists() && !root.path().join("outside").exists());
    }
    Ok(())
}

#[test]
fn backup_snapshot_pins_cas_against_another_process_until_archive_finishes() -> Result<()> {
    const CHILD: &str = "DITTORS_BACKUP_GC_CHILD";
    if std::env::var_os(CHILD).is_some() {
        let mut db = Store::open("live")?;
        assert_eq!(db.prune(1, 0, 0)?, 1);
        assert_eq!(db.gc()?, 0);
        return Ok(());
    }
    let dir = tempdir()?;
    let live = dir.path().join("live");
    let mut store = Store::open(&live)?;
    store.insert_batch(&[cas_text("still in archive"), cas_text("latest")])?;
    let destination = tempdir()?;
    let lease = snapshot(&live, destination.path())?;
    let output = std::process::Command::new(std::env::current_exe()?)
        .current_dir(dir.path())
        .arg("--exact")
        .arg(std::thread::current().name().unwrap())
        .env(CHILD, "1")
        .output()?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(store.reader()?.stats()?.clips, 1);
    assert_eq!(audit(destination.path(), &live, false, None)?.blobs, 2);
    drop(lease);
    assert_eq!(store.gc()?, 1);
    Ok(())
}
