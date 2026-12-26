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

pub(crate) fn cas_text(text: &str) -> ClipItem {
    let mut item = ClipItem::text(text);
    item.formats[0].priority = 1;
    item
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
    let id = store.insert_batch(&[cas_text("v2写入")])?[0];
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
    let id = store.insert_batch(&[cas_text("保留此项")])?[0];
    assert!(
        store
            .insert_batch(&[cas_text("回滚此项"), ClipItem::default()])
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
    let ids = store.insert_batch(&[cas_text("one"), cas_text("two")])?;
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
    let clip = cas_text("shared payload");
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
    let clip = cas_text("完整性校验");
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

mod capture_tests;
mod organize_tests;

#[test]
fn concurrent_v2_openers_add_flags_and_repair_missing_invalidation() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut store = Store::open(dir.path())?;
    store.insert_batch(&[cas_text("https://legacy.example")])?;
    store.db.execute_batch(
        "DROP TRIGGER clips_flags_au;
         DROP INDEX idx_clips_unflagged;
         DROP INDEX idx_clips_link;
         DROP INDEX idx_clips_code;
         ALTER TABLE clips DROP COLUMN flags;",
    )?;
    drop(store);
    let barrier = std::sync::Barrier::new(4);
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                barrier.wait();
                let store = Store::open(dir.path()).unwrap();
                assert_eq!(ids(&store.reader().unwrap(), "type:link"), [1]);
            });
        }
    });
    let store = Store::open(dir.path())?;
    store.db.execute_batch(
        "DROP TRIGGER clips_flags_au;
         UPDATE clips SET preview_text='fn main() {}';",
    )?;
    drop(store);
    let store = Store::open(dir.path())?;
    let reader = store.reader()?;
    assert!(ids(&reader, "type:link").is_empty());
    assert_eq!(ids(&reader, "type:code"), [1]);
    store
        .db
        .execute_batch("UPDATE clips SET preview_text='plain'")?;
    assert!(ids(&reader, "type:code").is_empty());
    Ok(())
}
