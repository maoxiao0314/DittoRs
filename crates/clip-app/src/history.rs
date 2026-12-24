mod highlights;
pub mod replay;
use replay::{Loader, Source};
mod search;
pub use search::{Extent, Page, Read, RowMeta, Search, TextMark, classify_text};

use crate::i18n as t;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::mpsc,
    thread,
    time::Duration,
};

use async_channel::{Receiver, Sender};
use clip_core::{
    model::{GroupNode, PasteTransform},
    query::{Query, QueryError},
};
use clip_migrate::ImportKind;
use clip_platform::{Hotkey, PasteMode, Permit as _, PopupWindow as _};
use clip_store::{Group, PreparedCapture, Reader, ReplayKey, Scope, Sticky, Store};
use gpui_kit::Result;

use crate::{
    Message,
    media::{Media, OcrResult},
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
    Capture(
        clip_store::Result<Box<PreparedCapture>>,
        Option<crate::CapturePermit>,
    ),
    Prune(usize, u32),
    Reclaim(crate::Popup),
    Ordered(
        Box<Job>,
        Sender<()>,
        std::sync::Arc<std::sync::atomic::AtomicBool>,
    ),
    Latest(Loader, replay::Request),
    Enqueue(Vec<ReplayKey>),
    Index(Box<OcrResult>),
    Used(Vec<i64>, i64),
    Edit(Edit),
    Import(ImportKind, PathBuf),
}

pub struct History {
    pub search: Search,
    pub media: Media,
    pub loader: Loader,
    pub groups: Vec<Group>,
    pub writer: thread::JoinHandle<()>,
    pub stopping: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

type Bind = dyn Fn(i64, Option<Hotkey>) -> clip_platform::Result<()> + Send;

struct Writer {
    capture_failed: bool,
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

    fn process(&mut self, db: &mut Store, job: Job) -> bool {
        let capture = matches!(&job, Job::Capture(..));
        let save = matches!(&job, Job::Edit(Edit::SaveText(..)));
        let result: Result<Option<Message>> = (|| {
            Ok(Some(match job {
                Job::Reclaim(popup) => {
                    if !popup.is_visible() {
                        db.release_memory()?;
                    }
                    return Ok(None);
                }
                Job::Prune(items, days) => return self.prune(db, items, days),
                Job::Ordered(job, done, committed) => {
                    let ok = self.process(db, *job);
                    committed.store(ok, std::sync::atomic::Ordering::Release);
                    done.close();
                    return Ok(None);
                }
                Job::Latest(loader, mut request) => {
                    if self.capture_failed {
                        request.failure(clip_platform::Error::Invalid(t::dependency_failed()))
                    } else {
                        match db.latest_key() {
                            Ok(Some(id)) => {
                                request.source = Source::Selection(vec![id]);
                                loader.send(request, &self.ui);
                                return Ok(None);
                            }
                            Ok(None) => {
                                request.failure(clip_platform::Error::Invalid(t::no_history()))
                            }
                            Err(_) => request
                                .failure(clip_platform::Error::Invalid(t::dependency_failed())),
                        }
                    }
                }
                Job::Capture(prepared, permit) => {
                    let prepared = match prepared {
                        Ok(prepared) => prepared,
                        Err(clip_store::StoreError::HistoryChanged) => return Ok(None),
                        Err(err) => return Err(err.into()),
                    };
                    let image = prepared.is_image();
                    match db.commit_capture(*prepared, || {
                        permit.as_ref().is_none_or(|p| p.is_current())
                    }) {
                        Ok(id) => Message::Captured(id, image),
                        // An intentionally revoked capture (e.g. Vault Lock / pause / policy change)
                        // is not a storage error and must not poison future Latest pastes.
                        Err(clip_store::StoreError::HistoryChanged) => return Ok(None),
                        Err(err) => return Err(err.into()),
                    }
                }
                Job::Enqueue(keys) => Message::Queued(db.checked_labels(&keys)?),
                Job::Index(result) => return result.commit(db, &self.ui),
                Job::Used(ids, time) => {
                    db.record_uses(&ids, time)?;
                    Message::Changed
                }
                Job::Edit(edit) => return self.edit(db, edit),
                Job::Import(..) => Message::Error(t::import_busy().into()),
            }))
        })();
        let committed = result.is_ok() && (!save || matches!(&result, Ok(Some(Message::Changed))));
        if capture {
            self.capture_failed = !committed;
        }
        if let Some(message) = result.unwrap_or_else(|e| Some(Message::Error(e.to_string()))) {
            let _ = self.ui.try_send(message);
        }
        committed
    }

    fn run(mut self, mut db: Store, jobs: Receiver<Job>, stopping: &std::sync::atomic::AtomicBool) {
        while let Ok(job) = jobs.recv_blocking() {
            if let Job::Import(kind, path) = job {
                let result = clip_migrate::import_into_scheduled(
                    kind,
                    &path,
                    &mut db,
                    None,
                    |progress, db| {
                        if let Some(progress) = progress {
                            let _ = self.ui.try_send(Message::ImportProgress(*progress));
                        }
                        for _ in 0..jobs.len().min(8) {
                            if let Ok(job) = jobs.try_recv() {
                                self.process(db, job);
                            }
                        }
                        !jobs.is_closed() && !stopping.load(std::sync::atomic::Ordering::Acquire)
                    },
                );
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

/// Paste, preview and OCR each own a connection only during a burst of work.
/// The search reader must stay open because data_version is connection-local.
pub(crate) struct WorkerReader {
    connect: Box<dyn Fn() -> clip_store::Result<Reader> + Send>,
    reader: Option<Reader>,
}

impl WorkerReader {
    pub fn new(store: &Store) -> Self {
        Self {
            connect: Box::new(store.reader_factory()),
            reader: None,
        }
    }

    pub fn get(&mut self) -> clip_store::Result<&Reader> {
        if let Some(ref db) = self.reader {
            return Ok(db);
        }
        Ok(self.reader.insert((self.connect)()?))
    }

    pub fn close(&mut self) {
        self.reader = None;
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
    let loader = Loader::start(&store, ui.clone())?;
    let db = store.reader()?;
    let groups = store.groups()?;
    let search = Search::start(db, ui.clone())?;
    let mut service = Writer {
        capture_failed: false,
        ui,
        bind,
        active: HashMap::new(),
    };
    if crate::capabilities().global_hotkeys {
        service.restore(&store)?;
    }
    let stopping = std::sync::Arc::<std::sync::atomic::AtomicBool>::default();
    let stop = stopping.clone();
    let writer = thread::Builder::new()
        .name("history-store".into())
        .spawn(move || service.run(store, jobs, &stop))?;
    Ok(History {
        stopping,
        loader,
        media,
        search,
        groups,
        writer,
    })
}

#[cfg(test)]
mod tests {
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
        let History { loader, writer, .. } = open(dir.path(), ui, work, Box::new(|_, _| Ok(())))?;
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
        } = open(dir.path(), tx.clone(), work, Box::new(|_, _| Ok(())))?;
        let stale = search.reset();
        let version = search.reset();
        let filter = Arc::new(Filter::parse("中文 type:text pin:false", None)?);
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
