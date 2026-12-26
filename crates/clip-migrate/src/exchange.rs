//! JSONL v1. One group or clip per line. A format references a raw BLAKE3-named file
//! in the adjacent .assets directory. The manifest is published last.
use std::{
    collections::HashSet,
    fs::File,
    io::{self, BufReader, BufWriter, Read, Write},
    path::{Path, PathBuf},
};

use clip_core::{
    formats,
    model::{ClipFormat, ClipItem, FormatKind, GroupNode, truncate_preview},
    policy::detect_sensitive,
    transform,
};
use clip_store::import::{HistoryEntry, visit_history};
use serde::{Deserialize, Serialize};

use crate::{
    ImportError, Progress, Result,
    intake::{Record, ordinary},
};

const MAX_FORMATS: usize = 1024;
const MAX_LINE: u64 = 16 * 1024 * 1024;
const MAX_ASSETS: u64 = 128 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
struct Asset {
    name: String,
    win_format_id: Option<u32>,
    #[serde(default)]
    priority: i32,
    asset: String,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
struct Line {
    version: Option<u32>,
    id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    group: Option<GroupNode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    created_at_ms: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    item: Option<Box<ClipItem>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    text: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    formats: Vec<Asset>,
}

fn assets(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".assets");
    name.into()
}

fn private_group(group: &GroupNode) -> bool {
    group.name.trim().is_empty()
        || group.name.contains('\0')
        || group.parent_id.is_some_and(|id| id <= 0)
        || [
            &group.name,
            group.color.as_deref().unwrap_or_default(),
            group.hotkey.as_deref().unwrap_or_default(),
        ]
        .iter()
        .any(|s| detect_sensitive(s).is_some())
}

pub fn export_jsonl(dir: &Path, path: &Path) -> Result<Progress> {
    let path = std::path::absolute(path)?;
    let parent = path.parent().ok_or(ImportError::InvalidPath)?;
    let assets = assets(&path);
    if path.try_exists()? || assets.try_exists()? {
        return Err(io::Error::from(io::ErrorKind::AlreadyExists).into());
    }
    let mut output = tempfile::NamedTempFile::new_in(parent)?;
    let mut out = BufWriter::new(output.as_file_mut());
    // Stage assets in a hidden temporary directory and rename atomically on completion
    // so an interrupted export never leaves a partial `.assets` blocking retries.
    let staging = tempfile::Builder::new()
        .prefix(".dittors-assets-")
        .tempdir_in(parent)?;
    let mut p = Progress::default();
    let mut written_assets: HashSet<blake3::Hash> = HashSet::new();
    let mut json_buf = Vec::with_capacity(4096);
    visit_history(dir, MAX_ASSETS, |row| {
        let mut line = Line {
            version: Some(1),
            ..Default::default()
        };
        match row {
            HistoryEntry::Group(id, group, created) => {
                if private_group(&group) {
                    p.skipped_groups += 1;
                    return Ok(());
                }
                line.id = Some(id);
                line.group = Some(group);
                line.created_at_ms = Some(created);
                p.groups += 1;
            }
            HistoryEntry::Clip(id, item) => {
                p.scanned += 1;
                let Some(mut item) = ordinary(item) else {
                    p.skipped += 1;
                    return Ok(());
                };
                line.id = Some(id);
                line.text = transform::plain_text(&item)
                    .ok()
                    .filter(|s| s.len() <= 1024 * 1024);
                if item.formats.len() > MAX_FORMATS {
                    return Err(io::ErrorKind::FileTooLarge.into());
                }
                let mut total = 0;
                for f in item.formats.drain(..) {
                    total += f.data.len() as u64;
                    if total > MAX_ASSETS {
                        return Err(io::ErrorKind::FileTooLarge.into());
                    }
                    let hash = blake3::hash(&f.data);
                    let asset = hash.to_hex().to_string();
                    if written_assets.insert(hash) {
                        File::create_new(staging.path().join(&asset))?.write_all(&f.data)?;
                        p.unique_bytes += f.data.len() as u64;
                    }
                    line.formats.push(Asset {
                        name: f.name,
                        win_format_id: f.win_format_id,
                        priority: f.priority,
                        asset,
                    });
                    p.formats += 1;
                }
                line.item = Some(item);
                p.raw_bytes += total;
                p.imported += 1;
            }
        }
        json_buf.clear();
        serde_json::to_writer(&mut json_buf, &line)?;
        if json_buf.len() as u64 >= MAX_LINE || !crate::intake::bounded_json(&json_buf) {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        out.write_all(&json_buf)?;
        out.write_all(b"\n")
    })?;
    out.flush()?;
    out.get_ref().sync_data()?;
    drop(out);
    std::fs::rename(staging.path(), &assets)?;
    let _ = staging.keep();
    if let Err(err) = output.persist_noclobber(path) {
        let _ = std::fs::remove_dir_all(&assets);
        return Err(err.error.into());
    }
    p.stored_bytes = p.unique_bytes;
    Ok(p)
}

impl Line {
    fn record(self, line: i64, assets_root: Option<&Path>) -> Option<Record> {
        let id = self.id.unwrap_or(line);
        if id <= 0 || self.formats.len() > MAX_FORMATS {
            return None;
        }
        if let Some(group) = self.group {
            return (!private_group(&group)
                && self.item.is_none()
                && self.text.is_none()
                && self.formats.is_empty())
            .then(|| Record::Group(id, group, self.created_at_ms.unwrap_or_default()));
        }
        let explicit_item = self.item.is_some();
        let mut item = self.item.unwrap_or_else(|| {
            Box::new(ClipItem {
                primary_kind: FormatKind::Custom,
                ..Default::default()
            })
        });
        if item.group_id.is_some_and(|g| g <= 0) {
            return None;
        }
        if self.formats.is_empty() {
            let text = self.text?;
            if text.is_empty() || text.contains('\0') {
                return None;
            }
            let clip = ClipItem::text(&text);
            item.primary_kind = FormatKind::Text;
            item.formats = clip.formats;
            item.preview_text = clip.preview_text;
            if item.created_at_ms == 0 {
                item.created_at_ms = clip.created_at_ms;
                item.last_used_at_ms = clip.last_used_at_ms;
            } else if item.last_used_at_ms == 0 {
                item.last_used_at_ms = item.created_at_ms;
            }
        } else {
            let root = assets_root?;
            let mut remaining = MAX_ASSETS;
            let mut seen_names = HashSet::with_capacity(self.formats.len());
            for f in self.formats {
                let expected_id = formats::standard_id(&f.name);
                if let Some(id) = f.win_format_id
                    && expected_id
                        .map_or(!(0xc000..=0xffff).contains(&id), |expected| id != expected)
                {
                    return None;
                }
                if !seen_names.insert(f.name.to_ascii_lowercase()) {
                    return None;
                }
                let hash = blake3::Hash::from_hex(&f.asset).ok()?;
                let path = root.join(hash.to_hex().as_str());
                let meta = path.symlink_metadata().ok()?;
                if !meta.is_file() || meta.len() > remaining {
                    return None;
                }
                let mut data = Vec::with_capacity(meta.len() as usize);
                File::open(&path)
                    .ok()?
                    .take(remaining + 1)
                    .read_to_end(&mut data)
                    .ok()?;
                remaining = remaining.checked_sub(data.len() as u64)?;
                if blake3::hash(&data) != hash {
                    return None;
                }
                let described_id = if explicit_item {
                    expected_id
                } else {
                    formats::describe(&mut item, &f.name, &data)
                };
                item.formats.push(ClipFormat {
                    name: f.name,
                    win_format_id: f.win_format_id.or(described_id),
                    priority: f.priority,
                    data,
                });
            }
            if item.preview_text.is_empty()
                && let Ok(text) = transform::plain_text(&item)
            {
                item.preview_text = truncate_preview(&text).to_owned();
            }
            if item.created_at_ms == 0 {
                let now = jiff::Timestamp::now().as_millisecond();
                item.created_at_ms = now;
                if item.last_used_at_ms == 0 {
                    item.last_used_at_ms = now;
                }
            } else if item.last_used_at_ms == 0 {
                item.last_used_at_ms = item.created_at_ms;
            }
        }
        // Groups are referenced by ID. Clip IDs are informational and may be absent.
        Some(Record::Clip(line, item))
    }
}

fn validated_assets_root(assets: &Path) -> Option<PathBuf> {
    // Reject symlinks and junctions once per import rather than per clip.
    if assets.symlink_metadata().ok()?.file_type().is_symlink() {
        return None;
    }
    let root = assets.canonicalize().ok()?;
    let parent = assets.parent()?.canonicalize().ok()?;
    if root.parent()? != parent {
        return None;
    }
    let same_name = if cfg!(any(windows, target_os = "macos")) {
        root.file_name()?
            .to_string_lossy()
            .eq_ignore_ascii_case(&assets.file_name()?.to_string_lossy())
    } else {
        root.file_name()? == assets.file_name()?
    };
    same_name.then_some(root)
}

#[derive(Deserialize)]
struct Envelope {
    version: Option<u32>,
    group: Option<serde::de::IgnoredAny>,
}

pub(super) fn read(path: &Path, emit: &mut dyn FnMut(Record) -> Result<bool>) -> Result<()> {
    let assets_root = validated_assets_root(&assets(&std::path::absolute(path)?));
    let mut reader = BufReader::new(File::open(path)?);
    let mut buf = Vec::new();
    let mut index = 0;
    let mut clips = false;
    while let Some(fits) = crate::intake::read_bounded_line(&mut reader, &mut buf, MAX_LINE)? {
        index += 1;
        let mut record = Record::Skipped;
        if fits && crate::intake::bounded_json(&buf) {
            // Check version/ordering envelope before strict deny_unknown_fields decoding
            // so future JSONL v2 records with new fields fail with Schema instead of skipping.
            if let Ok(env) = serde_json::from_slice::<Envelope>(&buf)
                && (env.version.is_some_and(|v| v != 1) || (clips && env.group.is_some()))
            {
                return Err(ImportError::Schema("DittoRs JSONL v1"));
            }
            if let Ok(line) = serde_json::from_slice::<Line>(&buf) {
                record = line
                    .record(index, assets_root.as_deref())
                    .unwrap_or(Record::Skipped);
            }
        }
        clips |= matches!(record, Record::Clip(..));
        if !emit(record)? {
            break;
        }
    }
    Ok(())
}
