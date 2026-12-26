use super::*;
use rusqlite::OpenFlags;
use std::io::Cursor;

fn import(path: &Path, kind: ImportKind) -> Result<Vec<Option<ClipItem>>> {
    let before = blake3::hash(&fs::read(path)?);
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let mut items = Vec::new();
    read(&db, path, kind, &mut |item| {
        items.push(item);
        Ok(true)
    })?;
    assert_eq!(before, blake3::hash(&fs::read(path)?));
    Ok(items)
}

fn check_resume(path: &Path, kind: ImportKind) -> Result<()> {
    let dest = tempfile::tempdir()?;
    let data = fs::read(path)?;
    let sample = crate::import(kind, path, dest.path(), Some(1), |_| {})?;
    assert_eq!((sample.scanned, sample.imported), (1, 1));
    let resumed = crate::import(kind, path, dest.path(), None, |_| {})?;
    assert_eq!(
        (resumed.existing, resumed.imported, resumed.skipped),
        (1, 1, 3)
    );
    let store = clip_store::Store::open(dest.path())?;
    assert_eq!(store.reader()?.stats()?.clips, 2);
    assert_eq!(store.load(1)?.image_width, Some(3));
    assert_eq!(store.load(2)?.formats.len(), 2);
    assert_eq!(fs::read(path)?, data);
    Ok(())
}

fn png() -> Vec<u8> {
    let mut bytes = Cursor::new(Vec::new());
    image::RgbaImage::new(3, 2)
        .write_to(&mut bytes, image::ImageFormat::Png)
        .unwrap();
    bytes.into_inner()
}

#[test]
fn ecopaste_preserves_rich_text_timestamps_sharded_png_and_skips_private_or_escaping_paths()
-> Result<()> {
    let root = tempfile::tempdir()?;
    fs::create_dir(root.path().join("db"))?;
    let path = root.path().join("db/history.db");
    let db = Connection::open(&path)?;
    db.execute_batch("PRAGMA user_version=2; CREATE TABLE clipboard_items(
        kind,content,sub_kind,search_text,is_favorite DEFAULT 0,is_pinned DEFAULT 0,
        is_sensitive DEFAULT 0,note,source_app_id,created_at DEFAULT '2024-01-01T00:00:00Z',
        updated_at DEFAULT '2024-01-01T01:00:00.123456789+01:00');
        INSERT INTO clipboard_items(kind,content,sub_kind,search_text,is_favorite,is_pinned,note) VALUES
            ('text','<b>中文</b>','html','中文',1,1,'memo');
        INSERT INTO clipboard_items(kind,content,is_sensitive) VALUES
            ('text','hidden',1),('image','../escape.png',0),('image','https://example.invalid/image.png',0);")?;
    let bytes = png();
    let hash = blake3::hash(&bytes).to_hex().to_string();
    let dir = root
        .path()
        .join("resources/clipboard-images/origin")
        .join(&hash[..2]);
    fs::create_dir_all(&dir)?;
    let name = format!("{hash}.png");
    fs::write(dir.join(&name), &bytes)?;
    db.execute(
        "INSERT INTO clipboard_items(kind,content) VALUES ('image',?)",
        [name],
    )?;
    drop(db);
    check_resume(&path, ImportKind::EcoPaste)?;
    let items = import(&path, ImportKind::EcoPaste)?;
    assert_eq!(items.len(), 5);
    assert_eq!(items.iter().flatten().count(), 2);
    let image = items[0].as_ref().unwrap();
    assert_eq!((image.image_width, image.image_height), (Some(3), Some(2)));
    assert_eq!(image.formats[0].data, bytes);
    let text = items[4].as_ref().unwrap();
    assert!(text.is_sticky && text.dont_auto_delete);
    assert_eq!(text.note, "memo");
    assert_eq!(text.preview_text, "中文");
    assert_eq!(text.last_used_at_ms - text.created_at_ms, 123);
    let html = std::str::from_utf8(&text.formats[1].data).unwrap();
    let offset = |key: &str| {
        html.split_once(key).unwrap().1[..10]
            .parse::<usize>()
            .unwrap()
    };
    assert_eq!(
        &html[offset("StartFragment:")..offset("EndFragment:")],
        "<b>中文</b>"
    );
    Ok(())
}

#[test]
fn clipboardx_v4_preserves_canonical_formats_and_verified_cxpz_ignores_tombstones() -> Result<()> {
    let root = tempfile::tempdir()?;
    let path = root.path().join("history.db");
    let db = Connection::open(&path)?;
    db.execute_batch("CREATE TABLE schema_meta(key,value);
        INSERT INTO schema_meta VALUES ('version','4');
        CREATE TABLE clip_items(id INTEGER PRIMARY KEY,kind,ocr_text DEFAULT '',alias DEFAULT 'alias',
        meta_json DEFAULT '{}',source_app_id,is_pinned DEFAULT 0,created_at DEFAULT 1000,updated_at DEFAULT 2000,
        pin_order,paste_count DEFAULT 3,lifecycle_state DEFAULT 'active',deleted_at);
        CREATE TABLE item_formats(id INTEGER PRIMARY KEY,item_id,tier DEFAULT 'canonical',format_name,inline_data,blob_hash);
        INSERT INTO clip_items(id,kind,pin_order) VALUES (1,'rich_text',0),(2,'text',NULL),(3,'text',NULL),(4,'text',NULL),(5,'image',NULL);
        UPDATE clip_items SET is_pinned=1 WHERE id=5;
        UPDATE clip_items SET lifecycle_state='deleted' WHERE id=3;
        UPDATE clip_items SET meta_json='{\"masked_preview\":true}' WHERE id=4;
        INSERT INTO item_formats(item_id,format_name,inline_data) VALUES
        (1,'text/html',CAST('<b>abcabcab</b>' AS BLOB)),(3,'text/plain',X'41'),(4,'text/plain',X'42');")?;
    let hash = Sha256::digest(b"abcabcab")
        .iter()
        .fold(String::new(), |mut h, b| {
            use std::fmt::Write;
            write!(&mut h, "{b:02x}").unwrap();
            h
        });
    let dir = root.path().join("blobs").join(&hash[..2]);
    fs::create_dir_all(&dir)?;
    let asset = dir.join(format!("{hash}.blob"));
    fs::write(&asset, b"CXPZ\x08\0\0\0\x02abc\x81\x03\0")?;
    db.execute(
        "INSERT INTO item_formats(item_id,format_name,blob_hash) VALUES (1,'text/plain',?)",
        [hash],
    )?;
    db.execute(
        "INSERT INTO item_formats(item_id,format_name,inline_data) VALUES (5,'image/png',?)",
        [png()],
    )?;
    drop(db);
    check_resume(&path, ImportKind::ClipboardX)?;
    let items = import(&path, ImportKind::ClipboardX)?;
    assert_eq!(items.len(), 5);
    assert_eq!(items.iter().flatten().count(), 2);
    let image = items[0].as_ref().unwrap();
    assert_eq!(image.primary_kind, FormatKind::Image);
    assert!(image.dont_auto_delete && !image.is_sticky);
    let item = items[4].as_ref().unwrap();
    assert_eq!(item.preview_text, "abcabcab");
    assert_eq!(item.formats.len(), 2);
    assert_eq!(item.quick_paste_key.as_deref(), Some("alias"));
    assert!(item.is_sticky && !item.dont_auto_delete);
    assert_eq!(
        (item.created_at_ms, item.last_used_at_ms, item.paste_count),
        (1000, 2000, 3)
    );
    fs::write(&asset, b"tamper")?;
    assert_eq!(
        import(&path, ImportKind::ClipboardX)?
            .iter()
            .flatten()
            .count(),
        1
    );
    Ok(())
}

#[test]
fn clipboardx_legacy_files_stop_early_and_unknown_versions_fail_closed() -> Result<()> {
    let root = tempfile::tempdir()?;
    let path = root.path().join("history.db");
    let db = Connection::open(&path)?;
    db.execute_batch("CREATE TABLE schema_meta(key,value);
        INSERT INTO schema_meta VALUES ('version','1');
        CREATE TABLE clip_items(id INTEGER PRIMARY KEY,kind,ocr_text DEFAULT '',alias DEFAULT '',
        meta_json DEFAULT '{}',source_app_id,is_pinned DEFAULT 0,created_at DEFAULT 1,updated_at DEFAULT 2,payload_inline,blob_ref);
        INSERT INTO clip_items(kind,payload_inline) VALUES ('text','older'),('files','[\"a\",\"b\"]');
        UPDATE clip_items SET is_pinned=1 WHERE id=2;")?;
    let mut calls = 0;
    read(&db, &path, ImportKind::ClipboardX, &mut |item| {
        calls += 1;
        let item = item.unwrap();
        assert_eq!(item.file_paths, ["a", "b"]);
        assert!(item.dont_auto_delete && !item.is_sticky);
        Ok(false)
    })?;
    assert_eq!(calls, 1);
    db.execute_batch(
        "UPDATE schema_meta SET value='2';
        ALTER TABLE clip_items ADD COLUMN pin_order INTEGER;
        ALTER TABLE clip_items ADD COLUMN paste_count INTEGER DEFAULT 2;",
    )?;
    let items = import(&path, ImportKind::ClipboardX)?;
    assert_eq!(items[1].as_ref().unwrap().paste_count, 2);
    db.execute_batch("UPDATE schema_meta SET value='3';
        ALTER TABLE clip_items ADD COLUMN lifecycle_state TEXT DEFAULT 'active';
        ALTER TABLE clip_items ADD COLUMN deleted_at INTEGER;
        UPDATE clip_items SET payload_inline=NULL,blob_ref='obsolete' WHERE id=1;
        CREATE TABLE item_formats(id INTEGER PRIMARY KEY,item_id,tier,format_name,inline_data,blob_hash);
        INSERT INTO item_formats(item_id,tier,format_name,inline_data)
        VALUES (1,'canonical','text/plain',CAST('preferred' AS BLOB));")?;
    let items = import(&path, ImportKind::ClipboardX)?;
    assert_eq!(items[1].as_ref().unwrap().preview_text, "preferred");
    db.execute_batch("UPDATE schema_meta SET value='5'; PRAGMA user_version=3;")?;
    for kind in [ImportKind::EcoPaste, ImportKind::ClipboardX] {
        assert!(matches!(import(&path, kind), Err(Schema(_))));
    }
    Ok(())
}

#[test]
fn cxpz_rejects_overruns_invalid_offsets_and_excess_allocation() {
    for frame in [
        &[255u8; 4][..],
        b"\x04\0\0\0\x80\0\0",
        b"\x02\0\0\0\x02abc",
        b"\x02\0\0\0\x01a",
    ] {
        assert!(expand(frame).is_err());
    }
}

#[test]
fn clipboardx_favorites_survive_unpin_and_pin_slots_keep_source_order() -> Result<()> {
    use clip_core::query::Query;
    use clip_store::{Sticky, Store};

    let root = tempfile::tempdir()?;
    let path = root.path().join("history.db");
    let db = Connection::open(&path)?;
    db.execute_batch("CREATE TABLE schema_meta(key,value);
        INSERT INTO schema_meta VALUES ('version','2');
        CREATE TABLE clip_items(id INTEGER PRIMARY KEY,kind DEFAULT 'text',ocr_text DEFAULT '',alias,
        meta_json DEFAULT '{}',source_app_id,is_pinned,created_at DEFAULT 1,updated_at DEFAULT 2,
        payload_inline,blob_ref,pin_order,paste_count DEFAULT 0);
        INSERT INTO clip_items(payload_inline,is_pinned,pin_order) VALUES
        ('first',1,1),('second',0,2),('starred',1,NULL),('expired',0,NULL);")?;
    drop(db);
    let items: Vec<_> = import(&path, ImportKind::ClipboardX)?
        .into_iter()
        .flatten()
        .collect();
    let mut store = Store::open(root.path().join("dest"))?;
    let ids = store.insert_batch(&items)?;
    assert_eq!(ids.len(), 4);
    let hits = store.reader()?.search(&Query::default(), 2)?.hits;
    assert_eq!([hits[0].id, hits[1].id], [ids[3], ids[2]]);
    assert_eq!(store.prune(0, 1, 86_400_100)?, 1);
    store.set_sticky(ids[3], Sticky::Off)?;
    store.set_sticky(ids[2], Sticky::Off)?;
    assert_eq!(store.prune(0, 1, 86_400_100)?, 1);
    assert_eq!(store.editable_text(ids[3])?, "first");
    assert_eq!(store.editable_text(ids[1])?, "starred");
    Ok(())
}

#[test]
fn clipboardx_limits_combined_formats_and_rejects_duplicate_mime() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("history.db");
    let db = Connection::open(&path)?;
    db.execute_batch("CREATE TABLE schema_meta(key,value);
        INSERT INTO schema_meta VALUES ('version','4');
        CREATE TABLE clip_items(id INTEGER PRIMARY KEY,kind DEFAULT 'rich_text',ocr_text DEFAULT '',alias,
        meta_json DEFAULT '{}',source_app_id,is_pinned DEFAULT 0,created_at DEFAULT 1,updated_at DEFAULT 2,
        pin_order,paste_count DEFAULT 0,lifecycle_state DEFAULT 'active',deleted_at);
        INSERT INTO clip_items(id) VALUES (1),(2),(3);
        CREATE TABLE item_formats(id INTEGER PRIMARY KEY,item_id,tier DEFAULT 'canonical',format_name,inline_data,blob_hash);
        INSERT INTO item_formats(item_id,format_name,inline_data) VALUES
        (1,'text/plain',X'41'),(2,'text/plain',X'42'),(2,'text/plain',X'43'),(3,'text/plain',X'44');")?;
    db.execute(
        "INSERT INTO item_formats(item_id,format_name,inline_data)
        VALUES (3,'text/rtf',zeroblob(?))",
        [MAX as i64 - 1],
    )?;
    let mut rows = Vec::new();
    read(&db, &path, ImportKind::ClipboardX, &mut |item| {
        rows.push(item.map(|i| i.preview_text));
        Ok(true)
    })?;
    assert_eq!(rows, [None, None, Some("A".to_owned())]);
    Ok(())
}

#[test]
fn clipboardx_inline_blob_images_uri_list_and_preframed_html_import_cleanly() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("history.db");
    let db = Connection::open(&path)?;
    db.execute_batch("CREATE TABLE schema_meta(key,value);
        INSERT INTO schema_meta VALUES ('version','1');
        CREATE TABLE clip_items(id INTEGER PRIMARY KEY,kind,ocr_text DEFAULT '',alias DEFAULT '',
        meta_json DEFAULT '{}',source_app_id,is_pinned DEFAULT 0,created_at DEFAULT 10,updated_at DEFAULT 20,payload_inline,blob_ref);")?;
    db.execute(
        "INSERT INTO clip_items(id,kind,payload_inline) VALUES (1,'image',?)",
        [png()],
    )?;
    let items = import(&path, ImportKind::ClipboardX)?;
    let img = items[0].as_ref().unwrap();
    assert_eq!(img.primary_kind, FormatKind::Image);
    assert_eq!((img.image_width, img.image_height), (Some(3), Some(2)));

    let preframed = b"Version:1.0\r\nStartHTML:00000025\r\n<html><body>ok</body></html>";
    let wrapped = html_format(preframed);
    assert_eq!(
        wrapped
            .windows(b"Version:".len())
            .filter(|w| *w == b"Version:")
            .count(),
        1
    );

    let uri_item = uri_list_files("# comment\nfile:///tmp/hello%20world.txt\n")?;
    assert!(uri_item.file_paths[0].ends_with("hello world.txt"));
    Ok(())
}
