//! Run on a closed, disposable `dittors-cli bench` database. The source is never opened for writing.
use std::{
    error::Error,
    fs,
    path::PathBuf,
    thread,
    time::{Duration, Instant},
};

use clip_core::query::Query;
use clip_store::{HistoryExtent, Reader, Scope, Store, StoreError};
use rusqlite::Connection;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

fn verify_pages(reader: &Reader, db: &Connection, text: &str, predicate: &str) -> Result<()> {
    let query = Query::parse(text)?;
    let scope = Scope::default();
    let mut revision = None;
    // Independent oracle: no query planner helpers, FTS or short-term candidates.
    let sql = format!(
        "SELECT id FROM clips WHERE {predicate}
         ORDER BY is_sticky DESC, sticky_order DESC, last_used_at_ms DESC, id DESC"
    );
    let ids: Vec<i64> = db
        .prepare(&sql)?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let n = ids.len();
    assert!(n > 1024);
    let start = Instant::now();
    assert_eq!(reader.history_count(&mut revision, &query, &scope)?, n);
    let count = start.elapsed();
    let mut timings = Vec::new();
    for offset in [0, 20, 510, n / 2, n - 7, n + 1] {
        let start = Instant::now();
        let (extent, rows) =
            reader.history_page(&mut revision, &query, &scope, offset, 20, false)?;
        timings.push(start.elapsed());
        let expected = &ids[offset.min(n)..(offset + 20).min(n)];
        assert!(
            rows.iter().map(|r| r.id).eq(expected.iter().copied()),
            "{text} offset={offset}"
        );
        if offset + 20 >= n {
            assert_eq!(extent, HistoryExtent::Exact(n));
        }
    }
    println!("query={text:?} count={n} count_time={count:?} pages={timings:?}");
    Ok(())
}

#[test]
#[ignore = "requires DITTORS_SEARCH_BENCH_DB from a closed 100k or 1M CLI bench"]
fn search_scale() -> Result<()> {
    let source = PathBuf::from(std::env::var("DITTORS_SEARCH_BENCH_DB")?);
    assert!(source.ends_with("history.db") && !source.with_extension("db-wal").exists());
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("history.db");
    fs::copy(source, &path)?;
    let db = Connection::open(&path)?;
    let n = db.query_row("SELECT count(*) FROM clips", [], |r| r.get::<_, u32>(0))? as usize;
    assert!(matches!(n, 100_000 | 1_000_000));
    // Simulate an incomplete short index. Opening must recover without relying on a sidecar.
    db.execute_batch("DROP TRIGGER short_terms_ai")?;
    let started = Instant::now();
    let mut store = Store::open(dir.path())?;
    let reader = store.reader()?;
    let scope = Scope::default();
    let text = Query::parse("中文")?;
    let mut revision = None;
    assert_eq!(reader.history_count(&mut revision, &text, &scope)?, n / 4);
    let recovery = started.elapsed();
    let image = fs::metadata(dir.path().join(".short-terms-v2")).map_or(0, |m| m.len());
    assert!(image <= 4 * 1024 * 1024);
    let spill: bool = db.query_row("SELECT revision IS NOT NULL FROM short_spill", [], |r| {
        r.get(0)
    })?;
    println!("rows={n} open_rebuild_count={recovery:?} image_bytes={image} spill={spill}");

    verify_pages(&reader, &db, "中文", "instr(search_body, '中文') > 0")?;
    verify_pages(&reader, &db, "ocr:编译", "instr(ocr_text, '编译') > 0")?;
    verify_pages(
        &reader,
        &db,
        "中文 alias:be",
        "instr(search_body, '中文') > 0 AND instr(quick_paste_key, 'be') > 0",
    )?;

    let cancel = reader.cancel_search();
    let scan = Query::parse("app:zz")?;
    let started = Instant::now();
    let interrupted = thread::scope(|s| {
        let (done, wait) = std::sync::mpsc::channel::<()>();
        s.spawn(move || {
            while matches!(
                wait.recv_timeout(Duration::from_millis(1)),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout)
            ) {
                cancel();
            }
        });
        let result = reader.history_count(&mut None, &scan, &scope);
        drop(done);
        result
    });
    assert!(
        matches!(interrupted, Err(StoreError::Database(ref e))
        if e.sqlite_error_code() == Some(rusqlite::ErrorCode::OperationInterrupted)),
        "{interrupted:?}"
    );
    println!("interrupted_after={:?}", started.elapsed());
    assert_eq!(reader.history_count(&mut revision, &text, &scope)?, n / 4);
    let id = reader.ids_in(&text, &scope, 0, 1)?[0];
    store.edit_text(id, "edited scale probe", false)?;
    assert!(matches!(
        reader.history_count(&mut revision, &text, &scope),
        Err(StoreError::HistoryChanged)
    ));
    assert_eq!(reader.history_count(&mut None, &text, &scope)?, n / 4 - 1);
    assert!(store.delete(id)?);
    drop(store);
    assert_eq!(
        Store::open(dir.path())?
            .reader()?
            .count_in(&Query::parse("")?, &scope)?,
        n - 1
    );
    Ok(())
}
