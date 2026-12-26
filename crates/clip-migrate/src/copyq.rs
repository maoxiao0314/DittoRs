//! Read CopyQ exports without loading plugins, commands or external FILE: targets.
mod qt;

use std::{
    fs::{self, File},
    io::{BufReader, Read},
    path::Path,
};

use clip_core::{
    formats,
    model::{ClipFormat, ClipItem, FormatKind},
};
use serde_json::Value;

use crate::{ImportError, Result, intake::MAX_IMPORT_BYTES as LIMIT};

type Emit<'a> = dyn FnMut(Option<ClipItem>) -> Result<bool> + 'a;

pub(super) fn read(files: &[std::path::PathBuf], emit: &mut Emit<'_>) -> Result<()> {
    // Assign strictly descending timestamps from one base so CopyQ's newest-first
    // order survives SQLite tie-breaking by descending id.
    let mut clock_ms = jiff::Timestamp::now().as_millisecond();
    let mut stamped = |item: Option<ClipItem>| {
        let item = item
            .filter(|c| c.formats.iter().map(|f| f.data.len()).sum::<usize>() <= LIMIT)
            .map(|mut c| {
                c.created_at_ms = clock_ms;
                c.last_used_at_ms = clock_ms;
                clock_ms = clock_ms.saturating_sub(1);
                c
            });
        emit(item)
    };
    for file in files {
        if !read_file(file, &mut stamped)? {
            break;
        }
    }
    Ok(())
}

pub(super) fn files(path: &Path) -> Result<Vec<std::path::PathBuf>> {
    if path.is_file() {
        return Ok(vec![path.to_owned()]);
    }
    let mut files = Vec::new();
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        if entry.file_type()?.is_file() && supported(&entry.path()) {
            files.push(entry.path());
        }
    }
    if files.is_empty() {
        return Err(ImportError::InvalidPayload);
    }
    files.sort_unstable();
    Ok(files)
}

fn extension(path: &Path) -> String {
    path.extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase()
}

fn supported(path: &Path) -> bool {
    match extension(path).as_str() {
        "dat" => path
            .file_stem()
            .is_some_and(|s| s.to_string_lossy().contains("_tab_")),
        "cpq" | "txt" | "json" | "jsonl" => true,
        _ => false,
    }
}

fn read_file(path: &Path, emit: &mut Emit<'_>) -> Result<bool> {
    let mut input = BufReader::new(File::open(path)?);
    match extension(path).as_str() {
        "dat" => qt::tab(&mut input, emit),
        "cpq" => qt::archive(&mut input, emit),
        "json" => {
            let len = input.get_ref().metadata()?.len();
            if len > LIMIT as u64 {
                return Err(ImportError::InvalidPayload);
            }
            let mut bytes = Vec::with_capacity(len as usize);
            input.take(LIMIT as u64 + 1).read_to_end(&mut bytes)?;
            let mut root = json(&bytes).ok_or(ImportError::InvalidPayload)?;
            drop(bytes);
            if let Some(items) = root.get_mut("items") {
                root = items.take();
            }
            if let Value::Array(items) = root {
                for item in items {
                    if !emit(json_item(item))? {
                        return Ok(false);
                    }
                }
                Ok(true)
            } else {
                emit(json_item(root))
            }
        }
        ext @ ("txt" | "jsonl") => {
            let mut line = Vec::new();
            while let Some(fits) =
                crate::intake::read_bounded_line(&mut input, &mut line, LIMIT as u64)?
            {
                let item = if !fits {
                    None
                } else if ext == "jsonl" {
                    json(&line).and_then(json_item)
                } else {
                    std::str::from_utf8(&line)
                        .ok()
                        .map(|s| s.trim_end_matches(['\r', '\n']))
                        .filter(|s| !s.is_empty() && !s.contains('\0'))
                        .map(ClipItem::text)
                        .filter(|c| c.formats[0].data.len() <= LIMIT)
                };
                if !emit(item)? {
                    return Ok(false);
                }
            }
            Ok(true)
        }
        _ => Err(ImportError::Schema("CopyQ (.cpq/.dat/.json/.jsonl/.txt)")),
    }
}

fn json(bytes: &[u8]) -> Option<Value> {
    if bytes.len() > LIMIT || !crate::intake::bounded_json(bytes) {
        return None;
    }
    serde_json::from_slice(bytes).ok()
}

fn json_item(value: Value) -> Option<ClipItem> {
    if value.is_string() {
        return value
            .as_str()
            .filter(|s| !s.is_empty() && !s.contains('\0'))
            .map(ClipItem::text);
    }
    let object = value.as_object()?;
    if object.len() > 1024 {
        return None;
    }
    let mut fields = Vec::new();
    for (key, value) in object {
        let mime = match key.as_str() {
            "text" => "text/plain",
            "note" => "application/x-copyq-item-notes",
            name if name.contains('/') => name,
            _ => continue,
        };
        if value.is_null() && mime == "application/x-copyq-item-notes" {
            continue;
        }
        fields.push((mime.to_owned(), value.as_str()?.as_bytes().to_vec()));
    }
    item(fields)
}

fn is_utf8_plain(name: &str) -> bool {
    let Some((_, params)) = name.split_once(';') else {
        return true;
    };
    params.split(';').all(|part| {
        part.split_once('=').is_some_and(|(k, v)| {
            k.trim().eq_ignore_ascii_case("charset")
                && v.trim().trim_matches('"').eq_ignore_ascii_case("utf-8")
        })
    })
}

fn item(fields: Vec<(String, Vec<u8>)>) -> Option<ClipItem> {
    let mut clip = ClipItem {
        primary_kind: FormatKind::Custom,
        ..ClipItem::default()
    };
    for (name, data) in fields {
        if !name.contains('/') || name.contains('\0') || name.starts_with("FILE:") {
            return None;
        }
        let mime = name.split(';').next()?.trim().to_ascii_lowercase();
        match mime.as_str() {
            "application/x-copyq-hidden" | "application/x-copyq-secret" => return None,
            "application/x-copyq-item-notes" => clip.note = String::from_utf8(data).ok()?,
            "application/x-copyq-owner-window-title" => {
                clip.source_title = Some(String::from_utf8(data).ok()?)
            }
            _ if mime.starts_with("application/x-copyq-") || data.is_empty() => continue,
            "text/plain" if is_utf8_plain(&name) => {
                let raw = std::str::from_utf8(&data).ok()?;
                if raw.contains('\0') {
                    return None;
                }
                if clip.preview_text.is_empty() {
                    let text = ClipItem::text(raw);
                    if clip.primary_kind == FormatKind::Custom {
                        clip.primary_kind = FormatKind::Text;
                    }
                    clip.preview_text = text.preview_text;
                    clip.formats.extend(text.formats);
                }
            }
            "text/html" | "text/rtf" => crate::foreign::rich(&mut clip, &mime[5..], &data),
            _ => {
                let name = if matches!(mime.as_str(), "image/png" | "image/webp") {
                    let (name, width, height) = crate::foreign::validate_picture(&data).ok()?;
                    clip.image_width = Some(width);
                    clip.image_height = Some(height);
                    name.to_owned()
                } else {
                    name
                };
                formats::describe(&mut clip, &name, &data);
                clip.formats.push(ClipFormat {
                    name,
                    data,
                    win_format_id: None,
                    priority: 0,
                });
            }
        }
    }
    (!clip.formats.is_empty()
        && clip.formats.iter().map(|f| f.data.len()).sum::<usize>() <= LIMIT)
        .then_some(clip)
}

#[cfg(test)]
mod tests;
