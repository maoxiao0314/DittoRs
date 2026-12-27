use std::{error::Error, fs};

use clip_core::{
    model::{ClipFormat, ClipItem, GroupNode},
    query::Query,
    transform,
};
use clip_migrate::{ImportError, ImportKind, export_jsonl, import, import_into};
use clip_store::Store;
use serde_json::json;

type Test = Result<(), Box<dyn Error>>;

#[test]
fn jsonl_round_trip_keeps_group_tree_metadata_priorities_and_shared_assets() -> Test {
    let tmp = tempfile::tempdir()?;
    let input = tmp.path().join("source");
    let mut store = Store::open(&input)?;
    let parent = store.add_group(&GroupNode {
        name: "开发".into(),
        ..Default::default()
    })?;
    let child = store.add_group(&GroupNode {
        name: "嵌套".into(),
        parent_id: Some(parent),
        color: Some("#123456".into()),
        sort_order: 2.5,
        ..Default::default()
    })?;
    let text = "第一行\n".repeat(900) + "final marker";
    let mut item = ClipItem::text(&text);
    item.formats.push(ClipFormat {
        name: "Sample private format".into(),
        data: vec![0, 255, 34, 0],
        win_format_id: None,
        priority: -17,
    });
    item.group_id = Some(child);
    item.quick_paste_key = Some("alias".into());
    item.note = "a note".into();
    item.is_sticky = true;
    item.sticky_order = 9.25;
    item.dont_auto_delete = true;
    item.paste_count = 12;
    item.source_app = Some("sample.exe".into());
    store.insert_batch(&[item.clone(), item.clone()])?;
    let archive = tmp.path().join("history.jsonl");
    let p = export_jsonl(&input, &archive)?;
    assert_eq!((p.groups, p.imported, p.formats), (2, 2, 4));
    assert_eq!(
        fs::read_dir(tmp.path().join("history.jsonl.assets"))?.count(),
        2
    );
    let original = fs::read(&archive)?;
    assert!(export_jsonl(&input, &archive).is_err());
    let dest = tmp.path().join("dest");
    let mut target = Store::open(&dest)?;
    target.add_group(&GroupNode {
        name: "existing".into(),
        ..Default::default()
    })?;
    let p = import_into(ImportKind::Jsonl, &archive, &mut target, None, |_, _| true)?;
    assert_eq!((p.imported, p.groups, p.formats), (2, 2, 4));
    let actual = target.load(1)?;
    let groups = target.groups()?;
    let child = groups.iter().find(|g| g.name == "嵌套").unwrap();
    assert_eq!(
        child.parent_id,
        groups.iter().find(|g| g.name == "开发").map(|g| g.id)
    );
    assert_eq!(actual.group_id, Some(child.id));
    assert_eq!(transform::plain_text(&actual)?, text);
    assert!(actual.formats == item.formats);
    assert_eq!(actual.quick_paste_key, item.quick_paste_key);
    assert_eq!(actual.note, item.note);
    assert_eq!(actual.created_at_ms, item.created_at_ms);
    assert_eq!(actual.last_used_at_ms, item.last_used_at_ms);
    assert_eq!(actual.source_app, item.source_app);
    assert!(actual.is_sticky && actual.dont_auto_delete);
    assert_eq!(actual.sticky_order, 9.25);
    assert_eq!(actual.paste_count, 12);
    assert_eq!(
        target
            .reader()?
            .search(&Query::parse("marker")?, 10)?
            .hits
            .len(),
        2
    );
    let retry = import(ImportKind::Jsonl, &archive, &dest, None, |_| {})?;
    assert_eq!((retry.imported, retry.existing), (0, 2));
    assert_eq!(fs::read(&archive)?, original);
    Ok(())
}

#[test]
fn jsonl_filters_credentials_metadata_and_private_mime_before_writing_any_assets() -> Test {
    let tmp = tempfile::tempdir()?;
    let input = tmp.path().join("source");
    let mut store = Store::open(&input)?;
    let marker = format!("{}={}", "password", "only-a-test");
    fs::write(input.join("vault.db"), &marker)?;
    fs::write(input.join("config.toml"), &marker)?;
    let mut items = vec![ClipItem::text("normal"), ClipItem::text(&marker)];
    let mut note = ClipItem::text("not exported");
    note.note = marker.clone();
    items.push(note);
    for name in [
        "text/csv",
        "application/json",
        "text/uri-list",
        "ExcludeClipboardContentFromMonitorProcessing",
        &marker,
    ] {
        let mut item = ClipItem::text("not exported");
        item.formats.push(ClipFormat {
            name: name.into(),
            data: marker.as_bytes().to_vec(),
            win_format_id: None,
            priority: 5,
        });
        items.push(item);
    }
    store.insert_batch(&items)?;
    let out = tmp.path().join("export.jsonl");
    let p = export_jsonl(&input, &out)?;
    assert_eq!((p.imported, p.skipped), (1, 7));
    assert!(!fs::read_to_string(&out)?.contains(&marker));
    assert_eq!(
        fs::read_dir(tmp.path().join("export.jsonl.assets"))?.count(),
        1
    );
    assert_eq!(fs::read_to_string(input.join("vault.db"))?, marker);
    Ok(())
}

#[test]
fn jsonl_skips_tampering_traversal_inconsistent_format_ids_and_credentials() -> Test {
    let tmp = tempfile::tempdir()?;
    let archive = tmp.path().join("test.jsonl");
    let assets = tmp.path().join("test.jsonl.assets");
    fs::create_dir(&assets)?;
    let hash = blake3::hash(b"data").to_hex().to_string();
    fs::write(assets.join(&hash), b"data")?;
    let record = |id, asset: &str| {
        json!({"formats":[{"name":"CF_UNICODETEXT","asset":asset,"win_format_id":id}]}).to_string()
    };
    fs::write(
        &archive,
        [
            record(2, &hash),
            record(13, "../../no"),
            record(13, &"0".repeat(64)),
            json!({"text":format!("password={}", "synthetic")}).to_string(),
            "bad json".into(),
            json!({"text":"visible"}).to_string(),
        ]
        .join("\n"),
    )?;
    let out = tmp.path().join("out");
    let p = import(ImportKind::Jsonl, &archive, &out, None, |_| {})?;
    assert_eq!((p.scanned, p.imported, p.skipped), (6, 1, 5));
    assert_eq!(Store::open(out)?.load(1)?.preview_text, "visible");
    fs::write(&archive, r#"{"version":77,"text":"newer"}"#)?;
    assert!(matches!(
        import(
            ImportKind::Jsonl,
            &archive,
            &tmp.path().join("other"),
            None,
            |_| {}
        ),
        Err(ImportError::JsonlVersion(1))
    ));
    Ok(())
}

#[test]
fn new_imports_cancel_at_a_committed_page_and_resume_without_replay() -> Test {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("history.jsonl");
    let body = (0..502)
        .map(|i| json!({"text":format!("sample {i}")}).to_string())
        .collect::<Vec<_>>()
        .join("\n");
    fs::write(&path, &body)?;
    let mut db = Store::open(tmp.path().join("out"))?;
    let result = import_into(ImportKind::Jsonl, &path, &mut db, None, |p, _| {
        p.batches == 0
    });
    assert!(matches!(result, Err(ImportError::Cancelled)));
    assert_eq!(db.reader()?.stats()?.clips, 500);
    let p = import_into(ImportKind::Jsonl, &path, &mut db, Some(501), |_, _| true)?;
    assert_eq!((p.scanned, p.existing, p.imported), (501, 500, 1));
    db.release_memory()?;
    assert_eq!(db.reader()?.stats()?.clips, 501);
    assert_eq!(fs::read_to_string(path)?, body);
    Ok(())
}

#[test]
fn import_never_replaces_its_source_with_a_short_search_index() -> Test {
    let dir = tempfile::tempdir()?;
    let input = dir.path().join(".short-terms-v2");
    let original = r#"{"text":"合成样本"}"#;
    fs::write(&input, original)?;
    let result = import(ImportKind::Jsonl, &input, dir.path(), None, |_| {});
    assert_eq!(fs::read(input)?, original.as_bytes());
    assert!(matches!(result, Err(ImportError::SameFile)));
    assert!(!dir.path().join("history.db").exists());
    Ok(())
}

#[test]
fn import_rejects_pack_paths_and_hard_links_including_copyq_children() -> Test {
    use std::io::Write;

    let dir = tempfile::tempdir()?;
    let dest = dir.path().join("profile");
    let mut store = Store::open(&dest)?;
    let mut original = ClipItem::text("original");
    original.formats[0].priority = 1;
    store.insert_batch(&[original])?;
    let pack = dest.join("blobs/pack-000001.dtp");
    // A torn tail can be a valid exchange record even after an invalid binary line.
    let line = json!({"text": "synthetic".repeat(512)});
    writeln!(fs::OpenOptions::new().append(true).open(&pack)?, "\n{line}")?;
    let before = fs::read(&pack)?;
    let copyq = dir.path().join("copyq");
    fs::create_dir(&copyq)?;
    fs::write(copyq.join("a.txt"), "unrelated")?;
    let alias = copyq.join("b.jsonl");
    fs::hard_link(&pack, &alias)?;
    for (kind, input) in [
        (ImportKind::Jsonl, &pack),
        (ImportKind::Jsonl, &alias),
        (ImportKind::CopyQ, &copyq),
    ] {
        let result = import(kind, input, &dest, None, |_| {});
        assert_eq!(fs::metadata(&pack)?.len(), before.len() as u64);
        assert!(matches!(result, Err(ImportError::SameFile)));
        assert_eq!(fs::read(&pack)?, before);
        assert_eq!(store.reader()?.stats()?.clips, 1);
    }
    Ok(())
}

#[test]
fn foreign_snapshot_open_is_read_only_refuses_wal_and_self_import() -> Test {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("foreign.db");
    let dest = dir.path().join("destination");
    rusqlite::Connection::open(&path)?.execute_batch("CREATE TABLE unknown(id);")?;
    let original = fs::read(&path)?;
    for kind in [ImportKind::EcoPaste, ImportKind::ClipboardX] {
        assert!(matches!(
            import(kind, &path, &dest, None, |_| {}),
            Err(ImportError::Schema(_))
        ));
        assert_eq!(fs::read(&path)?, original);
        assert!(!dir.path().join("foreign.db-shm").exists());
        assert!(matches!(
            import(kind, &dest.join("history.db"), &dest, None, |_| {}),
            Err(ImportError::SameFile)
        ));
    }
    fs::write(dir.path().join("foreign.db-wal"), b"pending")?;
    assert!(matches!(
        import(ImportKind::EcoPaste, &path, &dest, None, |_| {}),
        Err(ImportError::PendingWal)
    ));
    Ok(())
}

#[test]
fn oversized_export_aborts_before_loading_assets_and_leaves_no_partial_manifest() -> Test {
    let dir = tempfile::tempdir()?;
    let data = dir.path().join("source");
    let mut store = Store::open(&data)?;
    store.insert_batch(&[ClipItem::text("first"), ClipItem::text("last")])?;
    rusqlite::Connection::open(data.join("history.db"))?
        .execute("UPDATE clips SET total_bytes=134217729 WHERE id=2", [])?;
    let output = dir.path().join("out.jsonl");
    assert!(export_jsonl(&data, &output).is_err());
    assert!(!output.exists());
    assert!(!dir.path().join("out.jsonl.assets").exists());
    Ok(())
}

#[test]
fn jsonl_forward_groups_survive_bad_rows_and_clip_ids_cannot_shadow_lines() -> Test {
    let tmp = tempfile::tempdir()?;
    let input = tmp.path().join("test.jsonl");
    fs::write(
        &input,
        r#"{"id":2,"group":{"name":"child","parent_id":1}}
broken
{"id":1,"group":{"name":"parent"}}
{"id":5,"text":"first","item":{"group_id":2}}
{"text":"second"}
"#,
    )?;
    let out = tmp.path().join("out");
    let p = import(ImportKind::Jsonl, &input, &out, None, |_| {})?;
    assert_eq!((p.imported, p.skipped, p.existing), (2, 1, 0));
    let db = Store::open(&out)?;
    let groups = db.groups()?;
    let child = groups.iter().find(|g| g.name == "child").unwrap();
    assert_eq!(
        child.parent_id,
        groups.iter().find(|g| g.name == "parent").map(|g| g.id)
    );
    assert_eq!(db.load(1)?.group_id, Some(child.id));
    assert_eq!(db.load(2)?.preview_text, "second");
    let resumed = import(ImportKind::Jsonl, &input, &out, None, |_| {})?;
    assert_eq!((resumed.imported, resumed.existing), (0, 2));
    Ok(())
}

#[test]
fn jsonl_many_tiny_assets_are_rejected_without_affecting_later_records() -> Test {
    let tmp = tempfile::tempdir()?;
    let input = tmp.path().join("test.jsonl");
    let assets = tmp.path().join("test.jsonl.assets");
    fs::create_dir(&assets)?;
    let digest = blake3::hash(b"x").to_hex().to_string();
    fs::write(assets.join(&digest), b"x")?;
    let formats = (0..1025)
        .map(|i| json!({"name":format!("X-{i}"),"asset":digest}))
        .collect::<Vec<_>>();
    fs::write(
        &input,
        format!("{}\n{}\n", json!({"formats":formats}), json!({"text":"ok"})),
    )?;
    let p = import(
        ImportKind::Jsonl,
        &input,
        &tmp.path().join("out"),
        None,
        |_| {},
    )?;
    assert_eq!((p.skipped, p.imported), (1, 1));
    Ok(())
}

#[test]
fn jsonl_v2_unknown_fields_fail_with_schema_and_format_only_normalizes_kind() -> Test {
    let tmp = tempfile::tempdir()?;
    let v2 = tmp.path().join("v2.jsonl");
    fs::write(&v2, r#"{"version":2,"future_field":true,"text":"hi"}"#)?;
    assert!(matches!(
        import(
            ImportKind::Jsonl,
            &v2,
            &tmp.path().join("v2out"),
            None,
            |_| {}
        ),
        Err(ImportError::JsonlVersion(1))
    ));

    let archive = tmp.path().join("img.jsonl");
    let assets = tmp.path().join("img.jsonl.assets");
    fs::create_dir(&assets)?;
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbaImage::new(4, 3).write_to(&mut png, image::ImageFormat::Png)?;
    let png = png.into_inner();
    let digest = blake3::hash(&png).to_hex().to_string();
    fs::write(assets.join(&digest), &png)?;
    fs::write(
        &archive,
        format!("{}\n", json!({"formats":[{"name":"PNG","asset":digest}]})),
    )?;
    #[cfg(unix)]
    let source = {
        let link = tmp.path().join("alias.jsonl");
        std::os::unix::fs::symlink(&archive, &link)?;
        link
    };
    #[cfg(not(unix))]
    let source = archive.clone();
    let out = tmp.path().join("img_out");
    let p = import(ImportKind::Jsonl, &source, &out, None, |_| {})?;
    assert_eq!((p.imported, p.skipped), (1, 0));
    let clip = Store::open(&out)?.load(1)?;
    assert_eq!(clip.primary_kind, clip_core::model::FormatKind::Image);
    assert_eq!((clip.image_width, clip.image_height), (Some(4), Some(3)));
    assert!(clip.created_at_ms > 0);
    Ok(())
}

#[test]
fn jsonl_retry_checks_payloads_before_repairing_missing_history_assets() -> Test {
    let temp = tempfile::tempdir()?;
    let input = temp.path().join("example.jsonl");
    let profile = temp.path().join("out");
    let text = "demo".repeat(2000);
    fs::write(&input, json!({"text":text}).to_string())?;
    let load = || import(ImportKind::Jsonl, &input, &profile, None, |_| {});
    assert_eq!(load()?.imported, 1);
    let db = rusqlite::Connection::open(profile.join("history.db"))?;
    assert_eq!(
        db.execute("UPDATE blobs SET pack_offset=pack_offset+100000000", [])?,
        1
    );
    drop(db);
    let repaired = load()?;
    assert_eq!((repaired.existing, repaired.skipped), (1, 0));
    assert_eq!(
        Store::open(&profile)?.formats(1)?[0].data,
        ClipFormat::unicode(&text).data
    );
    Ok(())
}

#[test]
fn ditto_jsonl_round_trip_preserves_repeated_names_and_epoch_timestamps() -> Test {
    let dir = tempfile::tempdir()?;
    let source = dir.path().join("Ditto.db");
    let first = dir.path().join("first");
    let second = dir.path().join("second");
    let archive = dir.path().join("history.jsonl");
    rusqlite::Connection::open(&source)?.execute_batch(
        "CREATE TABLE Main(lID INTEGER PRIMARY KEY, mText TEXT);
         CREATE TABLE Data(lParentID INTEGER, strClipBoardFormat TEXT, ooData BLOB);
         INSERT INTO Main VALUES(1,'entry');
         INSERT INTO Data VALUES(1,'CF_UNICODETEXT',X'41000000'),(1,'CF_UNICODETEXT',X'42000000');",
    )?;
    assert_eq!(
        import(ImportKind::Ditto, &source, &first, None, |_| {})?.formats,
        2
    );
    assert_eq!(export_jsonl(&first, &archive)?.formats, 2);
    let report = import(ImportKind::Jsonl, &archive, &second, None, |_| {})?;
    assert_eq!((report.imported, report.formats, report.skipped), (1, 2, 0));
    let restored = Store::open(&second)?.load(1)?;
    assert_eq!((restored.created_at_ms, restored.last_used_at_ms), (0, 0));
    assert!(restored.formats == Store::open(&first)?.formats(1)?);
    Ok(())
}

#[test]
fn text_shorthand_distinguishes_epoch_and_missing_times_and_ignores_clip_ids() -> Test {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("times.jsonl");
    fs::write(
        &path,
        r#"{"id":0,"text":"first","item":{"created_at_ms":0,"last_used_at_ms":123000}}
{"id":-7,"text":"second","item":{"created_at_ms":1000,"last_used_at_ms":0}}
{"id":"external","text":"third","item":{"created_at_ms":0}}
{"text":"fourth","item":{"last_used_at_ms":0}}
{"text":"fifth","item":{"created_at_ms":1000}}
"#,
    )?;
    let out = tmp.path().join("out");
    let p = import(ImportKind::Jsonl, &path, &out, None, |_| {})?;
    assert_eq!((p.imported, p.skipped), (5, 0));
    let store = Store::open(&out)?;
    for (id, created, used) in [(1, 0, 123000), (2, 1000, 0), (3, 0, 0), (5, 1000, 1000)] {
        let clip = store.load(id)?;
        assert_eq!((clip.created_at_ms, clip.last_used_at_ms), (created, used));
    }
    let fourth = store.load(4)?;
    assert!(fourth.created_at_ms > 0);
    assert_eq!(fourth.last_used_at_ms, 0);
    let p = import(ImportKind::Jsonl, &path, &out, None, |_| {})?;
    assert_eq!(p.existing, 5);
    let archive = tmp.path().join("roundtrip.jsonl");
    export_jsonl(&out, &archive)?;
    let roundtrip = tmp.path().join("roundtrip");
    import(ImportKind::Jsonl, &archive, &roundtrip, None, |_| {})?;
    let restored = Store::open(roundtrip)?;
    for id in 1..=5 {
        let item = store.load(id)?;
        let restored = restored.load(id)?;
        assert_eq!(
            (item.preview_text, item.created_at_ms, item.last_used_at_ms),
            (
                restored.preview_text,
                restored.created_at_ms,
                restored.last_used_at_ms
            )
        );
    }
    Ok(())
}

#[test]
fn copyq_sampling_then_resume_preserves_newest_first_order() -> Test {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("tabs.json");
    fs::write(&path, r#"["newest","middle","oldest"]"#)?;
    let sampled_at = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
    fs::File::options()
        .write(true)
        .open(&path)?
        .set_modified(sampled_at)?;
    let sample = tmp.path().join("sample");
    let direct = tmp.path().join("direct");
    import(ImportKind::CopyQ, &path, &sample, Some(1), |_| {})?;
    let result = import(ImportKind::CopyQ, &path, &sample, None, |_| {})?;
    assert_eq!((result.imported, result.existing), (2, 1));
    import(ImportKind::CopyQ, &path, &direct, None, |_| {})?;
    let order = |dir| -> Result<Vec<_>, Box<dyn Error>> {
        let store = Store::open(dir)?;
        let hits = store.reader()?.search(&Query::parse("")?, 10)?.hits;
        Ok(hits
            .into_iter()
            .map(|hit| {
                (
                    hit.preview_text,
                    store.load(hit.id).unwrap().last_used_at_ms,
                )
            })
            .collect())
    };
    let resumed = order(sample)?;
    assert_eq!(
        resumed.iter().map(|(s, _)| s.as_str()).collect::<Vec<_>>(),
        ["newest", "middle", "oldest"]
    );
    assert_eq!(resumed[0].1, 1_700_000_000_000);
    assert_eq!(resumed, order(direct)?);
    Ok(())
}

#[test]
fn app_import_filters_custom_rules_and_indexes_explicitly_allowed_text() -> Test {
    use clip_core::policy::{PrivacyRules, PrivacySettings};
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("tabs.txt");
    let allowed = "password=Synthetic-Allowed931";
    fs::write(
        &path,
        format!("internal only\n{allowed}\npassword=Synthetic-Blocked921\n"),
    )?;
    let mut store = Store::open(tmp.path().join("out"))?;
    store.set_privacy_rules(
        PrivacyRules::compile(PrivacySettings {
            keywords: vec!["internal only".into()],
            allow_keywords: vec!["Synthetic-Allowed".into()],
            ..Default::default()
        })
        .unwrap(),
    );
    let result = import_into(ImportKind::CopyQ, &path, &mut store, None, |_, _| true)?;
    assert_eq!((result.imported, result.skipped), (1, 2));
    let hits = store
        .reader()?
        .search(&Query::parse("Allowed931")?, 10)?
        .hits;
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].preview_text, allowed);
    Ok(())
}

#[test]
fn damaged_jsonl_assets_cannot_publish_groups_even_across_pages() -> Test {
    let tmp = tempfile::tempdir()?;
    let input = tmp.path().join("damaged.jsonl");
    let assets = tmp.path().join("damaged.jsonl.assets");
    fs::create_dir(&assets)?;
    let data = ClipFormat::unicode("synthetic sample").data;
    let digest = blake3::hash(&data).to_hex().to_string();
    let mut rows = (1..=501)
        .map(|id| json!({"id": id, "group":{"name":format!("group {id}")}}).to_string())
        .collect::<Vec<_>>();
    rows.push(json!({"text":"password=Synthetic-Blocked921"}).to_string());
    rows.push(
        json!({"formats":[{"name":"CF_UNICODETEXT","asset":digest}],"item":{"group_id":501}})
            .to_string(),
    );
    fs::write(&input, rows.join("\n"))?;
    let out = tmp.path().join("out");
    let mut store = Store::open(&out)?;
    let original = store.add_group(&GroupNode {
        name: "original".into(),
        ..Default::default()
    })?;
    let mut flipped = data.clone();
    flipped[0] ^= 1;
    for contents in [None, Some(&[][..]), Some(&flipped[..])] {
        if let Some(bytes) = contents {
            fs::write(assets.join(&digest), bytes)?;
        }
        let result = import_into(ImportKind::Jsonl, &input, &mut store, None, |_, db| {
            assert_eq!(db.groups().unwrap().len(), 1);
            true
        });
        let err = result.unwrap_err().to_string();
        assert!(
            err.contains(if contents.is_none() {
                "missing_assets=1"
            } else {
                "corrupt_assets=1"
            }),
            "{err}"
        );
        assert!(err.contains("privacy_skipped=1"), "{err}");
        let groups = store.groups()?;
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].id, original);
    }
    fs::write(assets.join(&digest), data)?;
    let renamed = tmp.path().join("repaired.jsonl");
    fs::rename(input, &renamed)?;
    fs::rename(assets, tmp.path().join("repaired.jsonl.assets"))?;
    let p = import(ImportKind::Jsonl, &renamed, &out, None, |_| {})?;
    assert_eq!((p.imported, p.groups, p.skipped), (1, 501, 1));
    let groups = store.groups()?;
    assert_eq!(groups.len(), 502);
    assert_eq!(
        store.load(1)?.group_id,
        groups.iter().find(|g| g.name == "group 501").map(|g| g.id)
    );
    Ok(())
}

#[test]
fn retry_after_rule_change_does_not_publish_groups_for_existing_clips() -> Test {
    use clip_core::policy::{PrivacyRules, PrivacySettings};
    let tmp = tempfile::tempdir()?;
    let input = tmp.path().join("history.jsonl");
    let out = tmp.path().join("profile");
    let manifest = format!(
        r#"{{"id":1,"group":{{"name":"Hidden"}}}}
{{"text":"already imported"}}
{{"formats":[{{"name":"PNG","asset":"{}"}}]}}"#,
        "0".repeat(64)
    );
    fs::write(&input, manifest)?;
    let blocked = PrivacyRules::compile(PrivacySettings {
        keywords: vec!["Hidden".into()],
        ..Default::default()
    })
    .unwrap();
    let p = clip_migrate::import_with_rules(
        ImportKind::Jsonl,
        &input,
        &out,
        Some(1),
        &blocked,
        |_| {},
    )?;
    assert_eq!((p.imported, p.groups, p.skipped_groups), (1, 0, 1));
    assert!(matches!(
        import(ImportKind::Jsonl, &input, &out, None, |_| {}),
        Err(ImportError::InvalidAssets { missing: 1, .. })
    ));
    assert!(Store::open(&out)?.groups()?.is_empty());

    fs::write(
        &input,
        "{\"id\":1,\"group\":{\"name\":\"Public\"}}\n{\"text\":\"登录密码＝Synthetic-432\"}",
    )?;
    let p = import(ImportKind::Jsonl, &input, &out, None, |_| {})?;
    assert_eq!((p.imported, p.groups, p.privacy_skipped), (0, 0, 1));
    assert!(Store::open(out)?.groups()?.is_empty());
    Ok(())
}

#[test]
fn jsonl_missing_time_defaults_are_identical_for_text_and_asset_records() -> Test {
    let tmp = tempfile::tempdir()?;
    let input = tmp.path().join("times.jsonl");
    let assets = tmp.path().join("times.jsonl.assets");
    fs::create_dir(&assets)?;
    let data = ClipFormat::unicode("synthetic").data;
    let hash = blake3::hash(&data).to_hex().to_string();
    fs::write(assets.join(&hash), data)?;
    let mut rows = Vec::new();
    let cases = [
        (None, None),
        (None, Some(0)),
        (None, Some(5678)),
        (Some(1234), None),
        (Some(0), None),
        (Some(0), Some(5678)),
        (Some(1234), Some(0)),
    ];
    for (created, used) in cases {
        let mut item = json!({"note":"timestamps"});
        if let Some(c) = created {
            item["created_at_ms"] = json!(c);
        }
        if let Some(u) = used {
            item["last_used_at_ms"] = json!(u);
        }
        rows.push(json!({"text":"synthetic","item":item}).to_string());
        rows.push(
            json!({"formats":[{"name":"CF_UNICODETEXT","asset":hash}],"item":item}).to_string(),
        );
    }
    fs::write(&input, rows.join("\n"))?;
    let out = tmp.path().join("profile");
    let start = jiff::Timestamp::now().as_millisecond();
    let p = import(ImportKind::Jsonl, &input, &out, None, |_| {})?;
    let end = jiff::Timestamp::now().as_millisecond();
    let store = Store::open(&out)?;
    assert_eq!(p.imported as usize, rows.len());
    for (i, (created, used)) in cases.into_iter().enumerate() {
        for id in [1, 2] {
            let item = store.load(2 * i as i64 + id)?;
            if let Some(t) = created {
                assert_eq!(item.created_at_ms, t);
            } else {
                assert!((start..=end).contains(&item.created_at_ms));
            }
            assert_eq!(item.last_used_at_ms, used.unwrap_or(item.created_at_ms));
        }
    }
    Ok(())
}

#[test]
fn filtered_jsonl_export_detaches_clips_from_private_groups_and_descendants() -> Test {
    let tmp = tempfile::tempdir()?;
    let input = tmp.path().join("source");
    let mut store = Store::open(&input)?;
    let add = |name: &str, parent_id| {
        store.add_group(&GroupNode {
            name: name.into(),
            parent_id,
            ..Default::default()
        })
    };
    let child = add("child", None)?;
    let leaf = add("leaf", Some(child))?;
    let private = add("password=Synthetic-Blocked921", None)?;
    let public = add("public", None)?;
    store.move_group(child, Some(private))?;
    for group_id in [private, child, leaf, public] {
        let mut item = ClipItem::text("ordinary text");
        item.group_id = Some(group_id);
        store.insert_batch(&[item])?;
    }
    let output = tmp.path().join("history.jsonl");
    let p = export_jsonl(&input, &output)?;
    assert_eq!(
        (p.groups, p.skipped_groups, p.imported, p.skipped),
        (1, 3, 4, 0)
    );
    let manifest = fs::read_to_string(&output)?;
    assert!(!manifest.contains("Synthetic-Blocked921"));
    let lines = manifest
        .lines()
        .map(serde_json::from_str::<serde_json::Value>)
        .collect::<Result<Vec<_>, _>>()?;
    assert_eq!(lines.len(), 5);
    assert_eq!(lines[0]["id"], public);
    for row in &lines[1..4] {
        assert!(row["item"]["group_id"].is_null());
    }
    assert_eq!(lines[4]["item"]["group_id"], public);
    assert_eq!(store.load(1)?.group_id, Some(private));
    Ok(())
}

#[test]
fn jsonl_import_filters_the_same_subtrees_as_export_across_batches_and_retries() -> Test {
    use clip_core::policy::{PrivacyRules, PrivacySettings};
    use clip_migrate::{export_jsonl_with_rules, import_with_rules};

    let tmp = tempfile::tempdir()?;
    let input = tmp.path().join("tree.jsonl");
    let rules = PrivacyRules::compile(PrivacySettings {
        keywords: vec!["hidden branch".into()],
        ..Default::default()
    })
    .unwrap();
    let mut rows = vec![
        json!({"id":4,"group":{"name":"leaf","parent_id":3}}),
        json!({"id":3,"group":{"name":"child","parent_id":2}}),
        json!({"id":5,"group":{"name":"sibling","parent_id":1}}),
    ];
    rows.extend((10..510).map(|id| json!({"id":id,"group":{"name":format!("public {id}")}})));
    rows.extend([
        json!({"id":2,"group":{"name":"hidden branch","parent_id":1}}),
        json!({"id":1,"group":{"name":"root"}}),
        json!({"id":6,"group":{"name":"another child","parent_id":2}}),
    ]);
    for id in [2, 3, 4, 6, 5] {
        rows.push(json!({"text":format!("sample {id}"),"item":{"group_id":id}}));
    }
    let original = rows
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    fs::write(&input, &original)?;
    let source = tmp.path().join("source");
    import(ImportKind::Jsonl, &input, &source, None, |_| {})?;
    let exported = export_jsonl_with_rules(&source, &tmp.path().join("filtered.jsonl"), &rules)?;
    let dest = tmp.path().join("filtered");
    let run = || import_with_rules(ImportKind::Jsonl, &input, &dest, None, &rules, |_| {});
    let p = run()?;
    assert_eq!(
        (p.groups, p.skipped_groups, p.imported, p.skipped),
        (502, 4, 5, 0)
    );
    assert_eq!(
        (p.groups, p.skipped_groups),
        (exported.groups, exported.skipped_groups)
    );
    let db = Store::open(&dest)?;
    let groups = db.groups()?;
    assert_eq!(groups.len(), 502);
    let root = groups.iter().find(|g| g.name == "root").unwrap();
    let sibling = groups.iter().find(|g| g.name == "sibling").unwrap();
    assert_eq!(sibling.parent_id, Some(root.id));
    for id in 1..=4 {
        assert_eq!(db.load(id)?.group_id, None);
    }
    assert_eq!(db.load(5)?.group_id, Some(sibling.id));
    let retry = run()?;
    assert_eq!(
        (retry.existing, retry.skipped_groups, retry.imported),
        (5, 4, 0)
    );
    assert_eq!(fs::read_to_string(&input)?, original);
    Ok(())
}

#[test]
fn jsonl_resume_detaches_new_clips_even_if_old_group_mappings_exist() -> Test {
    use clip_core::policy::{PrivacyRules, PrivacySettings};
    let tmp = tempfile::tempdir()?;
    let input = tmp.path().join("partial.jsonl");
    fs::write(
        &input,
        r#"{"id":1,"group":{"name":"hidden branch"}}
{"id":2,"group":{"name":"child","parent_id":1}}
{"text":"before","item":{"group_id":2}}
{"text":"direct","item":{"group_id":1}}
{"text":"nested","item":{"group_id":2}}"#,
    )?;
    let out = tmp.path().join("out");
    import(ImportKind::Jsonl, &input, &out, Some(1), |_| {})?;
    let mut db = Store::open(&out)?;
    let original = db.load(1)?.group_id;
    assert!(original.is_some());
    db.set_privacy_rules(
        PrivacyRules::compile(PrivacySettings {
            keywords: vec!["hidden branch".into()],
            ..Default::default()
        })
        .unwrap(),
    );
    let p = import_into(ImportKind::Jsonl, &input, &mut db, None, |_, _| true)?;
    assert_eq!((p.existing, p.imported, p.skipped_groups), (1, 2, 2));
    assert_eq!(db.load(1)?.group_id, original);
    assert_eq!(db.load(2)?.group_id, None);
    assert_eq!(db.load(3)?.group_id, None);
    Ok(())
}

#[test]
fn jsonl_group_only_manifest_preserves_forward_links_and_retry_identity() -> Test {
    let tmp = tempfile::tempdir()?;
    let input = tmp.path().join("groups.jsonl");
    fs::write(
        &input,
        r#"{"id":1,"group":{"name":"child","parent_id":2}}
{"id":2,"group":{"name":"parent"}}
{"id":4,"group":{"name":"hidden child","parent_id":3}}
{"id":3,"group":{"name":"password=Synthetic-Blocked921"}}"#,
    )?;
    let out = tmp.path().join("out");
    let p = import(ImportKind::Jsonl, &input, &out, Some(1), |_| {})?;
    assert_eq!((p.groups, p.skipped_groups, p.scanned), (2, 2, 0));
    import(ImportKind::Jsonl, &input, &out, None, |_| {})?;
    let groups = Store::open(out)?.groups()?;
    assert_eq!(groups.len(), 2);
    let child = groups.iter().find(|g| g.name == "child").unwrap();
    let parent = groups.iter().find(|g| g.name == "parent").unwrap();
    assert_eq!(child.parent_id, Some(parent.id));
    Ok(())
}
