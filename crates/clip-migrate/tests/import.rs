use std::{error::Error, path::Path};

use clip_migrate::import_ditto;
use clip_store::Store;
use rusqlite::Connection;

#[test]
fn application_import_yields_the_writer_and_resumes_after_cancellation()
-> Result<(), Box<dyn Error>> {
    use clip_migrate::{ImportError, ImportKind, import_into};
    let dir = tempfile::tempdir()?;
    let source = dir.path().join("Ditto.db");
    fixture(&source)?.execute_batch(
        "WITH RECURSIVE n(x) AS (VALUES(1) UNION ALL SELECT x+1 FROM n WHERE x<501)
         INSERT INTO Main(lID,mText) SELECT x,'合成样本' FROM n;
         INSERT INTO Data SELECT lID,lID,'CF_UNICODETEXT',X'2D4E0000' FROM Main;",
    )?;
    let original = std::fs::read(&source)?;
    let mut store = Store::open(dir.path().join("out"))?;
    let result = import_into(ImportKind::Ditto, &source, &mut store, None, |p, db| {
        if p.batches == 0 {
            return true;
        }
        assert_eq!(p.imported, 500);
        db.insert_batch(&[clip_core::model::ClipItem::text("并发捕获")])
            .unwrap();
        false
    });
    assert!(matches!(result, Err(ImportError::Cancelled)));
    let result = import_into(ImportKind::Ditto, &source, &mut store, None, |_, _| true)?;
    assert_eq!((result.existing, result.imported), (500, 1));
    assert_eq!(store.reader()?.stats()?.clips, 502);
    assert_eq!(std::fs::read(&source)?, original);
    let own = store.directory().join("history.db");
    assert!(matches!(
        import_into(ImportKind::Ditto, &own, &mut store, None, |_, _| true),
        Err(ImportError::SameFile)
    ));
    Ok(())
}

#[test]
fn healthy_retry_reports_progress_while_another_writer_is_busy() -> Result<(), Box<dyn Error>> {
    use clip_migrate::{ImportKind, import_into};
    for grouped in [false, true] {
        let dir = tempfile::tempdir()?;
        let source = dir.path().join("Ditto.db");
        let output = dir.path().join("out");
        let src = fixture(&source)?;
        src.execute_batch(
            "INSERT INTO Main(lID,mText) VALUES(1,'A');
             INSERT INTO Data VALUES (1,1,'CF_UNICODETEXT',X'41000000');",
        )?;
        if grouped {
            src.execute_batch(
                "INSERT INTO Main(lID,mText,bIsGroup,lParentID) VALUES(2,'root',1,-1),(3,'child',1,2);
                 UPDATE Main SET lParentID=3 WHERE lID=1;",
            )?;
        }
        drop(src);
        import_ditto(&source, &output, None, |_| {})?;
        let mut store = Store::open(&output)?;
        let other = Connection::open(output.join("history.db"))?;
        other.execute_batch("BEGIN IMMEDIATE")?;
        let mut pages = Vec::new();
        import_into(ImportKind::Ditto, &source, &mut store, None, |p, _| {
            pages.push((p.scanned, p.existing, p.imported));
            true
        })?;
        other.execute_batch("ROLLBACK")?;
        assert_eq!(pages, [(0, 0, 0), (1, 1, 0)]);
        if grouped {
            // A previous run may have committed the groups but not their links.
            other.execute_batch("UPDATE groups SET parent_id=NULL WHERE name='child'")?;
            import_ditto(&source, &output, None, |_| {})?;
            assert!(
                other
                    .prepare(
                        "SELECT 1 FROM groups c JOIN groups p ON c.parent_id=p.id
                 WHERE c.name='child' AND p.name='root'",
                    )?
                    .exists([])?
            );
        }
    }
    Ok(())
}

fn fixture(path: &Path) -> rusqlite::Result<Connection> {
    let db = Connection::open(path)?;
    db.execute_batch(
        "CREATE TABLE Main(
            lID INTEGER PRIMARY KEY, lDate INTEGER, mText TEXT, bIsGroup INTEGER DEFAULT 0,
            lParentID INTEGER DEFAULT -1, lDontAutoDelete INTEGER DEFAULT 0,
            QuickPasteText TEXT, lastPasteDate INTEGER,
            clipOrder REAL, clipGroupOrder REAL,
            stickyClipOrder REAL DEFAULT -2147483647,
            stickyClipGroupOrder REAL DEFAULT -2147483647
         );
         CREATE TABLE Data(
            lID INTEGER PRIMARY KEY, lParentID INTEGER, strClipBoardFormat TEXT, ooData BLOB
         );
         CREATE TABLE Types(lID INTEGER PRIMARY KEY, TypeText TEXT);
         INSERT INTO Types VALUES (1, 'CF_UNICODETEXT');",
    )?;
    Ok(db)
}

#[test]
fn latest_first_restores_groups_and_formats_idempotently() -> Result<(), Box<dyn Error>> {
    let dir = tempfile::tempdir()?;
    let source = dir.path().join("Ditto.db");
    let output = dir.path().join("out");
    fixture(&source)?.execute_batch(
        "INSERT INTO Main(lID, mText, bIsGroup, lParentID, lDate) VALUES
            (2, '子组', 1, 7, 1700000010), (7, '父组', 1, -1, 1700000020);
         INSERT INTO Main(lID, lDate, mText, lParentID, stickyClipOrder, stickyClipGroupOrder)
         VALUES (21, 1700000000, '组内条目', 2, 1.5, 8.25),
                (20, 1700000000, '根条目', -1, 3.75, -2147483647),
                (99, 1699999999, '更早的条目', -1, -2147483647, -2147483647);
         UPDATE Main SET lDontAutoDelete=1, QuickPasteText='alias', lastPasteDate=1700000004
            WHERE lID=21;
         INSERT INTO Data VALUES
            (101, 21, 'CF_UNICODETEXT', X'2D4E0000'),
            (108, 21, 'Vendor Format', X'00FF001700'),
            (102, 20, 'CF_UNICODETEXT', X'2D4E0000'),
            (103, 99, 'CF_TEXT', X'4100');",
    )?;

    let first = import_ditto(&source, &output, Some(1), |_| {})?;
    assert_eq!((first.scanned, first.imported, first.formats), (1, 1, 2));
    let db = Connection::open(output.join("history.db"))?;
    let id: i64 = db.query_row(
        "SELECT c.id FROM clips c JOIN groups child ON child.id=c.group_id
         JOIN groups parent ON parent.id=child.parent_id
         WHERE child.name='子组' AND parent.name='父组' AND parent.parent_id IS NULL
         AND c.quick_paste_key='alias' AND c.dont_auto_delete=1
         AND c.created_at_ms=1700000000000 AND c.last_used_at_ms=1700000004000
         AND c.is_sticky=1 AND c.sticky_order=8.25",
        [],
        |r| r.get(0),
    )?;
    let formats = Store::open(&output)?.formats(id)?;
    assert_eq!(formats.len(), 2);
    assert_eq!(formats[0].name, "Vendor Format");
    assert_eq!(formats[0].win_format_id, None);
    assert_eq!(formats[0].data, [0, 255, 0, 23, 0]);
    assert_eq!(formats[1].name, "CF_UNICODETEXT");
    assert_eq!(formats[1].win_format_id, Some(13));
    assert_eq!(formats[1].data, [0x2d, 0x4e, 0, 0]);

    let next = import_ditto(&source, &output, Some(2), |_| {})?;
    assert_eq!((next.existing, next.imported), (1, 1));
    let again = import_ditto(&source, &output, Some(2), |_| {})?;
    assert_eq!((again.existing, again.imported), (2, 0));
    assert_eq!(db.query_row(
        "SELECT count(*) FROM clips WHERE group_id IS NULL AND is_sticky=1 AND sticky_order=3.75",
        [], |r| r.get::<_, i64>(0))?, 1);
    assert_eq!(
        db.query_row("SELECT count(*) FROM groups", [], |r| r.get::<_, i64>(0))?,
        2
    );
    let stats = Store::open(&output)?.reader()?.stats()?;
    assert_eq!(
        (stats.clips, stats.blobs, stats.references, stats.raw_bytes),
        (2, 2, 3, 9)
    );
    Ok(())
}

#[test]
fn invalid_registered_format_names_skip_only_the_affected_clip() -> Result<(), Box<dyn Error>> {
    let dir = tempfile::tempdir()?;
    let source = dir.path().join("Ditto.db");
    let output = dir.path().join("out");
    let db = fixture(&source)?;
    for (id, name) in [
        (1, "a\0b".into()),
        (2, "😀".repeat(128)),
        (3, "a".repeat(255)),
    ] {
        db.execute("INSERT INTO Main(lID) VALUES(?)", [id])?;
        db.execute("INSERT INTO Data VALUES(?1,?1,?2,X'01')", (id, name))?;
    }
    drop(db);
    let report = import_ditto(&source, &output, None, |_| {})?;
    assert_eq!((report.imported, report.skipped), (1, 2));
    assert_eq!(Store::open(output)?.formats(1)?[0].name, "a".repeat(255));
    Ok(())
}

#[test]
fn missing_or_null_payload_skips_the_entire_row_and_continues() -> Result<(), Box<dyn Error>> {
    let dir = tempfile::tempdir()?;
    let source = dir.path().join("Ditto.db");
    let output = dir.path().join("out");
    fixture(&source)?.execute_batch(
        "INSERT INTO Main(lID, lDate, mText) VALUES
            (1, 1700000003, 'no formats'), (2, 1700000002, 'broken'), (3, 1700000001, 'ok');
         INSERT INTO Data VALUES (1, 2, 'bad', NULL), (2, 2, 'CF_TEXT', X'4200'),
                                 (3, 3, 'CF_TEXT', X'4300');",
    )?;
    let report = import_ditto(&source, &output, None, |_| {})?;
    assert_eq!((report.scanned, report.skipped, report.imported), (3, 2, 1));
    assert_eq!(
        (report.formats, report.raw_bytes, report.unique_bytes),
        (1, 2, 2)
    );
    let db = Connection::open(output.join("history.db"))?;
    let record = db.query_row(
        "SELECT count(*), sum(is_sticky), sum(total_bytes) FROM clips",
        [],
        |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
            ))
        },
    )?;
    assert_eq!(record, (1, 0, 2));
    let stats = Store::open(&output)?.reader()?.stats()?;
    assert_eq!(
        (stats.blobs, stats.references, stats.stored_bytes as u64),
        (1, 1, report.stored_bytes)
    );
    Ok(())
}

#[test]
fn legacy_fields_and_unicode_fallback_survive_uri_escaping() -> Result<(), Box<dyn Error>> {
    let dir = tempfile::tempdir()?;
    let source = dir.path().join("剪贴板 #20%.db");
    let output = dir.path().join("out");
    Connection::open(&source)?.execute_batch(
        "CREATE TABLE Main(lID INTEGER PRIMARY KEY, lDataID INTEGER, lDate INTEGER,
                           lShortCut INTEGER, stickyClipOrder REAL, mNote TEXT);
         CREATE TABLE Data(lParentID INTEGER, lTypeID INTEGER, ooData BLOB);
         CREATE TABLE Types(lID INTEGER PRIMARY KEY, TypeText TEXT);
         INSERT INTO Types VALUES (1,'CF_TEXT'), (13,'CF_UNICODETEXT');
         INSERT INTO Main VALUES (7, 42, 1700000001, 65, -2.5, '笔记'), (8, 43, 0, 0, 0, NULL);
         INSERT INTO Data VALUES (42, 13, X'2D4E87650000'), (42, 1, X'D6D0CEC400'),
                                 (43, 1, X'4100');",
    )?;
    let before = std::fs::read(&source)?;
    let p = import_ditto(&source, &output, None, |_| {})?;
    assert_eq!((p.imported, p.formats), (2, 3));
    let db = Connection::open(output.join("history.db"))?;
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM clips WHERE preview_text='中文' AND note='笔记'
         AND custom_hotkey='65' AND is_sticky=1 AND sticky_order=-2.5
         AND created_at_ms=1700000001000 AND last_used_at_ms=created_at_ms",
            [],
            |r| r.get::<_, i64>(0)
        )?,
        1
    );
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM clips WHERE preview_text='A' AND is_sticky=0",
            [],
            |r| r.get::<_, i64>(0)
        )?,
        1
    );
    assert_eq!(std::fs::read(&source)?, before);
    assert_eq!(std::fs::read_dir(dir.path())?.count(), 2);
    Ok(())
}

#[test]
fn refuses_output_aliases_and_pending_journals_before_writing() -> Result<(), Box<dyn Error>> {
    use clip_migrate::ImportError;
    let dir = tempfile::tempdir()?;
    let source = dir.path().join("Ditto.db");
    drop(fixture(&source)?);
    let alias = dir.path().join("history.db");
    std::fs::hard_link(&source, &alias)?;
    let before = std::fs::read(&source)?;
    assert!(matches!(
        import_ditto(&source, dir.path(), None, |_| {}),
        Err(ImportError::SameFile)
    ));
    let output = dir.path().join("other");
    std::fs::write(dir.path().join("Ditto.db-wal"), b"pending")?;
    assert!(matches!(
        import_ditto(&source, &output, None, |_| {}),
        Err(ImportError::PendingWal)
    ));
    std::fs::remove_file(dir.path().join("Ditto.db-wal"))?;
    let journal = dir.path().join("Ditto.db-journal");
    let mut header = [0u8; 1024];
    header[..8].copy_from_slice(&[0xd9, 0xd5, 0x05, 0xf9, 0x20, 0xa1, 0x63, 0xd7]);
    std::fs::write(&journal, header)?;
    assert!(matches!(
        import_ditto(&source, &output, None, |_| {}),
        Err(ImportError::PendingJournal)
    ));
    assert!(!output.exists());
    // SQLite's PERSIST mode invalidates a finished journal by zeroing its header.
    std::fs::write(journal, [0u8; 1024])?;
    assert_eq!(import_ditto(&source, &output, None, |_| {})?.scanned, 0);
    assert_eq!(std::fs::read(&source)?, before);
    Ok(())
}

#[test]
fn replacement_at_same_path_has_its_own_identity() -> Result<(), Box<dyn Error>> {
    let dir = tempfile::tempdir()?;
    let source = dir.path().join("Ditto.db");
    let output = dir.path().join("out");
    fixture(&source)?.execute_batch(
        "INSERT INTO Main(lID,mText) VALUES(1, 'old');
         INSERT INTO Data VALUES(1,1,'CF_TEXT',X'4100');",
    )?;
    assert_eq!(import_ditto(&source, &output, None, |_| {})?.imported, 1);
    Connection::open(&source)?
        .execute_batch("UPDATE Main SET mText='new'; UPDATE Data SET ooData=zeroblob(8192);")?;
    assert_eq!(import_ditto(&source, &output, None, |_| {})?.imported, 1);
    assert_eq!(Store::open(&output)?.reader()?.stats()?.clips, 2);
    Ok(())
}

#[test]
fn committed_pages_resume_after_destination_failure() -> Result<(), Box<dyn Error>> {
    let dir = tempfile::tempdir()?;
    let source = dir.path().join("Ditto.db");
    let output = dir.path().join("out");
    fixture(&source)?.execute_batch(
        "WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<501)
         INSERT INTO Main(lID,lDate,mText) SELECT i,i,'test' FROM n;
         INSERT INTO Data SELECT lID,lID,'CF_TEXT',X'4100' FROM Main;
         CREATE INDEX data_parent ON Data(lParentID);",
    )?;
    let store = Store::open(&output)?;
    let db = Connection::open(output.join("history.db"))?;
    db.execute_batch(
        "CREATE TRIGGER interrupt BEFORE INSERT ON import_map WHEN new.original_id=1
         BEGIN SELECT RAISE(ABORT,'simulated destination failure'); END;",
    )?;
    let mut pages = Vec::new();
    let result = import_ditto(&source, &output, None, |p| pages.push(p.scanned));
    assert!(matches!(result, Err(clip_migrate::ImportError::Store(_))));
    assert_eq!(pages, [500]);
    assert_eq!(store.reader()?.stats()?.references, 500);

    db.execute_batch("DROP TRIGGER interrupt;")?;
    pages.clear();
    let p = import_ditto(&source, &output, None, |p| pages.push(p.scanned))?;
    assert_eq!(pages, [500, 501]);
    assert_eq!((p.existing, p.imported, p.stored_bytes), (500, 1, 0));
    let stats = store.reader()?.stats()?;
    assert_eq!((stats.clips, stats.blobs, stats.references), (501, 1, 501));
    Ok(())
}

#[test]
fn multi_megabyte_records_share_bounded_pages_and_resume() -> Result<(), Box<dyn Error>> {
    let dir = tempfile::tempdir()?;
    let source = dir.path().join("Ditto.db");
    let output = dir.path().join("out");
    fixture(&source)?.execute_batch(
        "INSERT INTO Main(lID,lDate) VALUES (1,1),(2,2),(3,3),(4,4),(5,5),(6,6);
         INSERT INTO Data SELECT lID,lID,'Private',zeroblob(2200000+lID) FROM Main;",
    )?;
    let p = import_ditto(&source, &output, None, |_| {})?;
    assert_eq!((p.imported, p.skipped, p.batches), (6, 0, 2));
    assert!(p.peak_batch_bytes <= 8 * 1024 * 1024);
    let store = Store::open(&output)?;
    for id in 1..=6 {
        assert_eq!(
            store.formats(id)?[0].data.len(),
            2_200_000 + (7 - id) as usize
        );
    }
    let retry = import_ditto(&source, &output, None, |_| {})?;
    assert_eq!((retry.imported, retry.existing), (0, 6));
    Ok(())
}

#[test]
fn streaming_and_webp_round_trip_through_shared_cas_and_gc() -> Result<(), Box<dyn Error>> {
    let dir = tempfile::tempdir()?;
    let source = dir.path().join("Ditto.db");
    let output = dir.path().join("out");
    let db = fixture(&source)?;
    let mut dib = vec![0; 40 + 64 * 64 * 3];
    dib[0] = 40;
    dib[4] = 64;
    dib[8] = 64;
    dib[12] = 1;
    dib[14] = 24;
    // A two-axis gradient benefits from lossless WebP prediction over byte runs.
    for (index, pixel) in dib[40..].as_chunks_mut::<3>().0.iter_mut().enumerate() {
        let (x, y) = ((index % 64) as u8, (index / 64) as u8);
        *pixel = [x, y, x + y];
    }
    let data: Vec<u8> = (0..=255).cycle().take(131077).collect();
    db.execute_batch("INSERT INTO Main(lID) VALUES(1), (2);")?;
    db.execute(
        "INSERT INTO Data VALUES(1,1,'CF_DIB',?1), (2,2,'CF_DIB',?1),
                                        (3,1,'Private',?2)",
        (&dib, &data),
    )?;
    drop(db);
    let p = import_ditto(&source, &output, None, |_| {})?;
    assert_eq!(p.raw_bytes, (2 * dib.len() + data.len()) as u64);
    assert_eq!(p.unique_bytes, (dib.len() + data.len()) as u64);
    assert!(p.webp_bytes > 0 && p.stored_bytes > p.webp_bytes);
    let mut store = Store::open(&output)?;
    let formats = store.formats(2)?;
    assert_eq!(formats[0].data, data);
    assert_eq!(formats[1].data, dib);
    assert!(store.delete(2)?);
    assert_eq!(store.gc()?, 1);
    assert_eq!(store.formats(1)?[0].data, dib);
    assert!(store.delete(1)?);
    assert_eq!(store.gc()?, 1);
    Ok(())
}

#[test]
fn cycles_orphans_and_malformed_metadata_stay_local() -> Result<(), Box<dyn Error>> {
    let dir = tempfile::tempdir()?;
    let source = dir.path().join("Ditto.db");
    let output = dir.path().join("out");
    fixture(&source)?.execute_batch(
        "INSERT INTO Main(lID,bIsGroup,lParentID,mText) VALUES
            (1,1,2,'a'), (2,1,1,'b'), (3,1,99,'orphan'), (4,1,3,'child'),
            (5,1,-1,X'FF'), (6,0,77,'valid'), (7,0,1,CAST(X'FF' AS TEXT));
         INSERT INTO Data VALUES(1,6,'CF_TEXT',X'4100'), (2,7,'CF_TEXT',X'4200');",
    )?;
    let p = import_ditto(&source, &output, None, |_| {})?;
    assert_eq!(
        (p.groups, p.skipped_groups, p.imported, p.skipped),
        (4, 1, 1, 1)
    );
    let db = Connection::open(output.join("history.db"))?;
    assert_eq!(
        db.query_row(
            "SELECT name FROM groups WHERE parent_id IS NOT NULL",
            [],
            |r| r.get::<_, String>(0)
        )?,
        "child"
    );
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM clips WHERE group_id IS NULL",
            [],
            |r| r.get::<_, i64>(0)
        )?,
        1
    );
    Ok(())
}

#[test]
fn oversized_descriptions_are_archived_outside_paste_formats() -> Result<(), Box<dyn Error>> {
    for encoding in ["UTF-8", "UTF-16le", "UTF-16be"] {
        let dir = tempfile::tempdir()?;
        let source = dir.path().join("Ditto.db");
        let output = dir.path().join("out");
        let db = Connection::open(&source)?;
        db.pragma_update(None, "encoding", encoding)?;
        db.execute_batch(
            "CREATE TABLE Main(lID INTEGER PRIMARY KEY, mText TEXT, mNote TEXT);
             CREATE TABLE Data(lParentID INTEGER, strClipBoardFormat TEXT, ooData BLOB);
             INSERT INTO Data VALUES(1,'CF_TEXT',X'4100');",
        )?;
        let text = "中文😀".repeat(9000);
        db.execute("INSERT INTO Main VALUES(1,?1,?1)", [&text])?;
        drop(db);
        let p = import_ditto(&source, &output, None, |_| {})?;
        assert_eq!((p.imported, p.formats, p.raw_bytes), (1, 1, 2));
        let mut store = Store::open(&output)?;
        assert_eq!(store.formats(1)?.len(), 1);
        let db = Connection::open(output.join("history.db"))?;
        let expected: Vec<u8> = match encoding {
            "UTF-16le" => text.encode_utf16().flat_map(u16::to_le_bytes).collect(),
            "UTF-16be" => text.encode_utf16().flat_map(u16::to_be_bytes).collect(),
            _ => text.as_bytes().to_vec(),
        };
        let hash = blake3::hash(&expected).to_hex().to_string();
        assert_eq!(
            db.query_row(
                "SELECT count(*) FROM import_fields WHERE blob_hash=?",
                [&hash],
                |r| r.get::<_, i64>(0)
            )?,
            2
        );
        assert_eq!(
            db.query_row(
                "SELECT preview_text FROM clips WHERE note=preview_text",
                [],
                |r| r.get::<_, String>(0)
            )?,
            text.chars().take(2000).collect::<String>()
        );
        // Simulate a missing legacy field in an otherwise packed profile.
        db.execute(
            "UPDATE blobs SET pack_id=NULL,pack_offset=NULL WHERE hash=?",
            [&hash],
        )?;
        let retry = import_ditto(&source, &output, None, |_| {})?;
        assert_eq!((retry.existing, retry.imported), (1, 0));
        assert_eq!(clip_store::backup::inspect(&output)?.blobs, 2);
        assert!(store.delete(1)?);
        assert_eq!(store.gc()?, 2);
    }
    Ok(())
}

#[test]
fn indexed_and_unindexed_sources_preserve_distinct_ids_and_format_order()
-> Result<(), Box<dyn Error>> {
    for index in [
        "",
        "CREATE INDEX parents ON Data(lParentID,lID);",
        "CREATE INDEX partial ON Data(lParentID) WHERE lID<5;",
    ] {
        let dir = tempfile::tempdir()?;
        let source = dir.path().join("Ditto.db");
        let output = dir.path().join("out");
        let db = Connection::open(&source)?;
        db.execute_batch(
            "CREATE TABLE Main(lID INTEGER, lDate INTEGER, lDataID INTEGER);
             CREATE TABLE Data(lID INTEGER, lParentID INTEGER, strClipBoardFormat TEXT, ooData BLOB);
             INSERT INTO Main VALUES(99,2,42),(7,1,NULL);
             INSERT INTO Data VALUES(5,42,'second',X'02'),(12,7,'other',X'03'),(6,42,'first',X'01');",
        )?;
        db.execute_batch(index)?;
        drop(db);
        let before = std::fs::read(&source)?;
        let p = import_ditto(&source, &output, None, |_| {})?;
        assert_eq!((p.imported, p.formats), (2, 3));
        let store = Store::open(&output)?;
        let formats = store.formats(1)?;
        assert_eq!(formats[0].data, [1]);
        assert_eq!(formats[1].data, [2]);
        assert_eq!(store.formats(2)?[0].data, [3]);
        assert_eq!(import_ditto(&source, &output, None, |_| {})?.existing, 2);
        assert_eq!(std::fs::read(&source)?, before);
    }
    Ok(())
}

#[test]
fn long_import_indexes_payload_beyond_the_ditto_title() -> Result<(), Box<dyn Error>> {
    let dir = tempfile::tempdir()?;
    let source = dir.path().join("Ditto.db");
    let output = dir.path().join("out");
    let text = format!("short title{}migration-needle", "句".repeat(65_000));
    let bytes = clip_core::model::ClipItem::text(&text)
        .formats
        .remove(0)
        .data;
    let db = fixture(&source)?;
    db.execute("INSERT INTO Main(lID,mText) VALUES(1,'short title')", [])?;
    db.execute("INSERT INTO Data VALUES(1,1,'CF_UNICODETEXT',?)", [bytes])?;
    drop(db);
    import_ditto(&source, &output, None, |_| {})?;
    let reader = Store::open(output)?.reader()?;
    let query = clip_core::query::Query::parse("migration-needle").unwrap();
    let hits = reader.search(&query, 20)?.hits;
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].preview_text, "short title");
    Ok(())
}

#[test]
fn only_losslessly_reconstructible_ditto_text_is_inline() -> Result<(), Box<dyn Error>> {
    let dir = tempfile::tempdir()?;
    let source = dir.path().join("Ditto.db");
    let output = dir.path().join("out");
    fixture(&source)?.execute_batch(
        "ALTER TABLE Main ADD COLUMN lDataID INTEGER;
         INSERT INTO Main(lID,mText,lDataID) VALUES
           (5,'中',NULL),(4,'',42),(3,'title',NULL),(2,'中',NULL),(1,'中',NULL);
         INSERT INTO Data VALUES
           (1,5,'CF_UNICODETEXT',X'2D4E0000'),(2,42,'CF_UNICODETEXT',X'2D4E0000'),
           (3,3,'CF_UNICODETEXT',X'2D4E0000'),(4,2,'CF_UNICODETEXT',X'2D4E00000000'),
           (5,1,'Private',X'FF'),(6,1,'CF_UNICODETEXT',X'2D4E0000');",
    )?;
    let report = import_ditto(&source, &output, None, |_| {})?;
    assert_eq!(
        (report.imported, report.formats, report.raw_bytes),
        (5, 6, 23)
    );
    let store = Store::open(&output)?;
    for id in 1..=5 {
        let formats = store.formats(id)?;
        assert_eq!(formats[0].name, "CF_UNICODETEXT");
        assert_eq!(
            formats[0].data,
            if id == 4 {
                vec![45, 78, 0, 0, 0, 0]
            } else {
                vec![45, 78, 0, 0]
            }
        );
    }
    assert_eq!(store.formats(5)?[1].data, [255]);
    let both = clip_core::query::Query::parse("title 中")?;
    assert_eq!(store.reader()?.search(&both, 20)?.hits[0].id, 3);
    assert_eq!(store.reader()?.stats()?.references, 4);
    assert_eq!(import_ditto(&source, &output, None, |_| {})?.existing, 5);
    Ok(())
}

#[test]
fn a_shadowed_rowid_must_not_swap_payloads() -> Result<(), Box<dyn Error>> {
    let dir = tempfile::tempdir()?;
    let source = dir.path().join("Ditto.db");
    let output = dir.path().join("out");
    fixture(&source)?.execute_batch(
        "DROP TABLE Data; CREATE TABLE Data(lID INTEGER PRIMARY KEY,lParentID INTEGER,strClipBoardFormat TEXT,ooData BLOB,rowid INTEGER);
         INSERT INTO Main(lID) VALUES(1),(2);
         INSERT INTO Data VALUES(1,1,'CF_TEXT',X'4100',2),(2,2,'CF_TEXT',X'4200',1);",
    )?;
    let report = import_ditto(&source, &output, None, |_| {})?;
    assert_eq!(report.imported, 2);
    assert_eq!(Store::open(output)?.formats(1)?[0].data, b"B\0");
    Ok(())
}

#[test]
fn oversized_record_commits_alone_and_retries_repair_missing_objects() -> Result<(), Box<dyn Error>>
{
    let dir = tempfile::tempdir()?;
    let source = dir.path().join("Ditto.db");
    let output = dir.path().join("out");
    fixture(&source)?.execute_batch(
        "INSERT INTO Main(lID,mText) VALUES (3,'a'),(2,'b'),(1,'c');
         INSERT INTO Data VALUES (3,3,'custom',X'41'), (2,2,'custom',zeroblob(8388609)),
            (4,2,'custom2',X'99'), (1,1,'custom',X'43');",
    )?;
    let mut commits = Vec::new();
    let first = import_ditto(&source, &output, None, |p| commits.push(p.imported))?;
    assert_eq!(commits, [1, 2, 3]);
    assert_eq!(first.oversized_batches, 1);
    assert!(first.peak_batch_bytes > 8 * 1024 * 1024);
    assert_eq!(first.formats, 4);
    let db = Connection::open(output.join("history.db"))?;
    let (id, hash): (i64, String) = db.query_row(
        "SELECT clip_id,hash FROM import_map JOIN clip_formats USING(clip_id)
         JOIN blobs ON hash=blob_hash WHERE original_id=2 AND blobs.raw_size>8388608",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    // A referenced record can be missing even when the segment still exists.
    db.execute(
        "UPDATE blobs SET pack_offset=pack_offset+100000000 WHERE hash=?",
        [&hash],
    )?;
    assert!(Store::open(&output)?.formats(id).is_err());
    let retry = import_ditto(&source, &output, None, |_| {})?;
    assert_eq!((retry.imported, retry.existing), (0, 3));
    let formats = Store::open(&output)?.formats(id)?;
    assert_eq!(formats[0].data, [0x99]);
    assert_eq!(formats[1].data, vec![0; 8388609]);
    assert_eq!(std::fs::read_dir(output.join("import-staging"))?.count(), 0);
    Ok(())
}

#[test]
fn compact_source_metadata_keeps_long_ditto_titles_and_group_notes() -> Result<(), Box<dyn Error>> {
    let dir = tempfile::tempdir()?;
    let source = dir.path().join("Ditto.db");
    let output = dir.path().join("out");
    let db = fixture(&source)?;
    let title = format!("{}tail", "文".repeat(clip_core::model::PREVIEW_CHARS));
    db.execute_batch(
        "ALTER TABLE Main ADD COLUMN mNote TEXT;
         INSERT INTO Main(lID,mText,bIsGroup,mNote) VALUES(1,'group',1,'group note');
         INSERT INTO Data VALUES(1,2,'CF_UNICODETEXT',X'41000000');",
    )?;
    db.execute(
        "INSERT INTO Main(lID,mText,lParentID) VALUES (2,?,1)",
        [&title],
    )?;
    drop(db);
    let p = import_ditto(&source, &output, None, |_| {})?;
    assert_eq!((p.groups, p.imported), (1, 1));
    let db = Connection::open(output.join("history.db"))?;
    let metadata = |id: i64| -> Result<serde_json::Value, Box<dyn Error>> {
        let json: String = db.query_row(
            "SELECT metadata FROM import_map WHERE original_id=?",
            [id],
            |r| r.get(0),
        )?;
        Ok(serde_json::from_str(&json)?)
    };
    assert_eq!(metadata(1)?["note"], "group note");
    assert_eq!(metadata(2)?["mText"], title);
    Ok(())
}

#[test]
fn ditto_type_filters_use_plain_body_and_keep_the_display_title() -> Result<(), Box<dyn Error>> {
    use clip_core::{model::ClipFormat, query::Query};
    let dir = tempfile::tempdir()?;
    let source = dir.path().join("Ditto.db");
    let out = dir.path().join("out");
    let db = fixture(&source)?;
    for (id, title, body) in [
        (1, "网址书签", "https://example.org/needle"),
        (2, "函数示例", "fn needle() {}"),
        (3, "https://example.org/false", "ordinary needle"),
        (4, "fn false_match() {}", "second needle"),
        (5, "标题 =>", "plain needle"),
        (6, "https://example.org/needle", "example.org/needle"),
    ] {
        db.execute(
            "INSERT INTO Main(lID,mText) VALUES(?,?)",
            rusqlite::params![id, title],
        )?;
        let mut data = ClipFormat::unicode(body).data;
        if id >= 5 {
            data.extend_from_slice(&[0; 32]);
        }
        db.execute(
            "INSERT INTO Data VALUES(?,?,'CF_UNICODETEXT',?)",
            rusqlite::params![id, id, data],
        )?;
    }
    drop(db);
    import_ditto(&source, &out, None, |_| {})?;
    for old_profile in [false, true] {
        if old_profile {
            let db = Connection::open(out.join("history.db"))?;
            db.execute_batch(
                "DROP TRIGGER clips_flags_au;
                 CREATE TRIGGER clips_flags_au AFTER UPDATE OF preview_text, primary_kind ON clips
                 BEGIN UPDATE clips SET flags=-1 WHERE id=new.id; END;
                 UPDATE clips SET flags=3;",
            )?;
        }
        let reader = Store::open(&out)?.reader()?;
        for (query, title) in [
            ("type:link needle", "网址书签"),
            ("type:code needle", "函数示例"),
        ] {
            let hits = reader.search(&Query::parse(query)?, 20)?.hits;
            assert_eq!(hits.len(), 1, "{query}");
            assert_eq!(hits[0].preview_text, title);
        }
    }
    Ok(())
}
