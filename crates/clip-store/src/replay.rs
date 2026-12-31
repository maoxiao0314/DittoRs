//! Bind the visible selection to ordered clipboard representations. A short SQL
//! snapshot freezes descriptors. Only the shared CAS lease survives decompression.
use super::*;
use clip_core::query::Query;
use rusqlite::params_from_iter;
use std::collections::HashMap;

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq, Hash)]
pub struct ReplayKey {
    pub id: i64,
    generation: u64,
    digest: [u8; 32],
}

impl PartialEq<i64> for ReplayKey {
    fn eq(&self, other: &i64) -> bool {
        self.id == *other
    }
}

impl ReplayKey {
    /// Compare a selection across processes without trusting a foreign
    /// connection generation or accepting a replacement with the same row id.
    pub fn content_digest(self) -> [u8; 32] {
        self.digest
    }

    pub fn with_id(self, id: i64) -> Self {
        Self { id, ..self }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ReplayMode {
    Original,
    Plain,
    Merge,
}

fn metadata(db: &Connection, id: i64) -> Result<ClipItem> {
    Ok(db
        .prepare_cached(
            "SELECT group_id, primary_kind, preview_text, ocr_text, file_paths, note,
                    quick_paste_key, source_app, source_title, image_width, image_height,
                    is_sticky, sticky_order, dont_auto_delete, custom_hotkey, paste_count,
                    created_at_ms, last_used_at_ms FROM clips WHERE id = ?",
        )?
        .query_row([id], |row| {
            Ok(ClipItem {
                group_id: row.get(0)?,
                primary_kind: kind(&row.get::<_, String>(1)?),
                preview_text: row.get(2)?,
                ocr_text: row.get(3)?,
                file_paths: row
                    .get::<_, String>(4)?
                    .lines()
                    .map(str::to_owned)
                    .collect(),
                note: row.get(5)?,
                quick_paste_key: row.get(6)?,
                source_app: row.get(7)?,
                anonymous_selection: false,
                source_title: row.get(8)?,
                image_width: row.get(9)?,
                image_height: row.get(10)?,
                is_sticky: row.get(11)?,
                sticky_order: row.get(12)?,
                dont_auto_delete: row.get(13)?,
                custom_hotkey: row.get(14)?,
                paste_count: row.get(15)?,
                created_at_ms: row.get(16)?,
                last_used_at_ms: row.get(17)?,
                formats: Vec::new(),
            })
        })?)
}

pub(crate) fn keys(db: &Connection, generation: u64, ids: &[i64]) -> Result<Vec<ReplayKey>> {
    let mut result = Vec::with_capacity(ids.len());
    for chunk in ids.chunks(256) {
        let (bucket, placeholders) = crate::in_placeholders(chunk.len());
        let sql = if bucket == 1 {
            "SELECT c.id,c.primary_kind,c.content_hash,c.total_bytes,
                    f.format_name,f.win_format_id,f.priority,f.raw_size,f.blob_hash
             FROM clips c LEFT JOIN clip_formats f ON f.clip_id=c.id
             WHERE c.id=? ORDER BY c.id,f.priority DESC,f.id"
                .to_owned()
        } else {
            format!(
                "SELECT c.id,c.primary_kind,c.content_hash,c.total_bytes,
                        f.format_name,f.win_format_id,f.priority,f.raw_size,f.blob_hash
                 FROM clips c LEFT JOIN clip_formats f ON f.clip_id=c.id
                 WHERE c.id IN ({placeholders}) ORDER BY c.id,f.priority DESC,f.id"
            )
        };
        let mut stmt = db.prepare_cached(&sql)?;
        let padded = chunk
            .iter()
            .copied()
            .chain(std::iter::repeat_n(chunk[0], bucket - chunk.len()));
        let mut rows = stmt.query(params_from_iter(padded))?;
        let mut map = HashMap::with_capacity(chunk.len());
        let mut current = None;
        let mut hash = blake3::Hasher::new();
        while let Some(row) = rows.next()? {
            let id: i64 = row.get(0)?;
            if current != Some(id) {
                if let Some(prev) = current {
                    map.insert(prev, *hash.finalize().as_bytes());
                    hash.reset();
                }
                current = Some(id);
            }
            for index in 0..9 {
                match row.get_ref(index)? {
                    ValueRef::Null => {
                        hash.update(&[0]);
                    }
                    ValueRef::Integer(i) => {
                        hash.update(&[1]).update(&i.to_le_bytes());
                    }
                    value @ (ValueRef::Text(bytes) | ValueRef::Blob(bytes)) => {
                        let tag = if matches!(value, ValueRef::Text(_)) {
                            2
                        } else {
                            3
                        };
                        hash.update(&[tag])
                            .update(&(bytes.len() as u64).to_le_bytes())
                            .update(bytes);
                    }
                    ValueRef::Real(_) => return Err(StoreError::InvalidBlob),
                }
            }
        }
        if let Some(id) = current {
            map.insert(id, *hash.finalize().as_bytes());
        }
        for &id in chunk {
            result.push(ReplayKey {
                id,
                generation,
                digest: *map.get(&id).ok_or(StoreError::HistoryChanged)?,
            });
        }
    }
    Ok(result)
}

impl Reader {
    pub fn replay_in(
        &self,
        query: &Query,
        scope: &Scope,
        offset: usize,
        limit: usize,
    ) -> Result<Vec<ReplayKey>> {
        crate::in_read_tx(&self.db, || {
            self.keys(&self.ids_in(query, scope, offset, limit)?)
        })
    }

    pub fn key(&self, id: i64) -> Result<ReplayKey> {
        Ok(self.keys(&[id])?[0])
    }

    pub(crate) fn keys(&self, ids: &[i64]) -> Result<Vec<ReplayKey>> {
        keys(&self.db, self.generation, ids)
    }

    pub fn replay<'a>(
        &'a self,
        keys: &[ReplayKey],
        mode: ReplayMode,
    ) -> Result<impl DoubleEndedIterator<Item = Result<ClipItem>> + ExactSizeIterator + use<'a>>
    {
        let mut budget = Budget::default();
        budget.describe(
            keys.len()
                .checked_mul(
                    size_of::<(ClipItem, Vec<Part>)>() + size_of::<ReplayKey>() + size_of::<i64>(),
                )
                .ok_or(StoreError::Edit(i18n::paste_limit()))?,
        )?;
        let lease = blob::snapshot(&self.blobs)?;
        let tx = self.db.unchecked_transaction()?;
        if keys.is_empty() || self.keys(&keys.iter().map(|key| key.id).collect::<Vec<_>>())? != keys
        {
            return Err(StoreError::HistoryChanged);
        }
        let plans = keys
            .iter()
            .map(|key| plan(&tx, key.id, mode, Some(&mut budget)))
            .collect::<Result<Vec<_>>>()?;
        tx.commit()?;
        Ok(plans.into_iter().map(move |(mut item, parts)| {
            let _hold = &lease;
            item.formats = materialize(&self.blobs, parts)?;
            Ok(item)
        }))
    }
}

enum Part {
    Inline(ClipFormat),
    Blob(
        ClipFormat,
        String,
        i64,
        String,
        Option<crate::pack::Location>,
    ),
}

#[derive(Default)]
struct Budget {
    descriptors: usize,
    payload: usize,
}

impl Budget {
    fn describe(&mut self, bytes: usize) -> Result<()> {
        self.descriptors = self
            .descriptors
            .checked_add(bytes)
            .filter(|n| *n <= 64 << 20)
            .ok_or(StoreError::Edit(i18n::paste_limit()))?;
        Ok(())
    }

    fn charge(&mut self, size: usize, name: usize) -> Result<()> {
        let limit = || StoreError::Edit(i18n::paste_limit());
        self.describe(size_of::<Part>())?;
        self.describe(name)?;
        self.payload = self.payload.checked_add(size).ok_or_else(limit)?;
        if self.payload > clip_core::transform::MAX_PASTE_BYTES {
            return Err(limit());
        }
        Ok(())
    }
}

fn parts(
    db: &Connection,
    id: i64,
    preferred: &[&str],
    mut budget: Option<&mut Budget>,
) -> Result<Vec<Part>> {
    if let Some(format) = inline_format(db, id)? {
        if let Some(budget) = budget {
            budget.charge(format.data.len(), format.name.len())?;
        }
        return Ok(vec![Part::Inline(format)]);
    }
    // Single SQL fetch per clip; apply preferred-format selection in Rust so
    // malformed metadata on unselected formats is still ignored.
    const SQL: &str =
        "SELECT f.format_name,f.win_format_id,f.priority,f.blob_hash,f.raw_size,b.compression,
                b.pack_id,b.pack_offset,b.stored_size
         FROM clip_formats f LEFT JOIN blobs b ON b.hash=f.blob_hash
            AND f.raw_size=b.raw_size AND typeof(b.stored_size)='integer' AND b.stored_size>=0
         WHERE f.clip_id=?1
         ORDER BY f.priority DESC, f.id";
    let mut stmt = match db.prepare_cached(SQL) {
        Ok(stmt) => stmt,
        // Read-only history exchange may visit a profile that has never been upgraded.
        Err(_) if !index::current(db)? && !db.prepare(
            "SELECT 1 FROM pragma_table_info('blobs') WHERE name IN ('pack_id','pack_offset')"
        )?.exists([])? => db.prepare_cached(&SQL.replace("b.pack_id,b.pack_offset", "NULL,NULL"))?,
        Err(err) => return Err(err.into()),
    };
    struct RawPart {
        name: Option<String>,
        win_format_id: rusqlite::Result<Option<u32>>,
        priority: rusqlite::Result<i32>,
        hash: Option<String>,
        size: rusqlite::Result<i64>,
        codec: Option<String>,
        location: Result<Option<crate::pack::Location>>,
    }
    let mut rows = stmt.query([id])?;
    let mut raw_rows = Vec::new();
    while let Some(row) = rows.next()? {
        let str_col = |col| match row.get_ref(col) {
            Ok(ValueRef::Text(b)) => std::str::from_utf8(b).ok().map(str::to_owned),
            _ => None,
        };
        raw_rows.push(RawPart {
            name: str_col(0),
            win_format_id: row.get(1),
            priority: row.get(2),
            hash: str_col(3),
            size: row.get(4),
            codec: str_col(5),
            location: crate::pack::Location::from_row(row, 6),
        });
    }
    let to_part = |raw: RawPart, budget: &mut Option<&mut Budget>| -> Result<Part> {
        let name = raw.name.ok_or(StoreError::InvalidBlob)?;
        let hash = raw.hash.ok_or(StoreError::InvalidBlob)?;
        let codec = raw.codec.ok_or(StoreError::InvalidBlob)?;
        let size = raw.size?;
        if let Some(budget) = budget.as_deref_mut() {
            budget.describe(name.len() + hash.len() + codec.len())?;
            budget.charge(
                usize::try_from(size).map_err(|_| StoreError::InvalidBlob)?,
                0,
            )?;
        }
        let format = ClipFormat {
            name,
            win_format_id: raw.win_format_id?,
            priority: raw.priority?,
            data: Vec::new(),
        };
        Ok(Part::Blob(format, hash, size, codec, raw.location?))
    };
    if preferred.is_empty() {
        return raw_rows
            .into_iter()
            .map(|r| to_part(r, &mut budget))
            .collect();
    }
    for &wanted in preferred {
        if let Some(pos) = raw_rows.iter().position(|r| {
            r.name
                .as_deref()
                .is_some_and(|n| n.eq_ignore_ascii_case(wanted))
        }) {
            return Ok(vec![to_part(raw_rows.remove(pos), &mut budget)?]);
        }
    }
    Ok(Vec::new())
}

fn materialize(root: &Path, parts: Vec<Part>) -> Result<Vec<ClipFormat>> {
    parts
        .into_iter()
        .map(|part| match part {
            Part::Inline(format) => Ok(format),
            Part::Blob(mut format, hash, size, codec, location) => {
                format.data = blob::read(root, &hash, size, &codec, location)?;
                Ok(format)
            }
        })
        .collect()
}

fn plan(
    db: &Connection,
    id: i64,
    mode: ReplayMode,
    mut budget: Option<&mut Budget>,
) -> Result<(ClipItem, Vec<Part>)> {
    // A desktop replay needs no notes, OCR, source titles or parsed file list.
    // File drags and merges consume the original CF_HDROP bytes.
    let item = if let Some(budget) = &mut budget {
        let mut stmt = db.prepare_cached(
            "SELECT primary_kind,CASE WHEN ?2 THEN '' ELSE substr(preview_text,1,?3) END,
                    paste_count,created_at_ms,last_used_at_ms FROM clips WHERE id=?1",
        )?;
        let mut rows = stmt.query(params![id, mode == ReplayMode::Merge, PREVIEW_CHARS as i64])?;
        let row = rows.next()?.ok_or(StoreError::HistoryChanged)?;
        let ValueRef::Text(text) = row.get_ref(1)? else {
            return Err(StoreError::InvalidBlob);
        };
        budget.describe(text.len())?;
        ClipItem {
            primary_kind: kind(&row.get::<_, String>(0)?),
            preview_text: row.get(1)?,
            paste_count: row.get(2)?,
            created_at_ms: row.get(3)?,
            last_used_at_ms: row.get(4)?,
            ..Default::default()
        }
    } else if mode == ReplayMode::Merge {
        let primary_kind = db
            .prepare_cached("SELECT primary_kind FROM clips WHERE id=?")?
            .query_row([id], |r| Ok(kind(&r.get::<_, String>(0)?)))?;
        ClipItem {
            primary_kind,
            ..Default::default()
        }
    } else {
        metadata(db, id)?
    };
    let preferred: &[&str] = match (mode, item.primary_kind) {
        (ReplayMode::Original, _) => &[],
        (_, kind) if kind.is_text() => &clip_core::formats::PLAIN_TEXT,
        (ReplayMode::Merge, FormatKind::Files) => &["CF_HDROP"],
        (ReplayMode::Merge, _) => return Ok((item, Vec::new())),
        _ => &[],
    };
    let mut selected = parts(db, id, preferred, budget.as_deref_mut())?;
    if mode == ReplayMode::Plain && !preferred.is_empty() && selected.is_empty() {
        selected = parts(db, id, &[], budget)?;
    }
    Ok((item, selected))
}

pub(super) fn formats(
    db: &Connection,
    root: &Path,
    id: i64,
    preferred: &[&str],
) -> Result<Vec<ClipFormat>> {
    let _lease = blob::snapshot(root)?;
    materialize(root, parts(db, id, preferred, None)?)
}

pub(super) fn load_in(db: &Connection, root: &Path, id: i64, mode: ReplayMode) -> Result<ClipItem> {
    let (mut item, parts) = plan(db, id, mode, None)?;
    item.formats = materialize(root, parts)?;
    Ok(item)
}

impl Store {
    pub fn latest_key(&self) -> Result<Option<ReplayKey>> {
        let tx = self.db.unchecked_transaction()?;
        let key = self
            .latest_id()?
            .map(|id| keys(&tx, self.generation, &[id]).map(|v| v[0]))
            .transpose()?;
        tx.commit()?;
        Ok(key)
    }

    pub fn checked_labels(
        &self,
        selection: &[ReplayKey],
    ) -> Result<Vec<(ReplayKey, clip_core::model::ClipLabel)>> {
        let tx = self.db.unchecked_transaction()?;
        let ids = selection.iter().map(|k| k.id).collect::<Vec<_>>();
        if keys(&tx, self.generation, &ids)? != selection {
            return Err(StoreError::HistoryChanged);
        }
        let labels = self.queue_labels(&ids)?;
        tx.commit()?;
        Ok(selection
            .iter()
            .copied()
            .zip(labels.into_iter().map(|(_, label)| label))
            .collect())
    }

    pub(super) fn load_mode(&self, id: i64, mode: ReplayMode) -> Result<ClipItem> {
        let root = self.dir.join("blobs");
        let _lease = blob::snapshot(&root)?;
        let (mut item, parts) = crate::in_read_tx(&self.db, || plan(&self.db, id, mode, None))?;
        item.formats = materialize(&root, parts)?;
        Ok(item)
    }
}
