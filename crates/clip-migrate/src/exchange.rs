//! JSONL v1. One group or clip per line. A format references a raw BLAKE3-named file
//! in the adjacent .assets directory. The manifest is published last.
use std::{
    fs::File,
    io::{self, BufRead, BufReader, BufWriter, Read, Write},
    path::{Path, PathBuf},
};

use clip_core::{
    formats,
    model::{ClipFormat, ClipItem, GroupNode},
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
    let staging = tempfile::Builder::new()
        .prefix(assets.file_name().ok_or(ImportError::InvalidPath)?)
        .rand_bytes(0)
        .tempdir_in(parent)?;
    let mut p = Progress::default();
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
                    let asset = blake3::hash(&f.data).to_hex().to_string();
                    let target = staging.path().join(&asset);
                    if !target.try_exists()? {
                        File::create_new(target)?.write_all(&f.data)?;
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
        let json = serde_json::to_vec(&line)?;
        if json.len() as u64 >= MAX_LINE || !crate::intake::bounded_json(&json) {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        out.write_all(&json)?;
        out.write_all(b"\n")
    })?;
    out.flush()?;
    drop(out);
    output.persist_noclobber(path).map_err(|e| e.error)?;
    let _ = staging.keep();
    p.stored_bytes = p.unique_bytes;
    Ok(p)
}

impl Line {
    fn record(self, line: i64, assets: &Path) -> Option<Record> {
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
        let mut item = self.item.unwrap_or_default();
        if item.group_id.is_some_and(|g| g <= 0) {
            return None;
        }
        if self.formats.is_empty() {
            let text = self.text?;
            if text.is_empty() {
                return None;
            }
            let clip = ClipItem::text(&text);
            item.formats = clip.formats;
            item.preview_text = clip.preview_text;
            if item.created_at_ms == 0 {
                item.created_at_ms = clip.created_at_ms;
                item.last_used_at_ms = clip.last_used_at_ms;
            }
        } else {
            // Reject symlinks and junctions even if they resolve to another valid asset.
            let root = assets.canonicalize().ok()?;
            if root.parent()? != assets.parent()?.canonicalize().ok()?
                || root.file_name()? != assets.file_name()?
            {
                return None;
            }
            let mut remaining = MAX_ASSETS;
            for f in self.formats {
                if let Some(id) = f.win_format_id
                    && formats::standard_id(&f.name)
                        .map_or(!(0xc000..=0xffff).contains(&id), |expected| id != expected)
                {
                    return None;
                }
                let hash = blake3::Hash::from_hex(&f.asset).ok()?;
                let path = root.join(hash.to_hex().as_str());
                if !path.symlink_metadata().ok()?.is_file() || path.canonicalize().ok()? != path {
                    return None;
                }
                let mut data = Vec::new();
                File::open(path)
                    .ok()?
                    .take(remaining + 1)
                    .read_to_end(&mut data)
                    .ok()?;
                remaining = remaining.checked_sub(data.len() as u64)?;
                if blake3::hash(&data) != hash {
                    return None;
                }
                item.formats.push(ClipFormat {
                    name: f.name,
                    win_format_id: f.win_format_id,
                    priority: f.priority,
                    data,
                });
            }
            if item.preview_text.is_empty()
                && let Ok(text) = transform::plain_text(&item)
            {
                item.preview_text = text.chars().take(clip_core::model::PREVIEW_CHARS).collect();
            }
        }
        // Groups are referenced by ID. Clip IDs are informational and may be absent.
        Some(Record::Clip(line, item))
    }
}

pub(super) fn read(path: &Path, emit: &mut dyn FnMut(Record) -> Result<bool>) -> Result<()> {
    let assets = assets(&std::path::absolute(path)?);
    let mut reader = BufReader::new(File::open(path)?);
    let mut buf = Vec::new();
    let mut index = 0;
    let mut clips = false;
    loop {
        buf.clear();
        let n = reader
            .by_ref()
            .take(MAX_LINE + 1)
            .read_until(b'\n', &mut buf)?;
        if n == 0 {
            break;
        }
        index += 1;
        let mut record = Record::Skipped;
        if n as u64 > MAX_LINE {
            if !buf.ends_with(b"\n") {
                reader.skip_until(b'\n')?;
            }
        } else if crate::intake::bounded_json(&buf)
            && let Ok(line) = serde_json::from_slice::<Line>(&buf)
        {
            if line.version.is_some_and(|v| v != 1) || (clips && line.group.is_some()) {
                return Err(ImportError::Schema("DittoRs JSONL v1"));
            }
            record = line.record(index, &assets).unwrap_or(Record::Skipped);
        }
        clips |= matches!(record, Record::Clip(..));
        if !emit(record)? {
            break;
        }
    }
    Ok(())
}
