use std::fmt;

use clip_core::{
    model::{ClipLabel, FormatKind},
    query::{Query, Term, is_code, is_link},
};
use rusqlite::{Connection, functions::FunctionFlags, params_from_iter, types::Value};

use crate::{Reader, ReplayKey, Result, StoreError, kind};

pub(super) fn register(db: &Connection) -> Result<()> {
    for (name, classify) in [
        ("is_link", is_link as fn(&str) -> bool),
        ("is_code", is_code),
    ] {
        db.create_scalar_function(
            name,
            1,
            FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
            move |ctx| Ok(ctx.get_raw(0).as_str().is_ok_and(classify)),
        )?;
    }
    Ok(())
}

const RANK: &str = "c.is_sticky DESC, c.sticky_order DESC, c.last_used_at_ms DESC, c.id DESC";

const COLUMNS: &[&str] = &[
    "search_body",
    "ocr_text",
    "file_paths",
    "note",
    "quick_paste_key",
    "source_app",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchPlan {
    Filter,
    Fts5,
    Like,
    Mixed,
}

impl fmt::Display for SearchPlan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Filter => "FILTER",
            Self::Fts5 => "FTS5",
            Self::Like => "LIKE",
            Self::Mixed => "FTS5+LIKE",
        })
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Scope {
    pub group: Option<i64>,
    pub alias: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HistoryExtent {
    Exact(usize),
    AtLeast(usize),
}

#[derive(Clone, Debug)]
pub struct HistoryRow {
    pub replay: crate::ReplayKey,
    pub id: i64,
    pub kind: FormatKind,
    pub preview: ClipLabel,
    pub source_app: Option<String>,
    pub sticky: bool,
    pub group_id: Option<i64>,
    pub quick_paste_key: Option<String>,
    pub custom_hotkey: Option<String>,
    pub dont_auto_delete: bool,
    pub last_used_at_ms: i64,
}

#[derive(Debug)]
pub struct SearchHit {
    pub id: i64,
    pub preview_text: String,
}

#[derive(Debug)]
pub struct SearchResult {
    pub plan: SearchPlan,
    pub hits: Vec<SearchHit>,
}

// Bind once even when a short term searches all six fields. A literal '!'
// only needs doubling when the pattern actually uses an escape character.
fn bind_like(values: &mut Vec<Value>, text: &str) -> String {
    let n = values.len() + 1;
    if text.contains(['%', '_']) {
        let literal = text
            .replace('!', "!!")
            .replace('%', "!%")
            .replace('_', "!_");
        values.push(format!("%{literal}%").into());
        format!("LIKE ?{n} ESCAPE '!'")
    } else {
        values.push(format!("%{text}%").into());
        format!("LIKE ?{n}")
    }
}

fn page_params(offset: usize, limit: usize) -> [Value; 2] {
    [limit, offset].map(|n| Value::Integer(i64::try_from(n).unwrap_or(i64::MAX)))
}

impl Reader {
    /// Protect external objects before opening a snapshot that can read payloads.
    pub fn snapshot<T>(
        &self,
        revision: &mut Option<i64>,
        read: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        let _lease = crate::blob::snapshot(&self.blobs)?;
        self.read_at(revision, read)
    }

    // SQL-only operations need the WAL revision, but must not wait on a CAS sweep.
    // Keep the unleased callback private so callers cannot read payloads through it.
    fn read_at<T>(
        &self,
        revision: &mut Option<i64>,
        read: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        let tx = self.db.unchecked_transaction()?;
        let current = tx.query_row("PRAGMA data_version", [], |row| row.get::<_, i64>(0))?;
        self.cjk.borrow_mut().observe(current);
        if revision.is_some_and(|v| v != current) {
            return Err(StoreError::HistoryChanged);
        }
        let result = read()?;
        tx.commit()?;
        *revision = Some(current);
        Ok(result)
    }

    /// Probe one extra row. Only a nonempty terminal page or the first page
    /// proves its end is the exact count. A deep empty page may overshoot it.
    pub fn history_page(
        &self,
        revision: &mut Option<i64>,
        query: &Query,
        scope: &Scope,
        offset: usize,
        limit: usize,
        exact: bool,
    ) -> Result<(HistoryExtent, Vec<HistoryRow>)> {
        self.read_at(revision, || {
            let mut rows = self.history_rows_in(query, scope, offset, limit.saturating_add(1))?;
            let end = offset.saturating_add(rows.len());
            let extent = if rows.len() <= limit && (offset == 0 || !rows.is_empty()) {
                HistoryExtent::Exact(end)
            } else if exact || rows.is_empty() {
                HistoryExtent::Exact(self.count_in(query, scope)?)
            } else {
                HistoryExtent::AtLeast(end)
            };
            rows.truncate(limit);
            let ids: Vec<i64> = rows.iter().map(|row| row.id).collect();
            for (row, key) in rows.iter_mut().zip(self.keys(&ids)?) {
                row.replay = key;
            }
            Ok((extent, rows))
        })
    }

    pub fn history_count(
        &self,
        revision: &mut Option<i64>,
        query: &Query,
        scope: &Scope,
    ) -> Result<usize> {
        self.read_at(revision, || self.count_in(query, scope))
    }

    /// Both endpoints are inclusive, in selection order.
    pub fn history_range(
        &self,
        revision: &mut Option<i64>,
        query: &Query,
        scope: &Scope,
        from: usize,
        to: usize,
    ) -> Result<Vec<ReplayKey>> {
        let mut ids = self.read_at(revision, || {
            self.replay_in(
                query,
                scope,
                from.min(to),
                from.abs_diff(to).saturating_add(1),
            )
        })?;
        if from > to {
            ids.reverse();
        }
        Ok(ids)
    }

    pub fn cancel_search(&self) -> impl Fn() + Send + Sync + use<> {
        let handle = self.db.get_interrupt_handle();
        move || handle.interrupt()
    }

    // Sample the posting list only to choose a plan. A sparse filter should
    // not pay for two FTS walks, even when the phrase itself is common.
    fn frequent(&self, filters: &[String], values: &[Value]) -> Result<bool> {
        let sql = if filters.is_empty() {
            "SELECT 1 FROM clips_fts WHERE clips_fts MATCH ? LIMIT 1 OFFSET 1023".into()
        } else {
            format!(
                "SELECT 1 FROM clips c WHERE {} AND c.id IN (
                    SELECT rowid FROM clips_fts WHERE clips_fts MATCH ? LIMIT 16 OFFSET 1023
                 )",
                filters.join(" AND ")
            )
        };
        Ok(self
            .db
            .prepare_cached(&sql)?
            .exists(params_from_iter(values))?)
    }

    fn select(
        &self,
        query: &Query,
        scope: &Scope,
        columns: &str,
        page: Option<(usize, usize)>,
    ) -> Result<(String, Vec<Value>, SearchPlan)> {
        let mut conditions = Vec::new();
        let mut values: Vec<Value> = Vec::new();
        let mut phrases = Vec::new();
        let mut like = false;
        if let Some(group) = scope.group {
            conditions.push("c.group_id = ?".to_owned());
            values.push(group.into());
        }
        if let Some(alias) = &scope.alias {
            conditions.push(
                "c.quick_paste_key IS NOT NULL AND alias_fold(c.quick_paste_key) = ?".to_owned(),
            );
            values.push(alias.trim().to_lowercase().into());
        }
        for term in &query.terms {
            let (column, text) = match term {
                Term::Kind(kind) => {
                    conditions.push("c.primary_kind = ?".to_owned());
                    values.push(kind.as_str().to_owned().into());
                    continue;
                }
                Term::Link | Term::Code => {
                    let predicate = if matches!(term, Term::Link) {
                        "is_link"
                    } else {
                        "is_code"
                    };
                    conditions.push(format!(
                        "c.primary_kind IN ('text','html','rtf') AND {predicate}(c.preview_text)"
                    ));
                    continue;
                }
                Term::Pin(pin) => {
                    conditions.push("c.is_sticky = ?".to_owned());
                    values.push(i64::from(*pin).into());
                    continue;
                }
                Term::Keep(keep) => {
                    conditions.push("c.dont_auto_delete = ?".to_owned());
                    values.push(i64::from(*keep).into());
                    continue;
                }
                Term::Group(group) => {
                    let op = bind_like(&mut values, group);
                    conditions.push(format!(
                        "c.group_id IN (SELECT id FROM groups WHERE name {op})"
                    ));
                    like = true;
                    continue;
                }
                Term::App(text) => (Some("source_app"), text),
                Term::Note(text) => (Some("note"), text),
                Term::Alias(text) => (Some("quick_paste_key"), text),
                Term::Ocr(text) => (Some("ocr_text"), text),
                Term::File(text) => (Some("file_paths"), text),
                Term::Text(text) => (None, text),
            };
            if text.chars().nth(2).is_some() {
                let phrase = format!("\"{}\"", text.replace('"', "\"\""));
                phrases.push(match column {
                    Some(col) => format!("{col} : {phrase}"),
                    None => phrase,
                });
            } else {
                like = true;
                let op = bind_like(&mut values, text);
                let fields = if column.is_some() {
                    column.as_slice()
                } else {
                    COLUMNS
                };
                let predicate = fields
                    .iter()
                    .map(|&col| match col {
                        // Also makes the existing partial index eligible for alias counts.
                        "quick_paste_key" => format!("(c.{col} IS NOT NULL AND c.{col} {op})"),
                        "ocr_text" | "file_paths" | "note"
                            if !text.is_empty() && !text.starts_with('\0') =>
                        {
                            format!("(c.{col} <> '' AND c.{col} {op})")
                        }
                        _ => format!("c.{col} {op}"),
                    })
                    .collect::<Vec<_>>()
                    .join(" OR ");
                conditions.push(format!("({predicate})"));
            }
        }

        // A dense, shallow page is cheaper to walk in display order than to build
        // a whole index for on first use. Sampling only chooses the plan. The full
        // predicate and ordering below still determine every row of the result.
        let dense = like
            && page.is_some_and(|(start, limit)| start.saturating_add(limit) <= 512)
            && matches!(query.terms.as_slice(), [Term::Text(text)] if !text.is_ascii())
            && scope.group.is_none()
            && scope.alias.is_none()
            && self
                .db
                .prepare_cached(&format!(
                    "SELECT 1 FROM (
                   SELECT search_body,ocr_text,file_paths,note,quick_paste_key,source_app
                   FROM clips c ORDER BY {RANK} LIMIT 16
                 ) c WHERE {} LIMIT 1 OFFSET 1",
                    conditions.join(" AND ")
                ))?
                .exists(params_from_iter(&values))?;
        if like
            && !dense
            && let Some(ids) = self.short_candidates(query)?
        {
            if ids.is_empty() {
                conditions.push("0".into());
            } else {
                let marks = std::iter::repeat_n("?", ids.len())
                    .collect::<Vec<_>>()
                    .join(",");
                conditions.push(format!("c.id IN ({marks})"));
                values.extend(ids.into_iter().map(|id| Value::Integer(id.into())));
            }
        }

        let plan = match (!phrases.is_empty(), like) {
            (true, true) => SearchPlan::Mixed,
            (true, false) => SearchPlan::Fts5,
            (false, true) => SearchPlan::Like,
            (false, false) => SearchPlan::Filter,
        };
        let mut source = "clips c";
        let mut prefix = String::new();
        if !phrases.is_empty() {
            values.push(phrases.join(" AND ").into());
            let n = values.len();
            let needed = page.map(|(offset, limit)| offset.saturating_add(limit));
            // Indexed filters can drive their own search, even for a common phrase.
            if let Some(end @ 1..=512) = needed
                && scope.group.is_none()
                && scope.alias.is_none()
                && !query
                    .terms
                    .iter()
                    .any(|t| matches!(t, Term::Pin(_) | Term::Keep(_) | Term::Group(_)))
                && self.frequent(&conditions, &values)?
            {
                // Only a full page *after filtering* proves later ranks are irrelevant.
                // Limit the ordered index walk even for imports whose newest IDs are oldest.
                let check = if conditions.is_empty() {
                    prefix.push_str("WITH ");
                    ""
                } else {
                    prefix = format!(
                        "WITH eligible AS NOT MATERIALIZED (SELECT * FROM clips c WHERE {}), ",
                        conditions.join(" AND ")
                    );
                    source = "eligible c";
                    "AND EXISTS (SELECT 1 FROM eligible e WHERE e.id=c.id)"
                };
                prefix.push_str(&format!(
                    "recent AS MATERIALIZED (
                       SELECT id FROM (
                          SELECT id,is_sticky,sticky_order,last_used_at_ms
                          FROM clips c ORDER BY {RANK} LIMIT 2048
                       ) c WHERE id IN (SELECT rowid FROM clips_fts WHERE clips_fts MATCH ?{n})
                       {check} ORDER BY {RANK} LIMIT ?
                     ) "
                ));
                let required = n + 1;
                conditions = vec![format!(
                    "c.id IN (SELECT id FROM recent UNION ALL
                     SELECT clips_fts.rowid FROM (SELECT 1 WHERE (SELECT count(*) FROM recent) < ?{required})
                     CROSS JOIN clips_fts WHERE clips_fts MATCH ?{n})"
                )];
                values.push((end as i64).into());
            } else if page.is_some() {
                conditions
                    .push("c.id IN (SELECT rowid FROM clips_fts WHERE clips_fts MATCH ?)".into());
            } else {
                // Counts don't require ranking or the clips table for pure FTS.
                source = if conditions.is_empty() {
                    "clips_fts"
                } else {
                    "clips c JOIN clips_fts ON clips_fts.rowid=c.id"
                };
                conditions.push("clips_fts MATCH ?".into());
            }
        }
        let mut sql = format!("{prefix}SELECT {columns} FROM {source}");
        if !conditions.is_empty() {
            sql.push_str(" WHERE ");
            sql.push_str(&conditions.join(" AND "));
        }
        if let Some((offset, limit)) = page {
            sql.push_str(" ORDER BY ");
            sql.push_str(RANK);
            sql.push_str(" LIMIT ? OFFSET ?");
            values.extend(page_params(offset, limit));
        }
        Ok((sql, values, plan))
    }

    pub fn count_in(&self, query: &Query, scope: &Scope) -> Result<usize> {
        crate::in_read_tx(&self.db, || {
            if scope.group.is_none()
                && scope.alias.is_none()
                && let Some(total) = self.short_count(query)?
            {
                return Ok(total);
            }
            let (sql, values, _) = self.select(query, scope, "count(*)", None)?;
            Ok(self
                .db
                .prepare_cached(&sql)?
                .query_row(params_from_iter(values), |row| row.get::<_, i64>(0))?
                as usize)
        })
    }

    /// A page's size is independent of display order. Stop at the requested limit.
    pub fn count_page(
        &self,
        query: &Query,
        offset: usize,
        limit: usize,
    ) -> Result<(SearchPlan, usize)> {
        crate::in_read_tx(&self.db, || {
            if let Some(total) = self.short_count(query)? {
                return Ok((SearchPlan::Like, total.saturating_sub(offset).min(limit)));
            }
            // SQLite can count an entire index without stepping through every row.
            if query.terms.is_empty() && offset.saturating_add(limit) >= 4096 {
                let total = self.count_in(query, &Scope::default())?;
                return Ok((SearchPlan::Filter, total.saturating_sub(offset).min(limit)));
            }
            let (sql, mut values, plan) = self.select(query, &Scope::default(), "1", None)?;
            values.extend(page_params(offset, limit));
            let count = self
                .db
                .prepare_cached(&format!("SELECT count(*) FROM ({sql} LIMIT ? OFFSET ?)"))?
                .query_row(params_from_iter(values), |row| row.get::<_, i64>(0))?;
            Ok((plan, count as usize))
        })
    }

    pub fn ids_in(
        &self,
        query: &Query,
        scope: &Scope,
        offset: usize,
        limit: usize,
    ) -> Result<Vec<i64>> {
        crate::in_read_tx(&self.db, || {
            let (sql, values, _) = self.select(query, scope, "c.id", Some((offset, limit)))?;
            Ok(self
                .db
                .prepare_cached(&sql)?
                .query_map(params_from_iter(values), |row| row.get(0))?
                .collect::<rusqlite::Result<_>>()?)
        })
    }

    pub fn history_in(
        &self,
        query: &Query,
        scope: &Scope,
        offset: usize,
        limit: usize,
    ) -> Result<Vec<HistoryRow>> {
        crate::in_read_tx(&self.db, || {
            let mut rows = self.history_rows_in(query, scope, offset, limit)?;
            let ids: Vec<i64> = rows.iter().map(|row| row.id).collect();
            for (row, key) in rows.iter_mut().zip(self.keys(&ids)?) {
                row.replay = key;
            }
            Ok(rows)
        })
    }

    fn history_rows_in(
        &self,
        query: &Query,
        scope: &Scope,
        offset: usize,
        limit: usize,
    ) -> Result<Vec<HistoryRow>> {
        let (sql, values, _) = self.select(
            query,
            scope,
            "c.id, c.primary_kind, substr(c.preview_text,1,160), c.source_app, c.is_sticky,
             c.last_used_at_ms, c.image_width, c.image_height, substr(c.file_paths,1,160),
             c.group_id, c.quick_paste_key, c.custom_hotkey, c.dont_auto_delete",
            Some((offset, limit)),
        )?;
        let rows: Vec<HistoryRow> = self
            .db
            .prepare_cached(&sql)?
            .query_map(params_from_iter(values), |row| {
                let kind = kind(&row.get::<_, String>(1)?);
                let text: String = row.get(2)?;
                let preview = match (kind, text.trim()) {
                    (FormatKind::Image, "") => {
                        match (row.get::<_, Option<u32>>(6)?, row.get::<_, Option<u32>>(7)?) {
                            (Some(w), Some(h)) => ClipLabel::Image(w, h),
                            _ => ClipLabel::Kind(kind),
                        }
                    }
                    (FormatKind::Files, "") => row
                        .get::<_, String>(8)?
                        .lines()
                        .next()
                        .map_or(ClipLabel::Kind(kind), |path| {
                            ClipLabel::Text(path.to_owned())
                        }),
                    (_, "") => ClipLabel::Kind(kind),
                    (_, text) => {
                        let mut collapsed = String::with_capacity(text.len());
                        for (i, word) in text.split_whitespace().enumerate() {
                            if i > 0 {
                                collapsed.push(' ');
                            }
                            collapsed.push_str(word);
                        }
                        ClipLabel::Text(collapsed)
                    }
                };
                Ok(HistoryRow {
                    replay: Default::default(),
                    id: row.get(0)?,
                    kind,
                    preview,
                    source_app: row.get(3)?,
                    sticky: row.get(4)?,
                    group_id: row.get(9)?,
                    quick_paste_key: row.get(10)?,
                    custom_hotkey: row.get(11)?,
                    dont_auto_delete: row.get(12)?,
                    last_used_at_ms: row.get(5)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }

    pub fn search(&self, query: &Query, limit: usize) -> Result<SearchResult> {
        self.search_page(query, 0, limit)
    }

    pub fn search_page(&self, query: &Query, offset: usize, limit: usize) -> Result<SearchResult> {
        crate::in_read_tx(&self.db, || {
            let (sql, values, plan) = self.select(
                query,
                &Scope::default(),
                "c.id, c.preview_text",
                Some((offset, limit)),
            )?;
            let hits = self
                .db
                .prepare_cached(&sql)?
                .query_map(params_from_iter(values), |row| {
                    Ok(SearchHit {
                        id: row.get(0)?,
                        preview_text: row.get(1)?,
                    })
                })?
                .collect::<rusqlite::Result<_>>()?;
            Ok(SearchResult { plan, hits })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn derived_types_filter_before_count_ranking_and_pagination() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut store = crate::Store::open(dir.path())?;
        let mut items = [
            "https://example.test/中文",
            "fn example() {}",
            "example",
            "HTTP://example.test/2",
            "const example = 1",
            "SELECT * FROM example",
        ]
        .map(clip_core::model::ClipItem::text);
        items[5].primary_kind = FormatKind::Image;
        let ids = store.insert_batch(&items)?;
        let reader = store.reader()?;
        let scope = Scope::default();
        for (term, expected) in [
            ("type:link", [ids[3], ids[0]]),
            ("type:code example", [ids[4], ids[1]]),
        ] {
            let q = Query::parse(term).unwrap();
            assert_eq!(reader.count_in(&q, &scope)?, 2);
            assert_eq!(reader.count_page(&q, 1, 4)?.1, 1);
            assert_eq!(reader.ids_in(&q, &scope, 0, 4)?, expected);
            assert_eq!(reader.history_in(&q, &scope, 1, 1)?[0].id, expected[1]);
            assert_eq!(reader.search_page(&q, 1, 1)?.hits[0].id, expected[1]);
        }
        let q = Query::parse("type:link 中文").unwrap();
        assert_eq!(reader.ids_in(&q, &scope, 0, 4)?, [ids[0]]);
        Ok(())
    }

    #[test]
    fn short_literals_match_all_fields_without_crossing_boundaries() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = crate::Store::open(dir.path())?;
        store.db.execute_batch(
            "INSERT INTO clips(content_hash,primary_kind,created_at_ms,last_used_at_ms,
                               preview_text,ocr_text,file_paths,note,quick_paste_key,source_app)
             VALUES ('a','text',0,0,'中文','A%','_!','中','文','xY'),
                    ('b','text',0,0,'中','文','','',NULL,NULL),
                    ('c','text',0,0,'','中文','中文','中文','中文','中文');
             INSERT INTO groups(name,created_at_ms) VALUES ('!%',0),('!!',0);
             UPDATE clips SET group_id=id WHERE id<=2;
             UPDATE clips SET note='隐藏' || char(0) || '中文' WHERE id=2",
        )?;
        let reader = store.reader()?;
        for (input, expected) in [
            ("中文", &[3, 1][..]),
            ("a%", &[1]),
            ("_!", &[1]),
            ("!", &[1]),
            ("xy", &[1]),
            ("group:!%", &[1]),
            ("group:!!", &[2]),
            ("ocr:中文", &[3]),
            ("file:中文", &[3]),
            ("note:中文", &[3]),
            ("alias:中文", &[3]),
            ("app:中文", &[3]),
        ] {
            let q = Query::parse(input).unwrap();
            let scope = Scope::default();
            assert_eq!(reader.ids_in(&q, &scope, 0, 3)?, expected, "{input}");
            assert_eq!(reader.count_in(&q, &scope)?, expected.len(), "{input}");
            assert_eq!(reader.count_page(&q, 1, 3)?.1, expected.len() - 1);
        }
        Ok(())
    }

    #[test]
    fn short_alias_count_skips_rows_without_an_alias() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = crate::Store::open(dir.path())?;
        store.db.execute_batch(
            "WITH RECURSIVE n(x) AS (VALUES(1) UNION ALL SELECT x+1 FROM n WHERE x<4096)
             INSERT INTO clips(content_hash,primary_kind,created_at_ms,last_used_at_ms,quick_paste_key)
             SELECT 'hash','text',0,x,CASE x WHEN 2 THEN 'a!%' WHEN 4 THEN 'b!' END FROM n",
        )?;
        let reader = store.reader()?;
        for input in ["alias:!%", "alias:A!"] {
            let q = Query::parse(input).unwrap();
            let scope = Scope::default();
            assert_eq!(reader.ids_in(&q, &scope, 0, 1)?, [2]);
            assert_eq!(reader.count_page(&q, 0, usize::MAX)?.1, 1);
            let (sql, values, _) = reader.select(&q, &scope, "count(*)", None)?;
            let mut stmt = reader.db.prepare(&sql)?;
            let count: i64 = stmt.query_row(params_from_iter(values), |row| row.get(0))?;
            assert_eq!(count, 1);
            let steps = stmt.get_status(rusqlite::StatementStatus::VmStep);
            assert!(steps < 500, "{input} took {steps} VM steps");
        }
        Ok(())
    }

    #[test]
    fn dense_pages_apply_all_filters_before_deciding_the_prefix_is_full() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = crate::Store::open(dir.path())?;
        store.db.execute_batch(
            "WITH RECURSIVE n(x) AS (VALUES(1) UNION ALL SELECT x+1 FROM n WHERE x<4096)
             INSERT INTO clips(content_hash,primary_kind,preview_text,source_app,created_at_ms,last_used_at_ms)
             SELECT 'hash','text',CASE WHEN x<2000 OR x>4092 THEN '中文' ELSE 'other' END,
                    'Code.exe', x, x FROM n",
        )?;
        let reader = store.reader()?;
        let scope = Scope::default();
        for (q, offset, expected) in [
            ("app:code 中文", 1, [4095, 4094, 4093]),
            ("app:code 中文", 3, [4093, 1999, 1998]),
            ("type:text app:code", 510, [3586, 3585, 3584]),
        ] {
            let query = Query::parse(q).unwrap();
            assert_eq!(reader.ids_in(&query, &scope, offset, 3)?, expected);
            assert_eq!(reader.count_page(&query, offset, 3)?.1, 3);
        }
        assert_eq!(reader.count_page(&Query::default(), usize::MAX, 1)?.1, 0);
        assert_eq!(reader.count_page(&Query::default(), 4095, usize::MAX)?.1, 1);
        Ok(())
    }

    #[test]
    fn sparse_indexes_install_on_reopen_and_keep_rank_and_binding_order() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = crate::Store::open(dir.path())?;
        store.db.execute_batch(
            "DROP INDEX idx_clips_created; DROP INDEX IF EXISTS idx_clips_hotkey; DROP INDEX IF EXISTS idx_clips_kept;
             WITH RECURSIVE n(x) AS (VALUES(1) UNION ALL SELECT x+1 FROM n WHERE x<4096)
             INSERT INTO clips(content_hash,primary_kind,created_at_ms,last_used_at_ms)
             SELECT 'hash','text',1,1 FROM n",
        )?;
        drop(store);
        let mut store = crate::Store::open(dir.path())?;
        assert_eq!(store.prune(0, 1, 1)?, 0);
        for (id, key) in [(2, "Ctrl+Z"), (7, "Ctrl+A")] {
            store.set_keep(id, true)?;
            store.set_hotkey(id, Some(key))?;
        }
        assert_eq!(
            store.hotkeys()?,
            [(2, "Ctrl+Z".into()), (7, "Ctrl+A".into())]
        );
        let reader = store.reader()?;
        let query = Query::parse("keep:true").unwrap();
        assert_eq!(reader.ids_in(&query, &Scope::default(), 0, 20)?, [7, 2]);
        let (sql, values, _) = reader.select(&query, &Scope::default(), "c.id", Some((0, 20)))?;
        let mut stmt = reader.db.prepare(&sql)?;
        assert_eq!(
            stmt.query_map(params_from_iter(values), |_| Ok(()))?
                .count(),
            2
        );
        assert!(stmt.get_status(rusqlite::StatementStatus::FullscanStep) < 10);
        Ok(())
    }

    #[test]
    fn newest_first_import_does_not_force_a_full_rank_scan_for_old_hits() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = crate::Store::open(dir.path())?;
        store.db.execute_batch(
            "WITH RECURSIVE n(x) AS (VALUES(1) UNION ALL SELECT x+1 FROM n WHERE x<8192)
             INSERT INTO clips(content_hash,primary_kind,preview_text,created_at_ms,last_used_at_ms)
             SELECT 'hash','text',CASE WHEN x>7168 THEN 'older' ELSE 'newer' END,
                    8192-x,8192-x FROM n",
        )?;
        let reader = store.reader()?;
        for (word, first) in [("older", 7169), ("newer", 1)] {
            let (sql, values, _) = reader.select(
                &Query::parse(word).unwrap(),
                &Scope::default(),
                "c.id",
                Some((0, 20)),
            )?;
            let mut stmt = reader.db.prepare(&sql)?;
            let ids = stmt
                .query_map(params_from_iter(values), |r| r.get::<_, i64>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            assert_eq!(ids, (first..first + 20).collect::<Vec<_>>());
            let steps = stmt.get_status(rusqlite::StatementStatus::FullscanStep);
            assert!(steps < 4096, "{word} scanned {steps} entries");
        }
        store
            .db
            .execute("UPDATE clips SET is_sticky=1 WHERE id=8192", [])?;
        let older = Query::parse("older").unwrap();
        let scope = Scope::default();
        assert_eq!(reader.ids_in(&older, &scope, 0, 3)?, [8192, 7169, 7170]);
        assert_eq!(reader.ids_in(&older, &scope, 1, 2)?, [7169, 7170]);
        Ok(())
    }
}
