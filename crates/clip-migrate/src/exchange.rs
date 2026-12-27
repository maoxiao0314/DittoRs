//! JSONL v1. One group or clip per line. A format references a raw BLAKE3-named file
//! in the adjacent .assets directory. The manifest is published last.
use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io::{self, BufReader, BufWriter, Read, Seek, Write},
    path::{Path, PathBuf},
};

use clip_core::{
    formats,
    model::{ClipFormat, ClipItem, FormatKind, GroupNode, truncate_preview},
    policy::PrivacyRules,
    transform,
};
use clip_store::import::{HistoryEntry, visit_history};
use serde::{Deserialize, Serialize};

use crate::{
    ImportError, Progress, Result,
    intake::{Record, Skip, ordinary, valid_format_name},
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

fn private_group(group: &GroupNode, rules: &PrivacyRules) -> bool {
    group.name.trim().is_empty()
        || group.name.contains('\0')
        || group.parent_id.is_some_and(|id| id <= 0)
        || [
            &group.name,
            group.color.as_deref().unwrap_or_default(),
            group.hotkey.as_deref().unwrap_or_default(),
        ]
        .iter()
        .any(|s| rules.detect(s).is_some())
}

pub fn export_jsonl(dir: &Path, path: &Path) -> Result<Progress> {
    export_jsonl_with_rules(dir, path, PrivacyRules::standard())
}

pub fn export_jsonl_with_rules(dir: &Path, path: &Path, rules: &PrivacyRules) -> Result<Progress> {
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
    let mut written_groups = HashSet::new();
    let mut written_assets: HashSet<blake3::Hash> = HashSet::new();
    let mut json_buf = Vec::with_capacity(4096);
    visit_history(dir, MAX_ASSETS, |row| {
        let mut line = Line {
            version: Some(1),
            ..Default::default()
        };
        match row {
            HistoryEntry::Group(id, group, created) => {
                if private_group(&group, rules)
                    || group
                        .parent_id
                        .is_some_and(|parent| !written_groups.contains(&parent))
                {
                    p.skipped_groups += 1;
                    return Ok(());
                }
                written_groups.insert(id);
                line.id = Some(id);
                line.group = Some(group);
                line.created_at_ms = Some(created);
                p.groups += 1;
            }
            HistoryEntry::Clip(id, item) => {
                p.scanned += 1;
                let Some(mut item) = ordinary(item, rules) else {
                    p.skipped += 1;
                    return Ok(());
                };
                item.group_id = item.group_id.filter(|id| written_groups.contains(id));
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
    fn record(
        self,
        line: i64,
        assets_root: Option<&Path>,
        times: Times,
    ) -> std::result::Result<Record, Skip> {
        if self.formats.len() > MAX_FORMATS {
            return Err(Skip::Invalid);
        }
        if let Some(group) = self.group {
            let id = self.id.unwrap_or(line);
            return (id > 0
                && self.item.is_none()
                && self.text.is_none()
                && self.formats.is_empty())
            .then(|| Record::Group(id, group, self.created_at_ms.unwrap_or_default()))
            .ok_or(Skip::Group);
        }
        let explicit_item = self.item.is_some();
        let mut item = self.item.unwrap_or_else(|| {
            Box::new(ClipItem {
                primary_kind: FormatKind::Custom,
                ..Default::default()
            })
        });
        if item.group_id.is_some_and(|g| g <= 0) {
            return Err(Skip::Invalid);
        }
        if self.formats.is_empty() {
            let text = self.text.ok_or(Skip::Invalid)?;
            if text.is_empty() || text.contains('\0') {
                return Err(Skip::Invalid);
            }
            item.primary_kind = FormatKind::Text;
            item.formats.push(ClipFormat::unicode(&text));
            item.preview_text = truncate_preview(&text).to_owned();
        } else {
            let mut remaining = MAX_ASSETS;
            for f in self.formats {
                let expected_id = formats::standard_id(&f.name);
                if let Some(id) = f.win_format_id
                    && expected_id
                        .map_or(!(0xc000..=0xffff).contains(&id), |expected| id != expected)
                {
                    return Err(Skip::Invalid);
                }
                if !valid_format_name(&f.name) {
                    return Err(Skip::Invalid);
                }
                let hash = blake3::Hash::from_hex(&f.asset).map_err(|_| Skip::CorruptAsset)?;
                let path = assets_root
                    .ok_or(Skip::MissingAsset)?
                    .join(hash.to_hex().as_str());
                let meta = path.symlink_metadata().map_err(asset_error)?;
                if !meta.is_file() || meta.len() > remaining {
                    return Err(Skip::CorruptAsset);
                }
                let mut data = Vec::with_capacity(meta.len() as usize);
                File::open(&path)
                    .and_then(|file| file.take(remaining + 1).read_to_end(&mut data))
                    .map_err(asset_error)?;
                remaining = remaining
                    .checked_sub(data.len() as u64)
                    .ok_or(Skip::CorruptAsset)?;
                if blake3::hash(&data) != hash {
                    return Err(Skip::CorruptAsset);
                }
                let described_id = if explicit_item {
                    None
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
        }
        item.created_at_ms = times
            .created
            .unwrap_or_else(|| jiff::Timestamp::now().as_millisecond());
        item.last_used_at_ms = times.used.unwrap_or(item.created_at_ms);
        // Groups are referenced by ID. Clip IDs are informational and may be absent.
        Ok(Record::Clip(line, item))
    }
}

fn asset_error(error: io::Error) -> Skip {
    if error.kind() == io::ErrorKind::NotFound {
        Skip::MissingAsset
    } else {
        Skip::CorruptAsset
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

// A Value can collapse duplicate keys and arbitrary-precision number wrappers.
// Read just the original version token, skipping payloads without allocating them.
fn check_version(buf: &[u8], line: i64) -> Result<()> {
    #[derive(Deserialize)]
    struct Version {
        #[serde(default = "v1")]
        version: u64,
    }
    fn v1() -> u64 {
        1
    }

    if buf.trim_ascii_start().starts_with(b"{")
        && !matches!(
            serde_json::from_slice::<Version>(buf),
            Ok(Version { version: 1 })
        )
        && serde_json::from_slice::<serde::de::IgnoredAny>(buf).is_ok()
    {
        return Err(ImportError::JsonlVersion(line));
    }
    Ok(())
}

struct Times {
    created: Option<i64>,
    used: Option<i64>,
}

// A child may precede its parent in the manifest. Keep only IDs in memory,
// propagating exclusions in either order without recursing down deep trees.
#[derive(Default)]
struct GroupFilter {
    children: HashMap<i64, Vec<i64>>,
    hidden: HashSet<i64>,
}

impl GroupFilter {
    fn accept(
        &mut self,
        id: i64,
        group: &GroupNode,
        rules: &PrivacyRules,
        emit: &mut dyn FnMut(Record) -> Result<bool>,
    ) -> Result<bool> {
        if !private_group(group, rules)
            && !group
                .parent_id
                .is_some_and(|parent| self.hidden.contains(&parent))
        {
            if let Some(parent) = group.parent_id {
                self.children.entry(parent).or_default().push(id);
            }
            return Ok(true);
        }
        let mut pending = vec![id];
        while let Some(id) = pending.pop() {
            if self.hidden.insert(id) {
                emit(Record::Skipped(Skip::Group))?;
                if let Some(children) = self.children.remove(&id) {
                    pending.extend(children);
                }
            }
        }
        Ok(false)
    }
}

pub(super) fn read(
    path: &Path,
    rules: &PrivacyRules,
    stage: &clip_store::import::ImportPreparation,
    emit: &mut dyn FnMut(Record) -> Result<bool>,
) -> Result<()> {
    let assets_root = validated_assets_root(&assets(&std::path::absolute(path)?));
    let mut reader = BufReader::new(File::open(path)?);
    let mut buf = Vec::new();
    let mut index = 0;
    let mut clips = false;
    let mut group_only = true;
    let mut filter = GroupFilter::default();
    // Spool metadata until the first usable clip and all parent decisions are known.
    let mut groups = None;

    while let Some(fits) = crate::intake::read_bounded_line(&mut reader, &mut buf, MAX_LINE)? {
        index += 1;
        let mut record = Record::Skipped(Skip::Invalid);
        let bounded = fits && crate::intake::bounded_json(&buf);
        if bounded {
            check_version(&buf, index)?;
        }
        if bounded && let Ok(serde_json::Value::Object(mut fields)) = serde_json::from_slice(&buf) {
            if fields.get("group").is_some_and(|group| !group.is_null()) {
                if clips {
                    return Err(ImportError::Schema("DittoRs JSONL v1"));
                }
            } else {
                fields.remove("id");
            }
            let time = |key: &str| fields.get("item")?.get(key)?.as_i64();
            let times = Times {
                created: time("created_at_ms"),
                used: time("last_used_at_ms"),
            };
            if let Ok(line) = serde_json::from_value::<Line>(serde_json::Value::Object(fields)) {
                record = line
                    .record(index, assets_root.as_deref(), times)
                    .unwrap_or_else(Record::Skipped);
            }
        }
        if let Record::Clip(_, item) = &mut record {
            if !clips {
                clips = true;
                filter.children = HashMap::new();
            }
            // A previous partial import may still have mappings for now-hidden groups.
            item.group_id = item.group_id.filter(|id| !filter.hidden.contains(id));
        }
        group_only &= matches!(record, Record::Group(..) | Record::Skipped(Skip::Group));
        let record = match record {
            Record::Group(id, group, created) => {
                if !filter.accept(id, &group, rules, emit)? {
                    continue;
                }
                let line = Line {
                    id: Some(id),
                    group: Some(group),
                    created_at_ms: Some(created),
                    ..Default::default()
                };
                buf.clear();
                serde_json::to_writer(&mut buf, &line).map_err(io::Error::other)?;
                buf.push(b'\n');
                let spool = match &mut groups {
                    Some(file) => file,
                    None => groups.insert(BufWriter::new(stage.group_file()?)),
                };
                spool.write_all(&buf)?;
                continue;
            }
            Record::Clip(id, item) if groups.is_some() && !stage.mapped(id)? => {
                if let Some(item) = ordinary(item, rules) {
                    publish_groups(groups.take(), &filter.hidden, emit)?;
                    Record::Clip(id, item)
                } else {
                    Record::Skipped(Skip::Private)
                }
            }
            other => other,
        };
        if !emit(record)? {
            break;
        }
    }
    if group_only {
        // Group-only archives are valid.
        publish_groups(groups, &filter.hidden, emit)?;
    }
    Ok(())
}

fn publish_groups(
    groups: Option<BufWriter<File>>,
    hidden: &HashSet<i64>,
    emit: &mut dyn FnMut(Record) -> Result<bool>,
) -> Result<()> {
    let Some(groups) = groups else { return Ok(()) };
    let mut file = groups.into_inner().map_err(|e| e.into_error())?;
    file.rewind()?;
    let mut reader = BufReader::new(file);
    let mut buf = Vec::new();
    // Re-encoding a full source line may add default fields and a generated ID.
    while let Some(fits) = crate::intake::read_bounded_line(&mut reader, &mut buf, 2 * MAX_LINE)? {
        if !fits {
            return Err(ImportError::InvalidPayload);
        }
        let value = serde_json::from_slice(&buf).map_err(io::Error::other)?;
        let Line {
            id: Some(id),
            group: Some(group),
            created_at_ms: Some(created),
            ..
        } = serde_json::from_value(value).map_err(io::Error::other)?
        else {
            return Err(ImportError::InvalidPayload);
        };
        if !hidden.contains(&id) {
            emit(Record::Group(id, group, created))?;
        }
    }
    Ok(())
}
