//! Canonical live-copy identity is independent of the exact replay payload.
use blake3::{Hash, Hasher};
use clip_core::{
    formats,
    model::{ClipFormat, ClipItem, FormatKind, truncate_preview},
    policy::{CapturePolicy, process_matches},
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use crate::{Result, Store, StoreError, blob, insert, media, publish_formats, stage_formats};

pub(super) const ADOPT_EXACT: &str =
    "SELECT id,created_at_ms FROM clips c WHERE content_hash IN (?1,?2)
     AND NOT EXISTS(SELECT 1 FROM import_map WHERE clip_id=c.id)
     AND NOT EXISTS(SELECT 1 FROM capture_keys WHERE clip_id=c.id)
     ORDER BY created_at_ms DESC,id DESC LIMIT 1";

struct Fingerprint {
    hash: Hash,
    decoded_format: Option<u8>,
}

fn base_fingerprint(item: &ClipItem) -> Option<Fingerprint> {
    let mut h = Hasher::new();
    let mut decoded_format = None;
    match item.primary_kind {
        FormatKind::Image => {
            let (picture, order) = media::capture_pixels(item)?;
            decoded_format = Some(order);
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
        kind if kind.is_text() => hash_text(&mut h, &item.formats)?,
        _ => return None,
    }
    Some(Fingerprint {
        hash: h.finalize(),
        decoded_format,
    })
}

fn image_key(pixels: Hash, formats: &[ClipFormat]) -> Hash {
    let mut h = Hasher::new();
    h.update(pixels.as_bytes());
    if hash_text(&mut h, formats).is_some() {
        return h.finalize();
    }
    for name in &formats::PLAIN_TEXT[1..] {
        if let Some(f) = formats.iter().find(|f| f.name.eq_ignore_ascii_case(name))
            && hash_units(&mut h, name.as_bytes(), &f.data, [13], [10]).is_some()
        {
            return h.finalize();
        }
    }
    pixels
}

fn hash_text(h: &mut Hasher, formats: &[ClipFormat]) -> Option<()> {
    let wide = formats
        .iter()
        .find(|f| f.name.eq_ignore_ascii_case("CF_UNICODETEXT"))?;
    hash_units(h, b"utf16", &wide.data, [13, 0], [10, 0])
}

// Ignore allocation padding and normalize CR/LF without decoding or copying the payload.
fn hash_units<const N: usize>(
    h: &mut Hasher,
    tag: &[u8],
    data: &[u8],
    cr: [u8; N],
    lf: [u8; N],
) -> Option<()> {
    let mut text = data.as_chunks::<N>().0.split(|c| *c == [0; N]).next()?;
    if text.is_empty() {
        return None;
    }
    h.update(tag);
    while let Some(i) = text.iter().position(|&c| c == cr) {
        h.update(text[..i].as_flattened());
        h.update(&lf);
        text = &text[i + 1..];
        text = text.strip_prefix(&[lf]).unwrap_or(text);
    }
    h.update(text.as_flattened());
    Some(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Repeat {
    Independent,
    Merge,
    KeepAppOnly,
}

fn repeat_kind(
    db: &Connection,
    id: i64,
    last: i64,
    item: &ClipItem,
    decoded_format: Option<u8>,
) -> Result<Repeat> {
    let elapsed = item.created_at_ms.saturating_sub(last);
    if item.anonymous_selection || !(0..=2000).contains(&elapsed) {
        return Ok(Repeat::Independent);
    }
    let source = db.query_row(
        "SELECT source_app FROM capture_head h JOIN clips c ON c.id=h.clip_id WHERE h.clip_id=?",
        [id],
        |r| r.get::<_, Option<String>>(0),
    ).optional()?;
    let Some(source) = source else {
        return Ok(Repeat::Independent);
    };
    match (source.as_deref(), item.source_app.as_deref()) {
        (Some(a), Some(b)) if process_matches(a, b) => return Ok(Repeat::Merge),
        (Some(_), Some(_)) => return Ok(Repeat::Independent),
        // Browsers can publish an interim clipboard without an owner.
        _ if elapsed <= 500 => return Ok(Repeat::Merge),
        (Some(app), None) if !app.trim().is_empty() => {}
        _ => return Ok(Repeat::Independent),
    }
    // A delayed screenshot conversion may lose its owner. Require the same
    // pixels and caption plus a newly decoded PNG, DIBV5 or DIB representation.
    let Some(incoming @ 0..=2) = decoded_format else {
        return Ok(Repeat::Independent);
    };
    let mut formats = db.prepare_cached("SELECT format_name FROM clip_formats WHERE clip_id=?")?;
    let mut rows = formats.query([id])?;
    let mut repeat = Repeat::Independent;
    while let Some(row) = rows.next()? {
        let order = formats::image_order(&row.get::<_, String>(0)?);
        if order == incoming {
            return Ok(Repeat::Independent);
        }
        if order <= 2 {
            repeat = Repeat::KeepAppOnly;
        }
    }
    Ok(repeat)
}

/// Only classified regular captures can enter this stage. Dropping a prepared
/// capture deletes its unpublished files without creating a history row.
pub struct PreparedCapture {
    item: CaptureData,
    stage: Preparation,
}

struct CaptureData(Box<ClipItem>);

impl Drop for CaptureData {
    fn drop(&mut self) {
        clip_core::privacy::wipe(&mut self.0);
    }
}

impl PreparedCapture {
    pub fn new(dir: &std::path::Path, item: Box<ClipItem>, limit: usize) -> Result<Self> {
        let item = CaptureData(item);
        let stage = Preparation::new(&std::path::absolute(dir)?, &item.0, limit)?;
        Ok(Self { item, stage })
    }

    pub fn is_image(&self) -> bool {
        self.item.0.primary_kind == FormatKind::Image
    }
}

struct Preparation {
    remaining: usize,
    root: std::path::PathBuf,
    base: Option<Fingerprint>,
    key: Hash,
    exact: Hash,
    inline_bytes: Option<usize>,
    pending: Vec<blob::StagedFormat>,
}

impl Preparation {
    fn new(dir: &std::path::Path, item: &ClipItem, max_total_bytes: usize) -> Result<Self> {
        let remaining = item
            .formats
            .iter()
            .try_fold(max_total_bytes, |budget, format| {
                budget.checked_sub(format.data.len())
            })
            .ok_or(StoreError::InvalidClip)?;
        let root = dir.join("blobs");
        if item.formats.is_empty() || item.formats.iter().any(|f| f.name.is_empty()) {
            return Err(StoreError::InvalidClip);
        }
        // Decode and compress outside the SQLite write lock.
        let base = base_fingerprint(item);
        let (inline_bytes, pending, exact) =
            if let Some((digest, bytes)) = crate::inline_candidate(item) {
                (Some(bytes), Vec::new(), digest)
            } else {
                let pending = stage_formats(&root, item)?;
                let exact = blob::content_hash(&pending);
                (None, pending, exact)
            };
        let key = match &base {
            Some(fp) if fp.decoded_format.is_some() => image_key(fp.hash, &item.formats),
            Some(fp) => fp.hash,
            None => exact,
        };
        Ok(Self {
            remaining,
            root,
            base,
            key,
            exact,
            inline_bytes,
            pending,
        })
    }
}

impl Store {
    // v0.5.0 keyed captioned images by pixels alone. Only load the caption of
    // a matching legacy row, never the image payload or the rest of history.
    fn legacy_caption(
        db: &Connection,
        root: &std::path::Path,
        pixels: Hash,
    ) -> Result<Option<(i64, Hash)>> {
        let id = db
            .query_row(
                "SELECT clip_id FROM capture_keys k WHERE fingerprint=? AND EXISTS (
             SELECT 1 FROM clip_formats f WHERE f.clip_id=k.clip_id
             AND upper(f.format_name) IN ('CF_UNICODETEXT','CF_TEXT','CF_OEMTEXT'))",
                [pixels.as_bytes()],
                |r| r.get(0),
            )
            .optional()?;
        let Some(id) = id else { return Ok(None) };
        for name in formats::PLAIN_TEXT {
            let key = image_key(pixels, &crate::replay::formats(db, root, id, &[name])?);
            if key != pixels {
                return Ok(Some((id, key)));
            }
        }
        Ok(None)
    }

    /// Commit a live capture without changing the identity of imports or explicit copies.
    pub fn capture(&mut self, item: &ClipItem) -> Result<i64> {
        self.capture_with_limit(item, CapturePolicy::default().max_total_bytes)
    }

    pub fn capture_with_limit(&mut self, item: &ClipItem, max_total_bytes: usize) -> Result<i64> {
        self.commit_live(
            item,
            Preparation::new(&self.dir, item, max_total_bytes)?,
            || true,
        )
    }

    pub fn commit_capture(
        &mut self,
        capture: PreparedCapture,
        current: impl Fn() -> bool,
    ) -> Result<i64> {
        let PreparedCapture { item, stage } = capture;
        self.commit_live(&item.0, stage, current)
    }

    fn commit_live(
        &mut self,
        item: &ClipItem,
        stage: Preparation,
        current: impl Fn() -> bool,
    ) -> Result<i64> {
        let Preparation {
            remaining,
            root,
            base,
            key,
            exact,
            inline_bytes,
            pending,
        } = stage;
        if !current() || self.dir.join("blobs") != root {
            return Err(StoreError::HistoryChanged);
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if !current() {
            return Err(StoreError::HistoryChanged);
        }
        if let (FormatKind::Image, Some(pixels)) =
            (item.primary_kind, base.as_ref().map(|fp| fp.hash))
            && let Some((id, captioned)) = Self::legacy_caption(&tx, &root, pixels)?
        {
            // Another row may already hold the upgraded captioned fingerprint.
            let updated = tx.execute(
                "UPDATE OR IGNORE capture_keys SET fingerprint=? WHERE clip_id=? AND fingerprint=?",
                params![captioned.as_bytes(), id, pixels.as_bytes()],
            )?;
            if updated == 0 {
                tx.execute(
                    "DELETE FROM capture_keys WHERE clip_id=? AND fingerprint=?",
                    params![id, pixels.as_bytes()],
                )?;
            }
        }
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
                    ADOPT_EXACT,
                    params![exact.to_hex().as_str(), exact.as_bytes()],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?,
        };
        let mut packs = crate::pack::Writer::default();
        let (id, burst_start) = if let Some((id, last)) = existing {
            let repeat = repeat_kind(&tx, id, last, item, base.and_then(|fp| fp.decoded_format))?;
            let staged = repeat == Repeat::Merge;
            let has_cas_supplements = staged
                && tx
                    .prepare_cached("SELECT 1 FROM clip_formats WHERE clip_id=? LIMIT 1")?
                    .exists([id])?;
            if let Some(bytes) = inline_bytes
                && !has_cas_supplements
            {
                if !staged {
                    tx.execute("DELETE FROM clip_formats WHERE clip_id=?", [id])?;
                }
                refresh_inline(&tx, id, item, exact, bytes, staged, &self.privacy)?;
            } else {
                let pending = if inline_bytes.is_some() {
                    stage_formats(&root, item)?
                } else {
                    pending
                };
                if staged {
                    retain_supplements(&tx, id, &pending, remaining)?;
                } else {
                    tx.execute("DELETE FROM clip_formats WHERE clip_id=?", [id])?;
                }
                publish_formats(&tx, &root, id, pending, &mut packs)?;
                refresh(&tx, id, item, repeat, &self.privacy)?;
            }
            (
                id,
                if repeat == Repeat::Independent {
                    item.created_at_ms
                } else {
                    last
                },
            )
        } else if let Some(bytes) = inline_bytes {
            (
                crate::insert_row(
                    &tx,
                    item,
                    rusqlite::types::ValueRef::Blob(exact.as_bytes()),
                    bytes,
                    crate::index::IndexedText::inline(item, &self.privacy),
                )?,
                item.created_at_ms,
            )
        } else {
            (
                insert(&tx, &root, item, pending, &self.privacy, &mut packs)?,
                item.created_at_ms,
            )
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
            params![id, key.as_bytes(), burst_start],
        )?;
        tx.execute(
            "INSERT INTO capture_head(singleton,clip_id) VALUES (1,?)
             ON CONFLICT(singleton) DO UPDATE SET clip_id=excluded.clip_id",
            [id],
        )?;
        packs.sync()?;
        let image = crate::cjk_index::prepare_cached(&tx, &self.dir, &self.cjk_cache)?;
        if !current() {
            packs.revoke()?;
            return Err(StoreError::HistoryChanged);
        }
        tx.commit()?;
        if let Some(image) = image {
            image.publish_cached(&self.dir, &self.cjk_cache);
        }
        Ok(id)
    }
}

fn retain_supplements(
    db: &Connection,
    id: i64,
    pending: &[blob::StagedFormat],
    mut remaining: usize,
) -> Result<()> {
    let mut delete = db.prepare_cached(
        "DELETE FROM clip_formats WHERE clip_id=? AND format_name=? COLLATE NOCASE",
    )?;
    for f in pending {
        delete.execute(params![id, f.name])?;
    }
    // Preserve the complete new snapshot. Only older supplemental formats
    // compete for the remaining raw bytes, in replay preference order.
    let mut old = db.prepare_cached(
        "SELECT id,raw_size FROM clip_formats WHERE clip_id=? ORDER BY priority DESC,id DESC",
    )?;
    let supplements = old
        .query_map([id], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (format_id, raw_bytes) in supplements {
        let bytes = usize::try_from(raw_bytes).map_err(|_| StoreError::InvalidBlob)?;
        if let Some(rest) = remaining.checked_sub(bytes) {
            remaining = rest;
        } else {
            db.execute("DELETE FROM clip_formats WHERE id=?", [format_id])?;
        }
    }
    Ok(())
}

fn refresh_inline(
    db: &Connection,
    id: i64,
    item: &ClipItem,
    hash: Hash,
    bytes: usize,
    staged: bool,
    privacy: &clip_core::policy::PrivacyRules,
) -> Result<()> {
    let preview = truncate_preview(&item.preview_text);
    let flags = crate::clip_flags(FormatKind::Text, preview);
    db.execute(
        "UPDATE clips SET content_hash=?,total_bytes=?,primary_kind='text',preview_text=?,file_paths='',
        source_app=coalesce(?,case when ?9 then source_app end),
        source_title=coalesce(?5,case when ?9 then source_title end),
        image_width=NULL,image_height=NULL,
        created_at_ms=?6,last_used_at_ms=?7,index_text=?10,
        ocr_text=CASE WHEN primary_kind='text' THEN ocr_text ELSE '' END,
        flags=?11 | (4 - (flags & 4)) WHERE id=?8",
        params![
            hash.as_bytes(),
            bytes as i64,
            preview,
            item.source_app,
            item.source_title,
            item.created_at_ms,
            item.last_used_at_ms,
            id,
            staged,
            privacy.detect(&item.preview_text).map(|_| String::new()),
            flags
        ],
    )?;
    Ok(())
}

fn refresh(
    db: &Connection,
    id: i64,
    item: &ClipItem,
    repeat: Repeat,
    privacy: &clip_core::policy::PrivacyRules,
) -> Result<()> {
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
        let hash = blob::parse_hash(&row.get::<_, String>(1)?)?;
        formats::describe(&mut merged, &name, &[]);
        parts.push((name, hash));
        bytes = bytes
            .checked_add(row.get::<_, i64>(2)?)
            .ok_or(StoreError::InvalidBlob)?;
    }
    let hash = blob::hash_parts(parts.iter().map(|(name, hash)| (name.as_str(), hash)));
    let preview = truncate_preview(&item.preview_text);
    let index = super::index_text(item, privacy);
    let flags = if merged.primary_kind.is_text() {
        index.flags
    } else {
        0
    };
    db.execute(
        "UPDATE clips SET content_hash=?,total_bytes=?,primary_kind=?,preview_text=?,file_paths=?,
        source_app=coalesce(?,case when ?16 then source_app end),
        source_title=coalesce(?7,case when ?11 then source_title end),
        image_width=coalesce(?13,case when ?11 then image_width end),
        image_height=coalesce(?14,case when ?11 then image_height end),
        created_at_ms=?8,last_used_at_ms=?9,index_text=?12,
        ocr_text=CASE WHEN primary_kind=?3 THEN ocr_text ELSE '' END,
        flags=?15 | (4 - (flags & 4)) WHERE id=?10",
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
            repeat == Repeat::Merge,
            index.text,
            item.image_width,
            item.image_height,
            flags,
            repeat != Repeat::Independent
        ],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn format(name: &str, data: Vec<u8>) -> ClipFormat {
        ClipFormat {
            name: name.into(),
            data,
            win_format_id: formats::standard_id(name),
            priority: 1,
        }
    }

    #[test]
    fn independent_recopies_replace_rich_formats_even_with_equal_timestamps() -> Result<()> {
        for interruption in ["capture", "insert", "source", "timeout"] {
            let dir = tempfile::tempdir()?;
            let mut db = Store::open(dir.path())?;
            let mut plain = ClipItem::text("A");
            plain.source_app = Some("browser.exe".into());
            let mut rich = plain.clone();
            rich.primary_kind = FormatKind::Html;
            rich.formats
                .push(format("HTML Format", b"<a>old</a>".to_vec()));
            let id = db.capture(&rich)?;
            let mut other = ClipItem::text("B");
            other.created_at_ms = plain.created_at_ms;
            other.last_used_at_ms = plain.created_at_ms;
            match interruption {
                "capture" => {
                    db.capture(&other)?;
                }
                "insert" => {
                    db.insert_batch(&[other])?;
                }
                "source" => plain.source_app = Some("editor.exe".into()),
                _ => {
                    plain.created_at_ms += 2001;
                    plain.last_used_at_ms = plain.created_at_ms;
                }
            }
            assert_eq!(db.capture(&plain)?, id);
            assert_eq!(db.latest_id()?, Some(id));
            assert_eq!(db.load(id)?.formats.len(), 1, "{interruption}");
        }
        Ok(())
    }

    #[test]
    fn staged_copies_do_not_extend_the_original_burst() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut db = Store::open(dir.path())?;
        let mut plain = ClipItem::text("A");
        plain.source_app = Some("browser.exe".into());
        let mut rich = plain.clone();
        rich.source_app = Some("Browser.EXE".into());
        rich.formats
            .push(format("HTML Format", b"<a>old</a>".to_vec()));
        let id = db.capture(&rich)?;
        for (elapsed, count) in [(2000, 2), (2001, 1)] {
            plain.created_at_ms = rich.created_at_ms + elapsed;
            plain.last_used_at_ms = plain.created_at_ms;
            assert_eq!(db.capture(&plain)?, id);
            assert_eq!(db.load(id)?.formats.len(), count);
        }
        Ok(())
    }

    #[test]
    fn image_captions_distinguish_history_but_share_pixels_on_disk() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut db = Store::open(dir.path())?;
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbaImage::new(2, 2).write_to(&mut png, image::ImageFormat::Png)?;
        let captioned = |text| {
            let mut item = ClipItem::text(text);
            item.primary_kind = FormatKind::Image;
            item.formats.push(format("PNG", png.get_ref().clone()));
            item
        };
        let a = db.capture(&captioned("A\nB"))?;
        let b = db.capture(&captioned("C"))?;
        assert_ne!(a, b);
        let stats = db.reader()?.stats()?;
        assert_eq!((stats.clips, stats.blobs, stats.references), (2, 3, 4));
        assert_eq!(db.capture(&captioned("A\r\nB"))?, a);
        let mut bare = captioned("");
        let empty = db.capture(&bare)?;
        bare.formats.remove(0);
        assert_eq!(db.capture(&bare)?, empty);
        assert_ne!(empty, a);
        bare.formats
            .push(format("CF_TEXT", b"caption\r\nA\0".to_vec()));
        let ansi = db.capture(&bare)?;
        assert_ne!(empty, ansi);
        bare.formats[1].data = b"caption\nA\0padding".to_vec();
        assert_eq!(db.capture(&bare)?, ansi);
        Ok(())
    }

    fn screenshot(name: &str, ms: i64, caption: &str) -> Result<ClipItem> {
        let mut bytes = std::io::Cursor::new(Vec::new());
        let pixels = image::RgbImage::from_pixel(2, 2, image::Rgb([20, 30, 40]));
        let data = if name == "CF_DIB" {
            pixels.write_to(&mut bytes, image::ImageFormat::Bmp)?;
            bytes.into_inner().split_off(14)
        } else {
            pixels.write_to(&mut bytes, image::ImageFormat::Png)?;
            bytes.into_inner()
        };
        let mut item = ClipItem::text(caption);
        item.created_at_ms = ms;
        item.last_used_at_ms = ms;
        item.primary_kind = FormatKind::Image;
        item.formats.push(format(name, data));
        Ok(item)
    }

    #[test]
    fn late_screenshot_companion_keeps_only_app_and_original_burst_deadline() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut db = Store::open(dir.path())?;
        let mut first = screenshot("CF_DIB", 100, "A\r\nB")?;
        first.source_app = Some("CaptureTool.exe".into());
        first.source_title = Some("Previous page".into());
        first
            .formats
            .push(format("HTML Format", b"<a>old</a>".to_vec()));
        let id = db.capture(&first)?;
        let next = screenshot("PNG", 2100, "A\nB")?;
        assert_eq!(db.capture(&next)?, id);
        let clip = db.load(id)?;
        assert_eq!(clip.source_app.as_deref(), Some("CaptureTool.exe"));
        assert!(clip.source_title.is_none());
        assert_eq!(clip.formats.len(), next.formats.len());
        assert!(clip.formats.iter().all(|f| next.formats.contains(f)));
        let query = clip_core::query::Query::parse("app:CaptureTool.exe").unwrap();
        assert_eq!(db.reader()?.search(&query, 10)?.hits[0].id, id);
        assert_eq!(db.capture(&screenshot("CF_DIB", 2101, "A\nB")?)?, id);
        assert!(db.load(id)?.source_app.is_none());
        assert!(db.reader()?.search(&query, 10)?.hits.is_empty());
        Ok(())
    }

    #[test]
    fn anonymous_selection_cannot_inherit_app_or_extra_formats() -> Result<()> {
        for delay in [100, 1500] {
            let dir = tempfile::tempdir()?;
            let mut db = Store::open(dir.path())?;
            let mut first = screenshot("CF_DIB", 100, "A")?;
            first.source_app = Some("Original".into());
            first.source_title = Some("Private window".into());
            let id = db.capture(&first)?;
            let mut next = screenshot("PNG", 100 + delay, "A")?;
            next.anonymous_selection = true;
            assert_eq!(db.capture(&next)?, id);
            let saved = db.load(id)?;
            assert!(saved.source_app.is_none() && saved.source_title.is_none());
            assert_eq!(saved.formats.len(), next.formats.len());
        }
        Ok(())
    }

    #[test]
    fn missing_app_needs_a_new_decoded_format_on_the_same_latest_screenshot() -> Result<()> {
        for case in [
            "alias",
            "damaged",
            "interrupted",
            "caption",
            "other app",
            "clock",
        ] {
            let dir = tempfile::tempdir()?;
            let mut db = Store::open(dir.path())?;
            let mut first = screenshot("PNG", 100, "A")?;
            first.source_app = Some("CaptureTool.exe".into());
            let id = db.capture(&first)?;
            let mut next = screenshot("CF_DIB", 601, "A")?;
            match case {
                "alias" => next = screenshot("image/png", 601, "A")?,
                "damaged" => {
                    next = screenshot("PNG", 601, "A")?;
                    next.formats.push(format("CF_DIB", vec![0; 8]));
                }
                "interrupted" => {
                    db.capture(&ClipItem::text("another copy"))?;
                }
                "caption" => next = screenshot("CF_DIB", 601, "B")?,
                "other app" => next.source_app = Some("Other.exe".into()),
                _ => next.created_at_ms = 99,
            }
            let updated = db.capture(&next)?;
            assert_eq!(updated == id, case != "caption", "{case}");
            assert_eq!(db.load(updated)?.source_app, next.source_app, "{case}");
        }
        Ok(())
    }

    #[test]
    fn legacy_pixel_key_does_not_overwrite_a_caption_on_upgrade() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut db = Store::open(dir.path())?;
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbaImage::new(2, 2).write_to(&mut png, image::ImageFormat::Png)?;
        let mut old = ClipItem::text("old caption");
        old.primary_kind = FormatKind::Image;
        old.formats.push(format("PNG", png.into_inner()));
        let id = db.capture(&old)?;
        let pixels = base_fingerprint(&old).ok_or(StoreError::InvalidClip)?.hash;
        db.db.execute(
            "UPDATE capture_keys SET fingerprint=? WHERE clip_id=?",
            params![pixels.as_bytes(), id],
        )?;
        let mut bare = old.clone();
        bare.formats.remove(0);
        bare.preview_text.clear();
        assert_ne!(db.capture(&bare)?, id);
        assert_eq!(db.load(id)?.preview_text, "old caption");
        assert_eq!(db.capture(&old)?, id);
        assert_eq!(db.reader()?.stats()?.clips, 2);
        Ok(())
    }

    #[test]
    fn staged_formats_share_one_uncompressed_byte_budget() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut db = Store::open(dir.path())?;
        let mut first = ClipItem::text("A");
        first
            .formats
            .push(format("HTML Format", vec![1; 660 * 1024]));
        let mut second = first.clone();
        second.formats[1] = format("Rich Text Format", vec![2; 660 * 1024]);
        let id = db.capture_with_limit(&first, 1024 * 1024)?;
        assert_eq!(db.capture_with_limit(&second, 1024 * 1024)?, id);
        let clip = db.load(id)?;
        assert_eq!(clip.formats.len(), 2);
        assert!(clip.formats.iter().map(|f| f.data.len()).sum::<usize>() <= 1024 * 1024);
        assert!(clip.formats.iter().any(|f| f.name == "CF_UNICODETEXT"));
        assert!(clip.formats.iter().any(|f| f.name == "Rich Text Format"));
        assert_eq!(db.reader()?.stats()?.references, 2);
        Ok(())
    }
}
