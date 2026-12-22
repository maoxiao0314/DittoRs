use std::fmt;

use clip_core::query::{Query, Term};
use rusqlite::{params_from_iter, types::Value};

use crate::{Reader, Result};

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
    pub fn search(&self, query: &Query, limit: usize) -> Result<SearchResult> {
        let mut conditions = Vec::new();
        let mut values: Vec<Value> = Vec::new();
        let mut phrases = Vec::new();
        let mut like = false;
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
        let mut sql = String::from("SELECT c.id, c.preview_text FROM clips c");
        if !conditions.is_empty() {
            sql.push_str(" WHERE ");
            sql.push_str(&conditions.join(" AND "));
        }
        sql.push_str(" ORDER BY c.is_sticky DESC, c.sticky_order DESC, c.last_used_at_ms DESC, c.id DESC LIMIT ?");
        values.push(i64::try_from(limit).unwrap_or(i64::MAX).into());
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
