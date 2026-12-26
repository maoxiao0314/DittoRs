//! Spill high-cardinality profiles into FTS5's compressed row lists. Neither
//! clip text nor a second copy of the generated documents is stored. A segment
//! is bounded even for one very long clip. Segments never cross a clip boundary.
use super::*;
use rusqlite::params;

const SEGMENT: usize = 8192;
// Count logical input terms, including one unit per indexed clip. This caps
// generated input at 520 MiB before FTS5 prefix compression and page overhead.
const MAX_ENTRIES: usize = 8 * 1024 * 1024;
const SHIFT: u32 = 16;

pub(super) fn revision(db: &Connection) -> Result<Option<Token>> {
    Ok(
        db.query_row("SELECT revision FROM short_spill WHERE id=1", [], |r| {
            r.get(0)
        })?,
    )
}

fn label(key: &Token, code: u64) -> blake3::Hash {
    blake3::keyed_hash(key, &code.to_le_bytes())
}

fn matching_query(db: &Connection, expr: &str, mut hit: impl FnMut(u32) -> bool) -> Result<bool> {
    let mut stmt =
        db.prepare_cached("SELECT rowid FROM short_disk WHERE short_disk MATCH ? ORDER BY rowid")?;
    let mut rows = stmt.query([expr])?;
    let mut last = 0;
    while let Some(row) = rows.next()? {
        let id = row.get::<_, i64>(0)? >> SHIFT;
        let Ok(id @ 1..) = u32::try_from(id) else {
            return Ok(false);
        };
        if last != id && !hit(id) {
            return Ok(false);
        }
        last = id;
    }
    Ok(true)
}

pub(super) fn count(db: &Connection, key: &Token, code: u64, end: usize) -> Result<Option<usize>> {
    let mut count = 0;
    let complete = matching_query(db, label(key, code).to_hex().as_str(), |_| {
        count += 1;
        count < end
    })?;
    Ok((complete || count >= end).then_some(count))
}

// Intersect multi-term queries via FTS5 implicit AND before falling back to
// single-term superset probes (for segmented clips whose terms span segments).
pub(super) fn candidates(
    db: &Connection,
    key: &Token,
    codes: impl Iterator<Item = u64>,
) -> Result<Option<Vec<u32>>> {
    let codes: Vec<u64> = codes.collect();
    if codes.is_empty() {
        return Ok(None);
    }
    let mut ids = Vec::new();
    // Segments are split before deduplication, so even a few distinct grams
    // can span multiple rows. Inspect the actual segment suffix on older and
    // newer spills alike. A single term never needs this probe.
    if codes.len() > 1
        && !db
            .prepare_cached("SELECT 1 FROM short_disk WHERE (rowid & ?) <> 0 LIMIT 1")?
            .exists([(1_i64 << SHIFT) - 1])?
    {
        let mut expr = String::with_capacity(codes.len() * 65);
        for (i, &code) in codes.iter().enumerate() {
            if i > 0 {
                expr.push(' ');
            }
            expr.push_str(label(key, code).to_hex().as_str());
        }
        if matching_query(db, &expr, |id| {
            ids.push(id);
            ids.len() <= MAX_IDS
        })? {
            return Ok(Some(ids));
        }
        return Ok(None);
    }
    for code in codes {
        ids.clear();
        if matching_query(db, label(key, code).to_hex().as_str(), |id| {
            ids.push(id);
            ids.len() <= MAX_IDS
        })? {
            return Ok(Some(ids));
        }
    }
    Ok(None)
}

pub(super) fn clear(db: &Connection) -> Result<()> {
    db.execute_batch(
        "DROP TABLE IF EXISTS short_disk;
      DELETE FROM short_sizes;
      UPDATE short_spill SET revision=NULL,entries=0",
    )?;
    Ok(())
}

pub(super) fn update(db: &Connection, head: Snapshot, incremental: bool) -> Result<()> {
    if !refresh(db, head, incremental)? {
        clear(db)?;
    }
    Ok(())
}

fn refresh(db: &Connection, head: Snapshot, incremental: bool) -> Result<bool> {
    let mut entries = if incremental {
        db.query_row("SELECT entries FROM short_spill WHERE id=1", [], |r| {
            r.get::<_, u32>(0)
        })? as usize
    } else {
        clear(db)?;
        db.execute_batch("CREATE VIRTUAL TABLE short_disk USING fts5(grams,content='',contentless_delete=1,detail=none,tokenize='ascii')")?;
        0
    };
    if incremental {
        let mut changed = db.prepare("SELECT id FROM short_dirty")?;
        let mut remove = db.prepare("DELETE FROM short_disk WHERE rowid BETWEEN ?1 AND ?2")?;
        let mut sizes = db.prepare("DELETE FROM short_sizes WHERE id=? RETURNING entries")?;
        for id in changed.query_map([], |r| r.get::<_, i64>(0))? {
            let Ok(id @ 1..) = u32::try_from(id?) else {
                return Ok(false);
            };
            let base = i64::from(id) << SHIFT;
            remove.execute([base, base + (1 << SHIFT) - 1])?;
            if let Some(row) = sizes.query([id])?.next()? {
                let Some(left) = entries.checked_sub(row.get::<_, u32>(0)? as usize) else {
                    return Ok(false);
                };
                entries = left;
            }
        }
    }
    let source = if incremental {
        "short_dirty d CROSS JOIN clips c ON c.id=d.id"
    } else {
        "clips c"
    };
    let mut stmt = db.prepare(&format!(
        "SELECT c.id,search_body,ocr_text,file_paths,note,quick_paste_key,source_app FROM {source}"
    ))?;
    let mut rows = stmt.query([])?;
    let mut write = db.prepare("INSERT INTO short_disk(rowid,grams) VALUES (?,?)")?;
    let mut sizes = db.prepare("INSERT INTO short_sizes VALUES (?,?)")?;
    let mut codes = Vec::with_capacity(SEGMENT);
    let mut text = String::with_capacity(SEGMENT * 65);
    while let Some(row) = rows.next()? {
        let Ok(id @ 1..) = u32::try_from(row.get::<_, i64>(0)?) else {
            return Ok(false);
        };
        let mut part = 0i64;
        let mut charge = 1;
        let mut flush = |codes: &mut Vec<u64>| -> Result<bool> {
            if codes.is_empty() {
                return Ok(true);
            }
            codes.sort_unstable();
            codes.dedup();
            charge += codes.len();
            if charge + entries > MAX_ENTRIES || part >= 1 << SHIFT {
                return Ok(false);
            }
            text.clear();
            for code in codes.drain(..) {
                text.push_str(label(&head.profile, code).to_hex().as_str());
                text.push(' ');
            }
            write.execute(params![(i64::from(id) << SHIFT) + part, text])?;
            part += 1;
            Ok(true)
        };
        let mut status = Ok(true);
        let valid = visit(row, &mut |code, _| {
            codes.push(code);
            if codes.len() == SEGMENT {
                status = flush(&mut codes);
            }
            matches!(status, Ok(true))
        })?;
        if !status? || !valid || !flush(&mut codes)? || entries + charge > MAX_ENTRIES {
            return Ok(false);
        }
        sizes.execute(params![id, charge as i64])?;
        entries += charge;
    }
    db.execute(
        "UPDATE short_spill SET revision=?,entries=?",
        params![head.revision, entries as i64],
    )?;
    Ok(true)
}
