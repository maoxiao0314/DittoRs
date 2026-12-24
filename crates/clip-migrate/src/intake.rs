//! Non-Ditto sources share the store's import map and yield the writer between batches.
use std::{
    fs,
    io::{self, BufRead, Read},
    path::Path,
    time::UNIX_EPOCH,
};

use clip_core::{
    model::{ClipItem, GroupNode},
    policy::{HISTORY_FORMAT, detect_sensitive, excludes_capture},
    privacy::{self, SensitivePolicy},
};
use clip_store::{Store, import::SourceRow};

use crate::{
    ImportError, PAGE_BYTES, PAGE_SIZE, Progress, Result, copyq, exchange, foreign, source,
};

pub(crate) const MAX_IMPORT_BYTES: usize = 25 * 1024 * 1024;

pub(crate) fn file_identity_with_name(
    hash: &mut blake3::Hasher,
    path: &Path,
    name: &[u8],
) -> Result<()> {
    let meta = fs::metadata(path)?;
    hash.update(name);
    hash.update(&meta.len().to_le_bytes());
    hash.update(
        &meta
            .modified()?
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
            .to_le_bytes(),
    );
    Ok(())
}

pub(crate) fn valid_format_name(name: &str) -> bool {
    !name.trim().is_empty() && !name.contains('\0') && name.encode_utf16().count() <= 255
}

/// Read one line up to `limit` bytes. Returns `Ok(None)` at EOF, `Ok(Some(true))`
/// when the complete line fits, or `Ok(Some(false))` after draining an overlong line.
pub(crate) fn read_bounded_line(
    reader: &mut impl BufRead,
    buf: &mut Vec<u8>,
    limit: u64,
) -> io::Result<Option<bool>> {
    buf.clear();
    let n = reader.by_ref().take(limit + 1).read_until(b'\n', buf)?;
    if n == 0 {
        return Ok(None);
    }
    if n as u64 > limit {
        if !buf.ends_with(b"\n") {
            reader.skip_until(b'\n')?;
        }
        return Ok(Some(false));
    }
    Ok(Some(true))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportKind {
    Ditto,
    Jsonl,
    CopyQ,
    EcoPaste,
    ClipboardX,
}

pub fn import(
    kind: ImportKind,
    path: &Path,
    output: &Path,
    limit: Option<usize>,
    mut progress: impl FnMut(&Progress),
) -> Result<Progress> {
    if kind == ImportKind::Ditto {
        return crate::import_ditto(path, output, limit, progress);
    }
    let input = Input::open(kind, path, output)?;
    input.run(&mut Store::open(output)?, limit, |p, _| {
        progress(p);
        true
    })
}

pub fn import_into(
    kind: ImportKind,
    path: &Path,
    store: &mut Store,
    limit: Option<usize>,
    mut checkpoint: impl FnMut(&Progress, &mut Store) -> bool,
) -> Result<Progress> {
    import_into_scheduled(kind, path, store, limit, |p, db| {
        p.is_none_or(|p| checkpoint(p, db))
    })
}

/// Called with Some after successful commits and None while preparing a
/// Ditto batch. The writer can service foreground work at either boundary.
pub fn import_into_scheduled(
    kind: ImportKind,
    path: &Path,
    store: &mut Store,
    limit: Option<usize>,
    mut checkpoint: impl FnMut(Option<&Progress>, &mut Store) -> bool,
) -> Result<Progress> {
    if kind == ImportKind::Ditto {
        return crate::stream(
            |dir| source::Source::open(path, dir),
            store,
            limit,
            checkpoint,
        );
    }
    Input::open(kind, path, store.directory())?.run(store, limit, |p, db| checkpoint(Some(p), db))
}

pub(super) enum Record {
    Group(i64, GroupNode, i64),
    Clip(i64, Box<ClipItem>),
    Skipped,
}

enum SourceData {
    Sqlite(rusqlite::Connection),
    CopyQ(Vec<std::path::PathBuf>),
    Jsonl,
}

struct Input<'a> {
    path: &'a Path,
    kind: ImportKind,
    data: SourceData,
    key: String,
}

impl<'a> Input<'a> {
    fn open(kind: ImportKind, path: &'a Path, output: &Path) -> Result<Self> {
        let (data, key) = if matches!(kind, ImportKind::EcoPaste | ImportKind::ClipboardX) {
            let (db, key) = source::snapshot(path, output)?;
            (SourceData::Sqlite(db), key)
        } else {
            let path = path.canonicalize()?;
            source::check_destination(&path, output)?;
            let mut hash = blake3::Hasher::new();
            let mut identify =
                |p: &Path| file_identity_with_name(&mut hash, p, p.as_os_str().as_encoded_bytes());
            let data = if kind == ImportKind::CopyQ {
                let files = copyq::files(&path)?;
                for file in &files {
                    source::check_destination(file, output)?;
                    identify(file)?;
                }
                SourceData::CopyQ(files)
            } else {
                if !path.is_file() {
                    return Err(ImportError::InvalidPath);
                }
                identify(&path)?;
                SourceData::Jsonl
            };
            (data, hash.finalize().to_hex().to_string())
        };
        Ok(Self {
            path,
            kind,
            data,
            key: format!("{kind:?}:{key}"),
        })
    }

    fn run(
        self,
        store: &mut Store,
        limit: Option<usize>,
        mut checkpoint: impl FnMut(&Progress, &mut Store) -> bool,
    ) -> Result<Progress> {
        let mut report = Progress::default();
        if limit == Some(0) {
            return Ok(report);
        }
        let mut pending = Vec::new();
        let mut bytes = 0usize;
        let mut scanned = 0usize;
        let mut groups = false;
        let mut flush = |pending: &mut Vec<Record>, final_batch| {
            if pending.is_empty() && !groups {
                return Ok(());
            }
            save(
                store,
                &self.key,
                pending,
                &mut report,
                &mut groups,
                final_batch,
            )?;
            if !checkpoint(&report, store) {
                return Err(ImportError::Cancelled);
            }
            Ok(())
        };
        let mut emit = |record: Record| {
            let record_bytes = match &record {
                Record::Group(_, group, _) => {
                    group.name.len()
                        + group.color.as_ref().map_or(0, String::len)
                        + group.hotkey.as_ref().map_or(0, String::len)
                }
                Record::Clip(_, item) => {
                    scanned += 1;
                    metadata(item).map(str::len).sum::<usize>()
                        + item.preview_text.len()
                        + item.ocr_text.len()
                        + item.file_paths.len() * size_of::<String>()
                        + item
                            .formats
                            .iter()
                            .map(|f| size_of_val(f) + f.name.len() + f.data.len())
                            .sum::<usize>()
                }
                Record::Skipped => {
                    scanned += 1;
                    0
                }
            };
            if bytes.saturating_add(record_bytes) > PAGE_BYTES && !pending.is_empty() {
                flush(&mut pending, false)?;
                bytes = 0;
            }
            bytes = bytes.saturating_add(record_bytes);
            let more = limit.is_none_or(|n| scanned < n);
            pending.push(record);
            if !more || pending.len() == PAGE_SIZE || bytes >= PAGE_BYTES {
                flush(&mut pending, false)?;
                bytes = 0;
            }
            Ok(more)
        };
        let mut id = 0;
        let mut push = |item: Option<ClipItem>| {
            id += 1;
            emit(item.map_or(Record::Skipped, |v| Record::Clip(id, Box::new(v))))
        };
        match self.data {
            SourceData::Jsonl => exchange::read(self.path, &mut emit)?,
            SourceData::Sqlite(db) => foreign::read(&db, self.path, self.kind, &mut push)?,
            SourceData::CopyQ(files) => copyq::read(&files, &mut push)?,
        }
        flush(&mut pending, true)?;
        store.release_memory()?;
        Ok(report)
    }
}

fn metadata(item: &ClipItem) -> impl Iterator<Item = &str> {
    [
        Some(item.note.as_str()),
        item.source_title.as_deref(),
        item.source_app.as_deref(),
        item.quick_paste_key.as_deref(),
        item.custom_hotkey.as_deref(),
    ]
    .into_iter()
    .flatten()
    .chain(item.file_paths.iter().map(String::as_str))
}

pub(super) fn ordinary(mut item: Box<ClipItem>) -> Option<Box<ClipItem>> {
    if metadata(&item).any(|s| detect_sensitive(s).is_some())
        || item.formats.is_empty()
        || item.formats.iter().any(|f| {
            !valid_format_name(&f.name)
                || detect_sensitive(&f.name).is_some()
                || excludes_capture(&f.name)
                || (f.name.eq_ignore_ascii_case(HISTORY_FORMAT) && f.data != 1u32.to_le_bytes())
        })
    {
        privacy::wipe(&mut item);
        return None;
    }
    privacy::classify(item, SensitivePolicy::Skip).ok()
}

fn row(id: i64, parent: Option<i64>) -> SourceRow {
    // Group and clip identifiers have independent namespaces in the exchange format.
    SourceRow {
        id,
        parent: parent.map(|g| -g),
        metadata: "{}".into(),
        large_fields: vec![],
    }
}

fn save(
    store: &mut Store,
    source: &str,
    pending: &mut Vec<Record>,
    report: &mut Progress,
    groups: &mut bool,
    final_batch: bool,
) -> Result<()> {
    let batch = store.import_batch(source)?;
    for record in pending.drain(..) {
        if let Record::Group(id, group, created) = record {
            *groups = true;
            if !batch.contains(-id)? {
                batch.group(row(-id, group.parent_id), &group, created)?;
            }
            report.groups += 1;
            continue;
        }
        report.scanned += 1;
        let Record::Clip(id, item) = record else {
            report.skipped += 1;
            continue;
        };
        if *groups {
            batch.link_groups()?;
            *groups = false;
        }
        if batch.contains(id)? {
            report.existing += 1;
            continue;
        }
        let Some(mut item) = ordinary(item) else {
            report.skipped += 1;
            continue;
        };
        let count = item.formats.len();
        let sizes = batch.item(row(id, item.group_id.take()), *item)?;
        report.record(count, sizes);
    }
    if final_batch && *groups {
        batch.link_groups()?;
        *groups = false;
    }
    batch.commit()?;
    report.batches += 1;
    Ok(())
}

// A byte limit alone allows millions of tiny arrays to expand into a huge Value tree.
// Bound structural tokens before allocation, excluding punctuation in text clips.
pub(super) fn bounded_json(bytes: &[u8]) -> bool {
    let mut tokens = 0;
    let mut quoted = false;
    let mut input = bytes.iter();
    while let Some(byte) = input.next() {
        match byte {
            b'\\' if quoted => {
                input.next();
            }
            b'"' => quoted = !quoted,
            b'[' | b'{' | b',' | b':' if !quoted => {
                tokens += 1;
                if tokens > 500_000 {
                    return false;
                }
            }
            _ => {}
        }
    }
    true
}
