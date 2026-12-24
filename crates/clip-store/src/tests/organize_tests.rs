use super::*;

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
fn truncated_summary_does_not_hide_a_whitelisted_live_search_result() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut store = Store::open(dir.path())?;
    store.set_privacy_rules(
        clip_core::policy::PrivacyRules::compile(clip_core::policy::PrivacySettings {
            allow_regex: vec!["demophrase$".into()],
            ..Default::default()
        })
        .unwrap(),
    );
    let text = format!("password=sample {} demophrase", "中".repeat(2100));
    let mut item = ClipItem::text(&text);
    let id = store.capture(&item)?;
    let reader = store.reader()?;
    assert_eq!(ids(&reader, "demophrase"), [id]);
    item.preview_text = "password=separate".into();
    store.capture(&item)?;
    assert!(ids(&reader, "demophrase").is_empty());
    Ok(())
}

#[test]
fn privacy_exceptions_apply_to_live_indexes_and_recopy_but_not_default_profiles() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut store = Store::open(dir.path())?;
    let item = ClipItem::text("password=demophrase");
    let id = store.capture(&item)?;
    let reader = store.reader()?;
    assert!(ids(&reader, "demophrase").is_empty());
    store.set_privacy_rules(
        clip_core::policy::PrivacyRules::compile(clip_core::policy::PrivacySettings {
            allow_keywords: vec!["demophrase".into()],
            ..Default::default()
        })
        .unwrap(),
    );
    assert_eq!(store.capture(&item)?, id);
    assert_eq!(ids(&reader, "demophrase"), [id]);
    store.edit_text(id, "password=demophrase edited", false)?;
    assert_eq!(ids(&reader, "edited"), [id]);
    Ok(())
}

#[test]
fn recopy_replaces_short_term_postings_using_the_current_privacy_rules() -> Result<()> {
    use clip_core::policy::{PrivacyRules, PrivacySettings};

    let dir = tempfile::tempdir()?;
    let mut store = Store::open(dir.path())?;
    let item = ClipItem::text("内部样本");
    let id = store.capture(&item)?;
    let reader = store.reader()?;
    assert_eq!(ids(&reader, "内部"), [id]);
    store.set_privacy_rules(
        PrivacyRules::compile(PrivacySettings {
            keywords: vec!["内部".into()],
            ..Default::default()
        })
        .unwrap(),
    );
    assert_eq!(store.capture(&item)?, id);
    assert!(ids(&reader, "内").is_empty());
    assert!(ids(&Store::open(dir.path())?.reader()?, "内部").is_empty());
    store.set_privacy_rules(PrivacyRules::default());
    assert_eq!(store.capture(&item)?, id);
    assert_eq!(ids(&reader, "内部"), [id]);
    Ok(())
}

#[test]
fn custom_privacy_stops_new_edits_and_protects_old_sources() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut store = Store::open(dir.path())?;
    let ids = store.insert_batch(&[ClipItem::text("internal"), ClipItem::text("plain")])?;
    store.set_privacy_rules(
        clip_core::policy::PrivacyRules::compile(clip_core::policy::PrivacySettings {
            keywords: vec!["internal".into()],
            ..Default::default()
        })
        .unwrap(),
    );
    assert!(store.editable_text(ids[0]).is_err());
    for new in [true, false] {
        assert!(store.edit_text(ids[1], "internal", new).is_err());
    }
    assert_eq!(store.editable_text(ids[1])?, "plain");
    assert_eq!(store.reader()?.stats()?.clips, 2);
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
