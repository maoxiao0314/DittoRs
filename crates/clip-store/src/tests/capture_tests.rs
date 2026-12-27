use super::*;

#[test]
fn ten_rapid_captures_keep_every_distinct_full_text() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut db = Store::open(dir.path())?;
    for i in 0..10 {
        let mut clip = ClipItem::text(&format!("{}{i}", "x".repeat(PREVIEW_CHARS)));
        clip.created_at_ms = 100;
        clip.last_used_at_ms = 100;
        db.capture(&clip)?;
    }
    assert_eq!(db.reader()?.stats()?.clips, 10);
    Ok(())
}

#[test]
fn staged_text_upgrades_formats_and_later_recopy_replaces_stale_html() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut db = Store::open(dir.path())?;
    let mut plain = ClipItem::text("你好\r\nworld");
    plain.note = "retain".into();
    plain.dont_auto_delete = true;
    let id = db.capture(&plain)?;
    let mut rich = ClipItem::text("你好\nworld");
    rich.source_app = Some("Browser.exe".into());
    rich.created_at_ms = plain.created_at_ms;
    rich.last_used_at_ms = plain.created_at_ms;
    rich.primary_kind = FormatKind::Html;
    rich.formats.push(ClipFormat {
        name: "HTML Format".into(),
        win_format_id: None,
        data: b"v1".to_vec(),
        priority: 2,
    });
    assert_eq!(db.capture(&rich)?, id);
    rich.formats[1].data = b"v2".to_vec();
    assert_eq!(db.capture(&rich)?, id);
    assert_eq!(db.capture(&plain)?, id);
    let merged = db.load(id)?;
    assert_eq!(merged.source_app.as_deref(), Some("Browser.exe"));
    assert_eq!(merged.primary_kind, FormatKind::Html);
    assert_eq!(merged.formats.len(), 2);
    assert_eq!(merged.formats[0].data, b"v2");
    assert_eq!(db.reader()?.stats()?.references, 2);
    db.capture(&ClipItem::text("newer"))?;
    drop(db);
    let mut db = Store::open(dir.path())?;
    plain.created_at_ms += 3000;
    plain.last_used_at_ms = plain.created_at_ms;
    assert_eq!(db.capture(&plain)?, id);
    assert_eq!(db.latest_id()?, Some(id));
    assert_eq!(ids(&db.reader()?, "")[0], id);
    let refreshed = db.load(id)?;
    assert!(refreshed.source_app.is_none());
    assert!(refreshed.dont_auto_delete);
    assert_eq!(refreshed.note, "retain");
    assert_eq!(refreshed.primary_kind, FormatKind::Text);
    assert_eq!(refreshed.formats.len(), 1);
    db.gc()?;
    let stats = db.reader()?.stats()?;
    assert_eq!((stats.references, stats.blobs, stats.clips), (0, 0, 2));
    db.edit_text(id, "replacement", false)?;
    assert_ne!(db.capture(&plain)?, id);
    assert_eq!(db.load(id)?.preview_text, "replacement");
    Ok(())
}

#[test]
fn capture_normalizes_file_order_without_rewriting_drop_payload() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut db = Store::open(dir.path())?;
    let files = |paths: [&str; 2]| {
        let mut data = vec![0; 20];
        data[0] = 20;
        data[16] = 1;
        data.extend(
            format!("{}\0{}\0\0", paths[0], paths[1])
                .encode_utf16()
                .flat_map(u16::to_le_bytes),
        );
        ClipItem {
            primary_kind: FormatKind::Files,
            file_paths: paths.map(str::to_owned).into(),
            formats: vec![ClipFormat {
                name: "CF_HDROP".into(),
                data,
                win_format_id: Some(15),
                priority: 1,
            }],
            ..Default::default()
        }
    };
    let id = db.capture(&files(["C:/demo/one", "C:/demo/two"]))?;
    let reverse = files([r"C:\demo\two", r"C:\demo\one"]);
    assert_eq!(db.capture(&reverse)?, id);
    assert_eq!(db.formats(id)?[0].data, reverse.formats[0].data);
    assert_ne!(db.capture(&files(["C:/demo/one", "C:/demo/three"]))?, id);
    Ok(())
}

#[test]
fn capture_preserves_ambiguous_truncated_and_excessive_file_lists() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut db = Store::open(dir.path())?;
    let files = |wide: bool, names: &[u8]| {
        let mut data = vec![0; 20];
        data[0] = 20;
        data[16] = u8::from(wide);
        data.extend_from_slice(names);
        ClipItem {
            primary_kind: FormatKind::Files,
            formats: vec![ClipFormat {
                name: "CF_HDROP".into(),
                data,
                win_format_id: Some(15),
                priority: 1,
            }],
            ..Default::default()
        }
    };
    let excessive = |name: &[u8]| {
        let mut names = name.repeat(65_537);
        names.push(0);
        files(false, &names)
    };
    for (a, b) in [
        (files(false, b"C:/\x80\0\0"), files(false, b"C:/\x81\0\0")),
        (
            files(true, &[1, 216, 0, 0, 0, 0]),
            files(true, &[2, 216, 0, 0, 0, 0]),
        ),
        (files(false, b"a\0partial"), files(false, b"a\0other")),
        (excessive(b"a/b\0"), excessive(b"a\\b\0")),
    ] {
        let id = db.capture(&a)?;
        assert_ne!(db.capture(&b)?, id);
        assert_eq!(db.capture(&a)?, id);
        assert_eq!(db.formats(id)?[0].data, a.formats[0].data);
    }
    Ok(())
}

#[test]
fn recopy_promotes_legacy_capture_even_with_tied_clock_and_leaves_imports_alone() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut db = Store::open(dir.path())?;
    let [a, b, c] = ["first", "second", "third"].map(|text| ClipItem {
        created_at_ms: 100,
        last_used_at_ms: 100,
        ..ClipItem::text(text)
    });
    let legacy = db.insert_batch(&[a.clone(), b.clone()])?;
    db.db
        .execute("INSERT INTO import_sources(id,name) VALUES(1,'sample')", [])?;
    db.db.execute(
        "INSERT INTO import_map(source,original_id,metadata,clip_id) VALUES (1,1,'{}',?)",
        [legacy[1]],
    )?;
    assert_eq!(db.capture(&a)?, legacy[0]);
    assert_eq!(db.latest_id()?, Some(legacy[0]));
    let copied = db.capture(&b)?;
    assert_ne!(copied, legacy[1]);
    assert_eq!(db.latest_id()?, Some(copied));
    let third = db.capture(&c)?;
    assert_eq!(db.capture(&b)?, copied);
    assert_eq!(
        ids(&db.reader()?, ""),
        [copied, third, legacy[0], legacy[1]]
    );
    assert!(db.delete(copied)?);
    assert_ne!(db.capture(&b)?, copied);
    Ok(())
}

#[test]
fn long_text_fts_and_like_find_tail_without_expanding_preview() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut store = Store::open(dir.path())?;
    let text = format!("startneedle{}endneedle尾词", "a".repeat(65_006));
    assert_eq!(text.chars().count(), 65_028);
    let id = store.capture(&ClipItem::text(&text))?;
    let reader = store.reader()?;
    for query in ["startneedle", "endneedle", "尾词", "startneedle 尾词"] {
        let result = search(&reader, query);
        assert_eq!(result.hits.len(), 1, "{query}");
        assert_eq!(result.hits[0].preview_text.chars().count(), PREVIEW_CHARS);
    }
    let edit = format!("{}边界outside", "中".repeat(131_070));
    store.edit_text(id, &edit, false)?;
    assert!(ids(&reader, "endneedle").is_empty());
    assert_eq!(ids(&reader, "边界"), [id]);
    assert!(ids(&reader, "outside").is_empty());
    assert_eq!(store.editable_text(id)?, edit);
    store.edit_text(id, "short", false)?;
    assert!(ids(&reader, "边界").is_empty());
    Ok(())
}

#[test]
fn existing_long_text_is_backfilled_once_and_secrets_stay_out_of_search() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut store = Store::open(dir.path())?;
    let sample = format!("{}upgrade-tail", "中文".repeat(2048));
    let secret = format!("sensitive-marker {} password=fake-test", " ".repeat(3000));
    let mut titled = ClipItem::text("abc");
    titled.preview_text = format!("abc unique-title {}", " ".repeat(PREVIEW_CHARS));
    let mut short = ClipItem::text("short-body");
    short.preview_text = "short-title".into();
    let damaged = ClipItem::text(&"unreadable".repeat(512));
    let missing = blob::path(
        &dir.path().join("blobs"),
        &blake3::hash(&damaged.formats[0].data),
        "zstd",
    );
    let inserted = store.insert_batch(&[
        ClipItem::text(&sample),
        ClipItem::text(&secret),
        ClipItem::text("sensitive-marker password=fake-test"),
        titled,
        short,
        damaged,
    ])?;
    let id = inserted[0];
    let reader = store.reader()?;
    assert_eq!(ids(&reader, "unique-title"), [inserted[3]]);
    assert!(ids(&reader, "sensitive-marker").is_empty());
    loose_fixture(&store)?;
    std::fs::remove_file(missing)?;
    drop(reader);
    // Recreate the pre-upgrade table shape around real CAS objects.
    store.db.execute_batch("DROP TRIGGER clips_ai; DROP TRIGGER clips_ad; DROP TRIGGER clips_au;
        DROP TABLE clips_fts; ALTER TABLE clips DROP COLUMN search_body; ALTER TABLE clips DROP COLUMN index_text;
        DROP TABLE import_fields; DROP TABLE import_map; DROP TABLE import_sources; PRAGMA user_version=0;")?;
    drop(store);
    for _ in 0..2 {
        let store = Store::open(dir.path())?;
        let reader = store.reader()?;
        assert_eq!(ids(&reader, "upgrade-tail"), [id]);
        assert_eq!(ids(&reader, "short-body short-title"), [inserted[4]]);
        assert!(ids(&reader, "unreadable").is_empty());
        assert!(backup::inspect(dir.path()).is_err());
        assert!(ids(&reader, "sensitive-marker").is_empty());
        assert!(ids(&reader, "fa").is_empty());
        assert_eq!(store.editable_text(id)?, sample);
        store.db.execute(
            "INSERT INTO clips_fts(clips_fts,rank) VALUES ('integrity-check',1)",
            [],
        )?;
    }
    Ok(())
}

fn import_row(id: i64) -> import::SourceRow {
    import::SourceRow {
        id,
        parent: None,
        metadata: "{}".into(),
        large_fields: vec![],
    }
}

#[test]
fn imported_unicode_roundtrips_without_files_and_preserves_noncanonical_payloads() -> Result<()> {
    let root = tempfile::tempdir()?;
    let path = root.path().join("source");
    let mut store = Store::open(&path)?;
    let item = ClipItem::text("剪贴板\r\n📋");
    let mut padded = item.clone();
    padded.formats[0].data.extend([0, 0]);
    let batch = store.import_batch("archive")?;
    batch.item(import_row(1), item.clone())?;
    batch.item(import_row(2), padded.clone())?;
    batch.commit()?;
    assert_eq!(backup::inspect(&path)?.blobs, 1);
    assert!(store.merge_source(1)?.formats == item.formats);
    assert!(store.formats(2)? == padded.formats);
    let details = store.reader()?.details(1)?;
    assert_eq!(details.text, item.preview_text);
    assert_eq!(details.formats[0].name, "CF_UNICODETEXT");
    fs::write(path.join("config.toml"), "")?;
    let archive = root.path().join("backup.tar");
    let restored = root.path().join("restored");
    let summary = backup::export(&path, &archive)?;
    assert_eq!(backup::restore(&archive, &restored)?, summary);
    let mut restored = Store::open(restored)?;
    assert!(restored.load(1)?.formats == item.formats);
    assert!(restored.load(2)?.formats == padded.formats);
    let captured = restored.capture(&item)?;
    assert_ne!(captured, 1);
    assert_eq!(restored.capture(&item)?, captured);
    assert_eq!(
        restored.reader()?.details(captured)?.content_hash,
        details.content_hash
    );
    assert!(restored.load_for_paste(1, true)?.formats == item.formats);
    restored.edit_text(1, "replacement", false)?;
    assert_eq!(restored.editable_text(1)?, "replacement");
    assert_eq!(ids(&restored.reader()?, "replacement"), [1]);
    Ok(())
}

#[test]
fn ten_thousand_imports_keep_fts_like_and_resume_identity() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut store = Store::open(dir.path())?;
    let batch = store.import_batch("synthetic")?;
    for i in 1..=10_000 {
        batch.item(import_row(i), ClipItem::text(&format!("条目 {i:05}")))?;
    }
    batch.commit()?;
    store.release_memory()?;
    assert_eq!(fs::metadata(dir.path().join("history.db-wal"))?.len(), 0);
    let reader = store.reader()?;
    assert_eq!(ids(&reader, "09999"), [9999]);
    assert_eq!(search(&reader, "条目").hits.len(), 20);
    let stats = reader.stats()?;
    assert_eq!(stats.blobs, 0);
    assert_eq!((stats.raw_bytes, stats.stored_bytes), (180000, 120000));
    // Every new clipboard value misses capture_keys. This fallback runs under
    // the SQLite writer lock, even if all ten thousand entries are imports.
    let mut adoption = store.db.prepare(capture::ADOPT_EXACT)?;
    let hash = blake3::hash(b"new capture");
    assert!(!adoption.exists(rusqlite::params![hash.to_hex().as_str(), hash.as_bytes()])?);
    let steps = adoption.get_status(rusqlite::StatementStatus::VmStep);
    assert!(steps < 500, "capture miss took {steps} steps");
    drop(adoption);
    // Rechecking group links on retry must not walk the 10,000 clip mappings.
    let mut links = store.db.prepare(import::GROUP_LINKS_PENDING)?;
    assert!(!links.exists(["synthetic"])?);
    let steps = links.get_status(rusqlite::StatementStatus::VmStep);
    assert!(steps < 500, "group check took {steps} steps");
    drop(links);
    assert!(store.import_batch("synthetic")?.contains(10000)?);
    assert!(!store.import_batch("other")?.contains(10000)?);
    Ok(())
}

#[test]
fn unversioned_imports_migrate_once_with_source_identity_and_blob_references() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut store = Store::open(dir.path())?;
    let item = cas_text("old format");
    store.insert_batch(std::slice::from_ref(&item))?;
    loose_fixture(&store)?;
    store.db.execute_batch(
        "DROP TABLE import_fields; DROP TABLE import_map; DROP TABLE IF EXISTS import_sources;
         CREATE TABLE import_map (source TEXT,original_id INTEGER,original_parent INTEGER,
           metadata TEXT,clip_id INTEGER,group_id INTEGER,PRIMARY KEY(source,original_id)) WITHOUT ROWID;
         CREATE TABLE import_fields (source TEXT,original_id INTEGER,name TEXT,blob_hash TEXT,
           PRIMARY KEY(source,original_id,name),
           FOREIGN KEY(source,original_id) REFERENCES import_map(source,original_id)) WITHOUT ROWID;
         INSERT INTO import_map VALUES('v060',42,NULL,'{}',1,NULL);
         INSERT INTO import_fields SELECT 'v060',42,'description',hash FROM blobs;
         UPDATE blobs SET ref_count=ref_count+1;
         PRAGMA user_version=0;"
    )?;
    drop(store);
    let archive = dir.path().join("legacy.tar");
    let restore = dir.path().join("restored");
    backup::export(dir.path(), &archive)?;
    backup::restore(&archive, &restore)?;
    for _ in 0..2 {
        let mut store = Store::open(&restore)?;
        assert_eq!(
            store
                .db
                .query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))?,
            2
        );
        assert!(store.import_batch("v060")?.contains(42)?);
        assert!(store.load(1)?.formats == item.formats);
        assert_eq!(backup::inspect(&restore)?.blobs, 1);
    }
    let mut store = Store::open(&restore)?;
    assert!(store.delete(1)?);
    assert_eq!(store.gc()?, 1);
    assert!(!store.import_batch("v060")?.contains(42)?);
    Ok(())
}

#[test]
fn short_and_incompressible_formats_never_expand_in_packs_or_backups() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("source");
    let mut store = Store::open(&path)?;
    let mut noise = vec![0; 1_200_000];
    blake3::Hasher::new().finalize_xof().fill(&mut noise);
    let mut item = ClipItem::text("中");
    for (name, data) in [
        ("CF_TEXT", b"x\0".to_vec()),
        ("HTML Format", b"<b>abc</b>".to_vec()),
        ("Office data", noise),
        ("Rich Text Format", b"RTF ".repeat(250)),
    ] {
        item.formats.push(ClipFormat {
            name: name.into(),
            win_format_id: None,
            priority: 0,
            data,
        });
    }
    let id = store.insert_batch(std::slice::from_ref(&item))?[0];
    let details = store.reader()?.details(id)?;
    assert_eq!(details.formats.len(), item.formats.len());
    for f in details.formats {
        if f.name == "Rich Text Format" {
            assert_eq!(f.compression, "zstd");
            assert!(f.stored_bytes < f.raw_bytes);
        } else {
            assert_eq!(f.compression, "raw");
            assert_eq!(f.stored_bytes, f.raw_bytes);
        }
    }
    let archive = dir.path().join("backup.tar");
    let restored = dir.path().join("restored");
    backup::export(&path, &archive)?;
    backup::restore(&archive, &restored)?;
    assert!(Store::open(restored)?.formats(id)? == item.formats);
    Ok(())
}

#[test]
fn incompressible_png_is_stored_verbatim_and_survives_backup_and_gc() -> Result<()> {
    let root = tempfile::tempdir()?;
    let path = root.path().join("source");
    let mut db = Store::open(&path)?;
    let mut items = Vec::new();
    for length in [300, 100_000] {
        let mut data = vec![0; length];
        blake3::Hasher::new().finalize_xof().fill(&mut data);
        data[..8].copy_from_slice(b"\x89PNG\r\n\x1a\n");
        items.push(ClipItem {
            primary_kind: FormatKind::Image,
            formats: vec![ClipFormat {
                name: "PNG".into(),
                win_format_id: None,
                priority: 0,
                data,
            }],
            ..Default::default()
        });
    }
    let ids = db.insert_batch(&items)?;
    let stats = db.reader()?.stats()?;
    assert_eq!(stats.raw_bytes, stats.stored_bytes);
    fs::write(path.join("config.toml"), "")?;
    let archive = root.path().join("backup.tar");
    let restored = root.path().join("restored");
    backup::export(&path, &archive)?;
    backup::restore(&archive, &restored)?;
    let mut restored = Store::open(restored)?;
    for (id, item) in ids.into_iter().zip(items) {
        assert!(restored.formats(id)? == item.formats);
        restored.delete(id)?;
    }
    assert_eq!(restored.gc()?, 2);
    Ok(())
}

#[test]
fn checkpoint_respects_active_reader_and_restores_busy_timeout() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut db = Store::open(dir.path())?;
    let reader = db.reader()?;
    reader.db.execute_batch("BEGIN")?;
    assert_eq!(reader.stats()?.clips, 0);
    db.insert_batch(&[ClipItem::text("concurrent write")])?;
    db.release_memory()?;
    assert_eq!(reader.stats()?.clips, 0);
    assert_eq!(
        db.db
            .query_row("PRAGMA busy_timeout", [], |r| r.get::<_, u32>(0))?,
        5000
    );
    reader.db.execute_batch("COMMIT")?;
    db.release_memory()?;
    assert_eq!(reader.stats()?.clips, 1);
    assert_eq!(fs::metadata(dir.path().join("history.db-wal"))?.len(), 0);
    Ok(())
}

#[test]
fn damaged_inline_payload_is_never_replayed_or_archived() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut store = Store::open(dir.path())?;
    let batch = store.import_batch("sample")?;
    batch.item(import_row(1), ClipItem::text("first"))?;
    batch.commit()?;
    let other = store.insert_batch(&[cas_text("second")])?[0];
    store.db.execute("UPDATE clip_formats SET clip_id=1", [])?;
    assert!(matches!(store.formats(1), Err(StoreError::InvalidBlob)));
    assert!(matches!(
        store.reader()?.details(1),
        Err(StoreError::InvalidBlob)
    ));
    store
        .db
        .execute("UPDATE clip_formats SET clip_id=?", [other])?;
    store
        .db
        .execute("UPDATE clips SET preview_text='other'", [])?;
    assert!(matches!(store.formats(1), Err(StoreError::InvalidBlob)));
    assert!(matches!(
        backup::inspect(dir.path()),
        Err(StoreError::InvalidBlob)
    ));
    Ok(())
}

#[test]
fn newer_history_schema_is_not_downgraded() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    store.db.execute_batch("PRAGMA user_version=42")?;
    assert!(Store::open(dir.path()).is_err());
    assert_eq!(
        store
            .db
            .query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))?,
        42
    );
    Ok(())
}

#[test]
fn inline_unicode_requires_an_exact_canonical_round_trip() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut store = Store::open(dir.path())?;
    let mut items = [
        ClipItem::text(""),
        ClipItem::text("x"),
        ClipItem::text("y"),
        ClipItem::text("z"),
        ClipItem::text(&"x".repeat(PREVIEW_CHARS + 1)),
    ];
    items[1].formats[0].priority = 1;
    items[2].formats[0].win_format_id = None;
    items[3].formats[0].name.make_ascii_lowercase();
    let batch = store.import_batch("formats")?;
    for (i, item) in items.iter().enumerate() {
        batch.item(import_row(i as i64), item.clone())?;
    }
    batch.commit()?;
    assert_eq!(store.reader()?.stats()?.blobs, 4);
    for (i, item) in items.iter().enumerate() {
        assert!(store.load(i as i64 + 1)?.formats == item.formats);
    }
    Ok(())
}

#[test]
fn export_rejects_inconsistent_payload_accounting_before_emitting_a_clip() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut store = Store::open(dir.path())?;
    let item = ClipItem::text("accounted");
    let bytes = item.formats[0].data.len() as u64;
    store.insert_batch(&[cas_text("accounted")])?;
    let batch = store.import_batch("sample")?;
    batch.item(import_row(1), item)?;
    batch.commit()?;
    import::visit_history(dir.path(), bytes, |_| Ok(()))?;
    assert!(import::visit_history(dir.path(), bytes - 1, |_| Ok(())).is_err());

    for (mutation, repair) in [
        (
            "UPDATE clips SET total_bytes=1 WHERE id=1",
            "UPDATE clips SET total_bytes=(SELECT raw_size FROM clip_formats) WHERE id=1",
        ),
        (
            "UPDATE clip_formats SET clip_id=2",
            "UPDATE clip_formats SET clip_id=1",
        ),
        (
            "UPDATE clips SET content_hash=hex(content_hash) WHERE id=2",
            "UPDATE clips SET content_hash=unhex(content_hash) WHERE id=2",
        ),
    ] {
        store.db.execute(mutation, [])?;
        assert!(backup::inspect(dir.path()).is_err(), "{mutation}");
        assert!(import::visit_history(dir.path(), bytes, |_| Ok(())).is_err());
        store.db.execute(repair, [])?;
        backup::inspect(dir.path())?;
    }
    Ok(())
}

#[test]
fn replay_is_bound_to_the_displayed_order_and_profile_not_just_content_hash() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut db = Store::open(dir.path())?;
    let ids = db.insert_batch(&["alpha", "beta"].map(cas_text))?;
    let search = db.reader()?;
    let loader = db.reader()?;
    let query = Query::parse("").unwrap();
    let scope = Scope::default();
    let rows = search.history_in(&query, &scope, 0, 96)?;
    let keys = search.replay_in(&query, &scope, 0, 96)?;
    assert_eq!(keys, rows.iter().map(|row| row.replay).collect::<Vec<_>>());
    let first = keys[0];
    db.set_keep(first.id, true)?;
    assert_eq!(
        loader
            .replay(&[first], ReplayMode::Original)?
            .next()
            .unwrap()?
            .preview_text,
        "beta"
    );
    assert!(matches!(
        Store::open(dir.path())?
            .reader()?
            .replay(&keys, ReplayMode::Merge),
        Err(StoreError::HistoryChanged)
    ));
    for column in ["priority", "win_format_id"] {
        let keys = search.replay_in(&query, &scope, 0, 96)?;
        db.db.execute(
            &format!("UPDATE clip_formats SET {column}={column}+1 WHERE clip_id=?"),
            [ids[0]],
        )?;
        assert!(matches!(
            loader.replay(&keys, ReplayMode::Merge),
            Err(StoreError::HistoryChanged)
        ));
    }
    db.delete(first.id)?;
    assert!(loader.replay(&[first], ReplayMode::Original).is_err());
    Ok(())
}

#[test]
fn replay_plan_ends_sql_snapshot_before_reading_ordered_inline_and_cas_bytes() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut db = Store::open(dir.path())?;
    let batch = db.import_batch("replay")?;
    batch.item(import_row(1), ClipItem::text("inline"))?;
    batch.commit()?;
    let cas = db.insert_batch(&[ClipItem::text("cas")])?[0];
    let reader = db.reader()?;
    let [a, b] = [reader.key(1)?, reader.key(cas)?];
    let plan = reader.replay(&[a, b, a], ReplayMode::Merge)?;
    assert!(reader.db.is_autocommit());
    db.delete(cas)?;
    let items = plan
        .map(|item| Ok(item?.formats.remove(0).data))
        .collect::<Result<Vec<_>>>()?;
    assert_eq!(
        items,
        ["inline", "cas", "inline"].map(|text| ClipFormat::unicode(text).data)
    );
    Ok(())
}

#[test]
fn revoked_capture_rolls_back_when_policy_changes_during_publication() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut db = Store::open(dir.path())?;
    let capture = PreparedCapture::new(dir.path(), Box::new(ClipItem::text("revoked")), 1024)?;
    let current = std::cell::Cell::new(true);
    assert!(matches!(
        db.commit_capture(capture, || current.replace(false)),
        Err(StoreError::HistoryChanged)
    ));
    assert_eq!(db.reader()?.stats()?.clips, 0);
    assert!(db.latest_key()?.is_none());
    assert_eq!(backup::inspect(dir.path())?.orphans, 0);
    assert_eq!(db.reader()?.stats()?.blobs, 0);
    Ok(())
}

#[test]
fn revoking_a_supplement_discards_only_new_files_without_gc() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut db = Store::open(dir.path())?;
    let mut item = cas_text("kept");
    let id = db.capture(&item)?;
    let original = item.formats.clone();
    item.formats.push(ClipFormat {
        name: "HTML Format".into(),
        win_format_id: None,
        priority: 0,
        data: b"revoked representation".to_vec(),
    });
    let path = dir.path().join("blobs/pack-000001.dtp");
    let before = fs::read(&path)?;
    let capture = PreparedCapture::new(dir.path(), Box::new(item), 1024)?;
    let lease = blob::snapshot(&dir.path().join("blobs"))?;
    assert!(matches!(
        db.commit_capture(capture, || fs::metadata(&path)
            .is_ok_and(|m| m.len() == before.len() as u64)),
        Err(StoreError::HistoryChanged)
    ));
    assert_eq!(fs::read(&path)?, before);
    assert!(db.formats(id)? == original);
    assert_eq!(db.latest_id()?, Some(id));
    drop(lease);
    assert_eq!(backup::inspect(dir.path())?.orphans, 0);
    Ok(())
}

#[test]
fn revoked_repairs_keep_the_original_codec_and_discard_replacements() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut db = Store::open(dir.path())?;
    // A noisy first chunk triggers the PNG raw fast path, while the
    // compressible tail makes Zstd smaller for the same data as text.
    let mut item = cas_text("shared");
    let mut bytes = vec![0; 128 * 1024];
    blake3::Hasher::new()
        .finalize_xof()
        .fill(&mut bytes[..64 * 1024]);
    item.formats[0].data = bytes.clone();
    let id = db.insert_batch(std::slice::from_ref(&item))?[0];
    let root = dir.path().join("blobs");
    let hash = blake3::hash(&bytes);
    let original = blob::path(&root, &hash, "zstd");
    let raw = blob::path(&root, &hash, "raw");
    loose_fixture(&db)?;
    fs::remove_file(&original)?;
    let pack = root.join("pack-000001.dtp");
    for (name, path) in [("PNG", &pack), ("CF_UNICODETEXT", &original)] {
        item.formats[0].name = name.into();
        let capture = PreparedCapture::new(dir.path(), Box::new(item.clone()), bytes.len())?;
        assert!(matches!(
            db.commit_capture(capture, || !path.exists()),
            Err(StoreError::HistoryChanged)
        ));
        assert!(!raw.exists());
        assert!(!fs::metadata(&pack).is_ok_and(|m| m.len() > 0));
    }
    assert_eq!(db.formats(id)?[0].data, bytes);
    assert_eq!(backup::inspect(dir.path())?.orphans, 0);
    Ok(())
}

#[test]
fn zstd_frame_errors_remain_diagnosable() {
    let error = zstd::decode_all(&b"not a frame"[..]).unwrap_err();
    let error = StoreError::from(error);
    assert!(error.to_string().contains("Zstd"));
    assert!(!error.to_string().contains("strings stripped"));
}
