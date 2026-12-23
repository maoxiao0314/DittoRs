//! Canonical live-copy identity is independent of the exact replay payload.
use blake3::{Hash, Hasher};
use clip_core::{
    formats,
    model::{ClipItem, FormatKind, PREVIEW_CHARS},
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use crate::{Result, Store, StoreError, blob, insert, media, publish_formats, stage_formats};

fn fingerprint(item: &ClipItem) -> Option<Hash> {
    let mut h = Hasher::new();
    match item.primary_kind {
        FormatKind::Image => {
            let picture = media::capture_pixels(item)?;
            h.update(b"rgba");
            h.update(&picture.width.to_le_bytes());
            h.update(&picture.height.to_le_bytes());
            h.update(picture.pixels.as_raw());
        }
        FormatKind::Files => {
            // The preview is bounded. Parse the entire DROPFILES list for identity.
            let drop = item
                .formats
                .iter()
                .find(|f| f.name.eq_ignore_ascii_case("CF_HDROP"))?;
            h.update(b"files");
            for p in formats::canonical_drop_paths(&drop.data)? {
                h.update(p.as_bytes());
                h.update(&[0]);
            }
        }
        kind if kind.is_text() => {
            let wide = item
                .formats
                .iter()
                .find(|f| f.name.eq_ignore_ascii_case("CF_UNICODETEXT"))?;
            let mut text = wide.data.as_chunks::<2>().0;
            if let Some(end) = text.iter().position(|&c| c == [0, 0]) {
                text = &text[..end];
            }
            if text.is_empty() {
                return None;
            }
            h.update(b"utf16");
            // Ignore allocation padding and normalize line endings directly in UTF-16.
            while let Some(i) = text.iter().position(|&c| c == [13, 0]) {
                h.update(text[..i].as_flattened());
                h.update(&[10, 0]);
                text = &text[i + 1..];
                text = text.strip_prefix(&[[10, 0]]).unwrap_or(text);
            }
            h.update(text.as_flattened());
        }
        _ => return None,
    }
    Some(h.finalize())
}

impl Store {
    /// Commit a live capture without changing the identity of imports or explicit copies.
    pub fn capture(&mut self, item: &ClipItem) -> Result<i64> {
        let root = self.dir.join("blobs");
        if item.formats.is_empty() || item.formats.iter().any(|f| f.name.is_empty()) {
            return Err(StoreError::InvalidClip);
        }
        // Decode and compress outside the SQLite write lock.
        let key = fingerprint(item);
        let pending = stage_formats(&root, item)?;
        let exact = blob::content_hash(&pending);
        let key = key.unwrap_or(exact);
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let existing = tx
            .query_row(
                "SELECT clip_id,captured_ms FROM capture_keys WHERE fingerprint=?",
                [key.as_bytes()],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)),
            )
            .optional()?;
        let existing = match existing {
            Some(row) => Some(row),
            // Adopt an exact pre-upgrade match lazily, without scanning or decoding history.
            None => tx
                .query_row(
                    "SELECT id,created_at_ms FROM clips c WHERE content_hash=?
                AND NOT EXISTS(SELECT 1 FROM import_map WHERE clip_id=c.id)
                AND NOT EXISTS(SELECT 1 FROM capture_keys WHERE clip_id=c.id)
                ORDER BY created_at_ms DESC,id DESC LIMIT 1",
                    [exact.to_hex().as_str()],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?,
        };
        let id = if let Some((id, last)) = existing {
            let staged = (0..=2000).contains(&item.created_at_ms.saturating_sub(last));
            if staged {
                let mut delete = tx.prepare_cached(
                    "DELETE FROM clip_formats WHERE clip_id=? AND format_name=? COLLATE NOCASE",
                )?;
                for f in &pending {
                    delete.execute(params![id, f.name])?;
                }
            } else {
                tx.execute("DELETE FROM clip_formats WHERE clip_id=?", [id])?;
            }
            publish_formats(&tx, &root, id, pending)?;
            refresh(&tx, id, item, staged)?;
            id
        } else {
            insert(&tx, &root, item, pending)?.0
        };
        // Windows can report consecutive copies in one millisecond. Older IDs must
        // still sort above the newest row, without inheriting distant future dates.
        let recent = tx.query_row(
            "SELECT max(last_used_at_ms) FROM clips WHERE is_sticky=0 AND sticky_order=0
             AND last_used_at_ms BETWEEN ?1 AND ?1+2000 AND id<>?2",
            params![item.created_at_ms, id],
            |row| row.get::<_, Option<i64>>(0),
        )?;
        if let Some(time) = recent {
            tx.execute(
                "UPDATE clips SET created_at_ms=?1,last_used_at_ms=?1 WHERE id=?2",
                params![time.saturating_add(1), id],
            )?;
        }
        tx.execute(
            "INSERT INTO capture_keys(clip_id,fingerprint,captured_ms) VALUES (?,?,?)
             ON CONFLICT(clip_id) DO UPDATE SET fingerprint=excluded.fingerprint,captured_ms=excluded.captured_ms",
            params![id, key.as_bytes(), item.created_at_ms],
        )?;
        tx.commit()?;
        Ok(id)
    }
}

fn refresh(db: &Connection, id: i64, item: &ClipItem, staged: bool) -> Result<()> {
    // Rebuild the exact hash from committed format metadata without rereading any CAS files.
    let mut stmt = db.prepare_cached(
        "SELECT format_name,blob_hash,raw_size FROM clip_formats WHERE clip_id=?",
    )?;
    let mut rows = stmt.query([id])?;
    let mut parts = Vec::new();
    let mut bytes = 0i64;
    let mut merged = ClipItem {
        primary_kind: item.primary_kind,
        ..Default::default()
    };
    while let Some(row) = rows.next()? {
        let name: String = row.get(0)?;
        let hash = Hash::from_hex(row.get::<_, String>(1)?).map_err(|_| StoreError::InvalidBlob)?;
        formats::describe(&mut merged, &name, &[]);
        parts.push((name, hash));
        bytes = bytes
            .checked_add(row.get::<_, i64>(2)?)
            .ok_or(StoreError::InvalidBlob)?;
    }
    let hash = blob::hash_parts(parts.iter().map(|(name, hash)| (name.as_str(), hash)));
    let preview: String = item.preview_text.chars().take(PREVIEW_CHARS).collect();
    db.execute(
        "UPDATE clips SET content_hash=?,total_bytes=?,primary_kind=?,preview_text=?,file_paths=?,
        source_app=coalesce(?,case when ?11 then source_app end),
        source_title=coalesce(?7,case when ?11 then source_title end),
        created_at_ms=?8,last_used_at_ms=?9 WHERE id=?10",
        params![
            hash.to_hex().as_str(),
            bytes,
            merged.primary_kind.as_str(),
            preview,
            item.file_paths.join("\n"),
            item.source_app,
            item.source_title,
            item.created_at_ms,
            item.last_used_at_ms,
            id,
            staged
        ],
    )?;
    Ok(())
}
