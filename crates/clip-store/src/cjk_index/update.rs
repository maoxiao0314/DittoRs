//! One journal per SQLite writer transaction. Read only changed clip bodies,
//! then publish a complete image after the transaction (and any capture permit)
//! succeeds. A crash between commit and rename leaves a stale, rejected revision.
use super::*;
use rusqlite::Transaction;

fn charge(index: &Index) -> usize {
    index.values().map(|p| p.deltas.capacity() + ENTRY).sum()
}

impl Posting {
    fn merge(&mut self, changed: &[u32], additions: &Posting, spare: usize) -> Option<usize> {
        let mut used = 0;
        if changed.first().is_none_or(|&first| self.last < first) {
            // New rows arrive in ID order. Appending to even a very dense posting
            // never has to inflate its existing prefix.
            for id in additions.ids() {
                used += self.push(id);
                if used > spare {
                    return None;
                }
            }
            return Some(used);
        }
        if additions.count == 0 && changed.len() <= 16 {
            let mut present = false;
            let mut removed = changed.iter().copied().peekable();
            for old in self.ids() {
                while removed.next_if(|&id| id < old).is_some() {}
                if removed.peek() == Some(&old) {
                    present = true;
                    break;
                }
                if removed.peek().is_none() {
                    break;
                }
            }
            if !present {
                return Some(0);
            }
        }
        let mut updated = Self::default();
        let mut extra = additions.ids().peekable();
        let mut removed = changed.iter().copied().peekable();
        for old in self.ids() {
            while let Some(id) = extra.next_if(|&id| id < old) {
                used += updated.push(id);
                if used > spare {
                    return None;
                }
            }
            while removed.next_if(|&id| id < old).is_some() {}
            if removed.peek() != Some(&old) {
                used += updated.push(old);
                if used > spare {
                    return None;
                }
            }
        }
        for id in extra {
            used += updated.push(id);
            if used > spare {
                return None;
            }
        }
        let before = self.deltas.capacity();
        *self = updated;
        Some(used.saturating_sub(before))
    }
}

fn patch(db: &Connection, profile: &Token, mut previous: Index) -> Result<Option<Index>> {
    // A bounded sorted journal also handles deletions, id reuse and ID changes.
    // Larger maintenance sweeps can instead stream a replacement image once.
    let mut changed = Vec::new();
    let mut stmt = db.prepare("SELECT id FROM short_dirty ORDER BY id")?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let Ok(id @ 1..) = u32::try_from(row.get::<_, i64>(0)?) else {
            return Ok(None);
        };
        if changed.len() == 65_536 {
            return Ok(None);
        }
        changed.push(id);
    }
    let mut spare = BUDGET - charge(&previous);
    // CROSS JOIN fixes the small journal as the outer loop, even without ANALYZE.
    let Some(mut delta) = scan(
        db,
        profile,
        "FROM short_dirty d CROSS JOIN clips c ON c.id=d.id ORDER BY d.id",
        spare,
    )?
    else {
        return Ok(None);
    };
    spare -= charge(&delta);
    for (term, list) in &mut previous {
        let extra = delta.remove(term).unwrap_or_default();
        let Some(used) = list.merge(&changed, &extra, spare) else {
            return Ok(None);
        };
        spare -= used;
        if extra.count != 0 {
            spare += ENTRY + extra.deltas.capacity();
        }
    }
    previous.retain(|_, list| list.count > 0);
    previous.extend(delta);
    Ok(Some(previous))
}

pub(crate) struct Cached(Snapshot, Index);

pub(crate) struct Publication(Snapshot, Index);

impl Publication {
    pub(crate) fn publish(self, dir: &Path) {
        // Permission failures must never report a committed capture as failed.
        let _ = save(dir, &self.0, &self.1);
    }

    pub(crate) fn publish_cached(self, dir: &Path, cache: &std::cell::RefCell<Option<Cached>>) {
        let saved = save(dir, &self.0, &self.1).is_ok();
        if saved {
            *cache.borrow_mut() = Some(Cached(self.0, self.1));
        } else {
            *cache.borrow_mut() = None;
        }
    }
}

pub(crate) fn prepare(db: &Transaction<'_>, dir: &Path) -> Result<Option<Publication>> {
    prepare_impl(db, dir, None)
}

pub(crate) fn prepare_cached(
    db: &Transaction<'_>,
    dir: &Path,
    cache: &std::cell::RefCell<Option<Cached>>,
) -> Result<Option<Publication>> {
    prepare_impl(db, dir, Some(cache))
}

fn prepare_impl(
    db: &Transaction<'_>,
    dir: &Path,
    cache: Option<&std::cell::RefCell<Option<Cached>>>,
) -> Result<Option<Publication>> {
    let (snapshot, published, disabled) = snapshot(db)?;
    if published == Some(snapshot.revision) {
        return Ok(None);
    }
    // Once capacity is exceeded, pure appends cannot restore coverage. Retry
    // after an edit or deletion, when the vocabulary may have shrunk.
    let disk_revision = disk::revision(db)?;
    let incremental = disk_revision.is_some() && disk_revision == published;
    let mut index = None;
    // Avoid rebuilding the memory tier for each edit to a large spill.
    // Reconsider it once only a small set of unaffected terms remains.
    let retry = !disabled && (!incremental || db.query_row(
        "SELECT entries - coalesce((SELECT sum(entries) FROM short_sizes WHERE id IN (SELECT id FROM short_dirty)),0)
         FROM short_spill WHERE id=1", [], |r|r.get::<_,i64>(0)
    )? < (BUDGET/ENTRY) as i64);
    if retry {
        if let Some(revision) = published {
            let expected = Snapshot {
                revision,
                ..snapshot
            };
            let cached_old = cache.and_then(|slot| {
                let mut guard = slot.borrow_mut();
                if guard.as_ref().is_some_and(|c| c.0 == expected) {
                    guard.take().map(|c| c.1)
                } else {
                    *guard = None;
                    None
                }
            });
            let old = cached_old.or_else(|| load(&dir.join(IMAGE), &expected));
            if let Some(old) = old {
                index = patch(db, &snapshot.profile, old)?;
            }
        }
        if index.is_none() {
            index = build(db, &snapshot.profile)?;
        }
    }
    if index.is_none() && (incremental || !disabled) {
        if let Some(slot) = cache {
            *slot.borrow_mut() = None;
        }
        disk::update(db, snapshot, incremental)?;
    } else if index.is_some() && disk_revision.is_some() {
        disk::clear(db)?;
    }
    db.execute("DELETE FROM short_dirty", [])?;
    db.execute(
        "UPDATE short_profile SET published=?,disabled=?",
        rusqlite::params![snapshot.revision, index.is_none()],
    )?;
    Ok(index.map(|index| Publication(snapshot, index)))
}

pub(crate) fn commit(tx: Transaction<'_>, dir: &Path) -> Result<()> {
    let publication = prepare(&tx, dir)?;
    tx.commit()?;
    if let Some(image) = publication {
        image.publish(dir);
    }
    Ok(())
}

pub(crate) fn commit_cached(
    tx: Transaction<'_>,
    dir: &Path,
    cache: &std::cell::RefCell<Option<Cached>>,
) -> Result<()> {
    let publication = prepare_cached(&tx, dir, cache)?;
    tx.commit()?;
    if let Some(image) = publication {
        image.publish_cached(dir, cache);
    }
    Ok(())
}
