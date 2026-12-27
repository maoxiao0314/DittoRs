use super::{Bookmark, Filter, Message, PAGE, highlights, recv_idle};
use async_channel::Sender;
use clip_core::model::{ClipLabel, FormatKind};
pub use clip_store::HistoryExtent as Extent;
use clip_store::{HistoryRow, Reader};
use std::{
    sync::{Arc, Mutex, mpsc},
    thread,
    time::Duration,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TextMark {
    #[default]
    Text,
    Url,
    Color,
    Json,
    Sql,
    Code,
    Console,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RowMeta {
    pub mark: TextMark,
    pub color: Option<u32>,
}

pub fn classify_text(summary: &str) -> (TextMark, Option<u32>) {
    let text = summary.trim();
    if clip_core::query::is_link(text) {
        return (TextMark::Url, None);
    }
    if text.starts_with('{') || text.starts_with("[{") {
        return (TextMark::Json, None);
    }
    if text.len() <= 96
        && (text.starts_with('#') || text.ends_with(')'))
        && let Some(rgba) = clip_core::color::parse(text)
    {
        return (TextMark::Color, Some(rgba));
    }
    if clip_core::query::is_command(text) {
        return (TextMark::Console, None);
    }
    match clip_core::query::snippet_language(text) {
        Some("sql") => (TextMark::Sql, None),
        Some(_) => (TextMark::Code, None),
        None => (TextMark::Text, None),
    }
}

fn meta_for_page(rows: &[HistoryRow]) -> Vec<RowMeta> {
    rows.iter()
        .map(|row| match (row.kind, &row.preview) {
            (FormatKind::Text, ClipLabel::Text(text)) => {
                let (mark, color) = classify_text(text);
                RowMeta { mark, color }
            }
            (kind, ClipLabel::Text(text)) if kind.is_text() => {
                let trimmed = text.trim();
                let color = (trimmed.len() <= 96
                    && (trimmed.starts_with('#') || trimmed.ends_with(')')))
                .then(|| clip_core::color::parse(trimmed))
                .flatten();
                RowMeta {
                    mark: TextMark::Text,
                    color,
                }
            }
            _ => RowMeta::default(),
        })
        .collect()
}

pub struct Page {
    pub first: bool,
    pub restored: Option<[Option<usize>; 2]>,
    pub offset: usize,
    pub extent: Extent,
    pub rows: Vec<HistoryRow>,
    pub highlights: Vec<Vec<std::ops::Range<usize>>>,
    pub meta: Vec<RowMeta>,
}

#[derive(Clone, Copy)]
pub enum Read {
    Page(usize),
    ConsistentFirst,
    Resume(Bookmark),
    Range { ticket: u64, from: usize, to: usize },
}

struct Request {
    version: u64,
    filter: Arc<Filter>,
    read: Read,
}

impl Request {
    fn run(&self, db: &Reader, revision: &mut Option<i64>) -> Message {
        let Filter { query, scope, .. } = self.filter.as_ref();
        match self.read {
            Read::Page(_) | Read::ConsistentFirst | Read::Resume(_) => {
                let offset = match self.read {
                    Read::Page(n) => n,
                    _ => 0,
                };
                let first = revision.is_none() && offset == 0;
                let page = db
                    .history_page(
                        revision,
                        query,
                        scope,
                        offset,
                        PAGE,
                        matches!(self.read, Read::ConsistentFirst | Read::Resume(_)),
                    )
                    .and_then(|(extent, rows)| {
                        let restored = if let Read::Resume(b) = self.read {
                            let ids = [b.selected, b.top];
                            let local =
                                ids.map(|id| rows.iter().position(|row| Some(row.id) == id));
                            if extent != Extent::Exact(rows.len())
                                && (0..2).any(|i| ids[i].is_some() && local[i].is_none())
                            {
                                Some(db.history_positions(revision, query, scope, ids)?)
                            } else {
                                Some(local)
                            }
                        } else {
                            None
                        };
                        Ok(Page {
                            first,
                            restored,
                            offset,
                            extent,
                            highlights: highlights::for_page(&rows, query),
                            meta: meta_for_page(&rows),
                            rows,
                        })
                    });
                Message::Page(self.version, page)
            }
            Read::Range { ticket, from, to } => {
                let ids = db.history_range(revision, query, scope, from, to);
                Message::Range(self.version, ticket, ids)
            }
        }
    }
}

#[derive(Default)]
struct Schedule {
    version: u64,
    range: u64,
    urgent: bool,
    counting: Option<u64>,
}

pub struct Search {
    schedule: Arc<Mutex<Schedule>>,
    interrupt: Box<dyn Fn() + Send + Sync>,
    requests: mpsc::Sender<Request>,
}

impl Search {
    pub(super) fn start(db: Reader, results: Sender<Message>) -> std::io::Result<Self> {
        let schedule = Arc::new(Mutex::new(Schedule::default()));
        let interrupt = Box::new(db.cancel_search());
        let (requests, rx) = mpsc::channel();
        let worker = schedule.clone();
        thread::Builder::new()
            .name("history-search".into())
            .spawn(move || run(db, results, rx, &worker))?;
        Ok(Self {
            schedule,
            interrupt,
            requests,
        })
    }

    pub fn reset(&self) -> u64 {
        let mut state = self.schedule.lock().unwrap_or_else(|e| e.into_inner());
        state.version = state.version.wrapping_add(1);
        state.urgent = false;
        state.counting = None;
        (self.interrupt)();
        state.version
    }

    pub fn prioritize_total(&self, version: u64, urgent: bool) {
        let mut state = self.schedule.lock().unwrap_or_else(|e| e.into_inner());
        if state.version == version {
            state.urgent = urgent;
        }
    }

    pub fn request(&self, version: u64, filter: &Arc<Filter>, read: Read) -> bool {
        let mut state = self.schedule.lock().unwrap_or_else(|e| e.into_inner());
        if version != state.version {
            return true;
        }
        if let Read::Range { ticket, .. } = read {
            state.range = ticket;
        }
        if !state.urgent && state.counting.take() == Some(version) {
            (self.interrupt)();
        }
        self.requests
            .send(Request {
                version,
                filter: filter.clone(),
                read,
            })
            .is_ok()
    }
}

fn run(
    db: Reader,
    results: Sender<Message>,
    rx: mpsc::Receiver<Request>,
    schedule: &Mutex<Schedule>,
) {
    let mut generation = None;
    let mut revision = None;
    let mut count: Option<Request> = None;
    loop {
        // Dequeue and register the count under the same lock as enqueue + interrupt.
        // No SQL or UI work holds this lock.
        let request = if let Some(task) = count.as_ref() {
            let mut state = schedule.lock().unwrap_or_else(|e| e.into_inner());
            if state.version != task.version {
                count = None;
                continue;
            }
            if !state.urgent
                && let Ok(request) = rx.try_recv()
            {
                request
            } else {
                state.counting = Some(task.version);
                drop(state);
                let total = db.history_count(&mut revision, &task.filter.query, &task.filter.scope);
                let mut state = schedule.lock().unwrap_or_else(|e| e.into_inner());
                if state.counting.take() != Some(task.version) {
                    continue;
                }
                state.urgent = false;
                drop(state);
                if results
                    .try_send(Message::Total(task.version, total))
                    .is_err()
                {
                    break;
                }
                count = None;
                continue;
            }
        } else if let Some(request) = recv_idle(&rx, Duration::from_secs(4), || {
            let _ = db.release_memory();
        }) {
            request
        } else {
            break;
        };
        let state = schedule.lock().unwrap_or_else(|e| e.into_inner());
        if request.version != state.version
            || matches!(request.read, Read::Range { ticket, .. } if ticket != state.range)
        {
            continue;
        }
        drop(state);
        if generation != Some(request.version) {
            revision = None;
            generation = Some(request.version);
        }
        let message = request.run(&db, &mut revision);
        if let Message::Page(_, Ok(page)) = &message {
            match page.extent {
                Extent::AtLeast(_) if page.first => count = Some(request),
                Extent::Exact(_) => count = None,
                _ => {}
            }
        }
        if results.try_send(message).is_err() {
            break;
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use clip_core::model::ClipItem;
    use clip_store::Store;
    use gpui_kit::Result;

    #[test]
    fn hidden_pins_filter_before_paging_and_leave_explicit_searches_and_pin_order_intact()
    -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut store = Store::open(dir.path())?;
        let group = store.add_group(&clip_core::model::GroupNode {
            name: "sample".into(),
            ..Default::default()
        })?;
        let rows = (0..PAGE + 5)
            .map(|i| ClipItem {
                group_id: Some(group),
                is_sticky: i >= 3,
                sticky_order: i as f64,
                last_used_at_ms: i as i64,
                ..ClipItem::text(&format!("sample {i}"))
            })
            .collect::<Vec<_>>();
        let ids = store.insert_batch(&rows)?;
        let reader = store.reader()?;
        let list = |text, scope, hide| -> Result<Vec<i64>> {
            let filter = Filter::parse(text, scope, hide)?;
            let Message::Page(_, page) = (Request {
                version: 1,
                filter: Arc::new(filter),
                read: Read::ConsistentFirst,
            })
            .run(&reader, &mut None) else {
                panic!()
            };
            Ok(page?.rows.into_iter().map(|row| row.id).collect())
        };
        let all = list("", None, false)?;
        assert_eq!(all.len(), PAGE);
        assert!(all.iter().all(|id| ids[3..].contains(id)));
        assert_eq!(list("", None, true)?, [ids[2], ids[1], ids[0]]);
        assert_eq!(list("sample", Some(group), true)?, [ids[2], ids[1], ids[0]]);
        assert_eq!(list("pin:false", None, false)?, list("", None, true)?);
        assert_eq!(list("pin:true", None, true)?, all);
        assert_eq!(list("", None, false)?, all);
        assert!(
            Filter::parse("/q sample", None, true)?
                .query
                .terms
                .is_empty()
        );
        Ok(())
    }

    #[test]
    fn restore_tracks_both_anchors_across_new_copies_and_deletion() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut store = Store::open(dir.path())?;
        let group = store.add_group(&clip_core::model::GroupNode {
            name: "synthetic group".into(),
            ..Default::default()
        })?;
        let item = |n: usize| {
            let mut item = ClipItem::text(&format!("中文 sample {n}"));
            item.last_used_at_ms = n as i64;
            item.group_id = Some(group);
            item
        };
        let ids = store.insert_batch(&(0..250).map(item).collect::<Vec<_>>())?;
        let reader = store.reader()?;
        let mut revision = None;
        let scope = Some(group);
        let filter = Arc::new(Filter::parse("中文 sample", scope, false)?);
        let bookmark = Bookmark {
            group: scope,
            selected: Some(ids[4]),
            top: Some(ids[122]),
            fraction: 0.25,
        };
        let request = Request {
            version: 3,
            filter: filter.clone(),
            read: Read::Resume(bookmark),
        };
        let read = |revision: &mut Option<i64>| {
            let Message::Page(_, result) = request.run(&reader, revision) else {
                panic!()
            };
            result
        };
        assert_eq!(read(&mut revision)?.restored, Some([Some(245), Some(127)]));
        store.insert_batch(&[item(250), ClipItem::text("中文 sample other group")])?;
        assert!(matches!(
            read(&mut revision),
            Err(clip_store::StoreError::HistoryChanged)
        ));
        assert_eq!(read(&mut None)?.restored, Some([Some(246), Some(128)]));
        store.delete(ids[4])?;
        assert_eq!(read(&mut None)?.restored, Some([None, Some(128)]));
        store.delete(ids[122])?;
        assert_eq!(read(&mut None)?.restored, Some([None, None]));
        Ok(())
    }

    #[test]
    fn enqueue_interrupts_only_the_registered_background_count() {
        let (requests, _rx) = mpsc::channel();
        let (tx, interrupts) = mpsc::channel();
        let search = Search {
            schedule: Arc::new(Mutex::new(Schedule {
                version: 1,
                counting: Some(1),
                ..Default::default()
            })),
            interrupt: Box::new(move || tx.send(()).unwrap()),
            requests,
        };
        let filter = Arc::new(Filter::default());
        assert!(search.request(0, &filter, Read::Page(0)));
        assert!(interrupts.try_recv().is_err());
        assert!(search.request(
            1,
            &filter,
            Read::Range {
                ticket: 1,
                from: 0,
                to: 2
            }
        ));
        assert_eq!(interrupts.try_recv(), Ok(()));
        assert!(search.request(1, &filter, Read::Page(PAGE)));
        assert!(interrupts.try_recv().is_err());
        search.schedule.lock().unwrap().counting = Some(1);
        search.prioritize_total(1, true);
        assert!(search.request(1, &filter, Read::Page(PAGE * 2)));
        assert!(interrupts.try_recv().is_err());
        search.prioritize_total(1, false);
        assert!(search.request(1, &filter, Read::Page(PAGE)));
        assert_eq!(interrupts.try_recv(), Ok(()));
        assert_eq!(search.reset(), 2);
        assert_eq!(interrupts.try_recv(), Ok(()));
    }

    /// Set DITTORS_SEARCH_BENCH_DB to the closed history.db produced by
    /// clip-cli bench --count 100000. Only a private copy is opened for writing.
    #[test]
    #[ignore = "requires a synthetic 100k CLI fixture, run with --ignored --nocapture"]
    fn staged_delivery_latency() -> Result<()> {
        use std::{
            hash::{DefaultHasher, Hash, Hasher},
            time::Instant,
        };

        let dir = tempfile::tempdir()?;
        let source = std::env::var("DITTORS_SEARCH_BENCH_DB")?;
        std::fs::copy(source, dir.path().join("history.db"))?;
        let (ui, events) = async_channel::unbounded();
        let store = Store::open(dir.path())?;
        let search = Search::start(store.reader()?, ui)?;
        for query in [
            "",
            "中文",
            "type:code",
            "剪贴板",
            r#""SQLite 全文""#,
            "9999",
            "xyz_missing",
        ] {
            let filter = Arc::new(Filter::parse(query, None, false)?);
            let mut samples = [Vec::new(), Vec::new()];
            let mut expected = None;
            for round in 0..=100 {
                let start = Instant::now();
                let version = search.reset();
                assert!(search.request(version, &filter, Read::Page(0)));
                let Message::Page(generation, page) = events.recv_blocking()? else {
                    panic!()
                };
                let first = start.elapsed().as_micros();
                assert_eq!(generation, version);
                let page = page?;
                let (count, complete) = match page.extent {
                    Extent::Exact(n) => (n, first),
                    Extent::AtLeast(_) => {
                        let Message::Total(v, result) = events.recv_blocking()? else {
                            panic!()
                        };
                        assert_eq!(v, version);
                        (result?, start.elapsed().as_micros())
                    }
                };
                assert_eq!(page.rows.len(), PAGE.min(count));
                let mut hasher = DefaultHasher::new();
                page.highlights.hash(&mut hasher);
                for r in &page.rows {
                    format!(
                        "{:?}",
                        (
                            r.id,
                            r.kind,
                            &r.preview,
                            &r.source_app,
                            r.sticky,
                            r.group_id,
                            &r.quick_paste_key,
                            &r.custom_hotkey,
                            r.dont_auto_delete,
                            r.last_used_at_ms
                        )
                    )
                    .hash(&mut hasher);
                }
                let result = (count, hasher.finish());
                if round == 0 {
                    expected = Some(result);
                } else {
                    assert_eq!(expected, Some(result));
                    samples[0].push(first);
                    samples[1].push(complete);
                }
            }
            let [first, complete] = samples.map(|mut values| {
                values.sort_unstable();
                (values[49], values[94])
            });
            let (count, signature) = expected.unwrap();
            eprintln!(
                "query={query:?} count={count} signature={signature:x} first_us={first:?} complete_us={complete:?}"
            );
        }
        Ok(())
    }

    #[test]
    fn phrases_rare_terms_and_misses_match_the_consistent_read() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut store = Store::open(dir.path())?;
        let rows = (0..PAGE + 4)
            .map(|n| ClipItem::text(&format!("中文 剪贴板 {n}")))
            .chain([ClipItem::text("中文 isolated 剪贴板 rare_marker")])
            .collect::<Vec<_>>();
        store.insert_batch(&rows)?;
        let reader = store.reader()?;
        for (query, expected) in [
            (r#""中文 剪贴板""#, PAGE + 4),
            ("rare_marker", 1),
            ("xyz_missing", 0),
        ] {
            let filter = Arc::new(Filter::parse(query, None, false)?);
            let read = |read, revision: &mut Option<i64>| -> Result<Page> {
                let Message::Page(_, page) = (Request {
                    version: 1,
                    filter: filter.clone(),
                    read,
                })
                .run(&reader, revision) else {
                    panic!()
                };
                Ok(page?)
            };
            let mut revision = None;
            let first = read(Read::Page(0), &mut revision)?;
            let consistent = read(Read::ConsistentFirst, &mut None)?;
            assert_eq!(consistent.extent, Extent::Exact(expected));
            assert_eq!(first.highlights, consistent.highlights);
            assert_eq!(first.rows.len(), expected.min(PAGE));
            assert!(
                first
                    .rows
                    .iter()
                    .zip(&consistent.rows)
                    .all(|(a, b)| a.replay == b.replay && a.id == a.replay.id)
            );
            if expected > PAGE {
                store.insert_batch(&[ClipItem::text("concurrent capture")])?;
                assert!(matches!(
                    reader.history_count(&mut revision, &filter.query, &filter.scope),
                    Err(clip_store::StoreError::HistoryChanged)
                ));
            } else {
                assert_eq!(first.extent, Extent::Exact(expected));
            }
        }
        Ok(())
    }

    #[test]
    fn staged_search_delivers_the_probe_once_and_keeps_one_revision() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut db = Store::open(dir.path())?;
        let reader = db.reader()?;
        let filter = Arc::new(Filter::parse("row", None, false)?);
        let read = |revision: &mut Option<i64>, offset| {
            Request {
                version: 1,
                filter: filter.clone(),
                read: Read::Page(offset),
            }
            .run(&reader, revision)
        };
        let mut inserted = 0;
        for n in [0, 1, PAGE - 1, PAGE, PAGE + 1, PAGE * 2, PAGE * 2 + 1] {
            let items: Vec<_> = (inserted..n)
                .map(|i| ClipItem::text(&format!("row {i}")))
                .collect();
            if !items.is_empty() {
                db.insert_batch(&items)?;
            }
            inserted = n;
            let mut revision = None;
            let mut ids = Vec::new();
            loop {
                let Message::Page(_, result) = read(&mut revision, ids.len()) else {
                    panic!()
                };
                let page = result?;
                assert_eq!(page.first, ids.is_empty());
                assert_eq!(page.rows.len(), page.highlights.len());
                ids.extend(page.rows.iter().map(|r| r.id));
                if ids.len() == n {
                    assert_eq!(page.extent, Extent::Exact(n));
                    break;
                }
                assert_eq!(page.extent, Extent::AtLeast(ids.len() + 1));
            }
            assert_eq!(ids, reader.ids_in(&filter.query, &filter.scope, 0, n)?);
        }
        Ok(())
    }
}
