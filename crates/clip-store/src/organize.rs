use std::collections::{HashMap, HashSet};

use clip_core::model::ClipLabel;
use rusqlite::{
    Connection, OptionalExtension, TransactionBehavior, functions::FunctionFlags, params,
    params_from_iter,
};

use crate::{Result, Store, StoreError, i18n};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Group {
    pub id: i64,
    pub parent_id: Option<i64>,
    pub name: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sticky {
    Top,
    Up,
    Down,
    Off,
}

pub(super) fn name(value: &str) -> Result<&str> {
    let value = value.trim();
    if value.is_empty() || value.contains('\0') {
        return Err(StoreError::Edit(i18n::invalid_name()));
    }
    Ok(value)
}

pub(super) fn register_alias_fold(db: &Connection) -> Result<()> {
    // SQLite NOCASE only handles ASCII. Imported aliases may include Unicode and padding.
    db.create_scalar_function(
        "alias_fold",
        1,
        FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
        |ctx| {
            Ok(ctx
                .get::<Option<String>>(0)?
                .map(|s| s.trim().to_lowercase()))
        },
    )?;
    Ok(())
}

fn changed(rows: usize) -> Result<()> {
    if rows == 0 {
        return Err(StoreError::Edit(i18n::entry_missing()));
    }
    Ok(())
}

impl Store {
    pub fn queue_labels(&self, ids: &[i64]) -> Result<Vec<(i64, ClipLabel)>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let mut map = HashMap::with_capacity(ids.len());
        for chunk in ids.chunks(256) {
            let (bucket, placeholders) = crate::in_placeholders(chunk.len());
            let sql = format!(
                "SELECT id, substr(preview_text,1,120), substr(file_paths,1,120), primary_kind
                 FROM clips WHERE id IN ({placeholders})"
            );
            let mut stmt = self.db.prepare_cached(&sql)?;
            let padded = chunk
                .iter()
                .copied()
                .chain(std::iter::repeat_n(chunk[0], bucket - chunk.len()));
            let mut rows = stmt.query(params_from_iter(padded))?;
            while let Some(row) = rows.next()? {
                let id: i64 = row.get(0)?;
                let preview: String = row.get(1)?;
                let files: String = row.get(2)?;
                let label = if !preview.trim().is_empty() {
                    ClipLabel::Text(preview.replace(['\r', '\n'], " "))
                } else if !files.trim().is_empty() {
                    ClipLabel::Text(files.replace(['\r', '\n'], " "))
                } else {
                    ClipLabel::Kind(crate::kind(&row.get::<_, String>(3)?))
                };
                map.insert(id, label);
            }
        }
        ids.iter()
            .map(|&id| {
                let label = map
                    .get(&id)
                    .cloned()
                    .ok_or(StoreError::Database(rusqlite::Error::QueryReturnedNoRows))?;
                Ok((id, label))
            })
            .collect()
    }

    pub fn groups(&self) -> Result<Vec<Group>> {
        let mut groups = self.db.prepare_cached(
            "SELECT id,parent_id,name FROM groups ORDER BY sort_order DESC,name COLLATE NOCASE,id",
        )?;
        Ok(groups
            .query_map([], |row| {
                Ok(Group {
                    id: row.get(0)?,
                    parent_id: row.get(1)?,
                    name: row.get(2)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn rename_group(&self, id: i64, value: &str) -> Result<()> {
        changed(self.db.execute(
            "UPDATE groups SET name=? WHERE id=?",
            params![name(value)?, id],
        )?)
    }

    pub fn move_group(&mut self, id: i64, parent: Option<i64>) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some(parent) = parent {
            let cycle: bool = tx.query_row(
                "WITH RECURSIVE ancestors(id) AS (
                    SELECT ?1 UNION SELECT parent_id FROM groups JOIN ancestors a ON groups.id=a.id
                 ) SELECT EXISTS(SELECT 1 FROM ancestors WHERE id=?2)",
                [parent, id],
                |r| r.get(0),
            )?;
            if cycle {
                return Err(StoreError::Edit(i18n::group_cycle()));
            }
        }
        changed(tx.execute(
            "UPDATE groups SET parent_id=? WHERE id=?",
            params![parent, id],
        )?)?;
        tx.execute("INSERT OR IGNORE INTO moved_groups VALUES (?)", [id])?;
        Ok(tx.commit()?)
    }

    pub fn delete_group(&mut self, id: i64) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let parent: Option<i64> = tx
            .query_row("SELECT parent_id FROM groups WHERE id=?", [id], |r| {
                r.get(0)
            })
            .optional()?
            .ok_or(StoreError::Edit(i18n::entry_missing()))?;
        tx.execute(
            "INSERT OR IGNORE INTO moved_groups SELECT id FROM groups WHERE parent_id=?",
            [id],
        )?;
        tx.execute(
            "UPDATE groups SET parent_id=? WHERE parent_id=?",
            params![parent, id],
        )?;
        tx.execute(
            "UPDATE clips SET group_id=? WHERE group_id=?",
            params![parent, id],
        )?;
        tx.execute("DELETE FROM groups WHERE id=?", [id])?;
        Ok(tx.commit()?)
    }

    pub fn move_clips(&mut self, ids: &[i64], group: Option<i64>) -> Result<()> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut update = tx.prepare_cached("UPDATE clips SET group_id=? WHERE id=?")?;
        for id in ids {
            changed(update.execute(params![group, id])?)?;
        }
        drop(update);
        Ok(tx.commit()?)
    }

    pub fn set_sticky(&mut self, id: i64, action: Sticky) -> Result<()> {
        if action == Sticky::Off {
            return changed(self.db.execute(
                "UPDATE clips SET is_sticky=0, sticky_order=0 WHERE id=?",
                [id],
            )?);
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let group: Option<i64> = tx
            .query_row("SELECT group_id FROM clips WHERE id=?", [id], |r| r.get(0))
            .optional()?
            .ok_or(StoreError::Edit(i18n::entry_missing()))?;
        let mut pins: Vec<i64> = tx
            .prepare_cached(
                "SELECT id FROM clips WHERE group_id IS ? AND is_sticky=1
             ORDER BY sticky_order DESC,last_used_at_ms DESC,id DESC",
            )?
            .query_map([group], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let pos = pins.iter().position(|&pin| pin == id);
        let target = match (action, pos) {
            (Sticky::Top, _) => 0,
            (Sticky::Up, Some(i)) => i.saturating_sub(1),
            (Sticky::Down, Some(i)) => (i + 1).min(pins.len() - 1),
            _ => return Err(StoreError::Edit(i18n::pin_first())),
        };
        if let Some(i) = pos {
            pins.remove(i);
        }
        pins.insert(target, id);
        // Imported REAL weights may tie or have no representable midpoint.
        let mut update = tx.prepare_cached(
            "UPDATE clips SET is_sticky=1,sticky_order=?1
             WHERE id=?2 AND (is_sticky=0 OR sticky_order<>?1)",
        )?;
        for (rank, &pin) in (1_i64..).zip(pins.iter().rev()) {
            update.execute([rank, pin])?;
        }
        drop(update);
        Ok(tx.commit()?)
    }

    pub fn set_keep(&self, id: i64, keep: bool) -> Result<()> {
        changed(self.db.execute(
            "UPDATE clips SET dont_auto_delete=? WHERE id=?",
            params![keep, id],
        )?)
    }

    pub fn set_alias(&self, id: i64, value: Option<&str>) -> Result<()> {
        let value = value.map(name).transpose()?;
        let tx = rusqlite::Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)?;
        let rows = tx.execute(
            "UPDATE clips SET quick_paste_key=?1 WHERE id=?2 AND NOT EXISTS (
                SELECT 1 FROM clips WHERE id<>?2 AND quick_paste_key IS NOT NULL
                  AND alias_fold(quick_paste_key)=alias_fold(?1)
             )",
            params![value, id],
        )?;
        if rows == 0 {
            return Err(StoreError::Edit(i18n::alias_taken()));
        }
        crate::cjk_index::commit_cached(tx, &self.dir, &self.cjk_cache)
    }

    pub fn set_hotkey(&self, id: i64, value: Option<&str>) -> Result<()> {
        let value = value.map(name).transpose()?;
        let rows = self.db.execute(
            "UPDATE clips SET custom_hotkey=?1 WHERE id=?2 AND NOT EXISTS (
                SELECT 1 FROM clips WHERE id<>?2 AND custom_hotkey=?1 COLLATE NOCASE
             )",
            params![value, id],
        )?;
        if rows == 0 {
            return Err(StoreError::Edit(i18n::shortcut_taken()));
        }
        Ok(())
    }

    pub fn hotkeys(&self) -> Result<Vec<(i64, String)>> {
        let mut keys = self.db.prepare_cached(
            "SELECT id,custom_hotkey FROM clips
             WHERE custom_hotkey IS NOT NULL AND custom_hotkey<>'' ORDER BY id",
        )?;
        Ok(keys
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn record_uses(&mut self, ids: &[i64], at_ms: i64) -> Result<()> {
        if let &[id] = ids {
            return changed(
                self.db
                    .prepare_cached(
                        "UPDATE clips SET paste_count=paste_count+1,last_used_at_ms=? WHERE id=?",
                    )?
                    .execute([at_ms, id])?,
            );
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut seen = HashSet::with_capacity(ids.len());
        let mut update = tx.prepare_cached(
            "UPDATE clips SET paste_count=paste_count+1,last_used_at_ms=? WHERE id=?",
        )?;
        for &id in ids {
            if seen.insert(id) {
                changed(update.execute([at_ms, id])?)?;
            }
        }
        drop(update);
        Ok(tx.commit()?)
    }
}
