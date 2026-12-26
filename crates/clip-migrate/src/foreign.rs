//! Offline EcoPaste 1.1/2.x and ClipboardX history schemas 1–4.
//! Never substitute a preview, thumbnail or search index for a missing payload.
use std::{fs, io::Read, path::Path};

use clip_core::model::{ClipFormat, ClipItem, FormatKind};
use rusqlite::{Connection, Row, limits::Limit};
use sha2::{Digest, Sha256};

use crate::{
    ImportError::{InvalidPayload, Schema},
    ImportKind, Result,
    intake::MAX_IMPORT_BYTES as MAX,
};

clip_core::messages! {
    eco_schema => "Expected EcoPaste 1.1/2.x clipboard_items", "需要 EcoPaste 1.1/2.x 的 clipboard_items 表";
    cbx_schema => "Expected ClipboardX history.db schema v1–4", "需要 ClipboardX v1–4 的 history.db 表结构";
}

pub(super) fn read(
    db: &Connection,
    path: &Path,
    kind: ImportKind,
    emit: &mut dyn FnMut(Option<ClipItem>) -> Result<bool>,
) -> Result<()> {
    let dir = path.parent().ok_or(crate::ImportError::InvalidPath)?;
    db.set_limit(Limit::SQLITE_LIMIT_LENGTH, (MAX * 2) as i32)?;
    let eco = matches!(kind, ImportKind::EcoPaste);
    let (schema, sql) = if eco {
        let version: i64 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if !(0..=2).contains(&version) {
            return Err(Schema(eco_schema()));
        }
        (
            eco_schema(),
            "SELECT kind,content,sub_kind,search_text,is_favorite,is_pinned,
            note,source_app_id,created_at,updated_at FROM clipboard_items WHERE rowid=? AND is_sensitive=0"
                .to_owned(),
        )
    } else {
        let version: String = db
            .query_row(
                "SELECT value FROM schema_meta WHERE key='version'",
                [],
                |r| r.get(0),
            )
            .map_err(|_| Schema(cbx_schema()))?;
        const CBX_HEAD: &str = "SELECT kind,id,ocr_text,alias,meta_json,source_app_id,is_pinned,created_at,updated_at,";
        let tail = match version.as_str() {
            "1" => "NULL,0,payload_inline,blob_ref FROM clip_items WHERE id=?",
            "2" => "pin_order,paste_count,payload_inline,blob_ref FROM clip_items WHERE id=?",
            "3" => {
                "pin_order,paste_count,
                CASE WHEN NOT canonical THEN payload_inline END,
                CASE WHEN NOT canonical THEN blob_ref END
                FROM (SELECT *, EXISTS(SELECT 1 FROM item_formats WHERE item_id=clip_items.id AND tier='canonical') AS canonical
                    FROM clip_items WHERE id=? AND lifecycle_state='active' AND deleted_at IS NULL)"
            }
            "4" => {
                "pin_order,paste_count,NULL,NULL FROM clip_items WHERE id=? AND lifecycle_state='active' AND deleted_at IS NULL"
            }
            _ => return Err(Schema(cbx_schema())),
        };
        let sql = format!("{CBX_HEAD}{tail}");
        if matches!(version.as_str(), "3" | "4") {
            db.prepare(FORMATS).map_err(|_| Schema(cbx_schema()))?;
        }
        (cbx_schema(), sql)
    };
    // Sort only keys, then fetch one record at a time. An oversized row must not
    // abort the outer cursor or force SQLite to sort full payloads on disk.
    let keys = if eco {
        "SELECT rowid FROM clipboard_items ORDER BY updated_at DESC,rowid DESC"
    } else {
        "SELECT id FROM clip_items ORDER BY updated_at DESC,id DESC"
    };
    let mut keys = db.prepare(keys).map_err(|_| Schema(schema))?;
    let mut fetch = db.prepare(&sql).map_err(|_| Schema(schema))?;
    let mut ids = keys.query([])?;
    while let Some(row) = ids.next()? {
        let result = (|| {
            let mut rows = fetch.query([row.get::<_, i64>(0)?])?;
            let row = rows.next()?.ok_or(InvalidPayload)?;
            if eco {
                ecopaste(row, dir)
            } else {
                clipboardx(row, dir, db)
            }
        })();
        let item = match result {
            // Count the final representations too, including UTF-16 expansion and rich headers.
            Ok(item) => {
                (item.formats.iter().map(|f| f.data.len()).sum::<usize>() <= MAX).then_some(item)
            }
            Err(error) if error.skippable() => None,
            Err(error) => return Err(error),
        };
        if !emit(item)? {
            break;
        }
    }
    Ok(())
}

fn ecopaste(row: &Row<'_>, dir: &Path) -> Result<ClipItem> {
    let content = row.get_ref(1)?.as_str().map_err(|_| InvalidPayload)?;
    if content.is_empty() || content.len() > MAX || content.contains('\0') {
        return Err(InvalidPayload);
    }
    let mut item = match row.get::<_, String>(0)?.as_str() {
        "text" => match row.get::<_, Option<String>>(2)?.as_deref() {
            Some(sub @ ("html" | "rtf")) => {
                let plain = row.get::<_, Option<String>>(3)?;
                let chosen = match plain.as_deref() {
                    Some(s) if !s.is_empty() => {
                        if s.len() > MAX || s.contains('\0') {
                            return Err(InvalidPayload);
                        }
                        s
                    }
                    _ => content,
                };
                let mut item = ClipItem::text(chosen);
                rich(&mut item, sub, content.as_bytes());
                item
            }
            _ => ClipItem::text(content),
        },
        "files" => files(content)?,
        "image" => {
            let root = if dir
                .file_name()
                .is_some_and(|n| n.eq_ignore_ascii_case("db"))
            {
                dir.parent().ok_or(InvalidPayload)?
            } else {
                dir
            };
            let digest = content.strip_suffix(".png").ok_or(InvalidPayload)?;
            let data = asset(root, "resources/clipboard-images/origin", digest, "png")?;
            if !blake3::hash(&data).to_hex().eq_ignore_ascii_case(digest) {
                return Err(InvalidPayload);
            }
            picture(data)?
        }
        _ => return Err(InvalidPayload),
    };
    item.dont_auto_delete = row.get::<_, Option<bool>>(4)?.unwrap_or(false);
    item.is_sticky = row.get::<_, Option<bool>>(5)?.unwrap_or(false);
    item.note = row.get::<_, Option<String>>(6)?.unwrap_or_default();
    item.source_app = row.get(7)?;
    let time = |index: usize| -> Result<i64> {
        let raw = row.get::<_, String>(index)?;
        parse_iso_timestamp(&raw)
    };
    item.created_at_ms = time(8)?;
    item.last_used_at_ms = time(9)?;
    Ok(item)
}

fn parse_iso_timestamp(raw: &str) -> Result<i64> {
    if let Ok(ts) = raw.parse::<jiff::Timestamp>() {
        return Ok(ts.as_millisecond());
    }
    // Support SQLite space-separated timestamps (`YYYY-MM-DD HH:MM:SS[.fff]`).
    if let Some((date, time)) = raw.trim().split_once(' ') {
        let candidate = if time.ends_with('Z') || time.contains(['+', '-']) {
            format!("{date}T{time}")
        } else {
            format!("{date}T{time}Z")
        };
        if let Ok(ts) = candidate.parse::<jiff::Timestamp>() {
            return Ok(ts.as_millisecond());
        }
    }
    Err(InvalidPayload)
}

const FORMATS: &str = "SELECT format_name,inline_data,blob_hash FROM item_formats
    WHERE item_id=? AND tier='canonical' AND format_name IN
    ('text/plain','text/html','text/rtf','image/png','text/uri-list') ORDER BY id";

fn inline_bytes<'a>(row: &'a Row<'_>, index: usize) -> Result<Option<&'a [u8]>> {
    use rusqlite::types::ValueRef;
    match row.get_ref(index)? {
        ValueRef::Null => Ok(None),
        ValueRef::Blob(b) | ValueRef::Text(b) => Ok(Some(b)),
        _ => Err(InvalidPayload),
    }
}

fn clipboardx(row: &Row<'_>, dir: &Path, db: &Connection) -> Result<ClipItem> {
    #[derive(serde::Deserialize, Default)]
    #[serde(default)]
    struct Meta {
        masked_preview: Option<serde_json::Value>,
    }
    let metadata = row.get_ref(4)?.as_str().map_err(|_| InvalidPayload)?;
    if metadata.len() > 1024 * 1024 || !crate::intake::bounded_json(metadata.as_bytes()) {
        return Err(InvalidPayload);
    }
    let meta: Meta = serde_json::from_str(metadata).map_err(|_| InvalidPayload)?;
    if meta
        .masked_preview
        .is_some_and(|v| !v.is_null() && v != false)
    {
        return Err(InvalidPayload);
    }
    let kind = row.get::<_, String>(0)?;
    let mut item = if let Some(payload) = inline_bytes(row, 11)? {
        legacy(&kind, payload)?
    } else if let Some(hash) = row.get::<_, Option<String>>(12)? {
        legacy(&kind, &blob(dir, &hash)?)?
    } else {
        let mut query = db.prepare_cached(FORMATS)?;
        let mut formats = query.query([row.get::<_, i64>(1)?])?;
        let mut body = None;
        let mut extras = Vec::new();
        let mut total = 0;
        let mut seen = std::collections::HashSet::new();
        while let Some(format) = formats.next()? {
            // Upstream enforces UNIQUE(item_id, tier, format_name).
            let mime = format.get_ref(0)?.as_str().map_err(|_| InvalidPayload)?;
            if !seen.insert(mime.to_owned()) {
                return Err(InvalidPayload);
            }
            let data = match format.get::<_, Option<String>>(2)? {
                Some(hash) => blob(dir, &hash)?,
                None => inline_bytes(format, 1)?.ok_or(InvalidPayload)?.to_vec(),
            };
            total += data.len();
            if total > MAX || data.is_empty() {
                return Err(InvalidPayload);
            }
            match (kind.as_str(), mime) {
                ("text" | "rich_text", "text/plain") => body = Some(ClipItem::text(text(&data)?)),
                ("rich_text", "text/html" | "text/rtf") => extras.push((mime.to_owned(), data)),
                ("image", "image/png") => body = Some(picture(data)?),
                ("files", "text/uri-list") => body = Some(uri_list_files(text(&data)?)?),
                _ => (),
            }
        }
        let mut item = body.ok_or(InvalidPayload)?;
        for (mime, data) in extras {
            rich(&mut item, &mime[5..], &data);
        }
        item
    };
    item.ocr_text = row.get::<_, Option<String>>(2)?.unwrap_or_default();
    item.quick_paste_key = row.get::<_, Option<String>>(3)?.filter(|s| !s.is_empty());
    item.source_app = row.get(5)?;
    let order: Option<i64> = row.get(9)?;
    // ClipboardX stores favorites in is_pinned. Only a pin slot changes list order.
    item.dont_auto_delete = row.get::<_, Option<bool>>(6)?.unwrap_or(false);
    item.is_sticky = order.is_some();
    item.sticky_order = order.map_or(0.0, |o| if o == 0 { 0.0 } else { -(o as f64) });
    item.created_at_ms = row.get(7)?;
    item.last_used_at_ms = row.get(8)?;
    item.paste_count = row.get::<_, Option<u32>>(10)?.unwrap_or(0);
    Ok(item)
}

fn text(data: &[u8]) -> Result<&str> {
    if data.is_empty() || data.len() > MAX || data.contains(&0) {
        return Err(InvalidPayload);
    }
    std::str::from_utf8(data).map_err(|_| InvalidPayload)
}

fn legacy(kind: &str, data: &[u8]) -> Result<ClipItem> {
    match kind {
        "text" => Ok(ClipItem::text(text(data)?)),
        "image" => picture(data.to_vec()),
        "files" => {
            let raw = text(data)?;
            if raw.trim_start().starts_with('[') {
                if raw.matches(',').take(65_536).count() >= 65_536 {
                    return Err(InvalidPayload);
                }
                if let Ok(paths) = serde_json::from_str::<Vec<String>>(raw) {
                    return files_iter(paths.iter().map(String::as_str));
                }
            }
            files(raw)
        }
        "rich_text" => {
            #[derive(serde::Deserialize)]
            struct Rich {
                plain: String,
                html: Option<String>,
                rtf: Option<String>,
            }
            let value: Rich = serde_json::from_str(text(data)?).map_err(|_| InvalidPayload)?;
            let mut item = ClipItem::text(&value.plain);
            for (sub, body) in [("html", value.html), ("rtf", value.rtf)] {
                if let Some(body) = body.filter(|s| !s.is_empty()) {
                    rich(&mut item, sub, body.as_bytes());
                }
            }
            Ok(item)
        }
        _ => Err(InvalidPayload),
    }
}

pub(super) fn rich(item: &mut ClipItem, sub: &str, data: &[u8]) {
    let (name, bytes) = if sub == "html" {
        ("HTML Format", html_format(data))
    } else {
        let mut out = Vec::with_capacity(data.len() + 1);
        out.extend_from_slice(data);
        if !out.ends_with(&[0]) {
            out.push(0);
        }
        ("Rich Text Format", out)
    };
    let win_format_id = clip_core::formats::describe(item, name, &bytes);
    item.formats.push(ClipFormat {
        name: name.into(),
        win_format_id,
        data: bytes,
        priority: 1,
    });
}

fn html_format(fragment: &[u8]) -> Vec<u8> {
    // Do not double-wrap payloads that already carry a CF_HTML framing header.
    if fragment.starts_with(b"Version:") {
        let mut out = Vec::with_capacity(fragment.len() + 1);
        out.extend_from_slice(fragment);
        if !out.ends_with(&[0]) {
            out.push(0);
        }
        return out;
    }
    use std::io::Write;
    const START: &[u8] = b"<html><body><!--StartFragment-->";
    const END: &[u8] = b"<!--EndFragment--></body></html>";
    // Fixed-width 10-digit offsets make the header length a compile-time constant (105 bytes).
    const HEADER_LEN: usize = 105;
    let left = HEADER_LEN + START.len();
    let right = left + fragment.len();
    let end = right + END.len();
    let mut out = Vec::with_capacity(end + 1);
    let _ = write!(
        out,
        "Version:1.0\r\nStartHTML:{HEADER_LEN:010}\r\nEndHTML:{end:010}\r\nStartFragment:{left:010}\r\nEndFragment:{right:010}\r\n"
    );
    out.extend_from_slice(START);
    out.extend_from_slice(fragment);
    out.extend_from_slice(END);
    out.push(0);
    out
}

fn decode_file_uri_path(raw: &str) -> Result<String> {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hi = bytes.get(i + 1).copied().ok_or(InvalidPayload)?;
            let lo = bytes.get(i + 2).copied().ok_or(InvalidPayload)?;
            let hex = |b: u8| match b {
                b'0'..=b'9' => Ok(b - b'0'),
                b'a'..=b'f' => Ok(b - b'a' + 10),
                b'A'..=b'F' => Ok(b - b'A' + 10),
                _ => Err(InvalidPayload),
            };
            let decoded = (hex(hi)? << 4) | hex(lo)?;
            if decoded == 0 {
                return Err(InvalidPayload);
            }
            out.push(decoded);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| InvalidPayload)
}

fn uri_list_files(raw: &str) -> Result<ClipItem> {
    let mut paths = Vec::new();
    for line in raw.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with("file:") {
            let parsed = url::Url::parse(line).map_err(|_| InvalidPayload)?;
            if let Ok(path) = parsed.to_file_path() {
                let text = path
                    .into_os_string()
                    .into_string()
                    .map_err(|_| InvalidPayload)?;
                paths.push(text);
            } else if parsed.scheme() == "file"
                && parsed
                    .host_str()
                    .is_none_or(|h| h.is_empty() || h.eq_ignore_ascii_case("localhost"))
            {
                // Cross-OS exports (e.g., POSIX `file:///tmp/...` imported on Windows).
                paths.push(decode_file_uri_path(parsed.path())?);
            } else {
                return Err(InvalidPayload);
            }
        } else {
            paths.push(line.to_owned());
        }
    }
    files_iter(paths.iter().map(String::as_str))
}

fn files(paths: &str) -> Result<ClipItem> {
    files_iter(paths.lines())
}

fn files_iter<'a>(paths: impl Iterator<Item = &'a str>) -> Result<ClipItem> {
    let mut clean = Vec::new();
    for path in paths.filter(|s| !s.is_empty()) {
        if clean.len() >= 65_536 || path.len() > 128 * 1024 || path.contains('\0') {
            return Err(InvalidPayload);
        }
        clean.push(path);
    }
    if clean.is_empty() {
        return Err(InvalidPayload);
    }
    let data = clip_core::formats::encode_dropfiles(&clean);
    let mut item = ClipItem::default();
    let win_format_id = clip_core::formats::describe(&mut item, "CF_HDROP", &data);
    if item.file_paths.is_empty() {
        return Err(InvalidPayload);
    }
    item.formats.push(ClipFormat {
        name: "CF_HDROP".into(),
        win_format_id,
        data,
        priority: 0,
    });
    Ok(item)
}

// Only the two canonical codecs are needed here. Generic thumbnail rendering
// would pull every GUI image decoder and the resampler into the command-line binary.
pub(super) fn validate_picture(bytes: &[u8]) -> Result<(&'static str, u32, u32)> {
    use image::{
        ImageDecoder, ImageFormat,
        codecs::{png::PngDecoder, webp::WebPDecoder},
    };
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(16_384);
    limits.max_image_height = Some(16_384);
    limits.max_alloc = Some(64 * 1024 * 1024);
    let input = std::io::Cursor::new(bytes);
    let (name, decoder): (_, Box<dyn ImageDecoder + '_>) = match image::guess_format(bytes)
        .map_err(|_| InvalidPayload)?
    {
        ImageFormat::Png => (
            "PNG",
            Box::new(PngDecoder::with_limits(input, limits.clone()).map_err(|_| InvalidPayload)?),
        ),
        ImageFormat::WebP => {
            let mut decoder = WebPDecoder::new(input).map_err(|_| InvalidPayload)?;
            decoder
                .set_limits(limits.clone())
                .map_err(|_| InvalidPayload)?;
            ("WebP", Box::new(decoder))
        }
        _ => return Err(InvalidPayload),
    };
    let (width, height) = decoder.dimensions();
    limits
        .check_dimensions(width, height)
        .map_err(|_| InvalidPayload)?;
    let total = decoder.total_bytes();
    limits.reserve(total).map_err(|_| InvalidPayload)?;
    let mut pixels = vec![0; total as usize];
    decoder
        .read_image(&mut pixels)
        .map_err(|_| InvalidPayload)?;
    Ok((name, width, height))
}

fn picture(bytes: Vec<u8>) -> Result<ClipItem> {
    let (name, width, height) = validate_picture(&bytes)?;
    Ok(ClipItem {
        primary_kind: FormatKind::Image,
        image_width: Some(width),
        image_height: Some(height),
        formats: vec![ClipFormat {
            name: name.into(),
            win_format_id: None,
            data: bytes,
            priority: 0,
        }],
        ..ClipItem::default()
    })
}

fn asset(root: &Path, folder: &str, digest: &str, ext: &str) -> Result<Vec<u8>> {
    if digest.len() != 64 || !digest.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(InvalidPayload);
    }
    let relative = Path::new(folder)
        .join(&digest[..2])
        .join(format!("{digest}.{ext}"));
    let mut path = root.to_path_buf();
    for part in relative.iter() {
        path.push(part);
        if fs::symlink_metadata(&path)
            .map_err(|_| InvalidPayload)?
            .is_symlink()
        {
            return Err(InvalidPayload);
        }
    }
    let canonical_root = root.canonicalize().map_err(|_| InvalidPayload)?;
    let path = path.canonicalize().map_err(|_| InvalidPayload)?;
    if !path.starts_with(&canonical_root) || !path.is_file() {
        return Err(InvalidPayload);
    }
    let meta = fs::symlink_metadata(&path).map_err(|_| InvalidPayload)?;
    if !meta.is_file() || meta.len() > MAX as u64 {
        return Err(InvalidPayload);
    }
    let mut data = Vec::with_capacity(meta.len() as usize);
    fs::File::open(path)
        .and_then(|file| file.take(MAX as u64 + 1).read_to_end(&mut data))
        .map_err(|_| InvalidPayload)?;
    if data.len() > MAX {
        return Err(InvalidPayload);
    }
    Ok(data)
}

fn parse_hex32(hash: &str) -> Result<[u8; 32]> {
    if hash.len() != 64 {
        return Err(InvalidPayload);
    }
    let mut out = [0u8; 32];
    for (i, slot) in out.iter_mut().enumerate() {
        *slot = u8::from_str_radix(&hash[i * 2..i * 2 + 2], 16).map_err(|_| InvalidPayload)?;
    }
    Ok(out)
}

fn blob(dir: &Path, hash: &str) -> Result<Vec<u8>> {
    let expected = parse_hex32(hash)?;
    let raw = asset(dir, "blobs", hash, "blob")?;
    let matches = |data: &[u8]| Sha256::digest(data).as_slice() == expected;
    // Check CXPZ first so compressed blobs only pay one SHA-256 pass instead of two.
    if let Some(frame) = raw.strip_prefix(b"CXPZ")
        && let Ok(decoded) = expand(frame)
        && matches(&decoded)
    {
        return Ok(decoded);
    }
    if matches(&raw) {
        return Ok(raw);
    }
    Err(InvalidPayload)
}

// ClipboardX CXPZ stores a little-endian output length followed by tagged
// literals or overlapping LZ77 matches. Reject truncated and overlong frames.
fn expand(frame: &[u8]) -> Result<Vec<u8>> {
    let (bytes, mut src) = frame.split_first_chunk().ok_or(InvalidPayload)?;
    let len = u32::from_le_bytes(*bytes) as usize;
    // At most 131 output bytes per three-byte match.
    if len > MAX || len > src.len().saturating_mul(44) {
        return Err(InvalidPayload);
    }
    let mut out = Vec::with_capacity(len.min(64 * 1024));
    while let Some(&tag) = src.split_off_first() {
        let count = usize::from(tag & 127) + if tag < 128 { 1 } else { 4 };
        if count > len - out.len() {
            return Err(InvalidPayload);
        }
        if tag < 128 {
            out.extend_from_slice(src.split_off(..count).ok_or(InvalidPayload)?);
        } else {
            let (bytes, rest) = src.split_first_chunk().ok_or(InvalidPayload)?;
            src = rest;
            let offset = u16::from_le_bytes(*bytes) as usize;
            if offset == 0 || offset > out.len() {
                return Err(InvalidPayload);
            }
            for _ in 0..count {
                out.push(out[out.len() - offset]);
            }
        }
    }
    if out.len() != len {
        return Err(InvalidPayload);
    }
    Ok(out)
}

#[cfg(test)]
mod tests;
