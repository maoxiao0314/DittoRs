//! Read CopyQ exports without loading plugins, commands or external FILE: targets.
mod qt;

use std::{
    fs::{self, File},
    io::{BufRead, BufReader, Read},
    path::Path,
};

use clip_core::{
    formats,
    model::{ClipFormat, ClipItem},
};
use serde_json::Value;

use crate::{ImportError, Result};

const LIMIT: usize = 25 * 1024 * 1024;
type Emit<'a> = dyn FnMut(Option<ClipItem>) -> Result<bool> + 'a;

pub(super) fn read(files: &[std::path::PathBuf], emit: &mut Emit<'_>) -> Result<()> {
    for file in files {
        if !read_file(file, emit)? {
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
            if input.get_ref().metadata()?.len() > LIMIT as u64 {
                return Err(ImportError::InvalidPayload);
            }
            let mut bytes = Vec::new();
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
            loop {
                line.clear();
                if input
                    .by_ref()
                    .take(LIMIT as u64 + 1)
                    .read_until(b'\n', &mut line)?
                    == 0
                {
                    return Ok(true);
                }
                let item = if line.len() > LIMIT {
                    if !line.ends_with(b"\n") {
                        input.skip_until(b'\n')?;
                    }
                    None
                } else if ext == "jsonl" {
                    json(&line).and_then(json_item)
                } else {
                    std::str::from_utf8(&line)
                        .ok()
                        .map(|s| s.trim_end_matches(['\r', '\n']))
                        .filter(|s| !s.is_empty())
                        .map(ClipItem::text)
                };
                if !emit(item)? {
                    return Ok(false);
                }
            }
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
        return value.as_str().filter(|s| !s.is_empty()).map(ClipItem::text);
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
        fields.push((mime.to_owned(), value.as_str()?.as_bytes().to_vec()));
    }
    item(fields)
}

fn item(fields: Vec<(String, Vec<u8>)>) -> Option<ClipItem> {
    let mut clip = ClipItem::text("");
    clip.formats.clear();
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
            "text/plain"
                if !name.contains(';') || name.eq_ignore_ascii_case("text/plain;charset=utf-8") =>
            {
                let text = ClipItem::text(std::str::from_utf8(&data).ok()?);
                if clip.preview_text.is_empty() {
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
    (!clip.formats.is_empty()).then_some(clip)
}

#[cfg(test)]
mod tests;
