use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    thread,
};

use async_channel::Sender;
use clip_core::{model::ClipItem, query::Query};
use clip_store::{HistoryRow, Reader, Store};
use clip_win32::PasteMode;

use crate::Message;

pub const PAGE: usize = 96;

pub struct Page {
    pub offset: usize,
    pub total: Option<usize>,
    pub rows: Vec<HistoryRow>,
}

struct Request {
    version: u64,
    query: Arc<Query>,
    offset: usize,
}

impl Request {
    fn read(&self, db: &Reader) -> clip_store::Result<Page> {
        Ok(Page {
            offset: self.offset,
            total: (self.offset == 0)
                .then(|| db.count(&self.query))
                .transpose()?,
            rows: db.history(&self.query, self.offset, PAGE)?,
        })
    }
}

pub enum Job {
    Capture(Box<ClipItem>),
    Load {
        id: i64,
        session: u64,
        mode: PasteMode,
    },
    Used(i64, i64),
}

pub struct Search {
    version: Arc<AtomicU64>,
    requests: mpsc::Sender<Request>,
}

pub struct History {
    pub search: Search,
    pub jobs: Sender<Job>,
    pub writer: thread::JoinHandle<()>,
}

impl Search {
    pub fn reset(&self) -> u64 {
        self.version.fetch_add(1, Ordering::Relaxed) + 1
    }

    pub fn page(&self, version: u64, query: &Arc<Query>, offset: usize) -> bool {
        self.requests
            .send(Request {
                version,
                query: Arc::clone(query),
                offset,
            })
            .is_ok()
    }
}

// Called on the background executor. Each connection stays on its owning thread.
pub fn open(dir: &Path, ui: Sender<Message>) -> gpui_kit::Result<History> {
    let mut store = Store::open(dir)?;
    let db = store.reader()?;
    let version = Arc::new(AtomicU64::new(0));
    let latest = Arc::clone(&version);
    let (requests, rx) = mpsc::channel::<Request>();
    let results = ui.clone();
    thread::Builder::new()
        .name("history-search".into())
        .spawn(move || {
            for request in rx {
                if request.version != latest.load(Ordering::Relaxed) {
                    continue;
                }
                let result = request.read(&db);
                if results
                    .try_send(Message::Page(request.version, result))
                    .is_err()
                {
                    break;
                }
            }
        })?;
    let (jobs, rx) = async_channel::bounded(2);
    let writer = thread::Builder::new()
        .name("history-store".into())
        .spawn(move || {
            while let Ok(job) = rx.recv_blocking() {
                let result = match job {
                    Job::Capture(item) => store
                        .insert_batch(std::slice::from_ref(&item))
                        .map(|_| Message::Changed),
                    Job::Used(id, time) => store.record_use(id, time).map(|_| Message::Changed),
                    Job::Load { id, session, mode } => Ok(Message::Loaded {
                        id,
                        session,
                        mode,
                        item: store.load(id).map(Box::new),
                    }),
                };
                let msg = result.unwrap_or_else(|err| Message::Error(err.to_string()));
                let _ = ui.try_send(msg);
            }
        })?;
    Ok(History {
        search: Search { version, requests },
        jobs,
        writer,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paged_results_ignore_superseded_searches_and_load_full_formats() -> gpui_kit::Result<()> {
        let dir = tempfile::tempdir()?;
        let mut db = Store::open(dir.path())?;
        let items: Vec<_> = (0..PAGE + 3)
            .map(|i| ClipItem::text(&format!("中文 {i}")))
            .collect();
        db.insert_batch(&items)?;
        let (tx, rx) = async_channel::unbounded();
        let History {
            search,
            jobs,
            writer,
        } = open(dir.path(), tx)?;
        let stale = search.reset();
        let version = search.reset();
        let query = Arc::new(Query::parse("中文 type:text pin:false")?);
        assert!(search.page(stale, &query, 0));
        assert!(search.page(version, &query, 0));
        assert!(search.page(version, &query, PAGE));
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
        jobs.send_blocking(Job::Load {
            id,
            session: 1,
            mode: PasteMode::Original,
        })
        .map_err(|_| std::io::Error::other("store stopped"))?;
        let Message::Loaded { item, .. } = rx.recv_blocking()? else {
            panic!()
        };
        let item = item?;
        assert_eq!(item.preview_text, last.rows[0].preview);
        assert_eq!(item.formats.len(), 1);
        assert!(jobs.send_blocking(Job::Used(id, 12345)).is_ok());
        drop(jobs);
        assert!(writer.join().is_ok());
        assert_eq!(db.load(id)?.last_used_at_ms, 12345);
        Ok(())
    }
}
