use std::path::Path;

use clip_core::{
    formats::{PLAIN_TEXT, decode_text},
    model::{ClipItem, INDEX_CHARS, PREVIEW_CHARS, truncate_preview},
    policy::{PrivacyRules, detect_sensitive},
};
use rusqlite::{Connection, OptionalExtension, Transaction, params};

use crate::{Result, blob};

fn body(name: &str, bytes: &[u8]) -> String {
    decode_text(name, bytes, Some(INDEX_CHARS))
}

fn searchable(mut text: String, preview: &str, rules: &PrivacyRules) -> Option<String> {
    if rules.detect(&text).is_some()
        || text != preview
            && !clip_core::formats::matches_preview(text.chars(), preview)
            && rules.detect(preview).is_some()
    {
        return Some(String::new());
    }
    // Match the exact summary kept by insert_row. Ditto titles can differ from
    // even very short bodies, or start with the entire body and continue.
    let visible = truncate_preview(preview);
    if visible.contains(&text) {
        return None;
    }
    if !text.contains(visible) {
        text.push('\n');
        text.push_str(visible);
    }
    Some(text)
}

pub(super) fn index_text(item: &ClipItem, rules: &PrivacyRules) -> Option<String> {
    let preview = &item.preview_text;
    if let Some(f) = item.preferred_text() {
        return searchable(body(&f.name, &f.data), preview, rules);
    }
    if preview.chars().nth(PREVIEW_CHARS).is_some() {
        return searchable(preview.chars().take(INDEX_CHARS).collect(), preview, rules);
    }
    rules.detect(preview).map(|_| String::new())
}

// Ditto imports stream formats into staging files. The title is often shorter
// than the actual text, so consult the same bounded prefix used during upgrades.
pub(super) fn staged(item: &ClipItem, pending: &[blob::StagedFormat]) -> Result<Option<String>> {
    if item.formats.is_empty()
        && let Some(f) = PLAIN_TEXT
            .iter()
            .find_map(|name| pending.iter().find(|f| f.name.eq_ignore_ascii_case(name)))
    {
        let bytes = f.text_prefix()?;
        return Ok(searchable(
            body(&f.name, &bytes),
            &item.preview_text,
            PrivacyRules::standard(),
        ));
    }
    Ok(index_text(item, PrivacyRules::standard()))
}

// SQLite stores the trigger without IF NOT EXISTS or a trailing semicolon.
// Only replace our original definition. Custom triggers retain their own behavior.
const ROW_INSERT: &str = "CREATE TRIGGER clips_ai AFTER INSERT ON clips BEGIN
    INSERT INTO clips_fts(rowid, search_body, ocr_text, file_paths, note, quick_paste_key, source_app)
    VALUES (new.id, new.search_body, new.ocr_text, new.file_paths, new.note, new.quick_paste_key, new.source_app);
END";

/// Append-only transactions can feed FTS5 in one statement instead of opening
/// an FTS savepoint per clip. The marker is never committed, so other writers
/// (including older clients) continue to use the normal row trigger.
pub(super) struct BatchFts(Option<i64>);

impl BatchFts {
    pub(super) fn begin(tx: &Transaction<'_>) -> Result<Self> {
        let trigger: Option<String> = tx.query_row(
            "SELECT sql FROM sqlite_schema WHERE type='trigger' AND name='clips_ai' AND tbl_name='clips'",
            [], |r| r.get(0),
        ).optional()?;
        let batch_insert = ROW_INSERT.replacen(
            " BEGIN",
            " WHEN NOT EXISTS (SELECT 1 FROM fts_batch) BEGIN",
            1,
        );
        match trigger.as_deref() {
            Some(ROW_INSERT) => {
                tx.execute_batch(
                    "CREATE TABLE IF NOT EXISTS fts_batch (id INTEGER PRIMARY KEY CHECK(id=1));
                     DROP TRIGGER clips_ai;",
                )?;
                tx.execute_batch(&batch_insert)?;
            }
            Some(sql) if sql == batch_insert => {}
            _ => return Ok(Self(None)),
        }
        // BEGIN IMMEDIATE holds the sole writer. Both callers only append
        // auto-assigned clips, even after deletion of the previous largest ID.
        let last = tx.query_row("SELECT coalesce(max(id),0) FROM clips", [], |r| r.get(0))?;
        tx.execute("INSERT INTO fts_batch VALUES(1)", [])?;
        Ok(Self(Some(last)))
    }

    pub(super) fn finish(self, tx: &Transaction<'_>) -> Result<()> {
        if let Some(last) = self.0 {
            tx.execute(
                "INSERT INTO clips_fts(rowid,search_body,ocr_text,file_paths,note,quick_paste_key,source_app)
                 SELECT id,search_body,ocr_text,file_paths,note,quick_paste_key,source_app
                 FROM clips WHERE id>? ORDER BY id",
                [last],
            )?;
            tx.execute("DELETE FROM fts_batch WHERE id=1", [])?;
        }
        Ok(())
    }
}

pub(super) fn current(db: &Connection) -> Result<bool> {
    match db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? {
        0 | 1 => Ok(false),
        2 => crate::cjk_index::installed(db),
        _ => Err(crate::StoreError::Integrity(crate::i18n::future_schema())),
    }
}

pub(super) fn install(db: &Connection, root: &Path) -> Result<()> {
    // A concurrent opener could have committed the migration while we waited for the writer.
    if current(db)? {
        return Ok(());
    }
    let version = db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))?;
    if version == 2 {
        return crate::cjk_index::install(db);
    }
    // v1 already has the compact source mapping and the complete external FTS index.
    // Never run the legacy table rewrite on an existing v1 profile.
    let v1 = version == 1;
    if db
        .prepare("SELECT 1 FROM pragma_table_info('blobs') WHERE name='hash'")?
        .exists([])?
    {
        for (name, sql) in [
            ("pack_id", "ALTER TABLE blobs ADD COLUMN pack_id INTEGER"),
            (
                "pack_offset",
                "ALTER TABLE blobs ADD COLUMN pack_offset INTEGER",
            ),
        ] {
            if !db
                .prepare("SELECT 1 FROM pragma_table_info('blobs') WHERE name=?")?
                .exists([name])?
            {
                db.execute_batch(sql)?;
            }
        }
    }
    if v1 {
        crate::cjk_index::install(db)?;
        db.execute_batch("PRAGMA user_version=2")?;
        return Ok(());
    }
    let upgrade = db
        .prepare(
            "SELECT 1 FROM pragma_table_info('clips') WHERE name='preview_text'
         AND NOT EXISTS (SELECT 1 FROM pragma_table_info('clips') WHERE name='index_text')",
        )?
        .exists([])?;
    if upgrade {
        db.execute_batch(
            "DROP TRIGGER IF EXISTS clips_ai;
             DROP TRIGGER IF EXISTS clips_ad;
             DROP TRIGGER IF EXISTS clips_au;
             DROP TABLE IF EXISTS clips_fts;
             ALTER TABLE clips ADD COLUMN index_text TEXT;
             ALTER TABLE clips ADD COLUMN search_body TEXT GENERATED ALWAYS AS (coalesce(index_text,preview_text)) VIRTUAL;"
        )?;
        backfill(db, root)?;
    }
    let migrate_sources = db
        .prepare("SELECT 1 FROM sqlite_schema WHERE type='table' AND name='import_map'")?
        .exists([])?;
    db.execute_batch("DROP INDEX IF EXISTS idx_clips_hash; DROP INDEX IF EXISTS idx_clips_order;")?;
    if migrate_sources {
        db.execute_batch(
            "ALTER TABLE import_map RENAME TO legacy_map;
             ALTER TABLE import_fields RENAME TO legacy_fields;
             DROP TRIGGER IF EXISTS import_fields_ai;
             DROP TRIGGER IF EXISTS import_fields_ad;
             DROP INDEX IF EXISTS idx_import_clip;
             DROP INDEX IF EXISTS idx_import_group;
             DROP INDEX IF EXISTS idx_import_parent;
             DROP INDEX IF EXISTS idx_import_fields_blob;",
        )?;
    }
    db.execute_batch(include_str!("schema.sql"))?;
    if migrate_sources {
        // The original rows already contributed to ref_count. Copy them without firing the insert trigger.
        db.execute_batch(
            "INSERT INTO import_sources(name) SELECT DISTINCT source FROM legacy_map;
             INSERT INTO import_map
             SELECT s.id,m.original_id,m.original_parent,m.metadata,m.clip_id,m.group_id
             FROM legacy_map m JOIN import_sources s ON s.name=m.source;
             DROP TRIGGER import_fields_ai;
             INSERT INTO import_fields
             SELECT s.id,f.original_id,f.name,f.blob_hash
             FROM legacy_fields f JOIN import_sources s ON s.name=f.source;
             DROP TABLE legacy_fields; DROP TABLE legacy_map;",
        )?;
        db.execute_batch(include_str!("schema.sql"))?;
    }
    if upgrade {
        db.execute("INSERT INTO clips_fts(clips_fts) VALUES ('rebuild')", [])?;
    }
    crate::cjk_index::install(db)?;
    db.execute_batch("PRAGMA user_version=2")?;
    Ok(())
}

// Only the preferred text format is needed. Never hydrate an entire historical clip.
fn backfill(db: &Connection, root: &Path) -> Result<()> {
    let mut stmt = db.prepare(
        "SELECT c.id,c.preview_text,f.format_name,b.hash,b.compression
         FROM clips c LEFT JOIN clip_formats f ON f.id=(
             SELECT id FROM clip_formats WHERE clip_id=c.id AND
             upper(format_name) IN ('CF_UNICODETEXT','CF_TEXT','CF_OEMTEXT')
             ORDER BY upper(format_name)='CF_UNICODETEXT' DESC,
                      upper(format_name)='CF_TEXT' DESC,priority DESC,id LIMIT 1)
         LEFT JOIN blobs b ON b.hash=f.blob_hash",
    )?;
    let mut rows = stmt.query([])?;
    let mut update = db.prepare("UPDATE clips SET index_text=? WHERE id=?")?;
    while let Some(row) = rows.next()? {
        let preview: String = row.get(1)?;
        let indexed = if let Some(name) = row.get::<_, Option<String>>(2)? {
            // A damaged object must not expose its title or prevent access to
            // unrelated clips. Doctor still checks the original reference.
            if let Some(codec) = row.get::<_, Option<String>>(4)?
                && matches!(codec.as_str(), "zstd" | "raw")
                && let Ok(hash) = blake3::Hash::from_hex(row.get::<_, String>(3)?)
                && let Ok(bytes) = blob::text_prefix(&blob::path(root, &hash, &codec), &codec)
            {
                searchable(body(&name, &bytes), &preview, PrivacyRules::standard())
            } else {
                Some(String::new())
            }
        } else {
            detect_sensitive(&preview).map(|_| String::new())
        };
        if let Some(text) = indexed {
            update.execute(params![text, row.get::<_, i64>(0)?])?;
        }
    }
    Ok(())
}
