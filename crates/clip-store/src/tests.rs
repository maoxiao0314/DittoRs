use super::*;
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

#[test]
fn database_paths_and_wal_readers_stay_bound_to_the_opened_store() -> Result<()> {
    // WSL Interop sets a UNC working directory. Exercise the same relative path
    // and WAL assertions on a local drive without changing other tests' cwd.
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
    assert!(store.dir.is_absolute());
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
    let file = dir
        .path()
        .join("blobs")
        .join(&hash[..2])
        .join(&hash[2..4])
        .join(format!("{hash}.zst"));
    assert_eq!(zstd::decode_all(&fs::read(&file)?[..])?, raw);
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
fn a_duplicate_repairs_a_corrupted_blob_even_if_its_length_is_unchanged() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut store = Store::open(dir.path())?;
    let clip = ClipItem::text("完整性校验");
    let id = store.insert_batch(std::slice::from_ref(&clip))?[0];
    let hash = blake3::hash(&clip.formats[0].data).to_hex();
    let file = dir
        .path()
        .join("blobs")
        .join(&hash[..2])
        .join(&hash[2..4])
        .join(format!("{hash}.zst"));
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
    let reader = store.reader()?;
    for text in [
        "中",
        "中文",
        "中文 app:code type:text pin:false",
        "置顶 pin:true",
    ] {
        let q = Query::parse(text).unwrap();
        let expected = ids(&reader, text);
        assert_eq!(reader.count(&q)?, expected.len());
        for (offset, id) in expected.iter().enumerate() {
            let page = reader.history(&q, offset, 1)?;
            assert_eq!(page.len(), 1);
            assert_eq!(page[0].id, *id);
        }
        assert!(reader.history(&q, expected.len(), 1)?.is_empty());
    }
    let all = Query::default();
    let page = reader.history(&all, 0, 3)?;
    assert!(page[0].sticky);
    assert_eq!(page[1].id, inserted[1]);
    assert!(page[2].preview.starts_with("中文 摘要"));
    assert!(page[2].preview.chars().count() <= 160);
    assert_eq!(page[2].source_app.as_deref(), Some("Code.exe"));
    let stats = reader.stats()?;
    store.record_use(inserted[0], 200)?;
    let loaded = store.load(inserted[0])?;
    assert_eq!(loaded.paste_count, 1);
    assert_eq!(loaded.last_used_at_ms, 200);
    assert_eq!(loaded.preview_text, first.preview_text);
    assert!(loaded.formats == first.formats);
    assert_eq!(reader.stats()?, stats);
    assert_eq!(reader.history(&all, 1, 1)?[0].id, inserted[0]);
    fs::remove_dir_all(dir.path().join("blobs"))?;
    assert_eq!(reader.history(&all, 0, 3)?.len(), 3);
    assert!(store.load(inserted[0]).is_err());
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
    let reader = store.reader()?;
    let page = reader.history(&Query::parse("type:img").unwrap(), 0, 1)?;
    assert_eq!(page[0].preview, "图片 · 640 × 480");
    assert_eq!(page[0].kind, FormatKind::Image);
    let page = reader.history(&Query::parse("file:二").unwrap(), 0, 1)?;
    assert_eq!(page[0].preview, "一.txt");
    assert_eq!(store.load(inserted[1])?.file_paths, ["一.txt", "二.txt"]);
    Ok(())
}
