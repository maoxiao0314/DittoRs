use std::{cell::Cell, collections::HashSet, fs, io::Read, path::Path};

use clip_core::model::{ClipItem, FormatKind, GroupNode, PREVIEW_CHARS};
use clip_store::import::{ImportPreparation, SourceRow};
use rusqlite::{Connection, MAIN_DB, OpenFlags, Row};
use serde::Serialize;
use url::Url;

use crate::{ImportError, PREFIX, Result, i18n};

pub(crate) struct Source {
    pub db: Connection,
    pub key: String,
    pub group_ids: String,
    pub clip_ids: String,
    metadata: String,
    note: &'static str,
    encoding: String,
    formats: String,
    pending_index: Cell<Option<&'static str>>,
}

fn columns(db: &Connection, table: &str) -> rusqlite::Result<HashSet<String>> {
    db.prepare(&format!("PRAGMA table_xinfo({table})"))?
        .query_map([], |row| Ok(row.get::<_, String>(1)?.to_ascii_lowercase()))?
        .collect()
}

// Incremental blob reads always address the physical row, even when a
// declared column shadows one of SQLite's three implicit aliases.
fn row_alias(columns: &HashSet<String>) -> Result<&'static str> {
    ["rowid", "_rowid_", "oid"]
        .into_iter()
        .find(|&name| !columns.contains(name))
        .ok_or(ImportError::Schema(i18n::required_fields()))
}

fn snapshot_uri(mut url: Url) -> String {
    url.set_query(Some("mode=ro&immutable=1"));
    // SQLite accepts an empty authority. Keep the UNC server in the path instead.
    let unc = url.has_host();
    let mut uri = String::from(url);
    if unc {
        uri.insert_str("file://".len(), "//");
    }
    uri
}

// Avoid keeping an open file descriptor per pack on large Unix profiles.
#[cfg(unix)]
fn file_id(path: &Path) -> std::io::Result<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    let meta = fs::metadata(path)?;
    Ok((meta.dev(), meta.ino()))
}

#[cfg(not(unix))]
fn file_id(path: &Path) -> std::io::Result<same_file::Handle> {
    same_file::Handle::from_path(path)
}

pub(super) fn check_destination<'a>(
    paths: impl IntoIterator<Item = &'a Path>,
    output: &Path,
) -> Result<()> {
    // An offline backup must never be inside the area swept on resume.
    let staging = output.join("import-staging");
    let staging = staging
        .try_exists()?
        .then(|| staging.canonicalize())
        .transpose()?;
    let mut targets = HashSet::new();
    for target in clip_store::profile::history_files(output)? {
        match file_id(&target) {
            Ok(id) => {
                targets.insert(id);
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
    }
    // Sources are canonical paths, or regular files directly under a canonical CopyQ directory.
    for path in paths {
        if staging.as_ref().is_some_and(|dir| path.starts_with(dir))
            || (!targets.is_empty() && targets.contains(&file_id(path)?))
        {
            return Err(ImportError::SameFile);
        }
    }
    Ok(())
}

pub(super) fn snapshot(path: &Path, output: &Path) -> Result<(Connection, String)> {
    let path = fs::canonicalize(path)?;
    check_destination([path.as_path()], output)?;
    // immutable=1 is for offline snapshots. A pending WAL may contain newer committed rows.
    let mut wal = path.as_os_str().to_owned();
    wal.push("-wal");
    if Path::new(&wal).try_exists()? && fs::metadata(&wal)?.len() != 0 {
        return Err(ImportError::PendingWal);
    }
    // immutable=1 also ignores rollback journals. PERSIST leaves a zeroed header.
    let mut journal = path.as_os_str().to_owned();
    journal.push("-journal");
    if Path::new(&journal).try_exists()? && fs::metadata(&journal)?.len() > 512 {
        let mut first = [0];
        fs::File::open(journal)?.read_exact(&mut first)?;
        if first[0] != 0 {
            return Err(ImportError::PendingJournal);
        }
    }
    let uri = Url::from_file_path(&path).map_err(|_| ImportError::InvalidPath)?;
    let mut identity = blake3::Hasher::new();
    crate::intake::file_identity_with_name(&mut identity, &path, uri.as_str().as_bytes())?;
    let key = identity.finalize().to_hex().to_string();
    let db = Connection::open_with_flags(
        snapshot_uri(uri),
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI,
    )?;
    db.execute_batch(
        "PRAGMA query_only=ON; PRAGMA trusted_schema=OFF; PRAGMA cache_size=-4096;
             PRAGMA mmap_size=0; PRAGMA temp_store=FILE;",
    )?;
    Ok((db, key))
}

impl Source {
    pub fn open(path: &Path, output: &Path) -> Result<Self> {
        let (db, key) = snapshot(path, output)?;
        // Streamed Ditto BLOB pages are consumed once. Leave room for both
        // pending batches instead of caching several MiB of read-back data.
        db.execute_batch("PRAGMA cache_size=-512")?;
        let main = columns(&db, "Main")?;
        let data = columns(&db, "Data")?;
        if !main.contains("lid") || !data.contains("lparentid") || !data.contains("oodata") {
            return Err(ImportError::Schema(i18n::required_fields()));
        }
        let main_row = row_alias(&main)?;
        let data_row = row_alias(&data)?;
        let col = |name: &'static str| {
            if main.contains(&name.to_ascii_lowercase()) {
                name
            } else {
                "NULL"
            }
        };
        let is_group = col("bIsGroup");
        let date = col("lDate");
        // Only IDs and dates can enter the sort, never mText or Data.ooData.
        let group_ids = format!("SELECT {main_row},lID FROM Main WHERE coalesce({is_group},0)<>0");
        let clip_ids = format!(
            "SELECT {main_row},lID FROM Main WHERE coalesce({is_group},0)=0
            ORDER BY coalesce({date},0) DESC, lID DESC LIMIT ?"
        );
        let note = ["note", "mNote", "notes"]
            .into_iter()
            .find(|key| col(key) != "NULL")
            .unwrap_or("NULL");
        let fields = [
            "lID",
            "lParentID",
            "lDate",
            "lastPasteDate",
            "lShortCut",
            "lDontAutoDelete",
            "clipOrder",
            "clipGroupOrder",
            "stickyClipOrder",
            "stickyClipGroupOrder",
            "globalShortCut",
            "MoveToGroupShortCut",
            "GlobalMoveToGroupShortCut",
            "CRC",
            "lDataID",
        ];
        let projection = fields
            .map(|name| format!("{} AS [{name}]", col(name)))
            .join(",");
        // octet_length reads the record header. Leave oversized TEXT fields for incremental I/O,
        // while keeping non-TEXT values intact so Entry::from_row rejects them consistently.
        let text = [
            ("mText", col("mText")),
            ("QuickPasteText", col("QuickPasteText")),
            ("note", note),
        ]
        .map(|(alias, field)| {
            format!(
                "CASE WHEN typeof({field})='text' AND octet_length({field})>{PREFIX} THEN NULL ELSE {field} END AS {alias},
                 coalesce(typeof({field})='text' AND octet_length({field})>{PREFIX},0) AS large_{alias}"
            )
        })
        .join(",");
        let metadata = format!("SELECT {projection}, {text} FROM Main WHERE {main_row}=?");
        let encoding = db.query_row("PRAGMA encoding", [], |r| r.get(0))?;
        // Ditto normally stores the registered name directly. Types is a preferences
        // table, not a whitelist: preserve every private format even when absent there.
        let mut names = Vec::new();
        if data.contains("strclipboardformat") {
            names.push("nullif(d.strClipBoardFormat,'')");
        }
        if data.contains("ltypeid") {
            let types = columns(&db, "Types")?;
            if types.contains("lid") && types.contains("typetext") {
                names.push("(SELECT TypeText FROM Types t WHERE t.lID=d.lTypeID)");
            }
        }
        if names.is_empty() {
            return Err(ImportError::Schema(i18n::format_missing()));
        }
        let order = if data.contains("lid") {
            "lID"
        } else {
            data_row
        };
        // SQLite can only seek by parent if the leading index key uses the
        // same collation as the column in the equality predicate.
        let (_, collation, ..) = db.column_metadata(Some("main"), "Data", "lParentID")?;
        let indexed = db
            .prepare(
                "SELECT 1 FROM pragma_index_list('Data') i JOIN pragma_index_xinfo(i.name) c
                 WHERE i.partial=0 AND c.seqno=0 AND c.name='lParentID' COLLATE NOCASE
                   AND c.coll=? COLLATE NOCASE",
            )?
            .exists([collation
                .as_deref()
                .and_then(|s| s.to_str().ok())
                .unwrap_or("BINARY")])?;
        let predicate = if indexed {
            "d.lParentID=?".to_owned()
        } else {
            format!("d.{data_row} IN (SELECT rid FROM temp.ditto_parents WHERE parent=?)")
        };
        // Return short text payloads with the format header. Keep large
        // payloads out of the sort and read them via incremental blob I/O.
        let formats = format!(
            "SELECT d.{data_row}, coalesce({},''), typeof(d.ooData)='blob',
                    CASE WHEN octet_length(d.ooData)<=4096 THEN d.ooData END FROM Data d
             WHERE {predicate} ORDER BY d.{order} DESC",
            names.join(",")
        );
        Ok(Self {
            db,
            key,
            group_ids,
            clip_ids,
            metadata,
            note,
            encoding,
            formats,
            pending_index: Cell::new((!indexed).then_some(data_row)),
        })
    }

    pub fn formats(&self) -> Result<rusqlite::CachedStatement<'_>> {
        // Old snapshots may lack a parent index. Build one compact WITHOUT ROWID
        // covering lookup table once, with an 8 MiB temp cache to avoid thrashing.
        if let Some(row) = self.pending_index.get() {
            let result = self.db.execute_batch(&format!(
                "PRAGMA query_only=OFF;
                 PRAGMA temp.cache_size=-8192;
                 CREATE TEMP TABLE ditto_parents(
                     parent INTEGER,
                     rid INTEGER NOT NULL,
                     PRIMARY KEY(parent, rid)
                 ) WITHOUT ROWID;
                 INSERT INTO temp.ditto_parents(parent, rid)
                     SELECT lParentID, {row} FROM main.Data WHERE lParentID IS NOT NULL;"
            ));
            self.db.execute_batch("PRAGMA query_only=ON")?;
            result.map_err(ImportError::Lookup)?;
            self.pending_index.set(None);
        }
        Ok(self.db.prepare_cached(&self.formats)?)
    }

    pub fn entry(
        &self,
        row_id: i64,
        batch: &ImportPreparation,
        reserve: &mut impl FnMut(usize) -> Result<()>,
    ) -> Result<Entry> {
        let mut stmt = self.db.prepare_cached(&self.metadata)?;
        let mut rows = stmt.query([row_id])?;
        let row = rows.next()?.ok_or(rusqlite::Error::QueryReturnedNoRows)?;
        let id = row.get(0)?;
        let mut entry = Entry::from_row(id, row, &self.encoding)?;
        // Projection columns 15..=20: mText(15), large_mText(16), QuickPasteText(17),
        // large_QuickPasteText(18), note(19), large_note(20).
        for (flag_idx, field) in [(16, "mText"), (18, "QuickPasteText"), (20, self.note)] {
            if !row.get::<_, bool>(flag_idx)? {
                continue;
            }
            let blob = self.db.blob_open(MAIN_DB, "Main", field, row_id, true)?;
            reserve(blob.len())?;
            let mut prefix = [0; 4 * PREVIEW_CHARS];
            blob.read_at_exact(&mut prefix, 0)?;
            let text = match self.encoding.as_str() {
                "UTF-16le" | "UTF-16be" => {
                    let decode = if self.encoding == "UTF-16le" {
                        u16::from_le_bytes
                    } else {
                        u16::from_be_bytes
                    };
                    char::decode_utf16(prefix.as_chunks::<2>().0.iter().copied().map(decode))
                        .take(PREVIEW_CHARS)
                        .map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER))
                        .collect()
                }
                _ => String::from_utf8_lossy(&prefix)
                    .chars()
                    .take(PREVIEW_CHARS)
                    .collect(),
            };
            match field {
                "mText" => entry.item.preview_text = text,
                "QuickPasteText" => entry.item.quick_paste_key = Some(text),
                _ => entry.item.note = text,
            }
            entry.source.large_fields.push(batch.stage(
                field.to_owned(),
                None,
                blob.len(),
                blob,
            )?);
        }
        Ok(entry)
    }
}

pub(crate) struct Entry {
    pub source: SourceRow,
    pub item: ClipItem,
    pub order: f64,
    pub data_id: Option<i64>,
}

fn millis(seconds: i64) -> rusqlite::Result<i64> {
    seconds
        .checked_mul(1000)
        .ok_or(rusqlite::Error::IntegralValueOutOfRange(2, seconds))
}

fn sticky(value: Option<f64>) -> Option<f64> {
    value.filter(|&n| n.is_finite() && n != -2147483647.0 && n != 0.0)
}

#[derive(Serialize)]
struct EntryMeta<'a> {
    #[serde(rename = "mText", skip_serializing_if = "Option::is_none")]
    full_title: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    note: Option<&'a str>,
    #[serde(rename = "CRC", skip_serializing_if = "Option::is_none")]
    crc: Option<i64>,
    #[serde(
        rename = "GlobalMoveToGroupShortCut",
        skip_serializing_if = "Option::is_none"
    )]
    global_move_to_group_short_cut: Option<i64>,
    #[serde(
        rename = "MoveToGroupShortCut",
        skip_serializing_if = "Option::is_none"
    )]
    move_to_group_short_cut: Option<i64>,
    #[serde(rename = "QuickPasteText", skip_serializing_if = "Option::is_none")]
    quick_paste_text: Option<&'a str>,
    #[serde(rename = "clipGroupOrder", skip_serializing_if = "Option::is_none")]
    clip_group_order: Option<f64>,
    #[serde(rename = "clipOrder", skip_serializing_if = "Option::is_none")]
    clip_order: Option<f64>,
    encoding: &'a str,
    #[serde(rename = "globalShortCut", skip_serializing_if = "Option::is_none")]
    global_short_cut: Option<i64>,
    #[serde(rename = "lShortCut", skip_serializing_if = "Option::is_none")]
    l_short_cut: Option<i64>,
    #[serde(
        rename = "stickyClipGroupOrder",
        skip_serializing_if = "Option::is_none"
    )]
    sticky_clip_group_order: Option<f64>,
    #[serde(rename = "stickyClipOrder", skip_serializing_if = "Option::is_none")]
    sticky_clip_order: Option<f64>,
}

impl Entry {
    fn from_row(id: i64, r: &Row<'_>, encoding: &str) -> rusqlite::Result<Self> {
        // Positional column indices matching `fields` (0..15) + text/large pairs (15..21).
        let parent = r.get::<_, Option<i64>>(1)?.filter(|&id| id > 0);
        let created_at_ms = millis(r.get::<_, Option<i64>>(2)?.unwrap_or(0))?;
        let last_used_at_ms = r
            .get::<_, Option<i64>>(3)?
            .filter(|&n| n > 0)
            .map(millis)
            .transpose()?
            .unwrap_or(created_at_ms);
        let shortcut = r.get::<_, Option<i64>>(4)?;
        let dont_auto_delete = r.get::<_, Option<i64>>(5)?.unwrap_or(0) != 0;
        let order = r.get::<_, Option<f64>>(6)?.filter(|n| n.is_finite());
        let group_order = r.get::<_, Option<f64>>(7)?.filter(|n| n.is_finite());
        let global = r.get::<_, Option<f64>>(8)?;
        let grouped = r.get::<_, Option<f64>>(9)?;
        let pin = parent.and(sticky(grouped)).or_else(|| sticky(global));
        let text = r.get::<_, Option<String>>(15)?.unwrap_or_default();
        let quick = r.get::<_, Option<String>>(17)?;
        let note = r.get::<_, Option<String>>(19)?.unwrap_or_default();
        let metadata = serde_json::to_string(&EntryMeta {
            // The list caps mText at PREVIEW_CHARS, and GroupNode has no note.
            // Larger source fields are already streamed into separate assets.
            full_title: (text.len() > PREVIEW_CHARS && text.chars().nth(PREVIEW_CHARS).is_some())
                .then_some(text.as_str()),
            note: (!note.is_empty()).then_some(note.as_str()),
            crc: r.get(13)?,
            global_move_to_group_short_cut: r.get(12)?,
            move_to_group_short_cut: r.get(11)?,
            quick_paste_text: quick.as_deref().filter(|s| !s.is_empty()),
            clip_group_order: group_order,
            clip_order: order,
            encoding,
            global_short_cut: r.get(10)?,
            l_short_cut: shortcut,
            sticky_clip_group_order: grouped,
            sticky_clip_order: global,
        })
        .unwrap_or_else(|_| "{}".into());
        Ok(Self {
            source: SourceRow {
                id,
                parent,
                metadata,
                large_fields: Vec::new(),
            },
            data_id: r.get::<_, Option<i64>>(14)?.filter(|&n| n > 0),
            order: parent.and(group_order).or(order).unwrap_or(0.0),
            item: ClipItem {
                primary_kind: FormatKind::Custom,
                preview_text: text,
                note,
                quick_paste_key: quick.filter(|s| !s.is_empty()),
                custom_hotkey: shortcut.filter(|&n| n != 0).map(|n| n.to_string()),
                is_sticky: pin.is_some(),
                sticky_order: pin.unwrap_or(0.0),
                dont_auto_delete,
                created_at_ms,
                last_used_at_ms,
                ..Default::default()
            },
        })
    }

    pub fn group(self) -> (SourceRow, GroupNode) {
        (
            self.source,
            GroupNode {
                name: self.item.preview_text,
                sort_order: self.order,
                hotkey: self.item.custom_hotkey,
                ..Default::default()
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{Connection, Source, Url, snapshot_uri};

    #[test]
    fn parent_lookup_avoids_scans_when_index_collation_differs() -> super::Result<()> {
        for (column, index, needs_temp) in [
            ("BINARY", "BINARY", false),
            ("BINARY", "NOCASE", true),
            ("NOCASE", "NOCASE", false),
        ] {
            let dir = tempfile::tempdir()?;
            let path = dir.path().join("Ditto.db");
            Connection::open(&path)?.execute_batch(&format!(
                "CREATE TABLE Main(lID INTEGER);
                 CREATE TABLE Data(lParentID INTEGER COLLATE {column}, strClipBoardFormat TEXT, ooData BLOB);
                 INSERT INTO Data VALUES (1,'a',X'01'), (2,'b',X'02'), (3,'c',X'03');
                 CREATE INDEX parents ON Data(lParentID COLLATE {index});"
            ))?;
            let source = Source::open(&path, &dir.path().join("out"))?;
            let mut stmt = source.formats()?;
            let formats = stmt
                .query_map([2], |row| row.get::<_, String>(1))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            assert_eq!(formats, ["b"]);
            assert_eq!(
                stmt.get_status(rusqlite::StatementStatus::FullscanStep),
                0,
                "{index}"
            );
            assert_eq!(
                source
                    .db
                    .table_exists(Some(rusqlite::TEMP_DB), c"ditto_parents")?,
                needs_temp
            );
        }
        Ok(())
    }

    #[test]
    fn sqlite_snapshot_uri_keeps_unc_hosts_in_the_path() {
        for (input, expected) in [
            (
                "file://fileserver/Backups/Ditto%20%23.db",
                "file:////fileserver/Backups/Ditto%20%23.db",
            ),
            (
                "file:///C:/Backup/Ditto%3F.db",
                "file:///C:/Backup/Ditto%3F.db",
            ),
            ("file:///data/a%25.db", "file:///data/a%25.db"),
        ] {
            assert_eq!(
                snapshot_uri(Url::parse(input).unwrap()),
                format!("{expected}?mode=ro&immutable=1")
            );
        }
    }
}

#[cfg(test)]
mod preparation_tests {
    use super::*;
    use crate::{
        Ditto, HistorySource, ImportError, import_ditto, intake::Opened, pipeline::stream,
    };
    use clip_store::Store;
    use rusqlite::functions::FunctionFlags;
    use std::{sync::mpsc, time::Duration};

    fn fixture(path: &Path) -> Result<()> {
        Connection::open(path)?.execute_batch(
            "CREATE TABLE Main(lID INTEGER PRIMARY KEY);
             CREATE TABLE Data(lParentID INTEGER,strClipBoardFormat TEXT,ooData BLOB);
             INSERT INTO Main VALUES (1);
             INSERT INTO Data VALUES(1,'custom',X'0102');",
        )?;
        Ok(())
    }

    #[test]
    fn retry_repairs_legacy_external_unicode_and_inline_metadata() -> Result<()> {
        let root = tempfile::tempdir()?;
        let input = root.path().join("Ditto.db");
        let output = root.path().join("profile");
        let db = Connection::open(&input)?;
        db.execute_batch(
            "CREATE TABLE Main(lID INTEGER PRIMARY KEY, mText TEXT, mNote TEXT);
             CREATE TABLE Data(lParentID INTEGER, strClipBoardFormat TEXT, ooData BLOB);
             INSERT INTO Main VALUES(1,'中',NULL),(2,'中',printf('%070000d',0));
             INSERT INTO Data SELECT lID,'CF_UNICODETEXT',X'2D4E0000' FROM Main;",
        )?;
        drop(db);

        // Older imports stored even a single canonical Unicode format in CAS.
        let source = Source::open(&input, &output)?;
        let mut store = Store::open(&output)?;
        let batch = store.import_batch(&source.key)?;
        let mut item = ClipItem::text("中");
        let f = item.formats.remove(0);
        let staged = batch.stage(f.name, f.win_format_id, f.data.len(), f.data.as_slice())?;
        batch.clip(
            SourceRow {
                id: 1,
                parent: None,
                metadata: "{}".into(),
                large_fields: vec![],
            },
            item,
            vec![staged],
        )?;
        batch.commit()?;
        drop(source);
        let first = import_ditto(&input, &output, None, |_| {})?;
        assert_eq!((first.existing, first.imported), (1, 1));
        let db = Connection::open(output.join("history.db"))?;
        let hashes = db
            .prepare("SELECT hash,compression FROM blobs")?
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        assert_eq!(hashes.len(), 2);
        let mut files = vec![];
        for (hash, codec) in hashes {
            let ext = if codec == "raw" { "raw" } else { "zst" };
            let path = output
                .join("blobs")
                .join(&hash[..2])
                .join(&hash[2..4])
                .join(format!("{hash}.{ext}"));
            // Reconstruct the loose layout produced by a v1 importer, including
            // the original encoded bytes. Exercise missing and truncated repairs.
            let (pack, offset, len): (i64, i64, i64) = db.query_row(
                "SELECT pack_id,pack_offset,stored_size FROM blobs WHERE hash=?",
                [&hash],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )?;
            let slab = fs::read(output.join("blobs").join(format!("pack-{pack:06}.dtp")))?;
            let bytes = slab[offset as usize + 53..(offset + 53 + len) as usize].to_vec();
            fs::create_dir_all(path.parent().unwrap())?;
            fs::write(&path, &bytes)?;
            db.execute(
                "UPDATE blobs SET pack_id=NULL,pack_offset=NULL WHERE hash=?",
                [&hash],
            )?;
            if files.is_empty() {
                fs::remove_file(&path)?;
            } else {
                fs::write(&path, [])?;
            }
            files.push((path, bytes));
        }
        let retry = import_ditto(&input, &output, None, |_| {})?;
        assert_eq!((retry.existing, retry.imported), (2, 0));
        for (path, bytes) in files {
            assert_eq!(fs::read(path)?, bytes);
        }
        assert_eq!(store.formats(1)?[0].data, [45, 78, 0, 0]);
        assert_eq!(store.formats(2)?[0].data, [45, 78, 0, 0]);
        assert_eq!(store.reader()?.stats()?.references, 2);
        Ok(())
    }

    #[test]
    fn retry_never_opens_formats_or_builds_parent_index() -> Result<()> {
        let root = tempfile::tempdir()?;
        let input = root.path().join("Ditto.db");
        let output = root.path().join("profile");
        fixture(&input)?;
        import_ditto(&input, &output, None, |_| {})?;
        let source = Source::open(&input, &output)?;
        let staging = ImportPreparation::open(&output, &source.key)?;
        Ditto {
            source: &source,
            stage: &staging,
            cancelled: &std::sync::atomic::AtomicBool::new(false),
        }
        .scan(None, &mut |_| Ok(()))?;
        assert!(source.pending_index.get().is_some());
        assert!(
            !source
                .db
                .table_exists(Some(rusqlite::TEMP_DB), c"ditto_parents")?
        );
        Ok(())
    }

    #[test]
    fn oversized_rows_drain_both_sides_of_the_pipeline() -> Result<()> {
        let root = tempfile::tempdir()?;
        let input = root.path().join("Ditto.db");
        let output = root.path().join("profile");
        fixture(&input)?;
        Connection::open(&input)?.execute_batch(
            "INSERT INTO Main VALUES(2),(3);
             INSERT INTO Data VALUES(2,'custom',zeroblob(8388609)),(3,'custom',X'03');",
        )?;
        let source = Source::open(&input, &output)?;
        let _store = Store::open(&output)?;
        let staging = ImportPreparation::open(&output, &source.key)?;
        let mut steps = Vec::new();
        Ditto {
            source: &source,
            stage: &staging,
            cancelled: &std::sync::atomic::AtomicBool::new(false),
        }
        .scan(None, &mut |page| {
            steps.push(page.map(|p| p.records.len()));
            Ok(())
        })?;
        assert_eq!(steps, [Some(0), Some(1), None, Some(1), None, Some(1)]);
        Ok(())
    }

    #[test]
    fn panicking_checkpoint_releases_pending_acknowledgement_and_workspace() -> Result<()> {
        let root = tempfile::tempdir()?;
        let input = root.path().join("Ditto.db");
        let output = root.path().join("profile");
        fixture(&input)?;
        let result = std::panic::catch_unwind(|| {
            import_ditto(&input, &output, None, |_| panic!("test interrupt"))
        });
        assert!(result.is_err());
        assert_eq!(fs::read_dir(output.join("import-staging"))?.count(), 0);
        assert_eq!(import_ditto(&input, &output, None, |_| {})?.existing, 1);
        Ok(())
    }

    #[test]
    fn next_page_prepares_before_checkpoint_and_is_discarded_on_cancel() -> Result<()> {
        let root = tempfile::tempdir()?;
        let input = root.path().join("Ditto.db");
        let output = root.path().join("profile");
        fixture(&input)?;
        Connection::open(&input)?.execute_batch(
            "WITH RECURSIVE n(x) AS (VALUES(2) UNION ALL SELECT x+1 FROM n WHERE x<501)
             INSERT INTO Main SELECT x FROM n;
             INSERT INTO Data SELECT lID,'custom',X'0102' FROM Main WHERE lID>1;
             CREATE INDEX data_parent ON Data(lParentID);",
        )?;
        let mut source = Source::open(&input, &output)?;
        let mut store = Store::open(&output)?;
        let (signal, ready) = mpsc::channel();
        source
            .db
            .create_scalar_function("probe", 1, FunctionFlags::SQLITE_UTF8, move |ctx| {
                let id = ctx.get::<i64>(0)?;
                if id == 1 {
                    let _ = signal.send(());
                }
                Ok(id)
            })?;
        source.metadata = source
            .metadata
            .replace("lID AS [lID]", "probe(lID) AS [lID]");
        let result = stream(
            move |_| Ok(Opened::Ditto(Box::new(source))),
            &mut store,
            None,
            |progress, _| {
                if progress.is_some_and(|p| p.batches == 1) {
                    assert!(ready.recv_timeout(Duration::from_secs(2)).is_ok());
                    return false;
                }
                true
            },
        );
        assert!(matches!(result, Err(ImportError::Cancelled)));
        assert_eq!(store.reader()?.stats()?.clips, 500);
        assert_eq!(fs::read_dir(output.join("import-staging"))?.count(), 0);
        let retry = import_ditto(&input, &output, None, |_| {})?;
        assert_eq!((retry.existing, retry.imported), (500, 1));
        Ok(())
    }

    #[test]
    fn writer_services_foreground_work_while_source_is_blocked() -> Result<()> {
        let root = tempfile::tempdir()?;
        let input = root.path().join("Ditto.db");
        let output = root.path().join("profile");
        fixture(&input)?;
        let mut source = Source::open(&input, &output)?;
        let mut store = Store::open(&output)?;
        let (waiting, started) = mpsc::channel();
        let (release, gate) = mpsc::channel();
        source
            .db
            .create_scalar_function("gate", 0, FunctionFlags::SQLITE_UTF8, move |_| {
                waiting.send(()).unwrap();
                assert!(gate.recv_timeout(Duration::from_secs(5)).is_ok());
                Ok(1)
            })?;
        source.clip_ids = "SELECT rowid,lID FROM Main WHERE gate() LIMIT ?".into();
        let result = stream(
            move |_| Ok(Opened::Ditto(Box::new(source))),
            &mut store,
            None,
            |progress, writer| {
                if progress.is_none() && started.try_recv().is_ok() {
                    writer
                        .insert_batch(&[ClipItem::text("foreground")])
                        .unwrap();
                    release.send(()).unwrap();
                    return false;
                }
                true
            },
        );
        assert!(matches!(result, Err(ImportError::Cancelled)));
        assert_eq!(store.reader()?.stats()?.clips, 1);
        assert_eq!(fs::read_dir(output.join("import-staging"))?.count(), 0);
        Ok(())
    }
}
