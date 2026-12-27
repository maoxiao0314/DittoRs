use std::fmt;

use clip_core::{
    model::{ClipLabel, FormatKind},
    query::{Query, Term, is_code, is_link},
};
use rusqlite::{Connection, functions::FunctionFlags, params_from_iter, types::Value};

use crate::{Reader, ReplayKey, Result, StoreError, kind};

fn trigram_exact_ci(s: &str) -> bool {
    !s.is_empty()
        && !s.contains(['\0', '\u{fffd}', '\u{fffe}', '\u{ffff}'])
        && s.chars().all(|c| {
            c.is_ascii()
                || (c.to_lowercase().eq(std::iter::once(c))
                    && c.to_uppercase().eq(std::iter::once(c)))
        })
}

fn contains_ascii_ci(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    if !needle.bytes().any(|b| b.is_ascii_alphabetic()) {
        return haystack.contains(needle);
    }
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    if n.len() > h.len() {
        return false;
    }
    let first_lo = n[0].to_ascii_lowercase();
    let first_hi = n[0].to_ascii_uppercase();
    let limit = h.len() - n.len();
    let mut i = 0;
    while i <= limit {
        let b = h[i];
        if (b == first_lo || b == first_hi) && h[i..i + n.len()].eq_ignore_ascii_case(n) {
            return true;
        }
        i += 1;
    }
    false
}

// For the uncased/ASCII needles admitted by trigram_exact_ci, FTS5 also
// folds long s and Kelvin sign to ASCII and skips embedded NULs. LIKE stops
// at the first NUL and only folds ASCII.
fn contains_search_term(haystack: &str, needle: &str) -> bool {
    if needle.chars().nth(2).is_none() {
        let visible = haystack.split_once('\0').map_or(haystack, |(s, _)| s);
        return contains_ascii_ci(visible, needle);
    }
    if contains_ascii_ci(haystack, needle) {
        return true;
    }
    if !haystack.contains('\0') && !haystack.contains('ſ') && !haystack.contains('K') {
        return false;
    }
    let folded: String = haystack
        .chars()
        .filter(|&c| c != '\0')
        .map(|c| match c {
            'ſ' => 's',
            'K' => 'k',
            _ => c,
        })
        .collect();
    contains_ascii_ci(&folded, needle)
}

pub(super) fn register(db: &Connection) -> Result<()> {
    let flags = FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC;
    for (name, classify) in [
        ("is_link", is_link as fn(&str) -> bool),
        ("is_code", is_code),
    ] {
        db.create_scalar_function(name, 1, flags, move |ctx| {
            Ok(ctx.get_raw(0).as_str().is_ok_and(classify))
        })?;
    }
    db.create_scalar_function("fts_has", 2, flags, |ctx| {
        let Ok(haystack) = ctx.get_raw(0).as_str() else {
            return Ok(false);
        };
        let Ok(needle) = ctx.get_raw(1).as_str() else {
            return Ok(false);
        };
        Ok(contains_search_term(haystack, needle))
    })?;
    db.create_scalar_function("fts_has_any", 7, flags, |ctx| {
        let Ok(needle) = ctx.get_raw(0).as_str() else {
            return Ok(false);
        };
        for col in 1..=6 {
            if let Ok(haystack) = ctx.get_raw(col).as_str()
                && !haystack.is_empty()
                && contains_search_term(haystack, needle)
            {
                return Ok(true);
            }
        }
        Ok(false)
    })?;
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

fn bind_val(values: &mut Vec<Value>, value: impl Into<Value>) -> String {
    values.push(value.into());
    format!("?{}", values.len())
}

fn bind_in(values: &mut Vec<Value>, ids: &[u32]) -> String {
    let bucket = ids.len().max(1).next_power_of_two().min(512);
    let start = values.len() + 1;
    values.extend(
        ids.iter()
            .copied()
            .chain(std::iter::repeat_n(ids[0], bucket - ids.len()))
            .map(|id| Value::Integer(id.into())),
    );
    let mut out = String::with_capacity(bucket * 4);
    for i in 0..bucket {
        if i > 0 {
            out.push(',');
        }
        use std::fmt::Write as _;
        let _ = write!(out, "?{}", start + i);
    }
    out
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
            Ok((extent, self.attach_replay_keys(rows)?))
        })
    }

    /// Find the selection and viewport anchor in the same ranked result as
    /// the first page. Stream IDs only and stop once both have been found.
    pub fn history_positions(
        &self,
        revision: &mut Option<i64>,
        query: &Query,
        scope: &Scope,
        ids: [Option<i64>; 2],
    ) -> Result<[Option<usize>; 2]> {
        self.read_at(revision, || {
            let (sql, values, _) = self.select(query, scope, "c.id", Some((0, usize::MAX)))?;
            let mut stmt = self.db.prepare_cached(&sql)?;
            let rows = stmt.query_map(params_from_iter(values), |row| row.get::<_, i64>(0))?;
            let mut positions = [None; 2];
            for (index, row) in rows.enumerate() {
                let id = row?;
                for i in 0..2 {
                    if ids[i] == Some(id) {
                        positions[i] = Some(index);
                    }
                }
                if (0..2).all(|i| ids[i].is_none() || positions[i].is_some()) {
                    break;
                }
            }
            Ok(positions)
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
    fn frequent(&self, filters: &[String], values: &[Value], fts_param: usize) -> Result<bool> {
        let sql = if filters.is_empty() {
            format!("SELECT 1 FROM clips_fts WHERE clips_fts MATCH ?{fts_param} LIMIT 1 OFFSET 255")
        } else {
            format!(
                "SELECT 1 FROM clips c WHERE {} AND c.id IN (
                    SELECT rowid FROM clips_fts WHERE clips_fts MATCH ?{fts_param} LIMIT 16 OFFSET 255
                 )",
                filters.join(" AND ")
            )
        };
        Ok(self
            .db
            .prepare_cached(&sql)?
            .exists(params_from_iter(values))?)
    }

    fn all_flagged(&self, cache: &mut Option<bool>) -> Result<bool> {
        if let Some(ready) = *cache {
            return Ok(ready);
        }
        let ready = !self
            .db
            .prepare_cached("SELECT 1 FROM clips WHERE flags < 0 LIMIT 1")?
            .exists([])?;
        *cache = Some(ready);
        Ok(ready)
    }

    fn push_scope(
        scope: &Scope,
        conditions: &mut Vec<String>,
        drive: &mut Vec<String>,
        drive_values: Option<&mut Vec<Value>>,
        values: &mut Vec<Value>,
    ) {
        if let Some(group) = scope.group {
            let p = bind_val(values, group);
            if let Some(dv) = drive_values {
                dv.push(group.into());
            }
            let cond = format!("c.group_id = {p}");
            drive.push(cond.clone());
            conditions.push(cond);
        }
        if let Some(alias) = &scope.alias {
            let p = bind_val(values, alias.trim().to_lowercase());
            drive.push("c.quick_paste_key IS NOT NULL".to_owned());
            conditions.push(format!(
                "c.quick_paste_key IS NOT NULL AND alias_fold(c.quick_paste_key) = {p}"
            ));
        }
    }

    /// Push SQL predicates for non-text structured filters (`type:`, `pin:`, `keep:`).
    /// Returns `true` if `term` was handled.
    fn push_structured_term(
        &self,
        term: &Term,
        all_flagged: &mut Option<bool>,
        conditions: &mut Vec<String>,
        drive: &mut Vec<String>,
    ) -> Result<bool> {
        match term {
            Term::Kind(kind) => {
                // Including `primary_kind <> 'text'` explicitly lets SQLite's planner
                // prove eligibility for the partial index `idx_clips_kind`.
                let cond = if *kind != FormatKind::Text {
                    let c = format!(
                        "c.primary_kind <> 'text' AND c.primary_kind = '{}'",
                        kind.as_str()
                    );
                    drive.push(c.clone());
                    c
                } else {
                    "c.primary_kind = 'text'".to_owned()
                };
                conditions.push(cond);
            }
            Term::Link | Term::Code => {
                let (mask, predicate) = if matches!(term, Term::Link) {
                    (1, "is_link")
                } else {
                    (2, "is_code")
                };
                let bit = format!("(c.flags & {mask}) != 0");
                drive.push(bit.clone());
                if self.all_flagged(all_flagged)? {
                    conditions.push(bit);
                } else {
                    conditions.push(format!(
                        "({bit} AND (c.flags >= 0 OR (c.primary_kind IN ('text','html','rtf') AND {predicate}(c.preview_text))))"
                    ));
                }
            }
            Term::Pin(value) => {
                let cond = if *value {
                    drive.push("c.is_sticky = 1".to_owned());
                    "c.is_sticky = 1"
                } else {
                    "c.is_sticky = 0"
                };
                conditions.push(cond.to_owned());
            }
            Term::Keep(value) => {
                let cond = if *value {
                    drive.push("c.dont_auto_delete = 1".to_owned());
                    "c.dont_auto_delete = 1"
                } else {
                    "c.dont_auto_delete = 0"
                };
                conditions.push(cond.to_owned());
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn select(
        &self,
        query: &Query,
        scope: &Scope,
        columns: &str,
        page: Option<(usize, usize)>,
    ) -> Result<(String, Vec<Value>, SearchPlan)> {
        let mut conditions = Vec::new();
        let mut drive_conditions = Vec::new();
        let mut drive_values: Vec<Value> = Vec::new();
        let mut values: Vec<Value> = Vec::new();
        let mut phrases = Vec::new();
        let mut phrase_specs: Vec<(Option<&'static str>, &str)> = Vec::new();
        let mut like = false;
        let mut all_flagged: Option<bool> = None;
        Self::push_scope(
            scope,
            &mut conditions,
            &mut drive_conditions,
            Some(&mut drive_values),
            &mut values,
        );
        for term in &query.terms {
            if self.push_structured_term(
                term,
                &mut all_flagged,
                &mut conditions,
                &mut drive_conditions,
            )? {
                continue;
            }
            let (column, text) = match term {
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
                _ => continue,
            };
            if text.chars().nth(2).is_some() {
                if let Some(col) = column {
                    match col {
                        "quick_paste_key" => {
                            drive_conditions.push("c.quick_paste_key IS NOT NULL".to_owned());
                            conditions.push("c.quick_paste_key IS NOT NULL".to_owned());
                        }
                        "ocr_text" | "file_paths" | "note" => {
                            let nonempty = format!("c.{col} <> ''");
                            drive_conditions.push(nonempty.clone());
                            conditions.push(nonempty);
                        }
                        _ => {}
                    }
                }
                let phrase = format!("\"{}\"", text.replace('"', "\"\""));
                phrases.push(match column {
                    Some(col) => format!("{col} : {phrase}"),
                    None => phrase,
                });
                phrase_specs.push((column, text.as_str()));
            } else {
                like = true;
                let op = bind_like(&mut values, text);
                let fields = column.as_ref().map_or(COLUMNS, std::slice::from_ref);
                if let Some(col) = column {
                    match col {
                        "quick_paste_key" => {
                            drive_conditions.push("c.quick_paste_key IS NOT NULL".to_owned());
                        }
                        "ocr_text" | "file_paths" | "note"
                            if !text.is_empty() && !text.starts_with('\0') =>
                        {
                            drive_conditions.push(format!("c.{col} <> ''"));
                        }
                        _ => {}
                    }
                }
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
        let mut bounded_ids = false;
        if like
            && !dense
            && let Some(ids) = self.short_candidates(query)?
        {
            bounded_ids = true;
            if ids.is_empty() {
                conditions.push("0".into());
            } else {
                let marks = bind_in(&mut values, &ids);
                conditions.push(format!("c.id IN ({marks})"));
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
            let all_exact_ci = phrase_specs.iter().all(|(_, text)| trigram_exact_ci(text));
            let build_fts_checks = |values: &mut Vec<Value>| -> Vec<String> {
                phrase_specs
                    .iter()
                    .map(|&(col, text)| {
                        let p = bind_val(values, text.to_owned());
                        match col {
                            Some(col) => format!("fts_has(c.{col}, {p})"),
                            None => format!(
                                "fts_has_any({p}, c.search_body, c.ocr_text, c.file_paths, c.note, c.quick_paste_key, c.source_app)"
                            ),
                        }
                    })
                    .collect()
            };
            // When partial-index or short-candidate filters already narrow the table
            // to <= 255 rows, evaluate trigram-exact phrases directly without touching FTS5.
            // Probe only indexed `drive_conditions` so an unindexed LIKE predicate never
            // triggers a full partial-index table scan just to test selectivity.
            let tiny_selective = all_exact_ci
                && (bounded_ids
                    || (!drive_conditions.is_empty()
                        && !self
                            .db
                            .prepare_cached(&format!(
                                "SELECT 1 FROM clips c WHERE {} LIMIT 1 OFFSET 255",
                                drive_conditions.join(" AND ")
                            ))?
                            .exists(params_from_iter(&drive_values))?));
            if tiny_selective {
                conditions.extend(build_fts_checks(&mut values));
            } else {
                let n = values.len() + 1;
                values.push(phrases.join(" AND ").into());
                let needed = page.map(|(offset, limit)| offset.saturating_add(limit));
                // `streaming_fts_ids` already tried the 2048-row prefix walk for all
                // `all_exact_ci` shallow pages; only non-exact Unicode case-fold queries
                // need the SQL fallback prefix CTE here.
                if let Some(end @ 1..=512) = needed
                    && !all_exact_ci
                    && scope.group.is_none()
                    && scope.alias.is_none()
                    && !query.terms.iter().any(|t| matches!(t, Term::Group(_)))
                    && self.frequent(&conditions, &values, n)?
                {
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
                    let required = values.len() + 1;
                    values.push((end as i64).into());
                    prefix.push_str(&format!(
                        "recent AS MATERIALIZED (
                           SELECT id FROM (
                              SELECT id,is_sticky,sticky_order,last_used_at_ms
                              FROM clips c ORDER BY {RANK} LIMIT 2048
                           ) c WHERE id IN (SELECT rowid FROM clips_fts WHERE clips_fts MATCH ?{n})
                           {check} ORDER BY {RANK} LIMIT ?{required}
                         ) "
                    ));
                    conditions = vec![format!(
                        "c.id IN (SELECT id FROM recent UNION ALL
                         SELECT clips_fts.rowid FROM (SELECT 1 WHERE (SELECT count(*) FROM recent) < ?{required})
                         CROSS JOIN clips_fts WHERE clips_fts MATCH ?{n})"
                    )];
                } else if page.is_some() {
                    conditions.push(format!(
                        "c.id IN (SELECT rowid FROM clips_fts WHERE clips_fts MATCH ?{n})"
                    ));
                } else {
                    // Counts don't require ranking or the clips table for pure FTS.
                    source = if conditions.is_empty() {
                        "clips_fts"
                    } else {
                        "clips c JOIN clips_fts ON clips_fts.rowid=c.id"
                    };
                    conditions.push(format!("clips_fts MATCH ?{n}"));
                }
            }
        }
        let mut sql = format!("{prefix}SELECT {columns} FROM {source}");
        if !conditions.is_empty() {
            sql.push_str(" WHERE ");
            sql.push_str(&conditions.join(" AND "));
        }
        if let Some((offset, limit)) = page {
            let [lim, off] = page_params(offset, limit);
            let p_lim = bind_val(&mut values, lim);
            let p_off = bind_val(&mut values, off);
            sql.push_str(" ORDER BY ");
            sql.push_str(RANK);
            sql.push_str(&format!(" LIMIT {p_lim} OFFSET {p_off}"));
        }
        Ok((sql, values, plan))
    }

    /// Stream-intersect unqualified 1–2 char non-ASCII literal(s) against the covering
    /// partial alias index (`idx_clips_quick_key` or `idx_clips_alias`) without touching
    /// the `clips` table. Shared by both count and ranked-page fast paths.
    fn covering_cjk_scan(
        &self,
        query: &Query,
        scope: &Scope,
        ordered: bool,
        limit: usize,
        mut on_hit: impl FnMut(i64) -> bool,
    ) -> Result<bool> {
        if scope.group.is_some() || scope.alias.is_some() {
            return Ok(false);
        }
        let mut cjk_terms = Vec::new();
        let mut alias_terms = Vec::new();
        for term in &query.terms {
            match term {
                Term::Text(s)
                    if s.chars().nth(2).is_none() && !s.is_ascii() && !s.contains('\0') =>
                {
                    if !cjk_terms.contains(&term) {
                        cjk_terms.push(term);
                    }
                }
                Term::Alias(s) if s.chars().nth(2).is_none() && !s.contains('\0') => {
                    if !alias_terms.contains(&s.as_str()) {
                        alias_terms.push(s.as_str());
                    }
                }
                _ => return Ok(false),
            }
            if cjk_terms.len() + alias_terms.len() > 16 {
                return Ok(false);
            }
        }
        if cjk_terms.is_empty() || alias_terms.is_empty() {
            return Ok(false);
        }
        let mut postings = Vec::with_capacity(cjk_terms.len());
        // Bound all decoded postings for this optimization to 4 MiB. The
        // ordinary SQL path still verifies every clause when the budget runs out.
        let mut remaining = 4 * 1024 * 1024 / size_of::<u32>();
        for t in cjk_terms {
            let Some(ids) = self.short_exact_ids(t, remaining)? else {
                return Ok(false);
            };
            if ids.is_empty() {
                return Ok(true);
            }
            remaining -= ids.len();
            postings.push(ids);
        }
        postings.sort_unstable_by_key(Vec::len);
        let mut values: Vec<Value> = Vec::new();
        let mut conds = vec!["c.quick_paste_key IS NOT NULL".to_owned()];
        for s in alias_terms {
            let op = bind_like(&mut values, s);
            conds.push(format!("c.quick_paste_key {op}"));
        }
        let order = if ordered {
            format!(" ORDER BY {RANK}")
        } else {
            String::new()
        };
        let sql = format!(
            "SELECT c.id FROM clips c WHERE {}{order}",
            conds.join(" AND ")
        );
        let mut stmt = self.db.prepare_cached(&sql)?;
        let mut rows = stmt.query(params_from_iter(values))?;
        let mut hits = 0usize;
        while let Some(row) = rows.next()? {
            let raw_id: i64 = row.get(0)?;
            let Ok(id) = u32::try_from(raw_id) else {
                return Ok(false);
            };
            if postings.iter().all(|list| list.binary_search(&id).is_ok()) {
                hits += 1;
                if !on_hit(raw_id) || hits >= limit {
                    break;
                }
            }
        }
        Ok(true)
    }

    fn covering_cjk_count(
        &self,
        query: &Query,
        scope: &Scope,
        limit: usize,
    ) -> Result<Option<usize>> {
        let mut count = 0usize;
        Ok(self
            .covering_cjk_scan(query, scope, false, limit, |_| {
                count += 1;
                true
            })?
            .then_some(count))
    }

    fn covering_cjk_ids(
        &self,
        query: &Query,
        scope: &Scope,
        end: usize,
    ) -> Result<Option<(SearchPlan, Vec<i64>)>> {
        if end == 0 {
            return Ok(None);
        }
        let mut matched = Vec::with_capacity(end.min(256));
        Ok(self
            .covering_cjk_scan(query, scope, true, end, |id| {
                matched.push(id);
                true
            })?
            .then_some((SearchPlan::Like, matched)))
    }

    /// True streaming prefix scan for common FTS5 queries on shallow pages: walks the
    /// driving index one row at a time in Rust and stops as soon as `offset + limit`
    /// hits are found, completely avoiding SQLite's 2048-row subquery materialization
    /// and 25,000-row FTS5 posting-list materialization.
    fn streaming_fts_ids(
        &self,
        query: &Query,
        scope: &Scope,
        end: usize,
    ) -> Result<Option<(SearchPlan, Vec<i64>)>> {
        if !(1..=512).contains(&end) {
            return Ok(None);
        }
        let mut conditions = Vec::new();
        let mut drive = Vec::new();
        let mut values: Vec<Value> = Vec::new();
        let mut phrases = Vec::new();
        let mut phrase_specs: Vec<(Option<usize>, &str)> = Vec::new();
        let mut like = false;
        let mut all_flagged: Option<bool> = None;
        Self::push_scope(scope, &mut conditions, &mut drive, None, &mut values);
        for term in &query.terms {
            if self.push_structured_term(term, &mut all_flagged, &mut conditions, &mut drive)? {
                continue;
            }
            let (col_idx, col_name, text) = match term {
                Term::Group(_) => return Ok(None),
                Term::App(text) => (Some(6), Some("source_app"), text),
                Term::Note(text) => (Some(4), Some("note"), text),
                Term::Alias(text) => (Some(5), Some("quick_paste_key"), text),
                Term::Ocr(text) => (Some(2), Some("ocr_text"), text),
                Term::File(text) => (Some(3), Some("file_paths"), text),
                Term::Text(text) => (None, None, text),
                _ => continue,
            };
            let is_phrase = text.chars().nth(2).is_some();
            if is_phrase && !trigram_exact_ci(text) || !is_phrase && text.contains('\0') {
                return Ok(None);
            }
            if let Some(col) = col_name {
                match col {
                    "quick_paste_key" => {
                        conditions.push("c.quick_paste_key IS NOT NULL".to_owned());
                        drive.push("c.quick_paste_key IS NOT NULL".to_owned());
                    }
                    "ocr_text" | "file_paths" | "note" if is_phrase || !text.is_empty() => {
                        let cond = format!("c.{col} <> ''");
                        conditions.push(cond.clone());
                        drive.push(cond);
                    }
                    _ => {}
                }
            }
            if is_phrase {
                let phrase = format!("\"{}\"", text.replace('"', "\"\""));
                phrases.push(match col_name {
                    Some(col) => format!("{col} : {phrase}"),
                    None => phrase,
                });
            } else {
                like = true;
            }
            phrase_specs.push((col_idx, text.as_str()));
        }
        let has_drive = !drive.is_empty();
        if phrases.is_empty() {
            return Ok(None);
        }
        // Check the short CJK index before streaming: sparse or empty CJK terms
        // resolve in <1ms without walking the driving index.
        if like && let Some(ids) = self.short_candidates(query)? {
            if ids.is_empty() {
                return Ok(Some((SearchPlan::Mixed, Vec::new())));
            }
            return Ok(None);
        }
        // If the whole posting list fits in one shallow page, sort those IDs
        // directly. Walking 2,048 unrelated clips first can dominate rare searches.
        let fts_query = phrases.join(" AND ");
        if !self
            .db
            .prepare_cached("SELECT 1 FROM clips_fts WHERE clips_fts MATCH ?1 LIMIT 1 OFFSET 512")?
            .exists([fts_query.as_str()])?
        {
            return Ok(None);
        }
        // If there's no selective partial index and there are non-FTS filters, sample FTS
        // once to ensure the combined query isn't sparse (avoiding a wasted 2048-row walk).
        if !has_drive && !conditions.is_empty() {
            let fts_param = values.len() + 1;
            let mut probe_vals = values.clone();
            probe_vals.push(fts_query.into());
            if !self.frequent(&conditions, &probe_vals, fts_param)? {
                return Ok(None);
            }
        }
        let where_clause = if conditions.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", conditions.join(" AND "))
        };
        let sql = format!(
            "SELECT c.id, c.search_body, c.ocr_text, c.file_paths, c.note, c.quick_paste_key, c.source_app
             FROM clips c {where_clause} ORDER BY {RANK} LIMIT 2048"
        );
        let mut stmt = self.db.prepare_cached(&sql)?;
        let mut rows = stmt.query(params_from_iter(values))?;
        let mut scanned = 0usize;
        let mut matched = Vec::with_capacity(end.min(256));
        while let Some(row) = rows.next()? {
            scanned += 1;
            let hit = phrase_specs.iter().all(|&(col, needle)| match col {
                Some(idx) => row
                    .get_ref(idx)
                    .ok()
                    .and_then(|v| v.as_str().ok())
                    .is_some_and(|s| contains_search_term(s, needle)),
                None => (1..=6).any(|idx| {
                    row.get_ref(idx)
                        .ok()
                        .and_then(|v| v.as_str().ok())
                        .is_some_and(|s| contains_search_term(s, needle))
                }),
            });
            if hit {
                matched.push(row.get(0)?);
                if matched.len() == end {
                    break;
                }
            }
        }
        // Exhausting all matching rows (< 2048) OR filling `end` rows proves no later row
        // can outrank our results. Only hitting the 2048 cap short of `end` falls back.
        if matched.len() == end || scanned < 2048 {
            let plan = if like {
                SearchPlan::Mixed
            } else {
                SearchPlan::Fts5
            };
            Ok(Some((plan, matched)))
        } else {
            Ok(None)
        }
    }

    pub fn count_in(&self, query: &Query, scope: &Scope) -> Result<usize> {
        crate::in_read_tx(&self.db, || {
            if scope.group.is_none()
                && scope.alias.is_none()
                && let Some(total) = self.short_count(query)?
            {
                return Ok(total);
            }
            if let Some(total) = self.covering_cjk_count(query, scope, usize::MAX)? {
                return Ok(total);
            }
            let (sql, values, _) = self.select(query, scope, "count(*)", None)?;
            self.read_count(&sql, values)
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
            let cap = offset.saturating_add(limit);
            if let Some(total) = self.short_count_to(query, cap)? {
                return Ok((SearchPlan::Like, total.saturating_sub(offset).min(limit)));
            }
            if let Some(total) = self.covering_cjk_count(query, &Scope::default(), cap)? {
                return Ok((SearchPlan::Like, total.saturating_sub(offset).min(limit)));
            }
            // SQLite can count an entire index without stepping through every row.
            if query.terms.is_empty() && offset.saturating_add(limit) >= 4096 {
                let total = self.count_in(query, &Scope::default())?;
                return Ok((SearchPlan::Filter, total.saturating_sub(offset).min(limit)));
            }
            let (sql, mut values, plan) = self.select(query, &Scope::default(), "1", None)?;
            let [lim, off] = page_params(offset, limit);
            let p_lim = bind_val(&mut values, lim);
            let p_off = bind_val(&mut values, off);
            let sql = format!("SELECT count(*) FROM ({sql} LIMIT {p_lim} OFFSET {p_off})");
            Ok((plan, self.read_count(&sql, values)?))
        })
    }

    fn read_count(&self, sql: &str, values: Vec<Value>) -> Result<usize> {
        let mut stmt = self.db.prepare_cached(sql)?;
        Ok(stmt.query_row(params_from_iter(values), |row| row.get::<_, i64>(0))? as usize)
    }

    fn fetch_by_ids<T>(
        &self,
        ids: &[i64],
        columns: &str,
        mut map: impl FnMut(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
    ) -> Result<Vec<T>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let mut out = Vec::with_capacity(ids.len());
        for chunk in ids.chunks(256) {
            let (bucket, placeholders) = crate::in_placeholders(chunk.len());
            let sql = format!(
                "SELECT {columns} FROM clips c WHERE c.id IN ({placeholders}) ORDER BY {RANK}"
            );
            let mut stmt = self.db.prepare_cached(&sql)?;
            let padded = chunk
                .iter()
                .copied()
                .chain(std::iter::repeat_n(chunk[0], bucket - chunk.len()));
            let rows = stmt.query_map(params_from_iter(padded), &mut map)?;
            for row in rows {
                out.push(row?);
            }
        }
        Ok(out)
    }

    fn ranked<T>(
        &self,
        query: &Query,
        scope: &Scope,
        page: (usize, usize),
        columns: &str,
        map: impl FnMut(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
    ) -> Result<(SearchPlan, Vec<T>)> {
        let (offset, limit) = page;
        if limit == 0 {
            let (_, _, plan) = self.select(query, scope, "1", Some((0, 0)))?;
            return Ok((plan, Vec::new()));
        }
        let end = offset.saturating_add(limit);
        if let Some((plan, ids)) = self.covering_cjk_ids(query, scope, end)? {
            let slice = ids.get(offset..).unwrap_or(&[]);
            return Ok((plan, self.fetch_by_ids(slice, columns, map)?));
        }
        if let Some((plan, ids)) = self.streaming_fts_ids(query, scope, end)? {
            let slice = ids.get(offset..).unwrap_or(&[]);
            return Ok((plan, self.fetch_by_ids(slice, columns, map)?));
        }
        let (sql, values, plan) = self.select(query, scope, columns, Some(page))?;
        let mut stmt = self.db.prepare_cached(&sql)?;
        let rows = stmt.query_map(params_from_iter(values), map)?;
        Ok((plan, rows.collect::<rusqlite::Result<_>>()?))
    }

    pub fn ids_in(
        &self,
        query: &Query,
        scope: &Scope,
        offset: usize,
        limit: usize,
    ) -> Result<Vec<i64>> {
        crate::in_read_tx(&self.db, || {
            self.ranked(query, scope, (offset, limit), "c.id", |row| row.get(0))
                .map(|(_, ids)| ids)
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
            self.attach_replay_keys(self.history_rows_in(query, scope, offset, limit)?)
        })
    }

    fn attach_replay_keys(&self, mut rows: Vec<HistoryRow>) -> Result<Vec<HistoryRow>> {
        let ids: Vec<_> = rows.iter().map(|row| row.id).collect();
        for (row, key) in rows.iter_mut().zip(self.keys(&ids)?) {
            row.replay = key;
        }
        Ok(rows)
    }

    fn history_rows_in(
        &self,
        query: &Query,
        scope: &Scope,
        offset: usize,
        limit: usize,
    ) -> Result<Vec<HistoryRow>> {
        self.ranked(
            query,
            scope,
            (offset, limit),
            "c.id, c.primary_kind, substr(c.preview_text,1,160), c.source_app, c.is_sticky,
             c.last_used_at_ms, c.image_width, c.image_height, c.file_paths,
             c.group_id, c.quick_paste_key, c.custom_hotkey, c.dont_auto_delete",
            |row| {
                let kind = kind(&row.get::<_, String>(1)?);
                let text: String = row.get(2)?;
                let preview = match (kind, text.trim()) {
                    (FormatKind::Image, "") => row
                        .get::<_, Option<u32>>(6)?
                        .zip(row.get(7)?)
                        .map_or(ClipLabel::Kind(kind), |(w, h)| ClipLabel::Image(w, h)),
                    (FormatKind::Files, _) => {
                        let paths = row.get::<_, String>(8)?;
                        let mut lines = paths.lines();
                        match lines.next() {
                            Some(path) => {
                                let first = path.rsplit(['/', '\\']).next().unwrap_or(path);
                                ClipLabel::Files {
                                    first: first.chars().take(160).collect(),
                                    count: 1 + lines.count(),
                                }
                            }
                            None if text.is_empty() => ClipLabel::Kind(kind),
                            None => ClipLabel::Text(text),
                        }
                    }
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
            },
        )
        .map(|(_, rows)| rows)
    }

    pub fn search(&self, query: &Query, limit: usize) -> Result<SearchResult> {
        self.search_page(query, 0, limit)
    }

    pub fn search_page(&self, query: &Query, offset: usize, limit: usize) -> Result<SearchResult> {
        crate::in_read_tx(&self.db, || {
            let (plan, hits) = self.ranked(
                query,
                &Scope::default(),
                (offset, limit),
                "c.id, c.preview_text",
                |row| {
                    Ok(SearchHit {
                        id: row.get(0)?,
                        preview_text: row.get(1)?,
                    })
                },
            )?;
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
    fn shallow_search_skips_the_rank_walk_when_the_whole_posting_list_fits() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = crate::Store::open(dir.path())?;
        store.db.execute_batch(
            "WITH RECURSIVE n(x) AS (VALUES(1) UNION ALL SELECT x+1 FROM n WHERE x<513)
             INSERT INTO clips(content_hash,primary_kind,created_at_ms,last_used_at_ms,preview_text)
             SELECT 'hash','text',0,x,CASE x WHEN 1 THEN 'common' ELSE 'common sample' END FROM n",
        )?;
        let reader = store.reader()?;
        let scope = Scope::default();
        for (term, streams) in [("sample", false), ("common", true)] {
            let q = Query::parse(term).unwrap();
            assert_eq!(reader.streaming_fts_ids(&q, &scope, 20)?.is_some(), streams);
            assert_eq!(reader.ids_in(&q, &scope, 18, 3)?, [495, 494, 493]);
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
    fn fast_phrases_preserve_fts_folding_and_short_like_boundaries() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = crate::Store::open(dir.path())?;
        store.db.execute_batch(
            "WITH RECURSIVE n(x) AS (VALUES(1) UNION ALL SELECT x+1 FROM n WHERE x<256)
             INSERT INTO clips(content_hash,primary_kind,created_at_ms,last_used_at_ms,preview_text)
             SELECT 'hash','text',0,x,'key see common a' || char(65534) || 'b' FROM n;
             INSERT INTO clips(content_hash,primary_kind,created_at_ms,last_used_at_ms,preview_text,is_sticky,note)
             VALUES ('hash','text',0,257,'Key ſee co' || char(0) || 'mmon a' || char(65535) || 'b',1,'before' || char(0) || 'xy')",
        )?;
        let reader = store.reader()?;
        let scope = Scope::default();
        for word in [
            "key",
            "see",
            "common",
            "a\u{fffd}b",
            "a\u{fffe}b",
            "a\u{ffff}b",
        ] {
            let query = Query::parse(word).unwrap();
            assert_eq!(reader.count_in(&query, &scope)?, 257);
            assert_eq!(reader.ids_in(&query, &scope, 0, 2)?, [257, 256], "{word}");
            let pinned = Query::parse(&format!("pin:true {word}")).unwrap();
            assert_eq!(reader.count_in(&pinned, &scope)?, 1, "{word}");
            assert_eq!(reader.ids_in(&pinned, &scope, 0, 1)?, [257]);
        }
        let mixed = Query::parse("common note:xy").unwrap();
        assert_eq!(reader.count_in(&mixed, &scope)?, 0);
        assert!(reader.ids_in(&mixed, &scope, 0, 1)?.is_empty());
        Ok(())
    }

    #[test]
    fn covering_alias_scan_deduplicates_terms_and_respects_decode_budget() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut store = crate::Store::open(dir.path())?;
        let mut item = clip_core::model::ClipItem::text("中文样本");
        item.quick_paste_key = Some("bench".into());
        store.insert_batch(&[item])?;
        let reader = store.reader()?;
        let query = Query::parse(&format!("{} alias:be", "中 ".repeat(512))).unwrap();
        let scope = Scope::default();
        assert_eq!(reader.covering_cjk_count(&query, &scope, 20)?, Some(1));
        assert!(reader.short_exact_ids(&query.terms[0], 0)?.is_none());
        assert_eq!(reader.ids_in(&query, &scope, 0, 1)?, [1]);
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

    #[test]
    fn precomputed_flags_use_partial_indexes_and_invalidate_on_raw_sql_updates() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut store = crate::Store::open(dir.path())?;
        let mut items: Vec<_> = (0..500)
            .map(|i| clip_core::model::ClipItem::text(&format!("plain item {i}")))
            .collect();
        items[10] = clip_core::model::ClipItem::text("https://example.test/docs");
        items[20] = clip_core::model::ClipItem::text("fn main() { println!(\"hi\"); }");
        let ids = store.insert_batch(&items)?;
        let reader = store.reader()?;
        let scope = Scope::default();
        for (term, expected) in [("type:link", ids[10]), ("type:code", ids[20])] {
            let q = Query::parse(term).unwrap();
            assert_eq!(reader.ids_in(&q, &scope, 0, 10)?, [expected]);
            assert_eq!(reader.count_in(&q, &scope)?, 1);
            let (sql, values, _) = reader.select(&q, &scope, "c.id", Some((0, 10)))?;
            let mut stmt = reader.db.prepare(&sql)?;
            assert_eq!(
                stmt.query_map(params_from_iter(values), |_| Ok(()))?
                    .count(),
                1
            );
            assert!(stmt.get_status(rusqlite::StatementStatus::FullscanStep) < 10);
        }
        // Raw SQL updates to preview_text automatically reset flags to -1 so the
        // UDF fallback stays exact even for external SQLite mutations.
        store.db.execute(
            "UPDATE clips SET preview_text='https://mutated.example' WHERE id=?",
            [ids[0]],
        )?;
        let q = Query::parse("type:link").unwrap();
        assert_eq!(reader.count_in(&q, &scope)?, 2);
        assert!(reader.ids_in(&q, &scope, 0, 10)?.contains(&ids[0]));
        Ok(())
    }
}
