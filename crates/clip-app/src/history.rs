mod highlights;

use crate::i18n as t;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
};

use async_channel::{Receiver, Sender};
use clip_core::{
    model::{ClipItem, GroupNode, PasteTransform},
    query::{Query, QueryError},
    transform,
};
use clip_migrate::ImportKind;
use clip_store::{Group, HistoryRow, Reader, Scope, Sticky, Store};
use clip_win32::{Hotkey, PasteMode};
use gpui_kit::Result;

use crate::{
    Message,
    media::{Media, Recognition},
};

pub const PAGE: usize = 96;

#[derive(Default)]
pub struct Filter {
    pub query: Query,
    pub scope: Scope,
}

impl Filter {
    pub fn parse(text: &str, group: Option<i64>) -> Result<Self, QueryError> {
        let text = text.trim_start();
        let alias = text
            .strip_prefix("/q ")
            .or_else(|| text.strip_prefix("\\q "));
        Ok(Self {
            query: Query::parse(if alias.is_some() { "" } else { text })?,
            scope: Scope {
                group,
                alias: alias.map(|s| s.trim().to_owned()),
            },
        })
    }
}

pub struct Page {
    pub offset: usize,
    pub total: Option<usize>,
    pub rows: Vec<HistoryRow>,
    pub highlights: Vec<Vec<std::ops::Range<usize>>>,
}

#[derive(Clone, Copy)]
pub enum Read {
    Page(usize),
    Range { ticket: u64, from: usize, to: usize },
}

struct Request {
    version: u64,
    filter: Arc<Filter>,
    read: Read,
}

impl Request {
    fn run(self, db: &Reader, revision: &mut Option<i64>) -> Message {
        let Filter { query, scope } = self.filter.as_ref();
        match self.read {
            Read::Page(offset) => Message::Page(
                self.version,
                db.snapshot(revision, || {
                    let rows = db.history_in(query, scope, offset, PAGE)?;
                    let total = match offset {
                        0 if rows.len() < PAGE => Some(rows.len()),
                        0 => Some(db.count_in(query, scope)?),
                        _ => None,
                    };
                    Ok((total, rows))
                })
                .map(|(total, rows)| Page {
                    offset,
                    total,
                    highlights: highlights::for_page(&rows, query),
                    rows,
                }),
            ),
            Read::Range { ticket, from, to } => {
                let ids = db.snapshot(revision, || {
                    let mut ids = db.ids_in(
                        query,
                        scope,
                        from.min(to),
                        from.abs_diff(to).saturating_add(1),
                    )?;
                    if from > to {
                        ids.reverse();
                    }
                    Ok(ids)
                });
                Message::Range(self.version, ticket, ids)
            }
        }
    }
}

pub struct Search {
    version: Arc<AtomicU64>,
    range: Arc<AtomicU64>,
    interrupt: Box<dyn Fn() + Send + Sync>,
    requests: mpsc::Sender<Request>,
}

impl Search {
    pub fn reset(&self) -> u64 {
        let version = self.version.fetch_add(1, Ordering::Relaxed) + 1;
        (self.interrupt)();
        version
    }

    pub fn request(&self, version: u64, filter: &Arc<Filter>, read: Read) -> bool {
        if let Read::Range { ticket, .. } = read {
            self.range.store(ticket, Ordering::Relaxed);
        }
        self.requests
            .send(Request {
                version,
                filter: Arc::clone(filter),
                read,
            })
            .is_ok()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Paste {
    pub mode: PasteMode,
    pub reverse: bool,
    pub transform: Option<PasteTransform>,
}

impl Paste {
    pub fn new(mode: PasteMode) -> Self {
        Self {
            mode,
            reverse: false,
            transform: None,
        }
    }
}

pub enum Edit {
    Create(Option<i64>, String),
    Rename(i64, String),
    MoveGroup(i64, Option<i64>),
    Delete(i64),
    Remove(i64),
    MoveClips(Vec<i64>, Option<i64>),
    Pin(i64, Sticky),
    Keep(i64, bool),
    Alias(i64, Option<String>),
    Bind(i64, Option<String>),
    ReadText(i64, Sender<clip_store::Result<String>>),
    SaveText(
        i64,
        zeroize::Zeroizing<String>,
        bool,
        Sender<clip_store::Result<i64>>,
    ),
}

pub enum Job {
    Capture(Box<ClipItem>, usize),
    Prune(usize, u32),
    Reclaim(clip_win32::Popup),
    PlainLatest(u64),
    Enqueue(Vec<i64>),
    Index(i64, String, Recognition),
    Copy(i64),
    Drag(i64),
    Load {
        ids: Vec<i64>,
        session: u64,
        paste: Paste,
        separator: String,
    },
    Used(Vec<i64>, i64),
    Edit(Edit),
    Import(ImportKind, PathBuf),
}

pub struct History {
    pub search: Search,
    pub media: Media,
    pub groups: Vec<Group>,
    pub writer: thread::JoinHandle<()>,
}

fn load(db: &Store, ids: &[i64], paste: Paste, separator: &str) -> Result<Box<ClipItem>> {
    if let [id] = ids
        && paste.transform.is_none()
    {
        return Ok(Box::new(
            db.load_for_paste(*id, paste.mode == PasteMode::PlainText)?,
        ));
    }
    let items = ids
        .iter()
        .map(|&id| -> Result<_> { Ok(db.merge_source(id)?) });
    Ok(Box::new(transform::try_combine(
        items,
        separator,
        paste.reverse,
        paste.transform.as_slice(),
    )?))
}

type Bind = dyn Fn(i64, Option<Hotkey>) -> clip_win32::Result<()> + Send;

struct Writer {
    ui: Sender<Message>,
    bind: Box<Bind>,
    active: HashMap<i64, Hotkey>,
}

impl Writer {
    fn restore(&mut self, store: &Store) -> Result<()> {
        for (id, key) in store.hotkeys()? {
            // Ditto also stores numeric local accelerators. Only an explicit global chord is registered.
            if key.parse::<u32>().is_ok() {
                continue;
            }
            let result = key.parse().and_then(|hotkey| {
                (self.bind)(id, Some(hotkey))?;
                self.active.insert(id, hotkey);
                Ok(())
            });
            if let Err(error) = result {
                let _ = self
                    .ui
                    .try_send(Message::Error(t::binding_failed(id, error)));
            }
        }
        Ok(())
    }

    fn bind_item(&mut self, store: &Store, id: i64, value: Option<String>) -> Result<()> {
        let key = value.as_deref().map(str::parse::<Hotkey>).transpose()?;
        (self.bind)(id, key)?;
        let canonical = key.map(|k| k.to_string());
        if let Err(error) = store.set_hotkey(id, canonical.as_deref()) {
            (self.bind)(id, self.active.get(&id).copied())?;
            return Err(error.into());
        }
        if let Some(key) = key {
            self.active.insert(id, key);
        } else {
            self.active.remove(&id);
        }
        Ok(())
    }

    fn edit(&mut self, db: &mut Store, change: Edit) -> Result<Option<Message>> {
        use Edit::*;
        let groups = matches!(change, Create(..) | Rename(..) | MoveGroup(..) | Delete(_));
        let mut enter = None;
        match change {
            Create(parent_id, name) => {
                enter = Some(db.add_group(&GroupNode {
                    parent_id,
                    name,
                    ..Default::default()
                })?);
            }
            Rename(id, name) => db.rename_group(id, &name)?,
            MoveGroup(id, parent) => db.move_group(id, parent)?,
            Delete(id) => db.delete_group(id)?,
            Remove(id) => {
                if self.active.contains_key(&id) {
                    (self.bind)(id, None)?;
                }
                let old = self.active.remove(&id);
                if let Err(error) = db.delete(id) {
                    if let Some(key) = old {
                        (self.bind)(id, Some(key))?;
                        self.active.insert(id, key);
                    }
                    return Err(error.into());
                }
                return Ok(Some(Message::Removed(id)));
            }
            MoveClips(ids, parent) => db.move_clips(&ids, parent)?,
            Pin(id, action) => db.set_sticky(id, action)?,
            Keep(id, value) => db.set_keep(id, value)?,
            Alias(id, name) => db.set_alias(id, name.as_deref())?,
            Bind(id, value) => self.bind_item(db, id, value)?,
            ReadText(id, reply) => {
                let _ = reply.try_send(db.editable_text(id));
                return Ok(None);
            }
            SaveText(id, text, as_new, reply) => {
                let result = db.edit_text(id, &text, as_new);
                let changed = result.is_ok();
                let _ = reply.try_send(result);
                return Ok(changed.then_some(Message::Changed));
            }
        }
        Ok(Some(if groups {
            Message::Groups(db.groups()?, enter)
        } else {
            Message::Changed
        }))
    }

    fn prune(&mut self, db: &mut Store, items: usize, days: u32) -> Result<Option<Message>> {
        let removed = db.prune(items, days, jiff::Timestamp::now().as_millisecond());
        if !self.active.is_empty() {
            let registered: std::collections::HashSet<_> =
                db.hotkeys()?.into_iter().map(|(id, _)| id).collect();
            self.active.retain(|&id, _| {
                if registered.contains(&id) {
                    return true;
                }
                if let Err(error) = (self.bind)(id, None) {
                    let _ = self
                        .ui
                        .try_send(Message::Error(t::binding_failed(id, error)));
                    return true;
                }
                false
            });
        }
        Ok((removed? > 0).then_some(Message::Changed))
    }

    fn process(&mut self, db: &mut Store, job: Job) {
        let result: Result<Option<Message>> = (|| {
            Ok(Some(match job {
                Job::Reclaim(popup) => {
                    if !popup.is_visible() {
                        db.release_memory()?;
                    }
                    return Ok(None);
                }
                Job::Prune(items, days) => return self.prune(db, items, days),
                Job::PlainLatest(session) => {
                    let mut ids = Vec::new();
                    let mode = PasteMode::PlainText;
                    let item = (|| {
                        let id = db
                            .latest_id()?
                            .ok_or(clip_win32::Error::Invalid(t::no_history()))?;
                        ids.push(id);
                        load(db, &ids, Paste::new(mode), "")
                    })();
                    Message::Loaded {
                        ids,
                        session,
                        mode,
                        item,
                    }
                }
                Job::Capture(item, limit) => {
                    let image = item.primary_kind == clip_core::model::FormatKind::Image;
                    Message::Captured(db.capture_with_limit(&item, limit)?, image)
                }
                Job::Enqueue(ids) => Message::Queued(db.queue_labels(&ids)?),
                Job::Index(id, text, how) => {
                    db.set_ocr(id, &text)?;
                    if how == Recognition::Copy && !text.is_empty() {
                        let _ = self
                            .ui
                            .try_send(Message::Copy(Box::new(ClipItem::text(&text))));
                    }
                    Message::Indexed(id, text.is_empty(), how)
                }
                Job::Copy(id) => Message::Copy(Box::new(db.load(id)?)),
                Job::Drag(id) => {
                    let ui = self.ui.clone();
                    clip_win32::drag::start(Box::new(db.load(id)?), move |error| {
                        let _ = ui.try_send(Message::Error(t::drag_failed(error)));
                    })?;
                    Message::Escape
                }
                Job::Used(ids, time) => {
                    db.record_uses(&ids, time)?;
                    Message::Changed
                }
                Job::Load {
                    ids,
                    session,
                    paste,
                    separator,
                } => Message::Loaded {
                    item: load(db, &ids, paste, &separator),
                    ids,
                    session,
                    mode: paste.mode,
                },
                Job::Edit(edit) => return self.edit(db, edit),
                Job::Import(..) => Message::Error(t::import_busy().into()),
            }))
        })();
        if let Some(message) = result.unwrap_or_else(|e| Some(Message::Error(e.to_string()))) {
            let _ = self.ui.try_send(message);
        }
    }

    fn run(mut self, mut db: Store, jobs: Receiver<Job>) {
        while let Ok(job) = jobs.recv_blocking() {
            if let Job::Import(kind, path) = job {
                let result =
                    clip_migrate::import_into(kind, &path, &mut db, None, |progress, db| {
                        let _ = self.ui.try_send(Message::ImportProgress(*progress));
                        // Service captures and paste requests with the same writer between batches.
                        for _ in 0..jobs.len() {
                            if let Ok(job) = jobs.try_recv() {
                                self.process(db, job);
                            }
                        }
                        !jobs.is_closed()
                    });
                let groups = db
                    .groups()
                    .map(|g| Message::Groups(g, None))
                    .unwrap_or_else(|e| Message::Error(e.to_string()));
                let _ = self.ui.try_send(groups);
                let _ = db.release_memory();
                let _ = self.ui.try_send(Message::Imported(result));
            } else {
                self.process(&mut db, job);
            }
        }
    }
}

// Run maintenance once at the end of a burst, then sleep until the next job.
pub(crate) fn recv_idle<T>(
    rx: &mpsc::Receiver<T>,
    delay: Duration,
    release: impl FnOnce(),
) -> Option<T> {
    match rx.recv_timeout(delay) {
        Ok(job) => Some(job),
        Err(mpsc::RecvTimeoutError::Disconnected) => None,
        Err(mpsc::RecvTimeoutError::Timeout) => {
            release();
            rx.recv().ok()
        }
    }
}

// Each connection stays on its owning worker after startup.
pub fn open(
    dir: &Path,
    ui: Sender<Message>,
    jobs: Receiver<Job>,
    bind: Box<Bind>,
) -> Result<History> {
    let store = Store::open(dir)?;
    crate::startup::mark("database");
    let media = Media::start(&store, ui.clone())?;
    let db = store.reader()?;
    let groups = store.groups()?;
    let version = Arc::new(AtomicU64::new(0));
    let latest = Arc::clone(&version);
    let range = Arc::new(AtomicU64::new(0));
    let latest_range = Arc::clone(&range);
    let interrupt = Box::new(db.cancel_search());
    let (requests, rx) = mpsc::channel::<Request>();
    let results = ui.clone();
    thread::Builder::new()
        .name("history-search".into())
        .spawn(move || {
            let mut revision = None;
            while let Some(request) = recv_idle(&rx, Duration::from_secs(4), || {
                let _ = db.release_memory();
            }) {
                if request.version != latest.load(Ordering::Relaxed)
                    || matches!(request.read, Read::Range { ticket, .. } if ticket != latest_range.load(Ordering::Relaxed))
                {
                    continue;
                }
                if matches!(request.read, Read::Page(0)) {
                    revision = None;
                }
                if results.try_send(request.run(&db, &mut revision)).is_err() {
                    break;
                }
            }
        })?;
    let mut service = Writer {
        ui,
        bind,
        active: HashMap::new(),
    };
    service.restore(&store)?;
    let writer = thread::Builder::new()
        .name("history-store".into())
        .spawn(move || service.run(store, jobs))?;
    Ok(History {
        media,
        search: Search {
            version,
            range,
            interrupt,
            requests,
        },
        groups,
        writer,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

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
            ui,
            active: HashMap::new(),
            bind: Box::new(|_, key| match key {
                None => Err(clip_win32::Error::Invalid("test failure")),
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
            ui,
            active: HashMap::new(),
            bind: Box::new(|_, _| Ok(())),
        };
        let mut ids = Vec::new();
        for i in (0..10).chain([0]) {
            let sample = format!("copy number {i}");
            writer.process(
                &mut db,
                Job::Capture(Box::new(ClipItem::text(&sample)), 1024),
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
    fn pruning_unbinds_deleted_items_and_latest_ignores_pins() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut db = Store::open(dir.path())?;
        let ids = db.insert_batch(&["discard", "pinned", "latest"].map(ClipItem::text))?;
        db.set_sticky(ids[1], Sticky::Top)?;
        let (ui, events) = async_channel::unbounded();
        let (changes, bound) = mpsc::channel();
        let mut writer = Writer {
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
        writer.process(&mut db, Job::PlainLatest(4));
        assert!(
            matches!(events.try_recv(), Ok(Message::Loaded {session:4, ids: found, mode: PasteMode::PlainText, item: Ok(_), ..}) if found == [ids[2]])
        );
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
            ui,
            bind: Box::new(|_, _| Ok(())),
            active: HashMap::new(),
        };
        writer.restore(&db)?;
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
        let History { search, writer, .. } = open(dir.path(), tx, work, Box::new(|_, _| Ok(())))?;
        let version = search.reset();
        let filter = Arc::new(Filter::default());
        assert!(search.request(version, &filter, Read::Page(0)));
        assert!(matches!(rx.recv_blocking()?, Message::Page(_, Ok(_))));
        db.insert_batch(&[ClipItem::text("D")])?;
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
        let History { search, writer, .. } = open(dir.path(), tx, work, Box::new(|_, _| Ok(())))?;
        let stale = search.reset();
        let version = search.reset();
        let filter = Arc::new(Filter::parse("中文 type:text pin:false", None)?);
        assert!(search.request(stale, &filter, Read::Page(0)));
        assert!(search.request(version, &filter, Read::Page(0)));
        assert!(search.request(version, &filter, Read::Page(PAGE)));
        let Message::Page(v, Ok(first)) = rx.recv_blocking()? else {
            panic!()
        };
        assert_eq!(v, version);
        assert_eq!(first.total, Some(PAGE + 3));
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
        assert!(
            jobs.send_blocking(Job::Load {
                ids: vec![id],
                session: 1,
                paste: Paste::new(PasteMode::Original),
                separator: String::new(),
            })
            .is_ok()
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
        assert!(jobs.send_blocking(Job::Used(ids, 12345)).is_ok());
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
            Box::new(|_, _| Ok(())),
        )?;
        assert!(
            jobs.send_blocking(Job::Import(ImportKind::CopyQ, source))
                .is_ok()
        );
        assert!(imported_one(&rx)?.is_empty());
        let filter = Arc::new(Filter::parse("Synthetic", None)?);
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
        let History { search, writer, .. } = open(&out, tx, work, Box::new(|_, _| Ok(())))?;
        assert!(
            jobs.send_blocking(Job::Import(ImportKind::Ditto, source.clone()))
                .is_ok()
        );
        let groups = imported_one(&rx)?;
        assert_eq!(groups[0].name, "收件箱");
        let filter = Arc::new(Filter::parse("/q 签名", Some(groups[0].id))?);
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
            ui: tx,
            active: HashMap::new(),
            bind: Box::new(move |_, key| {
                if key.is_some_and(|k| k.to_string() == "Ctrl+F6") {
                    return Err(clip_win32::Error::Invalid("busy"));
                }
                *observed.lock().unwrap() = key;
                Ok(())
            }),
        };
        writer.edit(&mut db, Edit::Alias(ids[1], Some("地址".into())))?;
        for term in ["/q 地址", "\\q 地址"] {
            let f = Filter::parse(term, None)?;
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
}
