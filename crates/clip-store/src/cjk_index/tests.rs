use super::*;
use crate::{Scope, Store};
use std::fs;

#[test]
fn indexed_pages_and_totals_agree_with_like_under_every_filter() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    store.db.execute_batch(
        "INSERT INTO groups(id,name,created_at_ms) VALUES (1,'研发组',0),(2,'文档组',0);
         WITH RECURSIVE n(x) AS (VALUES(1) UNION ALL SELECT x+1 FROM n WHERE x<127)
         INSERT INTO clips(content_hash,primary_kind,group_id,created_at_ms,last_used_at_ms,
           is_sticky,sticky_order,dont_auto_delete,preview_text,index_text,ocr_text,file_paths,note,
           quick_paste_key,source_app)
         SELECT 'hash',CASE WHEN x%5=0 THEN 'image' ELSE 'text' END, 1+x%2, x, x%9,
            x%2,x%7,x%3=0,
            CASE x%3 WHEN 0 THEN 'fn 中文测试' WHEN 1 THEN 'https://example.com/文组' ELSE '中%文_!' END,
            CASE WHEN x%8=0 THEN '分离标题 甲A' END,
            CASE WHEN x%4=0 THEN '中文' WHEN x%4=1 THEN '甲' || char(0) || '乙' ELSE '' END,
            CASE WHEN x%9=0 THEN '文_.txt' ELSE '' END,
            CASE WHEN x%7=1 THEN '黄甲' ELSE '乙' END,
            CASE WHEN x%11=0 THEN '中A' END,CASE WHEN x%3=1 THEN '文档' ELSE 'Code.exe' END
         FROM n",
    )?;
    let fast = store.reader()?;
    let reference = store.reader()?;
    // Pin the slow reader to the exact over-budget code path for this snapshot.
    let warm = Query::parse("中文").unwrap();
    assert!(reference.short_count(&warm)?.is_some());
    reference.cjk.borrow_mut().index = None;
    assert!(reference.short_count(&warm)?.is_none());
    for text in [
        "中文",
        "甲",
        "文_",
        "中%",
        "中a",
        "甲A",
        "甲乙",
        "中文 乙",
        "中 甲",
        "中 文组",
        "中文 pin:true",
        "中文 keep:true",
        "中文 type:img",
        "中文 type:code",
        "文 type:link",
        "中文 group:组",
        "文 group:研发",
        "文 app:code",
        "app:文档",
        "ocr:中文",
        "alias:中a",
        "note:黄甲",
        "file:文_",
        "文 note:乙 pin:false",
        "中文测试 乙",
        "文 \"%\"",
        "文 _",
    ] {
        let q = Query::parse(text).unwrap();
        for scope in [
            Scope::default(),
            Scope {
                group: Some(1),
                alias: None,
            },
            Scope {
                group: None,
                alias: Some("中a".into()),
            },
        ] {
            assert_eq!(
                fast.count_in(&q, &scope)?,
                reference.count_in(&q, &scope)?,
                "{text} {scope:?}"
            );
            for offset in [0, 2, 16, 126] {
                assert_eq!(
                    fast.ids_in(&q, &scope, offset, 4)?,
                    reference.ids_in(&q, &scope, offset, 4)?,
                    "{text} {scope:?}@{offset}"
                );
                if scope == Scope::default() {
                    assert_eq!(
                        fast.count_page(&q, offset, 4)?,
                        reference.count_page(&q, offset, 4)?,
                        "{text}@{offset}"
                    );
                }
            }
        }
    }
    Ok(())
}

#[test]
fn dense_ocr_counts_are_field_exact_across_patches_and_image_upgrades() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut store = Store::open(dir.path())?;
    let tx = store.db.transaction()?;
    tx.execute_batch(
        "WITH RECURSIVE n(x) AS (VALUES(1) UNION ALL SELECT x+1 FROM n WHERE x<1800)
         INSERT INTO clips(content_hash,primary_kind,created_at_ms,last_used_at_ms,
            preview_text,ocr_text,is_sticky)
         SELECT 'hash','text',0,1800-x,'编译',
            CASE WHEN x%3=0 THEN '编译编译' ELSE '编' || char(0) || '译' END,x%2 FROM n",
    )?;
    commit(tx, dir.path())?;
    let q = Query::parse("ocr:编译").unwrap();
    let scope = Scope::default();
    let reader = store.reader()?;
    assert_eq!(reader.short_count(&q)?, Some(600));
    assert_eq!(
        reader.short_count(&Query::parse("编译").unwrap())?,
        Some(1800)
    );
    assert_eq!(
        reader.short_count(&Query::parse("ocr:编").unwrap())?,
        Some(1800)
    );
    assert_eq!(reader.count_page(&q, 598, 10)?.1, 2);
    assert_eq!(reader.ids_in(&q, &scope, 298, 4)?, [1791, 1797, 6, 12]);
    let pinned = Query::parse("ocr:编译 pin:true").unwrap();
    assert_eq!(reader.short_count(&pinned)?, None);
    assert_eq!(reader.count_in(&pinned, &scope)?, 300);

    let tx = store.db.transaction()?;
    tx.execute_batch("UPDATE clips SET ocr_text='' WHERE id=3; DELETE FROM clips WHERE id=6;")?;
    commit(tx, dir.path())?;
    assert_eq!(reader.short_count(&q)?, Some(598));
    assert_image(&store)?;

    // Simulate a valid v2 image from an older writer on the same revision.
    let path = dir.path().join(IMAGE);
    let mut bytes = fs::read(&path)?;
    bytes[4] = 2;
    let payload_len = bytes.len() - 32;
    let (payload, tag) = bytes.split_at_mut(payload_len);
    tag.copy_from_slice(blake3::keyed_hash(&snapshot(&store.db)?.0.profile, payload).as_bytes());
    fs::write(path, bytes)?;
    REBUILDS.set(0);
    assert_eq!(store.reader()?.short_count(&q)?, Some(598));
    assert_eq!(REBUILDS.get(), 1);
    assert_image(&store)?;
    Ok(())
}

#[test]
fn mutation_token_and_wal_snapshot_stay_in_sync() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let query = Query::parse("中").unwrap();
    let reader = store.reader()?;
    let count = || reader.count_in(&query, &Scope::default());
    assert_eq!(count()?, 0);
    store.db.execute_batch("INSERT INTO clips(content_hash,primary_kind,created_at_ms,last_used_at_ms,preview_text) VALUES ('a','text',0,0,'中')")?;
    assert_eq!(count()?, 1);
    let writer = Connection::open(dir.path().join("history.db"))?;
    writer.execute_batch("BEGIN; UPDATE clips SET preview_text='别'; ROLLBACK;")?;
    assert_eq!(count()?, 1);
    let tx = reader.db.unchecked_transaction()?;
    assert_eq!(count()?, 1);
    writer.execute_batch("UPDATE clips SET preview_text='别'")?;
    assert_eq!(count()?, 1);
    tx.commit()?;
    assert_eq!(count()?, 0);
    for column in [
        "index_text",
        "note",
        "ocr_text",
        "quick_paste_key",
        "source_app",
        "file_paths",
    ] {
        writer.execute(&format!("UPDATE clips SET {column}='中'"), [])?;
        assert_eq!(count()?, 1, "{column}");
        writer.execute(&format!("UPDATE clips SET {column}=''"), [])?;
        assert_eq!(count()?, 0, "{column}");
    }
    writer.execute_batch("UPDATE clips SET note='中'; DELETE FROM clips;")?;
    assert_eq!(count()?, 0);
    Ok(())
}

#[test]
fn image_reads_across_buffers_and_rejects_trailing_data_and_links() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join(IMAGE);
    let key = Snapshot {
        profile: [1; 32],
        revision: [2; 32],
    };
    let mut index = Index::new();
    for i in 1..=3200 {
        index.entry(token(&key.profile, i)).or_default().push(1);
    }
    save(dir.path(), &key, &index)?;
    assert!(path.metadata()?.len() > 128 * 1024);
    assert_eq!(load(&path, &key).map(|map| map.len()), Some(index.len()));
    assert!(open_image(dir.path()).is_none());
    let link = dir.path().join("link");
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&path, &link)?;
        assert!(open_image(&link).is_none());
    }
    #[cfg(windows)]
    match std::os::windows::fs::symlink_file(&path, &link) {
        Ok(()) => assert!(open_image(&link).is_none()),
        // Creating links may require Developer Mode or SeCreateSymbolicLinkPrivilege.
        Err(error) if error.raw_os_error() == Some(1314) => {
            eprintln!("Windows denied symlink creation, skipping the link assertion");
        }
        Err(error) => return Err(error.into()),
    }
    let file = File::options().write(true).open(&path)?;
    file.set_len(file.metadata()?.len() + 1)?;
    assert!(load(&path, &key).is_none());
    file.set_len(LIMIT as u64 + 1)?;
    assert!(open_image(&path).is_none());
    Ok(())
}

#[test]
fn warm_image_rejects_corruption_and_foreign_profiles() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let other = tempfile::tempdir()?;
    let source = Store::open(dir.path())?;
    let empty = Store::open(other.path())?;
    let query = Query::parse("可见").unwrap();
    source.db.execute_batch("INSERT INTO clips(content_hash,primary_kind,created_at_ms,last_used_at_ms,preview_text) VALUES ('a','text',0,0,'可见')")?;
    assert_eq!(source.reader()?.short_count(&query)?, Some(1));
    let path = dir.path().join(IMAGE);
    let mut image = fs::read(&path)?;
    assert!(
        !image
            .windows("可见".len())
            .any(|window| window == "可见".as_bytes())
    );
    fs::write(other.path().join(IMAGE), &image)?;
    assert_eq!(empty.reader()?.short_count(&query)?, Some(0));
    image[4] ^= 1;
    fs::write(&path, image)?;
    assert_eq!(source.reader()?.short_count(&query)?, Some(1));
    fs::write(&path, u32::MAX.to_le_bytes())?;
    assert_eq!(source.reader()?.short_count(&query)?, Some(1));
    assert_eq!(
        source.reader()?.ids_in(&query, &Scope::default(), 0, 1)?,
        [1]
    );
    Ok(())
}

#[test]
fn oversized_ids_and_high_cardinality_keep_sqlite_semantics() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(dir.path())?;
    let query = Query::parse("中").unwrap();
    store.db.execute_batch("INSERT INTO clips(id,content_hash,primary_kind,created_at_ms,last_used_at_ms,preview_text) VALUES (4294967297,'a','text',0,0,'中')")?;
    let reader = store.reader()?;
    assert_eq!(reader.short_count(&query)?, None);
    assert_eq!(
        reader.ids_in(&query, &Scope::default(), 0, 1)?,
        [4294967297]
    );
    let value: String = (0x4e00..0x8200).filter_map(char::from_u32).collect();
    store
        .db
        .execute("UPDATE clips SET id=1, preview_text=?", [value])?;
    assert_eq!(reader.short_count(&query)?, None);
    assert_eq!(reader.count_in(&query, &Scope::default())?, 1);
    Ok(())
}

#[test]
fn positive_deltas_and_repeated_strides_round_trip() {
    let mut ids = (1..=800)
        .chain((900..=10_000).step_by(137))
        .collect::<Vec<u32>>();
    ids.extend([
        10_002,
        10_003,
        10_004,
        10_005,
        100_000_000,
        200_000_000,
        u32::MAX,
    ]);
    let mut list = Posting::default();
    for &id in &ids {
        list.push(id);
        list.push(id);
    }
    assert_eq!(list.count as usize, ids.len());
    assert!(list.ids().eq(ids));
    assert!(list.deltas.len() < 64);
}

#[test]
fn hundred_thousand_rows_fit_budget_with_spare_capacity() -> Result<()> {
    let db = Connection::open_in_memory()?;
    db.execute_batch(
        "CREATE TABLE clips (id INTEGER PRIMARY KEY, search_body TEXT, ocr_text TEXT, file_paths TEXT, note TEXT, quick_paste_key TEXT, source_app TEXT);
         WITH RECURSIVE n(x) AS (VALUES(1) UNION ALL SELECT x+1 FROM n WHERE x<100000)
         INSERT INTO clips SELECT x,
         (CASE x%4 WHEN 0 THEN '剪贴板中文检索测试' WHEN 1 THEN 'SQLite 全文搜索文档' WHEN 2 THEN '季度报表与项目预算' ELSE 'cargo build --release' END) || ' #' || x || ' · 123456789',
         CASE WHEN x%7=0 THEN '截图识别 编译报错 '||x ELSE '' END,
         CASE WHEN x%5=0 THEN 'C:\\项目\\src\\模块'||x||'.rs' ELSE '' END,
         CASE WHEN x%11=0 THEN '待复核' ELSE '' END,
         CASE WHEN x%11=0 THEN 'bench-'||x END,'Code.exe'
         FROM n",
    )?;
    let key = [1; 32];
    let map = build(&db, &key)?.unwrap();
    let charge: usize = map.values().map(|p| p.deltas.capacity() + ENTRY).sum();
    eprintln!(
        "100k rows: {} indexed grams, {charge} bytes charged including capacity + map allowance",
        map.len()
    );
    assert!(charge <= BUDGET);
    let list = &map[&token(&key, gram('中', '文'))];
    assert_eq!(list.count, 25000);
    assert!(list.ids().eq((4..=100000).step_by(4)));
    Ok(())
}

thread_local! {
    pub(super) static REBUILDS: std::cell::Cell<usize> = const {std::cell::Cell::new(0)};
}

fn assert_image(store: &Store) -> Result<()> {
    let (head, published, disabled) = snapshot(&store.db)?;
    assert!(!disabled);
    assert_eq!(published, Some(head.revision));
    assert!(!store.db.prepare("SELECT 1 FROM short_dirty")?.exists([])?);
    let image = load(&store.dir.join(IMAGE), &head).unwrap();
    // An independent stream over SQLite verifies both removed and surviving terms.
    let expected = scan(
        &store.db,
        &head.profile,
        "FROM clips c ORDER BY c.id",
        BUDGET,
    )?
    .unwrap();
    assert_eq!(image.len(), expected.len());
    for (key, list) in expected {
        assert_eq!(image[&key].count, list.count);
        assert!(image[&key].ids().eq(list.ids()));
    }
    Ok(())
}

#[test]
fn writes_publish_incremental_postings_before_any_reader_opens() -> Result<()> {
    use clip_core::model::ClipItem;
    let dir = tempfile::tempdir()?;
    let mut store = Store::open(dir.path())?;
    REBUILDS.set(0);
    let mut ids = Vec::new();
    for i in 0..3 {
        let batch = (0..200)
            .map(|j| ClipItem::text(&format!("中文 {i}/{j}")))
            .collect::<Vec<_>>();
        ids.extend(store.insert_batch(&batch)?);
        assert_image(&store)?;
    }
    let id = store.capture(&ClipItem::text("删除"))?;
    store.edit_text(ids[250], "替换", false)?;
    store.set_alias(ids[37], Some("例子"))?;
    store.delete(id)?;
    assert_image(&store)?;
    store.db.execute_batch(
        "UPDATE clips SET note='改' WHERE id IN (1,4,11); DELETE FROM clips WHERE id=2;",
    )?;
    store.edit_text(ids[4], "替换", true)?;
    assert_image(&store)?;
    let batch = store.import_batch("synthetic")?;
    batch.item(
        crate::import::SourceRow {
            id: 1,
            parent: None,
            metadata: "{}".into(),
            large_fields: Vec::new(),
        },
        ClipItem::text("新增"),
    )?;
    batch.commit()?;
    assert_image(&store)?;
    drop(store);
    let mut reopened = Store::open(dir.path())?;
    for (term, count) in [
        ("无", 0),
        ("中文", 598),
        ("替换", 2),
        ("例子", 1),
        ("改", 3),
    ] {
        let q = Query::parse(term).unwrap();
        assert_eq!(reopened.reader()?.short_count(&q)?, Some(count));
    }
    reopened.prune(3, 0, 0)?;
    assert_image(&reopened)?;
    assert_eq!(REBUILDS.get(), 0);
    Ok(())
}

#[test]
fn corrupt_images_and_unpublished_revisions_recover_without_stale_hits() -> Result<()> {
    use clip_core::model::ClipItem;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join(IMAGE);
    let mut store = Store::open(dir.path())?;
    store.insert_batch(&[ClipItem::text("中文")])?;
    let original = fs::read(&path)?;
    assert!(original.starts_with(MAGIC));
    let (head, _, _) = snapshot(&store.db)?;
    assert!(!original.windows(32).any(|v| v == head.profile));
    let query = Query::parse("中文").unwrap();
    let tx = store.db.transaction()?;
    tx.execute("UPDATE clips SET preview_text='替换'", [])?;
    drop(prepare(&tx, dir.path())?);
    tx.rollback()?;
    assert_eq!(fs::read(&path)?, original);
    assert_image(&store)?;
    for i in [4, 10, original.len() - 1] {
        let mut broken = original.clone();
        broken[i] ^= 1;
        fs::write(&path, &broken)?;
        REBUILDS.set(0);
        assert_eq!(store.reader()?.short_count(&query)?, Some(1));
        assert_eq!(REBUILDS.get(), 1);
        assert_image(&store)?;
    }
    store.edit_text(1, "替换", false)?;
    fs::write(&path, &original)?;
    assert_eq!(store.reader()?.short_count(&query)?, Some(0));
    assert_image(&store)?;
    Ok(())
}

#[test]
fn route_a_v2_upgrade_preserves_clips_and_builds_once() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut store = Store::open(dir.path())?;
    store.insert_batch(&[clip_core::model::ClipItem::text("升级")])?;
    store.db.execute_batch("DROP TRIGGER short_terms_ai; DROP TRIGGER short_terms_ad; DROP TRIGGER short_terms_au;
        DROP TABLE short_profile; DROP TABLE short_dirty;
        CREATE TRIGGER short_terms_ai AFTER INSERT ON clips BEGIN UPDATE short_terms SET token=randomblob(32); END;")?;
    drop(store);
    REBUILDS.set(0);
    for _ in 0..2 {
        let store = Store::open(dir.path())?;
        assert_eq!(store.load(1)?.preview_text, "升级");
        assert_image(&store)?;
    }
    assert_eq!(REBUILDS.get(), 1);
    Ok(())
}

#[test]
fn disabled_index_recovers_when_the_vocabulary_shrinks() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut store = Store::open(dir.path())?;
    let value: String = (0x4e00..0x8200).filter_map(char::from_u32).collect();
    store.db.execute("INSERT INTO clips(content_hash,primary_kind,created_at_ms,last_used_at_ms,preview_text) VALUES ('a','text',0,0,?)",[value])?;
    store.insert_batch(&[clip_core::model::ClipItem::text("中文")])?;
    assert!(snapshot(&store.db)?.2);
    REBUILDS.set(0);
    store.insert_batch(&[clip_core::model::ClipItem::text("中文")])?;
    assert_eq!(REBUILDS.get(), 0);
    let q = Query::parse("中").unwrap();
    assert_eq!(store.reader()?.count_in(&q, &Scope::default())?, 3);
    store.delete(1)?;
    assert_image(&store)?;
    assert_eq!(store.reader()?.short_count(&q)?, Some(2));
    Ok(())
}

#[test]
fn missing_invalidation_trigger_forces_rebuild_before_reuse() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut store = Store::open(dir.path())?;
    store.insert_batch(&[clip_core::model::ClipItem::text("旧值")])?;
    store
        .db
        .execute_batch("DROP TRIGGER short_terms_ad; DELETE FROM clips")?;
    drop(store);
    let repaired = Store::open(dir.path())?;
    assert_image(&repaired)?;
    assert_eq!(
        repaired
            .reader()?
            .short_count(&Query::parse("旧").unwrap())?,
        Some(0)
    );
    Ok(())
}

#[test]
fn spill_indexes_large_clips_once_and_follows_edits_deletes_and_foreign_writes() -> Result<()> {
    use clip_core::model::ClipItem;
    let dir = tempfile::tempdir()?;
    let mut store = Store::open(dir.path())?;
    let large: String = (0x5400..0x8300).filter_map(char::from_u32).collect();
    let sample = format!("中文{large}中文");
    store.db.execute(
        "INSERT INTO clips(content_hash,primary_kind,created_at_ms,last_used_at_ms,preview_text)
       VALUES ('a','text',0,0,?)",
        [sample],
    )?;
    let mut other = ClipItem::text("其他");
    other.ocr_text = "识别".into();
    let ids = store.insert_batch(&[ClipItem::text("中文"), other])?;
    let head = snapshot(&store.db)?.0;
    assert_eq!(disk::revision(&store.db)?, Some(head.revision));
    assert!(
        !store
            .db
            .prepare("SELECT 1 FROM short_disk WHERE grams IS NOT NULL")?
            .exists([])?
    );
    let q = Query::parse("中文").unwrap();
    REBUILDS.set(0);
    drop(store);
    let mut store = Store::open(dir.path())?;
    let reader = store.reader()?;
    assert_eq!(reader.short_count(&q)?, Some(2));
    assert_eq!(reader.short_candidates(&q)?, Some(vec![1, ids[0] as u32]));
    let ocr = Query::parse("ocr:识别").unwrap();
    assert_eq!(reader.short_count(&ocr)?, None);
    assert_eq!(reader.count_in(&ocr, &Scope::default())?, 1);
    assert_eq!(reader.ids_in(&ocr, &Scope::default(), 0, 20)?, [ids[1]]);
    assert_eq!(
        reader.count_in(&Query::parse("ocr:中文").unwrap(), &Scope::default())?,
        0
    );
    store.edit_text(ids[0], "更新", false)?;
    assert_eq!(reader.short_count(&q)?, Some(1));
    store.set_alias(ids[1], Some("中文"))?;
    assert_eq!(reader.short_count(&q)?, Some(2));
    let alias = Query::parse("alias:中文").unwrap();
    assert_eq!(reader.ids_in(&alias, &Scope::default(), 0, 20)?, [ids[1]]);
    store.delete(ids[1])?;
    assert_eq!(reader.short_count(&q)?, Some(1));
    assert_eq!(REBUILDS.get(), 0);
    // A writer that knows only the legacy schema must invalidate the spill.
    let other = Connection::open(dir.path().join("history.db"))?;
    other.execute("UPDATE clips SET note='中文' WHERE id=?", [ids[0]])?;
    assert_eq!(reader.count_in(&q, &Scope::default())?, 2);
    store.insert_batch(&[ClipItem::text("中文")])?;
    assert_eq!(reader.short_count(&q)?, Some(3));
    assert_eq!(reader.count_page(&q, 1, 1)?.1, 1);
    assert_eq!(reader.count_page(&q, 3, 1)?.1, 0);
    drop(reader);
    store.db.execute_batch("DROP TABLE short_disk")?;
    drop(store);
    assert_eq!(Store::open(dir.path())?.reader()?.short_count(&q)?, Some(3));
    Ok(())
}

#[test]
fn spill_capacity_failure_does_not_publish_an_incomplete_index() -> Result<()> {
    use clip_core::model::ClipItem;
    let dir = tempfile::tempdir()?;
    let mut store = Store::open(dir.path())?;
    let large: String = (0x5400..0x8300).filter_map(char::from_u32).collect();
    store.db.execute(
        "INSERT INTO clips(content_hash,primary_kind,created_at_ms,last_used_at_ms,preview_text)
       VALUES ('a','text',0,0,?)",
        [large],
    )?;
    store.insert_batch(&[ClipItem::text("中文")])?;
    assert!(disk::revision(&store.db)?.is_some());
    store
        .db
        .execute("UPDATE short_spill SET entries=8388608", [])?;
    store.insert_batch(&[ClipItem::text("中文")])?;
    assert!(disk::revision(&store.db)?.is_none());
    let q = Query::parse("中文").unwrap();
    let reader = store.reader()?;
    assert_eq!(reader.short_count(&q)?, None);
    assert_eq!(reader.count_in(&q, &Scope::default())?, 2);
    Ok(())
}

#[test]
fn spill_intersects_terms_across_low_cardinality_segments() -> Result<()> {
    use clip_core::model::ClipItem;
    let dir = tempfile::tempdir()?;
    let mut store = Store::open(dir.path())?;
    // Force a spill with separate, individually unsegmented rows.
    let mut items = Vec::new();
    for start in [0x5400, 0x6000, 0x7000] {
        let value: String = (start..start + 1900).filter_map(char::from_u32).collect();
        items.push(ClipItem::text(&value));
    }
    // Segment boundaries precede deduplication, so both segments together
    // contribute only a handful of distinct grams to short_sizes.
    items.push(ClipItem::text(&format!("甲{}乙", "中".repeat(5000))));
    let ids = store.insert_batch(&items)?;
    assert!(disk::revision(&store.db)?.is_some());
    let query = Query::parse("甲 乙").unwrap();
    let reader = store.reader()?;
    assert_eq!(reader.ids_in(&query, &Scope::default(), 0, 2)?, [ids[3]]);
    assert_eq!(reader.count_in(&query, &Scope::default())?, 1);
    Ok(())
}
