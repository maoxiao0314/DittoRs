use crate::model::{ClipItem, FormatKind, PREVIEW_CHARS};

pub const PLAIN_TEXT: [&str; 3] = ["CF_UNICODETEXT", "CF_TEXT", "CF_OEMTEXT"];

pub fn classify_name(name: &str) -> (FormatKind, Option<u32>) {
    use FormatKind::*;

    let mut buf = [0u8; 24];
    let Some(slot) = buf.get_mut(..name.len()) else {
        return (Custom, None);
    };
    slot.copy_from_slice(name.as_bytes());
    slot.make_ascii_uppercase();
    match &*slot {
        b"CF_TEXT" => (Text, Some(1)),
        b"CF_BITMAP" => (Image, Some(2)),
        b"CF_METAFILEPICT" => (Image, Some(3)),
        b"CF_SYLK" => (Custom, Some(4)),
        b"CF_DIF" => (Custom, Some(5)),
        b"CF_TIFF" => (Image, Some(6)),
        b"CF_OEMTEXT" => (Text, Some(7)),
        b"CF_DIB" => (Image, Some(8)),
        b"CF_PALETTE" => (Custom, Some(9)),
        b"CF_PENDATA" => (Custom, Some(10)),
        b"CF_RIFF" => (Custom, Some(11)),
        b"CF_WAVE" => (Custom, Some(12)),
        b"CF_UNICODETEXT" => (Text, Some(13)),
        b"CF_ENHMETAFILE" => (Image, Some(14)),
        b"CF_HDROP" => (Files, Some(15)),
        b"CF_LOCALE" => (Custom, Some(16)),
        b"CF_DIBV5" => (Image, Some(17)),
        b"CF_OWNERDISPLAY" => (Custom, Some(0x80)),
        b"CF_DSPTEXT" => (Text, Some(0x81)),
        b"CF_DSPBITMAP" => (Image, Some(0x82)),
        b"CF_DSPMETAFILEPICT" => (Image, Some(0x83)),
        b"CF_DSPENHMETAFILE" => (Image, Some(0x8e)),
        b"PNG" | b"IMAGE/PNG" | b"JPEG" | b"IMAGE/JPEG" | b"GIF" | b"IMAGE/GIF" | b"WEBP"
        | b"IMAGE/WEBP" | b"BMP" | b"IMAGE/BMP" => (Image, None),
        b"HTML FORMAT" | b"TEXT/HTML" => (Html, None),
        b"RICH TEXT FORMAT" | b"TEXT/RTF" => (Rtf, None),
        _ => (Custom, None),
    }
}

pub fn is_dib(name: &str) -> Option<bool> {
    if name.eq_ignore_ascii_case("CF_DIB") || name.eq_ignore_ascii_case("CF_DIBV5") {
        Some(true)
    } else if matches!(classify_name(name), (FormatKind::Image, None)) {
        Some(false)
    } else {
        None
    }
}

pub fn image_order(name: &str) -> u8 {
    if name.eq_ignore_ascii_case("PNG") || name.eq_ignore_ascii_case("image/png") {
        0
    } else if name.eq_ignore_ascii_case("CF_DIBV5") {
        1
    } else if name.eq_ignore_ascii_case("CF_DIB") {
        2
    } else {
        3
    }
}

pub fn decode_text(name: &str, bytes: &[u8], max_chars: Option<usize>) -> String {
    if name.eq_ignore_ascii_case("CF_UNICODETEXT") {
        let iter = decoded_wide(bytes).take_while(|&c| c != '\0');
        match max_chars {
            Some(limit) => iter.take(limit).collect(),
            None => iter.collect(),
        }
    } else {
        let bounded = match max_chars {
            Some(limit) => &bytes[..bytes.len().min(limit.saturating_mul(4))],
            None => bytes,
        };
        let end = bounded
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(bounded.len());
        let text = String::from_utf8_lossy(&bounded[..end]);
        match max_chars {
            Some(limit) => text.chars().take(limit).collect(),
            None => text.into_owned(),
        }
    }
}

/// Return the HTML document without transport metadata. A corrupt offset
/// must never turn SourceURL or another header into visible clipboard data.
pub fn cf_html_body(data: &[u8]) -> &[u8] {
    cf_html_parts(data).0
}

/// Prefer the fragment when pasting into an application expecting text/html.
pub fn strip_cf_html(data: &[u8]) -> &[u8] {
    let (body, fragment) = cf_html_parts(data);
    fragment.unwrap_or(body)
}

fn cf_html_parts(data: &[u8]) -> (&[u8], Option<&[u8]>) {
    let data = data.split(|&b| b == 0).next().unwrap_or_default();
    if !data.starts_with(b"Version:") {
        return (data, None);
    }
    let (mut start, mut end, mut offset) = (None, None, None);
    let mut header = 0;
    for line in data.split_inclusive(|&b| b == b'\n') {
        let Some(colon) = line.iter().position(|&b| b == b':') else {
            break;
        };
        let number = || {
            std::str::from_utf8(&line[colon + 1..])
                .ok()?
                .trim()
                .parse::<usize>()
                .ok()
        };
        match &line[..colon] {
            b"StartHTML" => offset = number(),
            b"StartFragment" => start = number(),
            b"EndFragment" => end = number(),
            b"Version" | b"EndHTML" | b"StartSelection" | b"EndSelection" | b"SourceURL" => (),
            _ => break,
        }
        header += line.len();
    }
    let begin = offset
        .filter(|&n| n >= header && data.get(n) == Some(&b'<'))
        .unwrap_or(header);
    let fragment = start.zip(end).and_then(|(s, e)| {
        if s < begin || s >= e {
            return None;
        }
        std::str::from_utf8(data.get(s..e)?).ok().map(str::as_bytes)
    });
    (&data[begin..], fragment)
}

pub fn encode_dropfiles<S: AsRef<str>>(paths: &[S]) -> Vec<u8> {
    let estimated: usize = paths.iter().map(|p| p.as_ref().len() * 2 + 2).sum();
    let mut data = Vec::with_capacity(22 + estimated);
    data.resize(20, 0);
    data[0] = 20;
    data[16] = 1;
    for path in paths {
        let s = path.as_ref();
        // Embedded NULs would split or prematurely terminate the double-NUL list.
        if s.is_empty() || s.contains('\0') {
            continue;
        }
        for unit in s.encode_utf16().chain([0]) {
            data.extend_from_slice(&unit.to_le_bytes());
        }
    }
    data.extend_from_slice(&[0, 0]);
    data
}

pub fn standard_id(name: &str) -> Option<u32> {
    classify_name(name).1
}

pub fn describe(item: &mut ClipItem, name: &str, prefix: &[u8]) -> Option<u32> {
    use FormatKind::*;
    let (kind, id) = classify_name(name);
    let priority = |kind| match kind {
        Custom => 0,
        Text => 1,
        Rtf => 2,
        Html => 3,
        Image => 4,
        Files => 5,
    };
    if priority(kind) > priority(item.primary_kind) {
        item.primary_kind = kind;
    }

    match kind {
        Files => {
            if let Some(paths) = drop_paths(prefix) {
                item.file_paths.extend(paths);
            }
        }
        Image if item.image_width.is_none() => {
            if let Some((width, height)) = dimensions(name, prefix) {
                item.image_width = Some(width);
                item.image_height = Some(height);
            }
        }
        _ => {}
    }
    id
}

/// A synthesized summary has no independent end-of-string boundary.
pub fn matches_preview(text: impl Iterator<Item = char>, preview: &str) -> bool {
    text.take_while(|&c| c != '\0')
        .take(PREVIEW_CHARS)
        .eq(preview.chars())
}

pub fn fallback_text(text: &mut String, id: Option<u32>, prefix: &[u8]) {
    let candidate: String = match id {
        Some(13) => decoded_wide(prefix)
            .take_while(|&c| c != '\0')
            .take(PREVIEW_CHARS)
            .collect(),
        Some(1 | 7 | 0x81) if text.is_empty() => {
            let bytes = prefix.split(|&b| b == 0).next().unwrap_or_default();
            String::from_utf8_lossy(bytes)
                .chars()
                .take(PREVIEW_CHARS)
                .collect()
        }
        _ => return,
    };
    if !candidate.is_empty() {
        *text = candidate;
    }
}

pub(crate) fn wide(bytes: &[u8]) -> impl Iterator<Item = u16> + '_ {
    bytes
        .as_chunks::<2>()
        .0
        .iter()
        .copied()
        .map(u16::from_le_bytes)
}

pub fn decoded_wide(bytes: &[u8]) -> impl Iterator<Item = char> + '_ {
    char::decode_utf16(wide(bytes)).map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER))
}

pub(crate) fn drop_list(bytes: &[u8]) -> Option<(bool, &[u8])> {
    let header = bytes.get(..20)?;
    let offset = u32::from_le_bytes(header[..4].try_into().ok()?) as usize;
    if offset < 20 {
        return None;
    }
    Some((header[16..20] != [0; 4], bytes.get(offset..)?))
}

/// Only complete, losslessly decoded lists are safe to use as capture identities.
pub fn canonical_drop_paths(bytes: &[u8]) -> Option<Vec<String>> {
    let mut paths = complete_paths(bytes, true)?;
    paths.sort_unstable();
    Some(paths)
}

/// Replay plans omit display metadata. Decode the original ordered list without
/// folding separators, sorting it or splitting a Unix file name at newlines.
pub fn replay_paths(clip: &ClipItem) -> Option<std::borrow::Cow<'_, [String]>> {
    if let Some(format) = clip
        .formats
        .iter()
        .find(|f| f.name.eq_ignore_ascii_case("CF_HDROP"))
    {
        complete_paths(&format.data, false).map(std::borrow::Cow::Owned)
    } else {
        Some(std::borrow::Cow::Borrowed(&clip.file_paths))
    }
}

fn complete_paths(bytes: &[u8], canonical: bool) -> Option<Vec<String>> {
    let (unicode, names) = drop_list(bytes)?;
    if unicode {
        parse_paths(char::decode_utf16(wide(names)).map(Result::ok), canonical)
    } else {
        // DROPFILES does not specify the ANSI code page.
        parse_paths(
            names.iter().map(|&b| b.is_ascii().then_some(char::from(b))),
            canonical,
        )
    }
}

fn parse_paths(chars: impl Iterator<Item = Option<char>>, canonical: bool) -> Option<Vec<String>> {
    // Bound allocations for a malformed list containing millions of tiny paths.
    const MAX_PATHS: usize = 65_536;
    const MAX_PATH_BYTES: usize = 128 * 1024;
    let mut paths = Vec::new();
    let mut path = String::new();
    for ch in chars {
        match ch? {
            '\0' if path.is_empty() => {
                return (!paths.is_empty()).then_some(paths);
            }
            '\0' if paths.len() == MAX_PATHS => return None,
            '\0' => paths.push(std::mem::take(&mut path)),
            _ if path.len() >= MAX_PATH_BYTES => return None,
            '/' if canonical => path.push('\\'),
            c => path.push(c),
        }
    }
    None
}

fn drop_paths(bytes: &[u8]) -> Option<Vec<String>> {
    let (unicode, names) = drop_list(bytes)?;
    let mut paths = Vec::new();
    let mut current = String::new();
    let mut saw_terminator = false;
    if unicode {
        for ch in decoded_wide(names) {
            if ch == '\0' {
                saw_terminator = true;
                if current.is_empty() {
                    break;
                }
                paths.push(std::mem::take(&mut current));
            } else {
                current.push(ch);
            }
        }
    } else {
        let end = names.iter().rposition(|&b| b == 0)?;
        saw_terminator = true;
        for part in names[..end].split(|&b| b == 0) {
            if part.is_empty() {
                break;
            }
            paths.push(String::from_utf8_lossy(part).into_owned());
        }
    }
    saw_terminator.then_some(paths)
}

fn dib_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    let size = u32::from_le_bytes(bytes.get(..4)?.try_into().ok()?) as usize;
    let header = bytes.get(..size)?;
    match size {
        12 => Some((
            u16::from_le_bytes(header[4..6].try_into().ok()?) as u32,
            u16::from_le_bytes(header[6..8].try_into().ok()?) as u32,
        )),
        40 | 52 | 56 | 108 | 124 => Some((
            u32::from_le_bytes(header[4..8].try_into().ok()?),
            i32::from_le_bytes(header[8..12].try_into().ok()?).unsigned_abs(),
        )),
        _ => None,
    }
}

fn jpeg_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if !bytes.starts_with(&[0xff, 0xd8]) {
        return None;
    }
    let mut i = 2usize;
    while i < bytes.len() {
        while bytes.get(i) == Some(&0xff) {
            i += 1;
        }
        let marker = *bytes.get(i)?;
        i += 1;
        if matches!(marker, 0x00 | 0x01 | 0xd0..=0xd9) {
            continue;
        }
        let seg_len = u16::from_be_bytes(bytes.get(i..i + 2)?.try_into().ok()?) as usize;
        if seg_len < 2 {
            return None;
        }
        if matches!(
            marker,
            0xc0..=0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf
        ) {
            let height = u16::from_be_bytes(bytes.get(i + 3..i + 5)?.try_into().ok()?) as u32;
            let width = u16::from_be_bytes(bytes.get(i + 5..i + 7)?.try_into().ok()?) as u32;
            return Some((width, height));
        }
        i = i.checked_add(seg_len)?;
    }
    None
}

fn webp_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.get(..4) != Some(b"RIFF") || bytes.get(8..12) != Some(b"WEBP") {
        return None;
    }
    match bytes.get(12..16)? {
        b"VP8 " if bytes.get(23..26) == Some(&[0x9d, 0x01, 0x2a]) => {
            let w = u16::from_le_bytes(bytes.get(26..28)?.try_into().ok()?) & 0x3fff;
            let h = u16::from_le_bytes(bytes.get(28..30)?.try_into().ok()?) & 0x3fff;
            Some((u32::from(w), u32::from(h)))
        }
        b"VP8L" if bytes.get(20) == Some(&0x2f) => {
            let bits = u32::from_le_bytes(bytes.get(21..25)?.try_into().ok()?);
            Some(((bits & 0x3fff) + 1, ((bits >> 14) & 0x3fff) + 1))
        }
        b"VP8X" => {
            let b = bytes.get(24..30)?;
            let w = 1 + (u32::from(b[0]) | (u32::from(b[1]) << 8) | (u32::from(b[2]) << 16));
            let h = 1 + (u32::from(b[3]) | (u32::from(b[4]) << 8) | (u32::from(b[5]) << 16));
            Some((w, h))
        }
        _ => None,
    }
}

fn dimensions(name: &str, bytes: &[u8]) -> Option<(u32, u32)> {
    let (width, height) =
        if name.eq_ignore_ascii_case("CF_DIB") || name.eq_ignore_ascii_case("CF_DIBV5") {
            dib_dimensions(bytes)?
        } else if (name.eq_ignore_ascii_case("BMP") || name.eq_ignore_ascii_case("image/bmp"))
            && bytes.starts_with(b"BM")
        {
            dib_dimensions(bytes.get(14..)?)?
        } else if (name.eq_ignore_ascii_case("PNG") || name.eq_ignore_ascii_case("image/png"))
            && bytes.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR")
        {
            (
                u32::from_be_bytes(bytes.get(16..20)?.try_into().ok()?),
                u32::from_be_bytes(bytes.get(20..24)?.try_into().ok()?),
            )
        } else if name.eq_ignore_ascii_case("GIF") || name.eq_ignore_ascii_case("image/gif") {
            if !matches!(bytes.get(..6), Some(b"GIF87a" | b"GIF89a")) {
                return None;
            }
            (
                u16::from_le_bytes(bytes.get(6..8)?.try_into().ok()?) as u32,
                u16::from_le_bytes(bytes.get(8..10)?.try_into().ok()?) as u32,
            )
        } else if name.eq_ignore_ascii_case("WEBP") || name.eq_ignore_ascii_case("image/webp") {
            webp_dimensions(bytes)?
        } else if name.eq_ignore_ascii_case("JPEG") || name.eq_ignore_ascii_case("image/jpeg") {
            jpeg_dimensions(bytes)?
        } else {
            return None;
        };
    let valid = 1..=i32::MAX as u32;
    (valid.contains(&width) && valid.contains(&height)).then_some((width, height))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item() -> ClipItem {
        ClipItem {
            primary_kind: FormatKind::Custom,
            ..Default::default()
        }
    }

    fn utf16(s: &str) -> Vec<u8> {
        s.encode_utf16().flat_map(u16::to_le_bytes).collect()
    }

    #[test]
    fn unicode_fallback_wins_in_either_order_and_stays_bounded() {
        let mut text = String::new();
        fallback_text(&mut text, Some(1), b"test\0tail");
        assert_eq!(text, "test");
        let bytes = utf16("测试😀\0ignored");
        fallback_text(&mut text, Some(13), &bytes);
        assert_eq!(text, "测试😀");
        fallback_text(&mut text, Some(1), b"other");
        assert_eq!(text, "测试😀");
        fallback_text(&mut text, Some(13), &utf16(&"汉".repeat(3000)));
        assert_eq!(text.chars().count(), PREVIEW_CHARS);
    }

    #[test]
    fn standard_names_do_not_depend_on_a_stored_id() {
        assert_eq!(standard_id("cf_Bitmap"), Some(2));
        assert_eq!(standard_id("CF_HDROP"), Some(15));
        assert_eq!(standard_id("Biff12"), None);
    }

    #[test]
    fn mixed_formats_keep_the_highest_priority() {
        let mut clip = item();
        for (name, kind) in [
            ("Vendor", FormatKind::Custom),
            ("Rich Text Format", FormatKind::Rtf),
            ("HTML Format", FormatKind::Html),
            ("PNG", FormatKind::Image),
            ("HTML Format", FormatKind::Image),
        ] {
            assert_eq!(describe(&mut clip, name, &[]), None);
            assert_eq!(clip.primary_kind, kind);
        }
        assert_eq!(describe(&mut clip, "CF_HDROP", &[]), Some(15));
        describe(&mut clip, "CF_DIB", &[]);
        assert_eq!(clip.primary_kind, FormatKind::Files);
    }

    #[test]
    fn replay_keeps_path_order_and_separators_while_identity_stays_canonical() {
        let mut data = vec![0; 20];
        data[0] = 20;
        data[16] = 1;
        data.extend(
            "/z/中文\nfile\0/a b\0\0"
                .encode_utf16()
                .flat_map(u16::to_le_bytes),
        );
        assert_eq!(
            canonical_drop_paths(&data).unwrap(),
            ["\\a b", "\\z\\中文\nfile"]
        );
        let mut clip = ClipItem::default();
        clip.formats.push(crate::model::ClipFormat {
            name: "CF_HDROP".into(),
            win_format_id: Some(15),
            priority: 1,
            data,
        });
        assert_eq!(&*replay_paths(&clip).unwrap(), &["/z/中文\nfile", "/a b"]);
        clip.formats[0].data.pop();
        assert!(replay_paths(&clip).is_none());
    }

    #[test]
    fn extracts_complete_drop_paths_only() {
        let mut bytes = vec![0; 24];
        bytes[0] = 24;
        bytes[16] = 1;
        bytes.extend(utf16("C:\\项目.rs\0D:\\图.png\0\0garbage\0"));
        let mut clip = item();
        describe(&mut clip, "CF_HDROP", &bytes);
        assert_eq!(clip.file_paths, [r"C:\项目.rs", r"D:\图.png"]);
        bytes.truncate(24);
        bytes.extend(utf16("目录😀"));
        bytes.extend([0, 0xd8, 0, 0, 1]);
        assert_eq!(drop_paths(&bytes).unwrap(), ["目录😀�"]);
        bytes.truncate(24);
        bytes[16] = 0;
        bytes.extend(b"one\0partial");
        assert_eq!(drop_paths(&bytes).unwrap(), ["one"]);
        bytes[0] = 255;
        assert!(drop_paths(&bytes).is_none());
        bytes[0] = 0;
        assert!(drop_paths(&bytes).is_none());
    }

    #[test]
    fn image_dimensions_handle_top_down_headers_and_truncation() {
        let mut dib = [0; 40];
        dib[0] = 40;
        dib[4] = 21;
        dib[8..12].copy_from_slice(&(-12i32).to_le_bytes());
        let mut clip = item();
        assert_eq!(describe(&mut clip, "CF_DIB", &dib), Some(8));
        assert_eq!((clip.image_width, clip.image_height), (Some(21), Some(12)));
        let png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x02\0\0\0\x03";
        assert_eq!(dimensions("PNG", png), Some((2, 3)));
        assert_eq!(dimensions("PNG", &png[..23]), None);
        assert_eq!(dimensions("CF_DIB", &dib[..39]), None);
        dib[8..12].copy_from_slice(&i32::MIN.to_le_bytes());
        assert_eq!(dimensions("CF_DIB", &dib), None);

        // GIF, JPEG, WebP (VP8L) and BMP headers are also parsed.
        assert_eq!(
            dimensions("image/gif", b"GIF89a\x10\x00\x20\x00"),
            Some((16, 32))
        );
        let jpeg = [
            0xff, 0xd8, 0xff, 0xe0, 0x00, 0x04, 0x00, 0x00, 0xff, 0xc0, 0x00, 0x0b, 0x08, 0x01,
            0xe0, 0x02, 0x80, 0x03, 0x00,
        ];
        assert_eq!(dimensions("image/jpeg", &jpeg), Some((640, 480)));
        let mut webp = b"RIFF\x14\x00\x00\x00WEBPVP8L\x05\x00\x00\x00\x2f\x00\x00\x00\x00".to_vec();
        let bits = 99u32 | (49u32 << 14);
        webp[21..25].copy_from_slice(&bits.to_le_bytes());
        assert_eq!(dimensions("image/webp", &webp), Some((100, 50)));
        let mut bmp = b"BM\0\0\0\0\0\0\0\0\0\0\0\0".to_vec();
        dib[8..12].copy_from_slice(&12i32.to_le_bytes());
        bmp.extend_from_slice(&dib);
        assert_eq!(dimensions("BMP", &bmp), Some((21, 12)));
    }

    #[test]
    fn encode_dropfiles_skips_empty_and_embedded_nul_paths() {
        let data = encode_dropfiles(&["C:\\a.txt", "C:\\bad\0split.txt", "", "D:\\b.txt"]);
        assert_eq!(
            complete_paths(&data, false).unwrap(),
            ["C:\\a.txt", "D:\\b.txt"]
        );
    }

    #[test]
    fn strip_cf_html_extracts_fragment_and_passes_plain_html_through() {
        let plain = b"<b>hello</b>";
        assert_eq!(strip_cf_html(plain), plain);
        let corrupt = b"Version:1.0\nStartHTML:0\nStartFragment:2\nEndFragment:29\nSourceURL:https://example.test/<id>\n<b>hello</b>\0";
        assert_eq!(strip_cf_html(corrupt), plain);
        assert_eq!(cf_html_body(corrupt), plain);
        let frag = b"<b>hi</b>";
        let template = "Version:0.9\r\nStartHTML:00000000\r\nStartFragment:00000000\r\nEndFragment:00000000\r\n";
        let start = template.len();
        let end = start + frag.len();
        let mut framed = format!(
            "Version:0.9\r\nStartHTML:{start:08}\r\nStartFragment:{start:08}\r\nEndFragment:{end:08}\r\n"
        )
        .into_bytes();
        framed.extend_from_slice(frag);
        framed.push(0);
        assert_eq!(strip_cf_html(&framed), frag);
    }
}
