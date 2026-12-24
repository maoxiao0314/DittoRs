use super::*;
use clip_core::model::ClipLabel;
use clip_core::{model::FormatKind, query::Query};

fn search(reader: &Reader, query: &str) -> SearchResult {
    reader.search(&Query::parse(query).unwrap(), 20).unwrap()
}

fn ids(reader: &Reader, query: &str) -> Vec<i64> {
    search(reader, query)
        .hits
        .into_iter()
        .map(|h| h.id)
        .collect()
}

/// Read the published representation independently of the production pack decoder.
fn packed_bytes(store: &Store, hash: &str) -> Result<(PathBuf, Vec<u8>)> {
    use std::io::{Read, Seek, SeekFrom};
    let (id, offset, size): (i64, i64, i64) = store.db.query_row(
        "SELECT pack_id,pack_offset,stored_size FROM blobs WHERE hash=?",
        [hash],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    let path = store.dir.join("blobs").join(format!("pack-{id:06}.dtp"));
    let mut file = fs::File::open(&path)?;
    file.seek(SeekFrom::Start(offset as u64 + 53))?;
    let mut payload = vec![0; size as usize];
    file.read_exact(&mut payload)?;
    Ok((path, payload))
}

/// Reconstruct the legacy on-disk layout for upgrade and missing-object tests.
pub(super) fn loose_fixture(store: &Store) -> Result<()> {
    let mut packs = std::collections::BTreeSet::new();
    let mut stmt = store
        .db
        .prepare("SELECT hash,compression FROM blobs WHERE pack_id IS NOT NULL")?;
    for row in stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
        let (hash, codec) = row?;
        let path = blob::path(&store.dir.join("blobs"), &blob::parse_hash(&hash)?, &codec);
        fs::create_dir_all(path.parent().unwrap())?;
        let (pack, bytes) = packed_bytes(store, &hash)?;
        fs::write(path, bytes)?;
        packs.insert(pack);
    }
    store
        .db
        .execute_batch("UPDATE blobs SET pack_id=NULL,pack_offset=NULL")?;
    for pack in packs {
        fs::remove_file(pack)?;
    }
    Ok(())
}

#[test]
fn v1_read_only_exchange_and_in_place_upgrade_retain_loose_objects() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let history = dir.path().join("history.db");
    let db = Connection::open(&history)?;
    db.execute_batch("CREATE TABLE blobs(
        hash TEXT PRIMARY KEY,raw_size INTEGER NOT NULL,stored_size INTEGER NOT NULL,
        compression TEXT NOT NULL DEFAULT 'zstd',mime_hint TEXT,ref_count INTEGER NOT NULL DEFAULT 0,
        created_at_ms INTEGER NOT NULL);")?;
    db.execute_batch(include_str!("schema.sql"))?;
    let clip = ClipItem::text("v1历史");
    let raw = &clip.formats[0].data;
    let hash = blake3::hash(raw);
    let hex = hash.to_hex().to_string();
    let file = blob::path(&dir.path().join("blobs"), &hash, "zstd");
    fs::create_dir_all(file.parent().unwrap())?;
    let bytes = zstd::encode_all(raw.as_slice(), 1)?;
    fs::write(&file, &bytes)?;
    db.execute(
        "INSERT INTO blobs(hash,raw_size,stored_size,created_at_ms) VALUES(?,?,?,0)",
        params![hex, raw.len() as i64, bytes.len() as i64],
    )?;
    db.execute("INSERT INTO clips(id,content_hash,primary_kind,preview_text,total_bytes,created_at_ms,last_used_at_ms)
        VALUES(1,?,'text','v1历史',?,1,1)",params![hex,raw.len() as i64])?;
    db.execute("INSERT INTO clip_formats(clip_id,format_name,win_format_id,blob_hash,raw_size) VALUES(1,'CF_UNICODETEXT',13,?,?)",
        params![hex,raw.len() as i64])?;
    db.execute_batch("PRAGMA user_version=1")?;
    drop(db);
    let original = fs::read(&history)?;
    assert_eq!(backup::inspect(dir.path())?.blobs, 1);
    let legacy_archive = dir.path().join("legacy.tar");
    let legacy_target = dir.path().join("old-restored");
    let summary = backup::export(dir.path(), &legacy_archive)?;
    assert_eq!(summary.blobs, 1);
    assert_eq!(backup::restore(&legacy_archive, &legacy_target)?, summary);
    assert_eq!(Store::open(legacy_target)?.formats(1)?[0].data, *raw);
    let mut exported = Vec::new();
    import::visit_history(dir.path(), 4096, |record| {
        if let import::HistoryEntry::Clip(_, item) = record {
            exported.push(item);
        }
        Ok(())
    })?;
    assert_eq!(exported.len(), 1);
    assert_eq!(exported[0].formats[0].data, *raw);
    assert_eq!(fs::read(&history)?, original);
    let mut store = Store::open(dir.path())?;
    assert_eq!(
        store
            .db
            .query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))?,
        2
    );
    assert_eq!(store.formats(1)?[0].data, *raw);
    let id = store.insert_batch(&[ClipItem::text("v2写入")])?[0];
    assert_eq!(store.load(id)?.preview_text, "v2写入");
    assert_eq!(fs::read(file)?, bytes);
    assert_eq!(
        store.db.query_row(
            "SELECT count(*) FROM blobs WHERE pack_id IS NOT NULL AND pack_offset IS NOT NULL",
            [],
            |r| r.get::<_, i64>(0)
        )?,
        1
    );
    let archive = dir.path().join("mixed.tar");
    let restored = dir.path().join("restored");
    backup::export(dir.path(), &archive)?;
    backup::restore(&archive, &restored)?;
    let restored = Store::open(restored)?;
    assert_eq!(restored.formats(1)?[0].data, *raw);
    assert_eq!(restored.load(id)?.preview_text, "v2写入");
    Ok(())
}

#[test]
fn database_paths_and_wal_readers_stay_bound_to_the_opened_store() -> Result<()> {
    // Exercise WAL on a local drive even when the checkout is on a network share.
    // A child process isolates the working directory from concurrent tests.
    #[cfg(windows)]
    if std::env::var_os("DITTORS_WAL_TEST_CHILD").is_none() {
        let local = tempfile::tempdir()?;
        let test = std::thread::current();
        let output = std::process::Command::new(std::env::current_exe()?)
            .current_dir(local.path())
            .arg("--exact")
            .arg(test.name().unwrap())
            .env("DITTORS_WAL_TEST_CHILD", "1")
            .output()?;
        let log = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && log.contains("1 passed"),
            "{log}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        return Ok(());
    }
    let dir = tempfile::tempdir_in(".")?;
    let relative = dir
        .path()
        .strip_prefix(std::env::current_dir()?)
        .unwrap_or(dir.path());
    assert!(relative.is_relative());
    let mut store = Store::open(relative)?;
    assert!(store.directory().is_absolute());
    let reader = store.reader()?;
    for db in [&store.db, &reader.db] {
        assert_eq!(
            db.query_row("PRAGMA journal_mode", [], |r| r.get::<_, String>(0))?,
            "wal"
        );
        for (pragma, expected) in [
            ("synchronous", 1),
            ("foreign_keys", 1),
            ("temp_store", 2),
            ("busy_timeout", 5000),
            ("cache_size", -16000),
        ] {
            let actual: i64 = db.query_row(&format!("PRAGMA {pragma}"), [], |r| r.get(0))?;
            assert_eq!(actual, expected, "{pragma}");
        }
    }
    reader.db.execute_batch("BEGIN")?;
    assert_eq!(reader.stats()?.clips, 0);
    store.insert_batch(&[ClipItem::text("WAL 快照")])?;
    assert_eq!(reader.stats()?.clips, 0);
    reader.db.execute_batch("COMMIT")?;
    assert_eq!(reader.stats()?.clips, 1);
    assert!(reader.db.execute("DELETE FROM clips", []).is_err());
    Ok(())
}

#[test]
fn substring_plans_cover_all_indexed_fields_and_structured_filters() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut store = Store::open(dir.path())?;
    let group = store.add_group(&GroupNode {
        name: "SQL Lab".into(),
        ..Default::default()
    })?;
    let mut item = ClipItem::text("截图中的中文说明");
    item.primary_kind = FormatKind::Image;
    item.ocr_text = "发生编译报错".into();
    item.file_paths = vec![r"C:\资料\模块.rs".into(), "测试数据.csv".into()];
    item.note = "一条备注".into();
    item.quick_paste_key = Some("quick-note".into());
    item.source_app = Some("Code.exe".into());
    item.group_id = Some(group);
    item.is_sticky = true;
    let inserted = store.insert_batch(&[item, ClipItem::text("编译报错 模块.rs Code.exe")])?;
    let reader = store.reader()?;
    for (q, plan) in [
        ("中", SearchPlan::Like),
        ("中文", SearchPlan::Like),
        ("文说明", SearchPlan::Fts5),
        ("ocr:报错", SearchPlan::Like),
        ("ocr:编译报错", SearchPlan::Fts5),
        ("file:模块", SearchPlan::Like),
        ("file:.rs", SearchPlan::Fts5),
        ("测试数据", SearchPlan::Fts5),
        ("条备注", SearchPlan::Fts5),
        ("quick-note", SearchPlan::Fts5),
        ("app:code", SearchPlan::Fts5),
        ("app:co", SearchPlan::Like),
        ("type:img pin:true", SearchPlan::Filter),
        (
            r#"type:img app:code group:"SQL Lab" pin:true ocr:报错 file:.rs 中文"#,
            SearchPlan::Mixed,
        ),
        ("中文 type:img ocr:编译报错 pin:true", SearchPlan::Mixed),
    ] {
        let result = search(&reader, q);
        assert_eq!(result.plan, plan, "{q}");
        assert_eq!(ids(&reader, q), [inserted[0]], "{q}");
    }
    assert_eq!(ids(&reader, "pin:false"), [inserted[1]]);
    assert!(ids(&reader, "type:img pin:false").is_empty());
    assert!(ids(&reader, "ocr:中文").is_empty());
    assert!(ids(&reader, "app:报错").is_empty());
    Ok(())
}

#[test]
fn short_term_pages_and_counts_agree_with_sqlite_like() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    store.db.execute_batch(
        "INSERT INTO clips(content_hash,primary_kind,created_at_ms,last_used_at_ms,is_sticky,
                           sticky_order,preview_text,index_text,ocr_text,file_paths,note,
                           quick_paste_key,source_app)
         VALUES ('a','text',0,1,1,2,'标题','标题 中文😀','','','',NULL,NULL),
                ('b','text',0,2,1,1,'',NULL,'中文' || char(0) || '😀','','',NULL,NULL),
                ('c','text',0,3,0,0,'',NULL,'','中文%_','',NULL,NULL),
                ('d','text',0,3,0,0,'',NULL,'','','中文e' || char(769),NULL,NULL),
                ('e','text',0,4,0,0,'',NULL,'','','','中文É!',NULL),
                ('f','text',0,5,0,0,'',NULL,'','','',NULL,'中文Ab'),
                ('g','text',0,6,0,0,'é' || char(0) || '中文',NULL,'','','',NULL,NULL)",
    )?;
    let reader = store.reader()?;
    let scope = Scope::default();
    let mut reference = store.db.prepare(
        "SELECT id FROM clips WHERE search_body LIKE ?1 ESCAPE '!' OR ocr_text LIKE ?1 ESCAPE '!'
         OR file_paths LIKE ?1 ESCAPE '!' OR note LIKE ?1 ESCAPE '!'
         OR quick_paste_key LIKE ?1 ESCAPE '!' OR source_app LIKE ?1 ESCAPE '!'
         ORDER BY is_sticky DESC, sticky_order DESC, last_used_at_ms DESC, id DESC",
    )?;
    for (input, pattern) in [
        ("中文", "%中文%"),
        ("文😀", "%文😀%"),
        ("😀", "%😀%"),
        ("aB", "%aB%"),
        ("e\u{301}", "%e\u{301}%"),
        ("é", "%é%"),
        ("É!", "%É!!%"),
        ("%_", "%!%!_%"),
        ("无", "%无%"),
    ] {
        let query = Query::parse(input).unwrap();
        let expected = reference
            .query_map([pattern], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<i64>>>()?;
        assert_eq!(reader.count_in(&query, &scope)?, expected.len(), "{input}");
        for offset in (0..=expected.len()).step_by(2) {
            let page = &expected[offset..(offset + 2).min(expected.len())];
            assert_eq!(
                reader.ids_in(&query, &scope, offset, 2)?,
                page,
                "{input}@{offset}"
            );
            assert_eq!(
                reader.count_page(&query, offset, 2)?.1,
                page.len(),
                "{input}@{offset}"
            );
        }
    }
    Ok(())
}

#[test]
fn sql_wildcards_quotes_and_fts_operators_are_literal() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut store = Store::open(dir.path())?;
    let inserted = store.insert_batch(&[
        ClipItem::text("😀甲 100%_! a\"b OR NOT"),
        ClipItem::text("other"),
    ])?;
    let reader = store.reader()?;
    for q in ["😀甲", "%", "_", "!", "%_", "a\"b", "NOT", "OR", "100%"] {
        assert_eq!(ids(&reader, q), [inserted[0]], "{q}");
    }
    for q in ["*", "foo:bar", r#""OR 1=1 --""#, "x'"] {
        assert!(ids(&reader, q).is_empty(), "{q}");
    }
    Ok(())
}

#[test]
fn notes_aliases_and_retention_match_only_the_intended_fields() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut db = Store::open(dir.path())?;
    let mut first = ClipItem::text("one");
    first.note = "中文 100%_ 快递单".into();
    first.quick_paste_key = Some("My Address".into());
    first.dont_auto_delete = true;
    let inserted = db.insert_batch(&[first, ClipItem::text("中文 100%_ 快递单 My Address")])?;
    let reader = db.reader()?;
    for query in [
        r#"note:"中文 100%_""#,
        "note:%_",
        "alias:my",
        "alias:dress",
        "keep:TRUE",
        "keep:true alias:address note:快递单",
    ] {
        assert_eq!(ids(&reader, query), [inserted[0]], "{query}");
    }
    assert_eq!(ids(&reader, "keep:false"), [inserted[1]]);
    assert!(ids(&reader, "alias:中文").is_empty());
    db.set_keep(inserted[0], false)?;
    db.set_alias(inserted[0], None)?;
    assert!(ids(&reader, "alias:address").is_empty());
    assert!(ids(&reader, "keep:true").is_empty());
    Ok(())
}

#[test]
fn index_tracks_updates_and_deletes_and_respects_sticky_order() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut store = Store::open(dir.path())?;
    let mut first = ClipItem::text("剪贴板正文");
    first.is_sticky = true;
    first.sticky_order = 20.0;
    let mut second = ClipItem::text("剪贴板快照");
    second.is_sticky = true;
    second.sticky_order = 10.0;
    let inserted = store.insert_batch(&[first, second, ClipItem::text("剪贴板历史")])?;
    let reader = store.reader()?;
    assert_eq!(ids(&reader, "剪贴板"), inserted);
    assert_eq!(reader.search(&Query::default(), 1)?.hits[0].id, inserted[0]);
    store.db.execute(
        "UPDATE clips SET preview_text = '新索引词' WHERE id = ?",
        [inserted[0]],
    )?;
    assert_eq!(ids(&reader, "剪贴板"), &inserted[1..]);
    assert_eq!(ids(&reader, "新索引"), [inserted[0]]);
    assert!(store.delete(inserted[0])?);
    assert!(!store.delete(inserted[0])?);
    assert!(ids(&reader, "新索引").is_empty());
    store.db.execute(
        "INSERT INTO clips_fts(clips_fts, rank) VALUES('integrity-check', 1)",
        [],
    )?;
    Ok(())
}

#[test]
fn cas_shares_exact_bytes_and_reclaims_only_the_last_reference() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut store = Store::open(dir.path())?;
    let mut item = ClipItem::text(&"中文".repeat(1_000));
    let raw = item.formats[0].data.clone();
    item.formats.push(ClipFormat {
        name: "Custom".into(),
        win_format_id: None,
        data: raw.clone(),
        priority: 7,
    });
    let mut other = item.clone();
    other.formats.reverse();
    let inserted = store.insert_batch(&[item, other.clone()])?;
    let hash = blake3::hash(&raw).to_hex();
    let (file, encoded) = packed_bytes(&store, &hash)?;
    assert_eq!(zstd::decode_all(encoded.as_slice())?, raw);
    let keys: i64 =
        store
            .db
            .query_row("SELECT count(DISTINCT content_hash) FROM clips", [], |r| {
                r.get(0)
            })?;
    assert_eq!(keys, 1);
    let stat = store.reader()?.stats()?;
    assert_eq!((stat.clips, stat.blobs, stat.references), (2, 1, 4));
    assert!(stat.stored_bytes < stat.raw_bytes);
    assert!(store.formats(inserted[0])? == other.formats);
    store.delete(inserted[0])?;
    assert_eq!(store.reader()?.stats()?.references, 2);
    assert_eq!(store.gc()?, 0);
    assert!(file.exists());
    drop(store);
    let mut store = Store::open(dir.path())?;
    assert!(store.formats(inserted[1])? == other.formats);
    store.delete(inserted[1])?;
    assert_eq!(store.gc()?, 1);
    assert_eq!(store.gc()?, 0);
    assert!(!file.exists());
    assert_eq!(store.reader()?.stats()?.blobs, 0);
    Ok(())
}

#[test]
fn rollback_leaves_no_search_hits_and_gc_recovers_uncommitted_files() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut store = Store::open(dir.path())?;
    let id = store.insert_batch(&[ClipItem::text("保留此项")])?[0];
    assert!(
        store
            .insert_batch(&[ClipItem::text("回滚此项"), ClipItem::default()])
            .is_err()
    );
    let reader = store.reader()?;
    assert_eq!(reader.stats()?.clips, 1);
    assert!(ids(&reader, "回滚此项").is_empty());
    let unrelated = dir.path().join("blobs/12/34/other.zst");
    fs::create_dir_all(unrelated.parent().unwrap())?;
    fs::write(&unrelated, b"leave alone")?;
    assert_eq!(store.gc()?, 1);
    assert!(unrelated.is_file());
    assert_eq!(ids(&reader, "保留此项"), [id]);
    assert_eq!(store.formats(id)?.len(), 1);
    Ok(())
}

#[test]
fn replacing_or_removing_a_thumbnail_updates_shared_references() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut store = Store::open(dir.path())?;
    let ids = store.insert_batch(&[ClipItem::text("one"), ClipItem::text("two")])?;
    store.db.execute("UPDATE clips SET thumbnail_hash=(SELECT blob_hash FROM clip_formats WHERE clip_id=?) WHERE id=?", params![ids[0], ids[1]])?;
    store.delete(ids[0])?;
    assert_eq!(store.reader()?.stats()?.references, 2);
    assert_eq!(store.gc()?, 0);
    store
        .db
        .execute("UPDATE clips SET thumbnail_hash=NULL", [])?;
    assert_eq!(store.gc()?, 1);
    Ok(())
}

#[test]
fn recapture_repairs_blob_size_metadata_for_every_reference() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut store = Store::open(dir.path())?;
    let clip = ClipItem::text("shared payload");
    let id = store.insert_batch(std::slice::from_ref(&clip))?[0];
    for column in ["stored_size", "raw_size"] {
        store
            .db
            .execute(&format!("UPDATE blobs SET {column}=0"), [])?;
        assert!(backup::inspect(dir.path()).is_err());
        store.insert_batch(std::slice::from_ref(&clip))?;
        assert_eq!(backup::inspect(dir.path())?.blobs, 1);
        assert!(store.formats(id)? == clip.formats);
    }
    assert_eq!(store.reader()?.stats()?.references, 3);
    Ok(())
}

#[test]
fn a_duplicate_repairs_a_corrupted_blob_even_if_its_length_is_unchanged() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut store = Store::open(dir.path())?;
    let clip = ClipItem::text("完整性校验");
    let id = store.insert_batch(std::slice::from_ref(&clip))?[0];
    let hash = blake3::hash(&clip.formats[0].data).to_hex();
    let (file, _) = packed_bytes(&store, &hash)?;
    let mut encoded = fs::read(&file)?;
    *encoded.last_mut().unwrap() ^= 0x01;
    fs::write(file, encoded)?;
    assert!(store.formats(id).is_err());
    store.insert_batch(std::slice::from_ref(&clip))?;
    assert!(store.formats(id)? == clip.formats);
    Ok(())
}

#[test]
fn history_pages_share_query_semantics_and_load_only_on_demand() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut store = Store::open(dir.path())?;
    let mut first = ClipItem::text(&format!("中文\r\n  摘要{}", "长".repeat(200)));
    first.source_app = Some("Code.exe".into());
    first.last_used_at_ms = 100;
    let mut second = ClipItem::text("中文第二条");
    second.last_used_at_ms = 100;
    let mut pinned = ClipItem::text("中文置顶");
    pinned.is_sticky = true;
    let inserted = store.insert_batch(&[first.clone(), second, pinned])?;
    let scope = Scope::default();
    let reader = store.reader()?;
    for text in [
        "中",
        "中文",
        "中文 app:code type:text pin:false",
        "置顶 pin:true",
    ] {
        let q = Query::parse(text).unwrap();
        let expected = ids(&reader, text);
        assert_eq!(reader.count_in(&q, &scope)?, expected.len());
        for (offset, id) in expected.iter().enumerate() {
            let page = reader.history_in(&q, &scope, offset, 1)?;
            assert_eq!(page.len(), 1);
            assert_eq!(page[0].id, *id);
        }
        assert!(reader.history_in(&q, &scope, expected.len(), 1)?.is_empty());
    }
    let all = Query::default();
    let page = reader.history_in(&all, &scope, 0, 3)?;
    assert!(page[0].sticky);
    assert_eq!(page[1].id, inserted[1]);
    assert!(
        matches!(&page[2].preview, ClipLabel::Text(text) if text.starts_with("中文 摘要") && text.chars().count() <= 160)
    );
    assert_eq!(page[2].source_app.as_deref(), Some("Code.exe"));
    let stats = reader.stats()?;
    store.record_uses(&[inserted[0]], 200)?;
    let loaded = store.load(inserted[0])?;
    assert_eq!(loaded.paste_count, 1);
    assert_eq!(loaded.last_used_at_ms, 200);
    assert_eq!(loaded.preview_text, first.preview_text);
    assert!(loaded.formats == first.formats);
    assert_eq!(reader.stats()?, stats);
    assert_eq!(reader.history_in(&all, &scope, 1, 1)?[0].id, inserted[0]);
    fs::remove_dir_all(dir.path().join("blobs"))?;
    assert_eq!(reader.history_in(&all, &scope, 0, 3)?.len(), 3);
    assert!(store.load(inserted[0]).is_err());
    Ok(())
}

#[test]
fn queue_labels_keep_selection_order_without_loading_blob_content() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut db = Store::open(dir.path())?;
    let ids = db.insert_batch(&[ClipItem::text("首\n行"), ClipItem::text("尾")])?;
    fs::remove_dir_all(dir.path().join("blobs"))?;
    assert_eq!(
        db.queue_labels(&[ids[1], ids[0], ids[1]])?,
        [
            (ids[1], ClipLabel::Text("尾".into())),
            (ids[0], ClipLabel::Text("首 行".into())),
            (ids[1], ClipLabel::Text("尾".into()))
        ]
    );
    assert!(db.queue_labels(&[ids[1], -1]).is_err());
    Ok(())
}

#[test]
fn original_preserves_private_bytes_and_merge_skips_unrelated_blobs() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut db = Store::open(dir.path())?;
    let text = ClipItem::text(&"单元格".repeat(1_000));
    let mut sheet = text.clone();
    sheet.formats.push(ClipFormat {
        name: "CF_TEXT".into(),
        win_format_id: Some(1),
        data: b"legacy\0".to_vec(),
        priority: -1,
    });
    sheet.formats.insert(
        0,
        ClipFormat {
            name: "Biff12".into(),
            win_format_id: None,
            data: vec![0, 0xff, 13, 0, 4, 0],
            priority: 2,
        },
    );
    let id = db.insert_batch(std::slice::from_ref(&sheet))?[0];
    assert!(db.load(id)?.formats == sheet.formats);
    db.db.execute(
        "UPDATE clip_formats SET raw_size=100 WHERE format_name IN ('Biff12','CF_TEXT')",
        [],
    )?;
    assert!(db.load(id).is_err());
    assert!(db.merge_source(id)?.formats == text.formats);
    assert!(db.load_for_paste(id, true)?.formats == text.formats);
    db.db.execute(
        "UPDATE clip_formats SET win_format_id=-1,raw_size=-1 WHERE format_name!='CF_UNICODETEXT'",
        [],
    )?;
    assert!(db.load(id).is_err());
    assert!(db.merge_source(id)?.formats == text.formats);
    assert!(db.load_for_paste(id, true)?.formats == text.formats);
    for kind in [FormatKind::Image, FormatKind::Files, FormatKind::Html] {
        let mut item = sheet.clone();
        item.primary_kind = kind;
        if kind == FormatKind::Html {
            item.formats.truncate(1);
        }
        let id = db.insert_batch(std::slice::from_ref(&item))?[0];
        assert!(db.load_for_paste(id, true)?.formats == item.formats);
    }
    Ok(())
}

#[test]
fn frequent_fts_pages_preserve_the_same_ranking_and_counts_as_filters() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut db = Store::open(dir.path())?;
    let mut clip = ClipItem::text("frequent term 中文");
    clip.source_app = Some("Code.exe".into());
    clip.last_used_at_ms = 123;
    let inserted = db.insert_batch(&vec![clip; 1030])?;
    db.set_sticky(inserted[2], Sticky::Top)?;
    let reader = db.reader()?;
    let scope = Scope::default();
    for (text, filter) in [
        ("frequent", ""),
        ("中文", ""),
        ("app:code 中文", ""),
        ("type:text pin:true app:code", "pin:true"),
        ("missing", "type:img"),
    ] {
        let query = Query::parse(text).unwrap();
        let filter = Query::parse(filter).unwrap();
        assert_eq!(
            reader.count_in(&query, &scope)?,
            reader.count_in(&filter, &scope)?
        );
        for offset in [0, 1, 96, 510, 1024, usize::MAX] {
            let expected = reader.ids_in(&filter, &scope, offset, 96)?;
            assert_eq!(
                reader.ids_in(&query, &scope, offset, 96)?,
                expected,
                "{text}"
            );
            assert_eq!(reader.count_page(&query, offset, 96)?.1, expected.len());
        }
    }
    Ok(())
}

#[test]
fn history_uses_image_dimensions_and_first_file_when_text_is_empty() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut store = Store::open(dir.path())?;
    let mut image = ClipItem::text("");
    image.primary_kind = FormatKind::Image;
    image.image_width = Some(640);
    image.image_height = Some(480);
    let mut files = ClipItem::text("");
    files.primary_kind = FormatKind::Files;
    files.file_paths = vec!["一.txt".into(), "二.txt".into()];
    let inserted = store.insert_batch(&[image, files])?;
    let scope = Scope::default();
    let reader = store.reader()?;
    let page = reader.history_in(&Query::parse("type:img").unwrap(), &scope, 0, 1)?;
    assert_eq!(page[0].preview, ClipLabel::Image(640, 480));
    assert_eq!(
        store.queue_labels(&inserted[..1])?[0].1,
        ClipLabel::Kind(FormatKind::Image)
    );
    assert_eq!(page[0].kind, FormatKind::Image);
    let page = reader.history_in(&Query::parse("file:二").unwrap(), &scope, 0, 1)?;
    assert_eq!(page[0].preview, ClipLabel::Text("一.txt".into()));
    assert_eq!(store.load(inserted[1])?.file_paths, ["一.txt", "二.txt"]);
    Ok(())
}

fn group(store: &Store, parent_id: Option<i64>, name: &str) -> Result<i64> {
    store.add_group(&GroupNode {
        parent_id,
        name: name.into(),
        ..Default::default()
    })
}

#[test]
fn groups_reject_cycles_and_preserve_descendants_and_clips_on_delete() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut store = Store::open(dir.path())?;
    let root = group(&store, None, "主")?;
    let child = group(&store, Some(root), "子")?;
    let leaf = group(&store, Some(child), "叶")?;
    assert!(group(&store, None, "  ").is_err());
    assert!(store.move_group(root, Some(root)).is_err());
    assert!(store.move_group(root, Some(leaf)).is_err());
    assert!(store.move_group(root, Some(-1)).is_err());
    assert!(store.rename_group(child, "  ").is_err());
    store.rename_group(child, " 子组 ")?;
    assert!(
        store
            .groups()?
            .iter()
            .any(|g| g.id == child && g.name == "子组")
    );
    let items = store.insert_batch(&[ClipItem::text("a"), ClipItem::text("b")])?;
    store.move_clips(&items, Some(child))?;
    assert!(store.move_clips(&[items[0], -1], None).is_err());
    assert_eq!(store.load(items[0])?.group_id, Some(child));
    store.delete_group(child)?;
    let groups = store.groups()?;
    assert_eq!(groups.len(), 2);
    assert!(
        groups
            .iter()
            .any(|g| g.id == leaf && g.parent_id == Some(root))
    );
    for id in &items {
        assert_eq!(store.load(*id)?.group_id, Some(root));
    }
    store.move_group(leaf, None)?;
    store.move_group(root, Some(leaf))?;
    assert!(
        store
            .groups()?
            .iter()
            .any(|g| g.id == root && g.parent_id == Some(leaf))
    );
    store.delete_group(leaf)?;
    assert_eq!(store.groups()?[0].parent_id, None);
    Ok(())
}

#[test]
fn local_group_move_survives_retry_without_changing_import_metadata() -> Result<()> {
    use crate::import::SourceRow;
    let dir = tempfile::tempdir()?;
    let mut store = Store::open(dir.path())?;
    let batch = store.import_batch("seed")?;
    for (id, parent) in [(1, None), (2, Some(1)), (3, Some(2))] {
        batch.group(
            SourceRow {
                id,
                parent,
                metadata: "{}".into(),
                large_fields: vec![],
            },
            &GroupNode {
                name: id.to_string(),
                ..Default::default()
            },
            0,
        )?;
    }
    batch.link_groups()?;
    batch.commit()?;
    let groups = store.groups()?;
    let (root, child, leaf) = (groups[0].id, groups[1].id, groups[2].id);
    assert_eq!(groups[1].parent_id, Some(root));
    store.move_group(child, None)?;
    store.move_group(root, Some(leaf))?;
    let moved = store.groups()?;
    let batch = store.import_batch("seed")?;
    batch.link_groups()?;
    batch.commit()?;
    assert_eq!(store.groups()?, moved);
    assert_eq!(
        store.db.query_row(
            "SELECT original_parent FROM import_map WHERE original_id=2",
            [],
            |r| r.get::<_, i64>(0)
        )?,
        1
    );
    Ok(())
}

#[test]
fn retry_after_partial_import_never_forms_a_cycle_through_local_groups() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut store = Store::open(dir.path())?;
    let batch = store.import_batch("partial")?;
    for (id, parent) in [(1, None), (2, Some(1))] {
        batch.group(
            import::SourceRow {
                id,
                parent,
                metadata: "{}".into(),
                large_fields: vec![],
            },
            &GroupNode {
                name: id.to_string(),
                ..Default::default()
            },
            0,
        )?;
    }
    batch.commit()?;
    let groups = store.groups()?;
    let local = group(&store, Some(groups[1].id), "local")?;
    store.move_group(groups[0].id, Some(local))?;
    let before = store.groups()?;
    let batch = store.import_batch("partial")?;
    batch.link_groups()?;
    batch.commit()?;
    assert_eq!(store.groups()?, before);
    Ok(())
}

#[test]
fn sticky_ranks_are_local_and_range_ids_follow_filtered_history() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut store = Store::open(dir.path())?;
    let a = group(&store, None, "同名")?;
    let b = group(&store, None, "同名")?;
    let item = ClipItem {
        group_id: Some(a),
        is_sticky: true,
        sticky_order: 3.125,
        last_used_at_ms: 10,
        ..ClipItem::text("中文 Alpha")
    };
    let other = ClipItem {
        group_id: Some(b),
        ..item.clone()
    };
    let ids = store.insert_batch(&[item.clone(), item.clone(), item, other])?;
    let reader = store.reader()?;
    let scope = Scope {
        group: Some(a),
        ..Default::default()
    };
    let query = Query::parse("中文 Alpha pin:true").unwrap();
    let ordered = || reader.ids_in(&query, &scope, 0, 10);
    assert_eq!(reader.count_in(&query, &scope)?, 3);
    assert_eq!(ordered()?, [ids[2], ids[1], ids[0]]);
    store.set_sticky(ids[0], Sticky::Top)?;
    assert_eq!(ordered()?, [ids[0], ids[2], ids[1]]);
    store.set_sticky(ids[0], Sticky::Down)?;
    assert_eq!(ordered()?, [ids[2], ids[0], ids[1]]);
    store.set_sticky(ids[1], Sticky::Up)?;
    assert_eq!(ordered()?, [ids[2], ids[1], ids[0]]);
    store.set_sticky(ids[0], Sticky::Off)?;
    assert_eq!(ordered()?, [ids[2], ids[1]]);
    store.set_sticky(ids[0], Sticky::Top)?;
    store.record_uses(&[ids[1], ids[2], ids[1]], 1234)?;
    assert!(store.record_uses(&[ids[1], -1], 5678).is_err());
    assert_eq!(store.load(ids[1])?.paste_count, 1);
    assert_eq!(store.load(ids[1])?.last_used_at_ms, 1234);
    assert_eq!(reader.ids_in(&query, &scope, 1, 2)?, [ids[2], ids[1]]);
    assert_eq!(reader.history_in(&query, &scope, 1, 1)?[0].id, ids[2]);
    assert_eq!(store.load(ids[3])?.sticky_order, 3.125);
    Ok(())
}

#[test]
fn exact_alias_and_hotkey_conflicts_preserve_existing_bindings_and_fts() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut store = Store::open(dir.path())?;
    let inserted = store.insert_batch(&[ClipItem::text("正文"), ClipItem::text("other")])?;
    let (a, b) = (inserted[0], inserted[1]);
    store.set_alias(a, Some("  Émail%_ "))?;
    store.set_alias(b, Some("Email"))?;
    store.set_hotkey(a, Some("Ctrl+F1"))?;
    store.set_hotkey(b, Some("Ctrl+F2"))?;
    assert!(store.set_alias(b, Some("émAIL%_")).is_err());
    assert!(store.set_hotkey(b, Some("CTRL+f1")).is_err());
    store.set_keep(a, true)?;
    drop(store);
    let store = Store::open(dir.path())?;
    assert_eq!(
        store.hotkeys()?,
        [(a, "Ctrl+F1".into()), (b, "Ctrl+F2".into())]
    );
    assert_eq!(store.load(b)?.quick_paste_key.as_deref(), Some("Email"));
    let reader = store.reader()?;
    let scope = Scope {
        alias: Some("émAIL%_".into()),
        group: None,
    };
    let page = reader.history_in(&Query::default(), &scope, 0, 2)?;
    assert_eq!(page.len(), 1);
    assert!(page[0].dont_auto_delete);
    assert_eq!(page[0].group_id, None);
    assert_eq!(page[0].quick_paste_key.as_deref(), Some("Émail%_"));
    assert_eq!(page[0].custom_hotkey.as_deref(), Some("Ctrl+F1"));
    assert_eq!(ids(&reader, "mail"), [b, a]);
    store.set_alias(a, None)?;
    store.set_hotkey(a, None)?;
    store.set_keep(a, false)?;
    assert_eq!(reader.count_in(&Query::default(), &scope)?, 0);
    assert_eq!(ids(&reader, "mail"), [b]);
    assert_eq!(store.hotkeys()?, [(b, "Ctrl+F2".into())]);
    assert!(!store.load(a)?.dont_auto_delete);
    Ok(())
}

#[test]
fn editing_replaces_formats_and_fts_but_preserves_identity_and_metadata() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut store = Store::open(dir.path())?;
    assert_eq!(store.latest_id()?, None);
    let group = store.add_group(&GroupNode {
        name: "Work".into(),
        ..Default::default()
    })?;
    let source = format!("oldneedle{}尾部", "文".repeat(PREVIEW_CHARS));
    let mut item = ClipItem::text(&source);
    item.primary_kind = FormatKind::Html;
    item.formats.push(ClipFormat {
        name: "HTML Format".into(),
        data: b"<b>oldneedle</b>".to_vec(),
        win_format_id: None,
        priority: 2,
    });
    item.group_id = Some(group);
    item.custom_hotkey = Some("Ctrl+H".into());
    item.quick_paste_key = Some("alias".into());
    item.is_sticky = true;
    item.dont_auto_delete = true;
    item.ocr_text = "staleocr".into();
    item.created_at_ms = 1;
    let id = store.insert_batch(&[item])?[0];
    let reader = store.reader()?;
    assert_eq!(store.editable_text(id)?, source);
    assert_eq!(store.edit_text(id, "更改后的文本", false)?, id);
    let saved = store.load(id)?;
    assert!(saved.formats == ClipItem::text("更改后的文本").formats);
    assert!(saved.is_sticky && saved.dont_auto_delete);
    assert_eq!(saved.group_id, Some(group));
    assert_eq!(saved.created_at_ms, 1);
    assert_eq!(saved.custom_hotkey.as_deref(), Some("Ctrl+H"));
    assert_eq!(saved.quick_paste_key.as_deref(), Some("alias"));
    assert!(ids(&reader, "oldneedle").is_empty());
    assert!(ids(&reader, "staleocr").is_empty());
    assert_eq!(ids(&reader, "更改后"), [id]);
    assert_eq!(ids(&reader, "文本"), [id]);
    let copy = store.edit_text(id, "独立副本", true)?;
    assert_ne!(copy, id);
    assert_eq!(store.latest_id()?, Some(copy));
    let new = store.load(copy)?;
    assert_eq!(new.group_id, Some(group));
    assert!(new.custom_hotkey.is_none() && new.quick_paste_key.is_none());
    assert_eq!(store.editable_text(id)?, "更改后的文本");
    assert_eq!(ids(&reader, "独立副本"), [copy]);
    store.gc()?;
    assert_eq!(backup::inspect(dir.path())?.blobs, 2);
    Ok(())
}

#[test]
fn editing_rejects_secondary_credentials_nontext_and_invalid_replacements() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut store = Store::open(dir.path())?;
    let secret = format!("-----BEGIN {}-----", "PRIVATE KEY");
    let mut sensitive = ClipItem::text("looks harmless");
    sensitive.formats.push(ClipFormat {
        name: "HTML Format".into(),
        data: secret.as_bytes().to_vec(),
        win_format_id: None,
        priority: 0,
    });
    let mut image = ClipItem::text("image description");
    image.primary_kind = FormatKind::Image;
    let keys = store.insert_batch(&[sensitive, image, ClipItem::text("original")])?;
    let before = store.reader()?.stats()?;
    for &id in &keys[..2] {
        assert!(store.editable_text(id).is_err());
        assert!(store.edit_text(id, "modified", false).is_err());
    }
    for text in ["", "hidden\0suffix", &secret] {
        for as_new in [false, true] {
            assert!(store.edit_text(keys[2], text, as_new).is_err());
        }
    }
    assert_eq!(store.reader()?.stats()?, before);
    assert_eq!(store.editable_text(keys[2])?, "original");
    assert_eq!(backup::inspect(dir.path())?.orphans, 0);
    Ok(())
}

#[test]
fn retention_exempts_keep_and_pinned_and_observes_cutoff_and_id_ties() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut store = Store::open(dir.path())?;
    let mut clips =
        ["keep", "pinned", "expired", "boundary", "first", "second"].map(ClipItem::text);
    clips[0].dont_auto_delete = true;
    clips[1].is_sticky = true;
    for (item, when) in clips.iter_mut().zip([1, 2, 99, 100, 101, 101]) {
        item.created_at_ms = when;
    }
    let keys = store.insert_batch(&clips)?;
    assert_eq!(store.latest_id()?, Some(keys[5]));
    assert_eq!(store.prune(0, 0, i64::MAX)?, 0);
    assert_eq!(store.prune(usize::MAX, 0, i64::MAX)?, 0);
    assert_eq!(store.prune(6, 0, i64::MAX)?, 0);
    assert_eq!(store.prune(5, 1, 86_400_100)?, 1);
    assert_eq!(store.editable_text(keys[3])?, "boundary");
    assert_eq!(store.prune(1, 0, i64::MAX)?, 2);
    let reader = store.reader()?;
    assert_eq!(reader.stats()?.clips, 3);
    for i in [0, 1, 5] {
        assert_eq!(store.editable_text(keys[i])?, clips[i].preview_text);
    }
    assert!(ids(&reader, "expired").is_empty());
    assert_eq!(backup::inspect(dir.path())?.blobs, 3);
    Ok(())
}

#[test]
fn history_metadata_stays_available_during_blob_collection() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut store = Store::open(dir.path())?;
    store.insert_batch(&[ClipItem::text("中文 1"), ClipItem::text("中文 2")])?;
    let mut reader = store.reader()?;
    let exclusive = blob::try_collect(&reader.blobs)?.unwrap();
    let mut revision = None;
    let q = Query::parse("中文").unwrap();
    let scope = Scope::default();
    let (done, rx) = std::sync::mpsc::channel();
    let ready = std::thread::scope(|threads| -> Result<_> {
        let (db, rev, query, filter) = (&mut reader, &mut revision, &q, &scope);
        let task = threads.spawn(move || -> Result<()> {
            let (extent, rows) = db.history_page(rev, query, filter, 0, 1, false)?;
            assert_eq!(extent, HistoryExtent::AtLeast(2));
            assert_eq!(db.history_count(rev, query, filter)?, 2);
            let ids = db.history_range(rev, query, filter, 1, 0)?;
            assert_eq!(ids[1], rows[0].replay);
            let _ = done.send(());
            Ok(())
        });
        let ready = rx.recv_timeout(std::time::Duration::from_secs(2));
        drop(exclusive);
        task.join().unwrap()?;
        Ok(ready)
    })?;
    assert!(ready.is_ok(), "metadata read blocked on the blob lease");
    let (extent, rows) = reader.history_page(&mut revision, &q, &scope, 99, 2, false)?;
    assert!(rows.is_empty());
    assert_eq!(extent, HistoryExtent::Exact(2));
    store.insert_batch(&[ClipItem::text("中文 3")])?;
    assert!(matches!(
        reader.history_range(&mut revision, &q, &scope, 0, 1),
        Err(StoreError::HistoryChanged)
    ));
    Ok(())
}

#[test]
fn pruning_and_gc_defer_shared_blob_deletion_until_snapshot_ends() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut store = Store::open(dir.path())?;
    let keys = store.insert_batch(&[ClipItem::text("snapshot"), ClipItem::text("latest")])?;
    let reader = store.reader()?;
    let mut other = Store::open(dir.path())?;
    reader.snapshot(&mut None, || {
        assert_eq!(other.prune(1, 0, 0)?, 1);
        assert_eq!(store.gc()?, 0);
        assert_eq!(reader.details(keys[0])?.text, "snapshot");
        Ok(())
    })?;
    assert_eq!(store.prune(1, 0, 0)?, 0);
    assert_eq!(backup::inspect(dir.path())?.blobs, 1);
    assert_eq!(store.gc()?, 0);
    Ok(())
}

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
    assert_eq!((stats.references, stats.blobs, stats.clips), (2, 2, 2));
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
    let item = ClipItem::text("old format");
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
    let other = store.insert_batch(&[ClipItem::text("second")])?[0];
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
    store.insert_batch(std::slice::from_ref(&item))?;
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
    let ids = db.insert_batch(&["alpha", "beta"].map(ClipItem::text))?;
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
    let mut item = ClipItem::text("kept");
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
    let mut item = ClipItem::text("shared");
    let bytes = item.formats[0].data.clone();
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
        let capture = PreparedCapture::new(dir.path(), Box::new(item.clone()), 1024)?;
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
