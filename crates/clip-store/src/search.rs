use std::fmt;

use clip_core::{
    model::FormatKind,
    query::{Query, Term},
};
use rusqlite::{params_from_iter, types::Value};

use crate::{Reader, Result, kind};

const COLUMNS: &[&str] = &[
    "preview_text",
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

#[derive(Clone, Debug)]
pub struct HistoryRow {
    pub id: i64,
    pub kind: FormatKind,
    pub preview: String,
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

fn like_pattern(text: &str) -> String {
    let literal = text
        .replace('!', "!!")
        .replace('%', "!%")
        .replace('_', "!_");
    format!("%{literal}%")
}

impl Reader {
    fn select(
        query: &Query,
        scope: &Scope,
        columns: &str,
        page: Option<(usize, usize)>,
    ) -> (String, Vec<Value>, SearchPlan) {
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
                Term::Pin(pin) => {
                    conditions.push("c.is_sticky = ?".to_owned());
                    values.push(i64::from(*pin).into());
                    continue;
                }
                Term::Group(group) => {
                    conditions.push(
                        "c.group_id IN (SELECT id FROM groups WHERE name LIKE ? ESCAPE '!')".into(),
                    );
                    values.push(like_pattern(group).into());
                    like = true;
                    continue;
                }
                Term::App(text) => (Some("source_app"), text),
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
                values.push(like_pattern(text).into());
                let n = values.len();
                let fields = column.as_slice();
                let columns = if fields.is_empty() { COLUMNS } else { fields };
                let predicate = columns
                    .iter()
                    .map(|col| format!("c.{col} LIKE ?{n} ESCAPE '!'"))
                    .collect::<Vec<_>>()
                    .join(" OR ");
                conditions.push(format!("({predicate})"));
            }
        }

        let plan = match (!phrases.is_empty(), like) {
            (true, true) => SearchPlan::Mixed,
            (true, false) => SearchPlan::Fts5,
            (false, true) => SearchPlan::Like,
            (false, false) => SearchPlan::Filter,
        };
        if !phrases.is_empty() {
            conditions.push("c.id IN (SELECT rowid FROM clips_fts WHERE clips_fts MATCH ?)".into());
            values.push(phrases.join(" AND ").into());
        }
        let mut sql = format!("SELECT {columns} FROM clips c");
        if !conditions.is_empty() {
            sql.push_str(" WHERE ");
            sql.push_str(&conditions.join(" AND "));
        }
        if let Some((offset, limit)) = page {
            sql.push_str(" ORDER BY c.is_sticky DESC, c.sticky_order DESC, c.last_used_at_ms DESC, c.id DESC LIMIT ? OFFSET ?");
            values.extend(
                [limit, offset].map(|n| Value::Integer(i64::try_from(n).unwrap_or(i64::MAX))),
            );
        }
        (sql, values, plan)
    }

    pub fn count(&self, query: &Query) -> Result<usize> {
        self.count_in(query, &Scope::default())
    }

    pub fn count_in(&self, query: &Query, scope: &Scope) -> Result<usize> {
        let (sql, values, _) = Self::select(query, scope, "count(*)", None);
        Ok(self
            .db
            .prepare_cached(&sql)?
            .query_row(params_from_iter(values), |row| row.get::<_, i64>(0))? as usize)
    }

    pub fn history(&self, query: &Query, offset: usize, limit: usize) -> Result<Vec<HistoryRow>> {
        self.history_in(query, &Scope::default(), offset, limit)
    }

    pub fn ids_in(
        &self,
        query: &Query,
        scope: &Scope,
        offset: usize,
        limit: usize,
    ) -> Result<Vec<i64>> {
        let (sql, values, _) = Self::select(query, scope, "c.id", Some((offset, limit)));
        Ok(self
            .db
            .prepare_cached(&sql)?
            .query_map(params_from_iter(values), |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn history_in(
        &self,
        query: &Query,
        scope: &Scope,
        offset: usize,
        limit: usize,
    ) -> Result<Vec<HistoryRow>> {
        let (sql, values, _) = Self::select(
            query,
            scope,
            "c.id, c.primary_kind, substr(c.preview_text,1,160), c.source_app, c.is_sticky,
             c.last_used_at_ms, c.image_width, c.image_height, substr(c.file_paths,1,160),
             c.group_id, c.quick_paste_key, c.custom_hotkey, c.dont_auto_delete",
            Some((offset, limit)),
        );
        let rows = self
            .db
            .prepare_cached(&sql)?
            .query_map(params_from_iter(values), |row| {
                let kind = kind(&row.get::<_, String>(1)?);
                let text: String = row.get(2)?;
                let preview = match (kind, text.trim()) {
                    (FormatKind::Image, "") => {
                        match (row.get::<_, Option<u32>>(6)?, row.get::<_, Option<u32>>(7)?) {
                            (Some(w), Some(h)) => format!("图片 · {w} × {h}"),
                            _ => "图片".into(),
                        }
                    }
                    (FormatKind::Files, "") => row
                        .get::<_, String>(8)?
                        .lines()
                        .next()
                        .unwrap_or("文件")
                        .to_owned(),
                    (_, "") => kind.as_str().to_owned(),
                    (_, text) => text.split_whitespace().collect::<Vec<_>>().join(" "),
                };
                Ok(HistoryRow {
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
        let (sql, values, plan) = Self::select(
            query,
            &Scope::default(),
            "c.id, c.preview_text",
            Some((0, limit)),
        );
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
    }
}
