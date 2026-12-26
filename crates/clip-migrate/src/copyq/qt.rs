//! CopyQ v1–4 (QDataStream Qt_4_7). See src/gui/mainwindow.cpp and src/item/serialize.cpp upstream.
use std::io::{self, BufRead, Read};

use clip_core::model::ClipItem;
use flate2::{Decompress, FlushDecompress, Status};

use super::{Emit, LIMIT, item};
use crate::{ImportError, Result};

clip_core::messages! {
    incompatible => "Choose an unencrypted CopyQ export (v1–4).", "请选择未加密的 CopyQ 导出文件（v1–4）。";
    setting => "Unknown CopyQ setting type. Export only the tabs.", "未知的 CopyQ 设置类型。请仅导出标签页。";
}

fn number(input: &mut dyn Read) -> Result<u32> {
    let mut bytes = [0; 4];
    input.read_exact(&mut bytes)?;
    Ok(u32::from_be_bytes(bytes))
}

fn length(input: &mut dyn Read) -> Result<usize> {
    Ok(match number(input)? {
        u32::MAX => 0, // Qt null byte array
        n => n as usize,
    })
}

fn skip(input: &mut dyn Read, n: usize) -> Result<()> {
    if n == 0 {
        return Ok(());
    }
    // Avoid setting up an 8 KiB io::copy buffer for tiny 1–8 byte QVariant headers.
    if n <= 64 {
        let mut buf = [0u8; 64];
        input
            .read_exact(&mut buf[..n])
            .map_err(|_| ImportError::InvalidPayload)?;
        return Ok(());
    }
    if io::copy(&mut input.take(n as u64), &mut io::sink())? != n as u64 {
        return Err(ImportError::InvalidPayload);
    }
    Ok(())
}

fn bytes(input: &mut dyn Read, n: usize) -> Result<Vec<u8>> {
    // Grow incrementally so a truncated stream with a huge declared length never
    // forces a multi-MiB zeroed allocation upfront.
    let mut data = Vec::with_capacity(n.min(64 * 1024));
    let read = input.take(n as u64).read_to_end(&mut data)?;
    if read != n {
        return Err(io::Error::from(io::ErrorKind::UnexpectedEof).into());
    }
    Ok(data)
}

fn string(input: &mut dyn Read) -> Result<String> {
    let n = length(input)?;
    if n > 65536 || n % 2 != 0 {
        return Err(ImportError::InvalidPayload);
    }
    let data = bytes(input, n)?;
    char::decode_utf16(
        data.as_chunks::<2>()
            .0
            .iter()
            .copied()
            .map(u16::from_be_bytes),
    )
    .collect::<std::result::Result<_, _>>()
    .map_err(|_| ImportError::InvalidPayload)
}

pub(super) fn archive(input: &mut impl BufRead, emit: &mut Emit<'_>) -> Result<bool> {
    let n = length(input)?;
    if n != 8 {
        return Err(ImportError::Schema(incompatible()));
    }
    let complete = match bytes(input, n)?.as_slice() {
        b"CopyQ v1" | b"CopyQ v2" => {
            if string(input)?.is_empty() {
                return Err(ImportError::InvalidPayload);
            }
            tab(input, emit)?
        }
        b"CopyQ v3" => map(input, emit, 0, Role::Header)?,
        b"CopyQ v4" => {
            let mut tabs = 0;
            map(input, emit, 0, Role::Names(&mut tabs))?;
            for _ in 0..tabs {
                if !map(input, emit, 0, Role::Tab)? {
                    return Ok(false);
                }
            }
            true
        }
        _ => return Err(ImportError::Schema(incompatible())),
    };
    if complete && !input.fill_buf()?.is_empty() {
        return Err(ImportError::InvalidPayload);
    }
    Ok(complete)
}

enum Role<'a> {
    Header,
    Names(&'a mut u32),
    Tabs,
    Tab,
    Data,
    Ignore,
}

fn map(
    input: &mut dyn Read,
    emit: &mut Emit<'_>,
    depth: usize,
    mut role: Role<'_>,
) -> Result<bool> {
    let mut found = false;
    for _ in 0..number(input)? {
        let key = string(input)?;
        let child = match (&mut role, key.as_str()) {
            (Role::Names(count), "tabs") => Role::Names(count),
            (Role::Header, "tabs") => Role::Tabs,
            (Role::Tab, "data") => Role::Data,
            _ => Role::Ignore,
        };
        if !matches!(child, Role::Ignore) && std::mem::replace(&mut found, true) {
            return Err(ImportError::InvalidPayload);
        }
        if !variant(input, emit, depth + 1, child)? {
            return Ok(false);
        }
    }
    if !found && !matches!(role, Role::Ignore) {
        return Err(ImportError::InvalidPayload);
    }
    Ok(true)
}

fn variant(
    input: &mut dyn Read,
    emit: &mut Emit<'_>,
    depth: usize,
    role: Role<'_>,
) -> Result<bool> {
    if depth > 16 {
        return Err(ImportError::InvalidPayload);
    }
    let kind = number(input)?;
    skip(input, 1)?; // isNull
    match role {
        Role::Names(count) if matches!(kind, 9 | 11) => {
            *count = number(input)?;
            for _ in 0..*count {
                if kind == 9 {
                    if number(input)? != 10 {
                        return Err(ImportError::InvalidPayload);
                    }
                    skip(input, 1)?;
                }
                string(input)?;
            }
            return Ok(true);
        }
        Role::Tabs if kind == 9 => {
            for _ in 0..number(input)? {
                if !variant(input, emit, depth + 1, Role::Tab)? {
                    return Ok(false);
                }
            }
        }
        Role::Tab if kind == 8 => return map(input, emit, depth, Role::Tab),
        Role::Data if kind == 12 => {
            let n = length(input)?;
            let mut payload = input.take(n as u64);
            if !tab_bounded(&mut payload, Some(n as u64), emit)? {
                return Ok(false);
            }
            if payload.limit() != 0 {
                return Err(ImportError::InvalidPayload);
            }
        }
        Role::Ignore => match kind {
            // QVariant::Invalid (type 0) writes only (type=0, isNull=1) with no payload length.
            0 => {}
            1 => skip(input, 1)?,
            2 | 3 => skip(input, 4)?,
            4..=6 | 21 | 25 => skip(input, 8)?,
            8 => return map(input, emit, depth, Role::Ignore),
            9 => {
                for _ in 0..number(input)? {
                    if !variant(input, emit, depth + 1, Role::Ignore)? {
                        return Ok(false);
                    }
                }
            }
            11 => {
                for _ in 0..number(input)? {
                    let n = length(input)?;
                    skip(input, n)?;
                }
            }
            10 | 12 => {
                let n = length(input)?;
                skip(input, n)?;
            }
            _ => return Err(ImportError::Schema(setting())),
        },
        _ => return Err(ImportError::InvalidPayload),
    }
    Ok(true)
}

pub(super) fn tab(input: &mut dyn Read, emit: &mut Emit<'_>) -> Result<bool> {
    tab_bounded(input, None, emit)
}

fn tab_bounded(input: &mut dyn Read, max_bytes: Option<u64>, emit: &mut Emit<'_>) -> Result<bool> {
    let count = number(input)?;
    if count > 100_000 {
        // CopyQ MAX_ITEMS per tab
        return Err(ImportError::InvalidPayload);
    }
    // Every serialized record requires at least a 4-byte version header.
    if max_bytes.is_some_and(|n| u64::from(count).saturating_mul(4) > n.saturating_sub(4)) {
        return Err(ImportError::InvalidPayload);
    }
    for index in 0..count {
        let item = match record(input) {
            Ok(item) => item,
            // Reject empty/truncated tabs at record 0 so a 4-byte corrupt file
            // cannot amplify into 100,000 skipped records.
            Err(ImportError::File(ref e))
                if e.kind() == io::ErrorKind::UnexpectedEof && index == 0 =>
            {
                return Err(ImportError::InvalidPayload);
            }
            // Individual rows lack a frame length. Resume at the next bounded tab.
            Err(err)
                if matches!(err, ImportError::InvalidPayload)
                    || matches!(err, ImportError::File(ref e) if e.kind() == io::ErrorKind::UnexpectedEof) =>
            {
                io::copy(input, &mut io::sink())?;
                for _ in index..count {
                    if !emit(None)? {
                        return Ok(false);
                    }
                }
                return Ok(true);
            }
            Err(err) => return Err(err),
        };
        if !emit(item)? {
            return Ok(false);
        }
    }
    Ok(true)
}

fn record(input: &mut dyn Read) -> Result<Option<ClipItem>> {
    let version = number(input)? as i32;
    let count = match version {
        -3 => {
            number(input)?;
            let n = length(input)?;
            skip(input, n)?;
            return Ok(None);
        }
        -2 => number(input)?,
        n if n >= 0 => n as u32,
        _ => return Err(ImportError::InvalidPayload),
    };
    if count > 1024 {
        return Err(ImportError::InvalidPayload);
    }
    let mut fields = Vec::new();
    let mut budget = LIMIT;
    let mut valid = true;
    for _ in 0..count {
        let mut mime = string(input)?;
        let mut compressed = true;
        if version == -2 {
            let mut flag = [0];
            input.read_exact(&mut flag)?;
            compressed = flag[0] != 0;
            if let Some(name) = expand(&mime) {
                mime = name;
            } else {
                valid = false;
            }
        }
        if mime.len() > 1024 {
            valid = false;
        }
        let n = length(input)?;
        if !valid || n > LIMIT || (!compressed && n > budget) {
            skip(input, n)?;
            valid = false;
            continue;
        }
        let mut data = bytes(input, n)?;
        if compressed && n > 0 {
            let Some(decoded) = inflate(&data, budget) else {
                valid = false;
                continue;
            };
            data = decoded;
        }
        budget -= data.len();
        fields.push((mime, data));
    }
    if valid { Ok(item(fields)) } else { Ok(None) }
}

fn inflate(data: &[u8], budget: usize) -> Option<Vec<u8>> {
    let (size, encoded) = data.split_first_chunk::<4>()?;
    let size = u32::from_be_bytes(*size) as usize;
    if size > budget {
        return None;
    }
    // qCompress(QByteArray()) encodes empty arrays as 4 zero bytes with no zlib tail.
    if size == 0 {
        return encoded.is_empty().then(Vec::new);
    }
    // Decompress incrementally so an untrusted header cannot force an upfront
    // multi-MiB allocation before zlib verifies the input stream.
    let mut decoded = Vec::with_capacity(size.min(64 * 1024));
    let mut zlib = Decompress::new(true);
    let mut buf = [0u8; 16 * 1024];
    let mut in_pos = 0usize;
    loop {
        let before_in = zlib.total_in();
        let before_out = zlib.total_out();
        let status = zlib
            .decompress(&encoded[in_pos..], &mut buf, FlushDecompress::None)
            .ok()?;
        let produced = (zlib.total_out() - before_out) as usize;
        let consumed = (zlib.total_in() - before_in) as usize;
        in_pos += consumed;
        if decoded.len().checked_add(produced)? > size {
            return None;
        }
        decoded.extend_from_slice(&buf[..produced]);
        match status {
            Status::StreamEnd => {
                return (decoded.len() == size && in_pos == encoded.len()).then_some(decoded);
            }
            Status::Ok | Status::BufError => {
                if produced == 0 && consumed == 0 {
                    return None;
                }
            }
        }
    }
}

fn expand(mime: &str) -> Option<String> {
    let mut chars = mime.chars();
    let code = chars.next()?.to_digit(16)? as usize;
    let prefix = [
        "",
        "application/x-copyq-owner-window-title",
        "application/x-copyq-item-notes",
        "application/x-copyq-",
        "text/plain",
        "text/html",
        "text/uri-list",
        "image/",
        "text/",
        "application/",
        "audio/",
        "video/",
    ]
    .get(code)?;
    Some(format!("{prefix}{}", chars.as_str()))
}
