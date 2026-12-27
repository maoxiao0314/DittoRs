use super::*;
use clip_core::model::ClipItem;
use std::sync::Arc;

fn load(db: &Store, ids: &[i64], paste: Paste, separator: &str) -> Result<Box<ClipItem>> {
    let reader = db.reader()?;
    let keys = ids
        .iter()
        .map(|id| reader.key(*id))
        .collect::<clip_store::Result<Vec<_>>>()?;
    replay::load(&reader, &keys, paste, separator)
}

#[test]
fn shutdown_drains_staged_captures_and_latest_observes_the_barrier() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let (ui, events) = async_channel::unbounded();
    let (jobs, work) = async_channel::bounded(1);
    let History { loader, writer, .. } = open(
        dir.path(),
        ui,
        work,
        Default::default(),
        true,
        Box::new(|_, _| Ok(())),
    )?;
    let (stage, preparer) = replay::stager(dir.path().to_owned(), jobs.clone())?;
    for n in 0..12 {
        let item = ClipItem::text(&format!("entry {n}"));
        assert!(
            stage
                .send(replay::Stage::Capture(Box::new(item), 1024, None))
                .is_ok()
        );
    }
    let request = replay::Writes::default().request(
        5,
        Source::Latest,
        Paste::new(PasteMode::PlainText),
        String::new(),
    );
    assert!(stage.send(replay::Stage::Latest(loader, request)).is_ok());
    drop(stage);
    assert!(preparer.join().is_ok());
    jobs.close();
    assert!(writer.join().is_ok());
    for _ in 0..12 {
        assert!(matches!(
            events.recv_blocking()?,
            Message::Captured(_, false)
        ));
    }
    let Message::Loaded {
        operation: 5, item, ..
    } = events.recv_blocking()?
    else {
        panic!()
    };
    assert_eq!(item?.preview_text, "entry 11");
    assert_eq!(Store::open(dir.path())?.reader()?.stats()?.clips, 12);
    Ok(())
}

#[test]
fn worker_reader_retries_open_and_preserves_profile_identity_after_idle() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut store = Store::open(dir.path())?;
    let id = store.insert_batch(&[ClipItem::text("item")])?[0];
    let key = store.reader()?.key(id)?;
    let mut worker = WorkerReader::new(&store);
    let connect = worker.connect;
    let opens = Arc::new(std::sync::atomic::AtomicUsize::default());
    let count = opens.clone();
    worker.connect = Box::new(move || {
        if count.fetch_add(1, std::sync::atomic::Ordering::Relaxed) == 0 {
            return Err(clip_store::StoreError::HistoryChanged);
        }
        connect()
    });
    assert!(worker.reader.is_none());
    assert!(worker.get().is_err());
    for _ in 0..2 {
        assert_eq!(worker.get()?.key(id)?, key);
    }
    worker.close();
    assert!(worker.reader.is_none());
    assert_eq!(worker.get()?.key(id)?, key);
    assert_eq!(opens.load(std::sync::atomic::Ordering::Relaxed), 3);
    Ok(())
}

#[test]
fn idle_reclaim_preserves_queued_work_and_wakes_without_polling() -> Result<()> {
    let (tx, rx) = mpsc::channel();
    tx.send(1)?;
    assert_eq!(recv_idle(&rx, Duration::ZERO, || unreachable!()), Some(1));
    let next = recv_idle(&rx, Duration::ZERO, || {
        let _ = tx.send(2);
    });
    assert_eq!(next, Some(2));
    drop(tx);
    assert_eq!(recv_idle(&rx, Duration::ZERO, || unreachable!()), None);
    Ok(())
}

#[test]
fn removing_a_clip_requires_releasing_its_binding_and_only_deletes_that_id() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut db = Store::open(dir.path())?;
    let ids = db.insert_batch(&["remove", "keep"].map(ClipItem::text))?;
    let (ui, events) = async_channel::unbounded();
    let mut writer = Writer {
        capture_failed: false,
        ui,
        active: HashMap::new(),
        bind: Box::new(|_, key| match key {
            None => Err(clip_platform::Error::Invalid("test failure")),
            Some(_) => Ok(()),
        }),
    };
    let id = ids[0];
    writer.bind_item(&db, id, Some("Ctrl+F5".into()))?;
    writer.process(&mut db, Job::Edit(Edit::Remove(id)));
    assert!(matches!(events.try_recv(), Ok(Message::Error(_))));
    assert!(writer.active.contains_key(&id));
    assert!(db.load(id).is_ok());
    writer.bind = Box::new(move |target, key| {
        assert_eq!(target, id);
        assert!(key.is_none());
        Ok(())
    });
    writer.process(&mut db, Job::Edit(Edit::Remove(id)));
    assert!(matches!(events.try_recv(), Ok(Message::Removed(removed)) if removed == id));
    assert!(writer.active.is_empty());
    assert!(db.hotkeys()?.is_empty());
    assert!(db.load(id).is_err());
    assert!(db.load(ids[1]).is_ok());
    Ok(())
}

#[test]
fn ten_captures_and_a_recopy_notify_the_popup_after_each_commit() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut db = Store::open(dir.path())?;
    let (ui, events) = async_channel::unbounded();
    let mut writer = Writer {
        capture_failed: false,
        ui,
        active: HashMap::new(),
        bind: Box::new(|_, _| Ok(())),
    };
    let mut ids = Vec::new();
    for i in (0..10).chain([0]) {
        let sample = format!("copy number {i}");
        writer.process(
            &mut db,
            Job::Capture(
                PreparedCapture::new(dir.path(), Box::new(ClipItem::text(&sample)), 1024)
                    .map(Box::new),
                None,
            ),
        );
        let Message::Captured(id, false) = events.try_recv()? else {
            return Err(std::io::Error::other("expected committed capture").into());
        };
        assert_eq!(db.load(id)?.preview_text, sample);
        ids.push(id);
    }
    assert_eq!(ids[0], ids[10]);
    assert_eq!(
        ids.into_iter()
            .collect::<std::collections::HashSet<_>>()
            .len(),
        10
    );
    Ok(())
}

#[test]
fn failed_capture_blocks_repeated_latest_pastes_until_a_new_commit() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut db = Store::open(dir.path())?;
    db.insert_batch(&[ClipItem::text("previous")])?;
    let (ui, events) = async_channel::unbounded();
    let loader = Loader::start(&db, ui.clone())?;
    let mut writer = Writer {
        capture_failed: false,
        ui,
        active: HashMap::new(),
        bind: Box::new(|_, _| Ok(())),
    };
    let latest = |number| {
        let request = replay::Writes::default().request(
            number,
            Source::Latest,
            Paste::new(PasteMode::PlainText),
            String::new(),
        );
        Job::Latest(loader.clone(), request)
    };
    writer.process(
        &mut db,
        Job::Capture(Err(clip_store::StoreError::InvalidBlob), None),
    );
    assert!(matches!(events.recv_blocking()?, Message::Error(_)));
    for number in [1, 2] {
        writer.process(&mut db, latest(number));
        assert!(matches!(
            events.recv_blocking()?,
            Message::Loaded { operation, item: Err(_), .. } if operation == number
        ));
    }
    let capture = PreparedCapture::new(dir.path(), Box::new(ClipItem::text("current")), 1024)?;
    writer.process(&mut db, Job::Capture(Ok(Box::new(capture)), None));
    assert!(matches!(
        events.recv_blocking()?,
        Message::Captured(_, false)
    ));
    writer.process(&mut db, latest(3));
    assert!(matches!(
        events.recv_blocking()?,
        Message::Loaded { operation: 3, item: Ok(item), .. } if item.preview_text == "current"
    ));
    Ok(())
}

#[test]
fn revoked_capture_does_not_poison_latest_or_emit_error() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut db = Store::open(dir.path())?;
    db.insert_batch(&[ClipItem::text("existing")])?;
    let (ui, events) = async_channel::unbounded();
    let loader = Loader::start(&db, ui.clone())?;
    let mut writer = Writer {
        capture_failed: false,
        ui,
        active: HashMap::new(),
        bind: Box::new(|_, _| Ok(())),
    };
    writer.process(
        &mut db,
        Job::Capture(Err(clip_store::StoreError::HistoryChanged), None),
    );
    assert!(!writer.capture_failed);
    assert!(events.is_empty());
    let request = replay::Writes::default().request(
        1,
        Source::Latest,
        Paste::new(PasteMode::PlainText),
        String::new(),
    );
    writer.process(&mut db, Job::Latest(loader, request));
    assert!(matches!(
        events.recv_blocking()?,
        Message::Loaded { operation: 1, item: Ok(item), .. } if item.preview_text == "existing"
    ));
    Ok(())
}

#[test]
fn pruning_unbinds_deleted_items_and_latest_ignores_pins() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut db = Store::open(dir.path())?;
    let ids = db.insert_batch(&["discard", "pinned", "latest"].map(ClipItem::text))?;
    db.set_sticky(ids[1], Sticky::Top)?;
    let (ui, events) = async_channel::unbounded();
    let (changes, bound) = mpsc::channel();
    let mut writer = Writer {
        capture_failed: false,
        ui,
        active: HashMap::new(),
        bind: Box::new(move |id, key| {
            changes.send((id, key)).unwrap();
            Ok(())
        }),
    };
    writer.bind_item(&db, ids[0], Some("Ctrl+F5".into()))?;
    writer.process(&mut db, Job::Prune(1, 0));
    assert!(matches!(events.try_recv(), Ok(Message::Changed)));
    assert_eq!(bound.try_iter().last(), Some((ids[0], None)));
    assert!(writer.active.is_empty());
    let loader = Loader::start(&db, writer.ui.clone())?;
    let request = replay::Writes::default().request(
        4,
        Source::Latest,
        Paste::new(PasteMode::PlainText),
        String::new(),
    );
    writer.process(&mut db, Job::Latest(loader, request));
    assert!(
        matches!(events.recv_blocking(), Ok(Message::Loaded {operation:4, ids: found, mode: PasteMode::PlainText, item: Ok(_), ..}) if found == [ids[2]])
    );
    Ok(())
}

#[test]
fn worker_exit_reconciles_item_keys_and_pruning_releases_them() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut db = Store::open(dir.path())?;
    let ids = db.insert_batch(&[ClipItem::text("bound"), ClipItem::text("cancelled")])?;
    db.set_hotkey(ids[0], Some("Ctrl+F5"))?;
    let (ui, _) = async_channel::unbounded();
    let (tx, rx) = mpsc::channel();
    let mut writer = Writer {
        capture_failed: false,
        ui,
        active: HashMap::new(),
        bind: Box::new(move |id, key| {
            tx.send((id, key)).unwrap();
            Ok(())
        }),
    };
    writer.sync_bindings(&db, ids.iter().copied().collect())?;
    assert_eq!(rx.try_recv()?, (ids[0], Some("Ctrl+F5".parse()?)));
    assert_eq!(rx.try_recv()?, (ids[1], None));
    writer.prune(&mut db, 1, 0)?;
    assert_eq!(rx.try_recv()?, (ids[0], None));
    assert!(writer.active.is_empty());
    Ok(())
}

#[test]
fn restoring_invalid_shortcuts_does_not_echo_the_stored_value() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut db = Store::open(dir.path())?;
    let id = db.insert_batch(&[ClipItem::text("entry")])?[0];
    db.set_hotkey(id, Some("private sample"))?;
    let (ui, messages) = async_channel::unbounded();
    let mut writer = Writer {
        capture_failed: false,
        ui,
        bind: Box::new(|_, _| Ok(())),
        active: HashMap::new(),
    };
    writer.restore(&db, true)?;
    assert!(matches!(messages.try_recv(), Ok(Message::Error(error))
        if !error.contains("private sample") && error.contains(&id.to_string())));
    Ok(())
}

#[test]
fn range_cannot_silently_shift_to_unseen_captures() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut db = Store::open(dir.path())?;
    db.insert_batch(&["A", "B", "C"].map(ClipItem::text))?;
    let (tx, rx) = async_channel::unbounded();
    let (jobs, work) = async_channel::bounded(4);
    let History { search, writer, .. } = open(
        dir.path(),
        tx,
        work,
        Default::default(),
        true,
        Box::new(|_, _| Ok(())),
    )?;
    let version = search.reset();
    let filter = Arc::new(Filter::default());
    assert!(search.request(version, &filter, Read::Page(0)));
    assert!(matches!(rx.recv_blocking()?, Message::Page(_, Ok(_))));
    db.insert_batch(&[ClipItem::text("D")])?;
    assert!(search.request(version, &filter, Read::Page(0)));
    assert!(matches!(
        rx.recv_blocking()?,
        Message::Page(_, Err(clip_store::StoreError::HistoryChanged))
    ));
    assert!(search.request(
        version,
        &filter,
        Read::Range {
            ticket: 1,
            from: 0,
            to: 1
        }
    ));
    assert!(matches!(rx.recv_blocking()?, Message::Range(_, 1, Err(_))));
    assert!(search.request(search.reset(), &filter, Read::Page(0)));
    let Message::Page(_, Ok(fresh)) = rx.recv_blocking()? else {
        panic!()
    };
    assert_eq!(
        fresh.rows[0].preview,
        clip_core::model::ClipLabel::Text("D".into())
    );
    drop(jobs);
    assert!(writer.join().is_ok());
    Ok(())
}

#[test]
fn paged_results_ignore_superseded_searches_and_load_full_formats() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut db = Store::open(dir.path())?;
    let items: Vec<_> = (0..PAGE + 3)
        .map(|i| ClipItem::text(&format!("中文 {i}")))
        .collect();
    db.insert_batch(&items)?;
    let (tx, rx) = async_channel::unbounded();
    let (jobs, work) = async_channel::bounded(4);
    let History {
        search,
        writer,
        loader,
        ..
    } = open(
        dir.path(),
        tx.clone(),
        work,
        Default::default(),
        true,
        Box::new(|_, _| Ok(())),
    )?;
    let stale = search.reset();
    let version = search.reset();
    let filter = Arc::new(Filter::parse("中文 type:text pin:false", None, false)?);
    assert!(search.request(stale, &filter, Read::Page(0)));
    assert!(search.request(version, &filter, Read::Page(0)));

    let Message::Page(v, Ok(first)) = rx.recv_blocking()? else {
        panic!()
    };
    assert_eq!(v, version);
    assert_eq!(first.extent, Extent::AtLeast(PAGE + 1));
    assert!(
        matches!(rx.recv_blocking()?, Message::Total(v, Ok(n)) if v == version && n == PAGE + 3)
    );
    assert!(search.request(version, &filter, Read::Page(PAGE)));
    assert_eq!(first.rows.len(), PAGE);
    let Message::Page(_, Ok(last)) = rx.recv_blocking()? else {
        panic!()
    };
    assert_eq!(last.rows.len(), 3);
    let id = last.rows[0].id;
    assert!(search.request(
        version,
        &filter,
        Read::Range {
            ticket: 1,
            from: PAGE,
            to: PAGE - 1
        }
    ));
    let Message::Range(_, 1, Ok(ids)) = rx.recv_blocking()? else {
        panic!()
    };
    assert_eq!(ids, [id, first.rows[PAGE - 1].id]);
    loader.send(
        replay::Writes::default().request(
            1,
            Source::Selection(vec![last.rows[0].replay]),
            Paste::new(PasteMode::Original),
            String::new(),
        ),
        &tx,
    );
    let Message::Loaded { item, .. } = rx.recv_blocking()? else {
        panic!()
    };
    let item = item?;
    assert_eq!(
        clip_core::model::ClipLabel::Text(item.preview_text.clone()),
        last.rows[0].preview
    );
    assert_eq!(item.formats.len(), 1);
    assert!(
        jobs.send_blocking(Job::Used(ids.iter().map(|key| key.id).collect(), 12345))
            .is_ok()
    );
    drop(jobs);
    assert!(writer.join().is_ok());
    assert_eq!(db.load(id)?.last_used_at_ms, 12345);
    Ok(())
}

fn imported_one(rx: &Receiver<Message>) -> Result<Vec<Group>> {
    let mut progress = false;
    let mut groups = None;
    loop {
        match rx.recv_blocking()? {
            Message::ImportProgress(p) => progress |= p.imported == 1,
            Message::Groups(updated, _) => groups = Some(updated),
            Message::Imported(result) => {
                assert_eq!(result?.imported, 1);
                assert!(progress);
                return Ok(groups.expect("refresh groups after import"));
            }
            Message::Error(e) => panic!("{e}"),
            _ => panic!("unexpected import event"),
        }
    }
}

#[test]
fn copyq_folder_reaches_the_history_writer_and_refreshes_search() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let source = dir.path().join("copyq");
    std::fs::create_dir(&source)?;
    std::fs::write(source.join("tab.txt"), "Synthetic folder entry\n")?;
    let (tx, rx) = async_channel::unbounded();
    let (jobs, work) = async_channel::bounded(4);
    let History { search, writer, .. } = open(
        &dir.path().join("profile"),
        tx,
        work,
        Default::default(),
        true,
        Box::new(|_, _| Ok(())),
    )?;
    assert!(
        jobs.send_blocking(Job::Import(ImportKind::CopyQ, source))
            .is_ok()
    );
    assert!(imported_one(&rx)?.is_empty());
    let filter = Arc::new(Filter::parse("Synthetic", None, false)?);
    assert!(search.request(search.reset(), &filter, Read::Page(0)));
    let Message::Page(_, page) = rx.recv_blocking()? else {
        panic!("expected refreshed search result")
    };
    assert_eq!(page?.rows.len(), 1);
    drop(jobs);
    assert!(writer.join().is_ok());
    Ok(())
}

#[test]
fn background_import_reports_groups_aliases_and_lossless_originals() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let source = dir.path().join("Ditto.db");
    rusqlite::Connection::open(&source)?.execute_batch(
        "CREATE TABLE Main(lID INTEGER PRIMARY KEY, mText TEXT, bIsGroup INTEGER,
             lParentID INTEGER, QuickPasteText TEXT);
         CREATE TABLE Data(lID INTEGER PRIMARY KEY, lParentID INTEGER,
             strClipBoardFormat TEXT, ooData BLOB);
         INSERT INTO Main VALUES(1,'收件箱',1,-1,NULL),(2,'一',0,1,'签名');
         INSERT INTO Data VALUES(1,2,'CF_UNICODETEXT',X'004E0000'),(2,2,'Biff12',X'00FF0400');",
    )?;
    let original = std::fs::read(&source)?;
    let out = dir.path().join("history");
    let (tx, rx) = async_channel::unbounded();
    let (jobs, work) = async_channel::bounded(4);
    let History { search, writer, .. } = open(
        &out,
        tx,
        work,
        Default::default(),
        true,
        Box::new(|_, _| Ok(())),
    )?;
    assert!(
        jobs.send_blocking(Job::Import(ImportKind::Ditto, source.clone()))
            .is_ok()
    );
    let groups = imported_one(&rx)?;
    assert_eq!(groups[0].name, "收件箱");
    let filter = Arc::new(Filter::parse("/q 签名", Some(groups[0].id), false)?);
    assert!(search.request(search.reset(), &filter, Read::Page(0)));
    let Message::Page(_, page) = rx.recv_blocking()? else {
        panic!()
    };
    let id = page?.rows[0].id;
    drop(jobs);
    assert!(writer.join().is_ok());
    let db = Store::open(out)?;
    let item = load(&db, &[id], Paste::new(PasteMode::AllFormats), "")?;
    assert_eq!(item.formats.len(), 2);
    assert!(
        item.formats
            .iter()
            .any(|f| f.name == "Biff12" && f.data == [0, 255, 4, 0])
    );
    let plain = PasteMode::Original.resolve(true);
    let text = load(&db, &[id], Paste::new(plain), "")?;
    assert_eq!(text.formats.len(), 1);
    assert_eq!(text.formats[0].name, "CF_UNICODETEXT");
    for mode in [PasteMode::AllFormats, PasteMode::CopyOnly] {
        assert_eq!(mode.resolve(true), mode);
    }
    assert_eq!(std::fs::read(source)?, original);
    Ok(())
}

#[test]
fn alias_search_merge_and_binding_rollback_use_the_same_records() -> Result<()> {
    use std::sync::Mutex;
    let dir = tempfile::tempdir()?;
    let mut db = Store::open(dir.path())?;
    let ids = db.insert_batch(&[ClipItem::text(" aa "), ClipItem::text("bb")])?;
    let (tx, _) = async_channel::unbounded();
    let current = Arc::new(Mutex::new(None));
    let observed = Arc::clone(&current);
    let mut writer = Writer {
        capture_failed: false,
        ui: tx,
        active: HashMap::new(),
        bind: Box::new(move |_, key| {
            if key.is_some_and(|k| k.to_string() == "Ctrl+F6") {
                return Err(clip_platform::Error::Invalid("busy"));
            }
            *observed.lock().unwrap() = key;
            Ok(())
        }),
    };
    writer.edit(&mut db, Edit::Alias(ids[1], Some("地址".into())))?;
    for term in ["/q 地址", "\\q 地址"] {
        let f = Filter::parse(term, None, false)?;
        assert_eq!(db.reader()?.ids_in(&f.query, &f.scope, 0, 3)?, [ids[1]]);
    }
    writer.bind_item(&db, ids[0], Some("Ctrl+F5".into()))?;
    assert!(
        writer
            .bind_item(&db, ids[0], Some("Ctrl+F6".into()))
            .is_err()
    );
    db.set_hotkey(ids[1], Some("Ctrl+F7"))?;
    assert!(
        writer
            .bind_item(&db, ids[0], Some("Ctrl+F7".into()))
            .is_err()
    );
    assert_eq!(*current.lock().unwrap(), Some("Ctrl+F5".parse()?));
    assert_eq!(db.load(ids[0])?.custom_hotkey.as_deref(), Some("Ctrl+F5"));
    let merged = load(
        &db,
        &ids,
        Paste {
            mode: PasteMode::Original,
            reverse: true,
            transform: Some(PasteTransform::Uppercase),
        },
        "|",
    )?;
    assert_eq!(merged.preview_text, "BB| AA ");
    Ok(())
}

#[test]
fn reloaded_rules_protect_both_sides_of_an_open_editor() -> Result<()> {
    use clip_core::policy::{PrivacyRules, PrivacySettings};
    let dir = tempfile::tempdir()?;
    let id = Store::open(dir.path())?.insert_batch(&[ClipItem::text("opened draft")])?[0];
    let (ui, _events) = async_channel::unbounded();
    let (jobs, work) = async_channel::bounded(1);
    let privacy = WriterPrivacy::default();
    let History { writer, .. } = open(
        dir.path(),
        ui,
        work,
        privacy.clone(),
        true,
        Box::new(|_, _| Ok(())),
    )?;
    let save = |value: &str| -> Result<_> {
        let (tx, rx) = async_channel::bounded(1);
        jobs.send_blocking(Job::Edit(Edit::SaveText(
            id,
            zeroize::Zeroizing::new(value.to_owned()),
            false,
            tx,
        )))?;
        Ok(rx.recv_blocking()?)
    };
    for word in ["new text", "opened draft"] {
        privacy.install(
            PrivacyRules::compile(PrivacySettings {
                keywords: vec![word.into()],
                ..Default::default()
            })
            .unwrap(),
        );
        assert!(matches!(
            save("new text")?,
            Err(clip_store::StoreError::Edit(_))
        ));
    }
    privacy.install(PrivacyRules::default());
    assert_eq!(save("new text")??, id);
    jobs.close();
    assert!(writer.join().is_ok());
    Ok(())
}
