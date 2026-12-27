//! Non-Ditto sources share the store's import map and yield the writer between batches.
use std::{
    fs,
    io::{self, BufRead, Read},
    path::Path,
    time::UNIX_EPOCH,
};

use clip_core::{
    model::{ClipItem, GroupNode},
    policy::{HISTORY_FORMAT, PrivacyRules, excludes_capture},
    privacy::{self, SensitivePolicy},
};
use clip_store::{Store, import::SourceRow};

use crate::{
    HistorySource, ImportError, PAGE_BYTES, PAGE_SIZE, Progress, Result, copyq, exchange, foreign,
    pipeline::{self, Page, Pending},
    source,
};

pub(crate) const MAX_IMPORT_BYTES: usize = 25 * 1024 * 1024;

pub(crate) fn file_identity_with_name(
    hash: &mut blake3::Hasher,
    path: &Path,
    name: &[u8],
) -> Result<i64> {
    let meta = fs::metadata(path)?;
    hash.update(name);
    hash.update(&meta.len().to_le_bytes());
    let modified = meta
        .modified()?
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    hash.update(&modified.as_nanos().to_le_bytes());
    Ok(i64::try_from(modified.as_millis()).unwrap_or(i64::MAX))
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
    progress: impl FnMut(&Progress),
) -> Result<Progress> {
    import_with_rules(
        kind,
        path,
        output,
        limit,
        PrivacyRules::standard(),
        progress,
    )
}

pub fn import_with_rules(
    kind: ImportKind,
    path: &Path,
    output: &Path,
    limit: Option<usize>,
    rules: &PrivacyRules,
    mut progress: impl FnMut(&Progress),
) -> Result<Progress> {
    // Check source aliases, journals and schema before creating a destination.
    let input = Opened::open(kind, path, output, rules)?;
    pipeline::stream(
        move |_| Ok(input),
        &mut Store::open(output)?,
        limit,
        |p, _| {
            if let Some(p) = p
                && (kind != ImportKind::Ditto || p.batches > 0)
            {
                progress(p);
            }
            true
        },
    )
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
/// source batch. The writer can service foreground work at either boundary.
pub fn import_into_scheduled(
    kind: ImportKind,
    path: &Path,
    store: &mut Store,
    limit: Option<usize>,
    checkpoint: impl FnMut(Option<&Progress>, &mut Store) -> bool,
) -> Result<Progress> {
    let rules = store.privacy_rules().clone();
    pipeline::stream(
        move |dir| Opened::open(kind, path, dir, &rules),
        store,
        limit,
        checkpoint,
    )
}

pub(super) enum Opened {
    Ditto(Box<source::Source>),
    Other(Input),
}

impl Opened {
    fn open(kind: ImportKind, path: &Path, output: &Path, rules: &PrivacyRules) -> Result<Self> {
        if kind == ImportKind::Ditto {
            return Ok(Self::Ditto(Box::new(source::Source::open(path, output)?)));
        }
        Ok(Self::Other(Input::open(kind, path, output, rules)?))
    }

    pub(super) fn interrupt(&self) -> Option<rusqlite::InterruptHandle> {
        match self {
            Self::Ditto(source) => Some(source.db.get_interrupt_handle()),
            Self::Other(Input {
                data: SourceData::Sqlite(db),
                ..
            }) => Some(db.get_interrupt_handle()),
            _ => None,
        }
    }
}

pub(super) enum Record {
    Group(i64, GroupNode, i64),
    Clip(i64, Box<ClipItem>),
    Skipped(Skip),
}

pub(super) enum Skip {
    Invalid,
    MissingAsset,
    CorruptAsset,
    Private,
    Group,
}

enum SourceData {
    Sqlite(rusqlite::Connection),
    CopyQ(Vec<std::path::PathBuf>, i64),
    Jsonl,
}

pub(super) struct Input {
    path: std::path::PathBuf,
    kind: ImportKind,
    data: SourceData,
    pub(super) key: String,
    pub(super) rules: PrivacyRules,
}

impl Input {
    fn open(kind: ImportKind, path: &Path, output: &Path, rules: &PrivacyRules) -> Result<Self> {
        let canonical = path.canonicalize()?;
        let (data, key) = if matches!(kind, ImportKind::EcoPaste | ImportKind::ClipboardX) {
            let (db, key) = source::snapshot(&canonical, output)?;
            (SourceData::Sqlite(db), key)
        } else {
            let mut hash = blake3::Hasher::new();
            let mut identify =
                |p: &Path| file_identity_with_name(&mut hash, p, p.as_os_str().as_encoded_bytes());
            let data = if kind == ImportKind::CopyQ {
                let files = copyq::files(&canonical)?;
                source::check_destination(files.iter().map(|p| p.as_path()), output)?;
                // The same metadata defines both source identity and newest-first ordering.
                let mut latest_ms = 0;
                for file in &files {
                    latest_ms = latest_ms.max(identify(file)?);
                }
                SourceData::CopyQ(files, latest_ms)
            } else {
                source::check_destination([canonical.as_path()], output)?;
                if !canonical.is_file() {
                    return Err(ImportError::InvalidPath);
                }
                identify(&canonical)?;
                SourceData::Jsonl
            };
            (data, hash.finalize().to_hex().to_string())
        };
        Ok(Self {
            path: canonical,
            kind,
            data,
            key: format!("{kind:?}:{key}"),
            rules: rules.clone(),
        })
    }
}

pub(super) struct Reader<'a> {
    pub input: &'a Input,
    pub stage: &'a clip_store::import::ImportPreparation,
}

impl HistorySource for Reader<'_> {
    type Batch = Option<Page>;

    fn key(&self) -> &str {
        &self.input.key
    }

    fn scan(
        &mut self,
        limit: Option<usize>,
        send: &mut dyn FnMut(Self::Batch) -> Result<()>,
    ) -> Result<()> {
        if limit == Some(0) {
            return Ok(());
        }
        let mut page = Page::default();
        let mut scanned = 0usize;
        let mut groups_pending = false;
        let mut emit = |record: Record| {
            let pending = match record {
                Record::Group(id, group, created) => {
                    Some(Pending::Group(row(-id, group.parent_id), group, created))
                }
                Record::Clip(id, mut item) => {
                    scanned += 1;
                    Some(Pending::Exchange {
                        row: row(id, item.group_id.take()),
                        item,
                        repair: false,
                    })
                }
                Record::Skipped(Skip::Group) => {
                    page.skipped_groups += 1;
                    return Ok(true);
                }
                Record::Skipped(reason) => {
                    scanned += 1;
                    match reason {
                        Skip::MissingAsset => page.missing_assets += 1,
                        Skip::CorruptAsset => page.corrupt_assets += 1,
                        Skip::Private => page.privacy_skipped += 1,
                        _ => {}
                    }
                    None
                }
            };
            let size = pending.as_ref().map_or(0, Pending::pending_bytes);
            if page.bytes.saturating_add(size) > PAGE_BYTES && !page.is_empty() {
                send(Some(page.take()))?;
            }
            if let Some(record) = pending {
                if matches!(record, Pending::Group(..)) {
                    groups_pending = true;
                } else if groups_pending {
                    page.link = true;
                    groups_pending = false;
                }
                page.records.push(record);
            } else {
                page.skipped += 1;
            }
            page.bytes = page.bytes.saturating_add(size);
            let more = limit.is_none_or(|n| scanned < n);
            if !more
                || page.records.len() + page.skipped as usize >= PAGE_SIZE
                || page.bytes >= PAGE_BYTES
            {
                send(Some(page.take()))?;
            }
            Ok(more)
        };
        let mut id = 0;
        let mut push = |item: Option<ClipItem>| {
            id += 1;
            emit(item.map_or(Record::Skipped(Skip::Invalid), |v| {
                Record::Clip(id, Box::new(v))
            }))
        };
        let input = self.input;
        match &input.data {
            SourceData::Jsonl => exchange::read(&input.path, &input.rules, self.stage, &mut emit)?,
            SourceData::Sqlite(db) => foreign::read(db, &input.path, input.kind, &mut push)?,
            SourceData::CopyQ(files, latest_ms) => copyq::read(files, *latest_ms, &mut push)?,
        }
        page.link |= groups_pending;
        if !page.is_empty() || page.link {
            send(Some(page))?;
        }
        Ok(())
    }
}

pub(super) fn metadata(item: &ClipItem) -> impl Iterator<Item = &str> {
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

pub(super) fn ordinary(mut item: Box<ClipItem>, rules: &PrivacyRules) -> Option<Box<ClipItem>> {
    if metadata(&item).any(|s| rules.detect(s).is_some())
        || item.formats.is_empty()
        || item.formats.iter().any(|f| {
            !valid_format_name(&f.name)
                || rules.detect(&f.name).is_some()
                || excludes_capture(&f.name)
                || (f.name.eq_ignore_ascii_case(HISTORY_FORMAT) && f.data != 1u32.to_le_bytes())
        })
    {
        privacy::wipe(&mut item);
        return None;
    }
    privacy::classify_with(item, SensitivePolicy::Skip, rules).ok()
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
