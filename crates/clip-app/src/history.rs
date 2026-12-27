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
    query::{Query, QueryError, Term},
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

/// Only integer IDs and the fractional first row can cross the worker boundary.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Bookmark {
    pub group: Option<i64>,
    pub selected: Option<i64>,
    pub top: Option<i64>,
    pub fraction: f32,
}

#[derive(Default)]
pub struct Filter {
    pub query: Query,
    pub scope: Scope,
    pub implicit_pin: bool,
}

impl Filter {
    pub fn parse(text: &str, group: Option<i64>, hide_pinned: bool) -> Result<Self, QueryError> {
        let text = text.trim_start();
        let alias = text
            .strip_prefix("/q ")
            .or_else(|| text.strip_prefix("\\q "));
        let mut query = Query::parse(if alias.is_some() { "" } else { text })?;
        let implicit_pin = hide_pinned
            && alias.is_none()
            && !query.terms.iter().any(|t| matches!(t, Term::Pin(_)));
        if implicit_pin {
            query.terms.push(Term::Pin(false));
        }
        Ok(Self {
            query,
            implicit_pin,
            scope: Scope {
                group,
                alias: alias.map(|s| s.trim().to_owned()),
            },
        })
    }

    // Chip indices must still correspond to tokens in the search field.
    pub fn typed_terms(&self) -> &[Term] {
        &self.query.terms[..self.query.terms.len() - usize::from(self.implicit_pin)]
    }

    pub fn pin_filter(&self) -> Option<bool> {
        self.query.terms.iter().find_map(|term| match term {
            Term::Pin(value) => Some(*value),
            _ => None,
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
    CorrectOcr(
        ReplayKey,
        String,
        zeroize::Zeroizing<String>,
        Sender<clip_store::Result<i64>>,
    ),
    SaveText(
        i64,
        zeroize::Zeroizing<String>,
        bool,
        Sender<clip_store::Result<i64>>,
    ),
}

impl Edit {
    /// Only changes to replayable payloads invalidate queued work. An OCR
    /// correction is guarded by its image revision and previous text in Store.
    pub fn replay_change(&self) -> Option<Option<i64>> {
        match self {
            Self::Remove(id) | Self::SaveText(id, _, false, _) => Some(Some(*id)),
            Self::Delete(_) => Some(None),
            _ => None,
        }
    }
}

pub enum Job {
    Barrier(mpsc::Sender<bool>),
    SyncBindings(std::collections::BTreeSet<i64>),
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

// Never block the IPC reader on a full job queue. The writer can itself be
// waiting for a hotkey reply from that reader. Read the latest accepted rules
// when processing a job, including jobs drained during a streaming import.
#[derive(Clone, Default)]
pub struct WriterPrivacy(std::sync::Arc<std::sync::Mutex<clip_core::policy::PrivacyRules>>);

impl WriterPrivacy {
    pub fn install(&self, rules: clip_core::policy::PrivacyRules) {
        *self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = rules;
    }

    pub fn snapshot(&self) -> clip_core::policy::PrivacyRules {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn apply(&self, db: &mut Store) {
        db.set_privacy_rules(self.snapshot());
    }
}

pub struct History {
    pub recheck: WorkerReader,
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
    fn restore(&mut self, store: &Store, register: bool) -> Result<()> {
        for (id, key) in store.hotkeys()? {
            // Ditto also stores numeric local accelerators. Only an explicit global chord is registered.
            if key.parse::<u32>().is_ok() {
                continue;
            }
            let result = key.parse().and_then(|hotkey| {
                if register {
                    (self.bind)(id, Some(hotkey))?;
                }
                self.active.insert(id, hotkey);
                Ok(())
            });
            if register && let Err(error) = result {
                let _ = self
                    .ui
                    .try_send(Message::Error(t::binding_failed(id, error)));
            }
        }
        Ok(())
    }

    fn sync_bindings(
        &mut self,
        db: &Store,
        mut touched: std::collections::BTreeSet<i64>,
    ) -> Result<()> {
        for (id, text) in db.hotkeys()? {
            if touched.contains(&id)
                && let Ok(key) = text.parse::<Hotkey>()
            {
                touched.remove(&id);
                match (self.bind)(id, Some(key)) {
                    Ok(()) => {
                        self.active.insert(id, key);
                    }
                    Err(e) => {
                        let _ = self.ui.try_send(Message::Error(t::binding_failed(id, e)));
                    }
                }
            }
        }
        for id in touched {
            (self.bind)(id, None)?;
            self.active.remove(&id);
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
            CorrectOcr(key, original, text, reply) => {
                let result = db.correct_ocr(key, &original, &text);
                let changed = result.is_ok();
                let _ = reply.try_send(result);
                return Ok(changed.then_some(Message::Indexed(
                    key.id,
                    text.is_empty(),
                    crate::media::Recognition::Automatic,
                )));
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
                Job::SyncBindings(ids) => {
                    self.sync_bindings(db, ids)?;
                    return Ok(None);
                }
                Job::Barrier(done) => {
                    let _ = done.send(!self.capture_failed);
                    return Ok(None);
                }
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
                    let latest = (!self.capture_failed)
                        .then(|| db.latest_key().ok())
                        .flatten();
                    let reason = match latest {
                        Some(Some(id)) => {
                            request.source = Source::Selection(vec![id]);
                            loader.send(request, &self.ui);
                            return Ok(None);
                        }
                        Some(None) => t::no_history(),
                        None => t::dependency_failed(),
                    };
                    request.failure(clip_platform::Error::Invalid(reason))
                }
                Job::Capture(prepared, permit) => {
                    let result = prepared.and_then(|item| {
                        let image = item.is_image();
                        let current = || permit.as_ref().is_none_or(|p| p.is_current());
                        db.commit_capture(*item, current)
                            .map(|id| Message::Captured(id, image))
                    });
                    // Revocation during either preparation or commit is intentional.
                    // It must not poison future Latest pastes.
                    match result {
                        Err(clip_store::StoreError::HistoryChanged) => return Ok(None),
                        other => other?,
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

    fn run(
        mut self,
        mut db: Store,
        jobs: Receiver<Job>,
        stopping: &std::sync::atomic::AtomicBool,
        privacy: WriterPrivacy,
    ) {
        while let Ok(job) = jobs.recv_blocking() {
            privacy.apply(&mut db);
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
                                privacy.apply(db);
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
    privacy: WriterPrivacy,
    register_hotkeys: bool,
    bind: Box<Bind>,
) -> Result<History> {
    let store = Store::open(dir)?;
    crate::startup::mark("database");
    let recheck = WorkerReader::new(&store);
    let media = Media::start(&store, ui.clone(), privacy.clone())?;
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
        service.restore(&store, register_hotkeys)?;
    }
    let stopping = std::sync::Arc::<std::sync::atomic::AtomicBool>::default();
    let stop = stopping.clone();
    let writer = thread::Builder::new()
        .name("history-store".into())
        .spawn(move || service.run(store, jobs, &stop, privacy))?;
    Ok(History {
        recheck,
        stopping,
        loader,
        media,
        search,
        groups,
        writer,
    })
}

#[cfg(test)]
mod tests;
