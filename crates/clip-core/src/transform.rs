use crate::{
    formats,
    model::{ClipFormat, ClipItem, FormatKind, PasteTransform},
};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};
use pulldown_cmark::{Event, Parser, TagEnd};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum TransformError {
    #[error("请先选择要粘贴的条目")]
    EmptySelection,
    #[error("无法合并或转换这些格式，请选择带有完整文本的条目或仅选择文件")]
    Unsupported,
    #[error("文本编码无效或含有嵌入的空字符")]
    InvalidText,
    #[error("文件列表损坏或编码不一致")]
    InvalidFiles,
    #[error("invalid URL percent escape")]
    InvalidEscape,
    #[error("URL does not decode to UTF-8")]
    InvalidUtf8(#[from] std::str::Utf8Error),
    #[error("invalid JSON: {0}")]
    Json(#[from] serde_json::Error),
}

/// Select the existing plain-text representation. None means paste the original formats.
pub fn plain_text(kind: FormatKind, text: Option<&str>) -> Option<&str> {
    text.filter(|_| is_text(kind))
}

fn is_text(kind: FormatKind) -> bool {
    matches!(kind, FormatKind::Text | FormatKind::Html | FormatKind::Rtf)
}

fn payload<'a>(item: &'a ClipItem, name: &str) -> Option<&'a [u8]> {
    item.formats
        .iter()
        .find(|f| f.name.eq_ignore_ascii_case(name))
        .map(|f| f.data.as_slice())
}

fn append_text(text: &mut String, item: &ClipItem) -> Result<(), TransformError> {
    if !is_text(item.primary_kind) {
        return Err(TransformError::Unsupported);
    }
    if let Some(bytes) = payload(item, "CF_UNICODETEXT") {
        for c in char::decode_utf16(formats::wide(bytes)) {
            let c = c.map_err(|_| TransformError::InvalidText)?;
            if c == '\0' {
                return Ok(());
            }
            text.push(c);
        }
        if bytes.is_empty() || !bytes.len().is_multiple_of(2) {
            return Err(TransformError::InvalidText);
        }
    } else {
        let bytes = payload(item, "CF_TEXT")
            .or_else(|| payload(item, "CF_OEMTEXT"))
            .ok_or(TransformError::Unsupported)?;
        let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
        text.push_str(std::str::from_utf8(&bytes[..end]).map_err(|_| TransformError::InvalidText)?);
    }
    Ok(())
}

// Keep each list's native ANSI or UTF-16 path bytes, including unpaired Windows surrogates.
// A clipboard allocation can contain extra padding beyond the two terminating NULs.
fn merge_files<'a>(items: impl Iterator<Item = &'a ClipItem>) -> Result<ClipItem, TransformError> {
    let mut data = vec![0; 20];
    data[0] = 20;
    for item in items {
        let (wide, names) = payload(item, "CF_HDROP")
            .and_then(formats::drop_list)
            .ok_or(TransformError::InvalidFiles)?;
        if data.len() > 20 && (data[16] != 0) != wide {
            return Err(TransformError::InvalidFiles);
        }
        data[16] = u8::from(wide);
        let width = if wide { 2 } else { 1 };
        let mut previous_null = false;
        let end = names
            .chunks_exact(width)
            .position(|unit| {
                let is_null = unit.iter().all(|&b| b == 0);
                let done = previous_null && is_null;
                previous_null = is_null;
                done
            })
            .ok_or(TransformError::InvalidFiles)?;
        if end < 2 || names[..width].iter().all(|&b| b == 0) {
            return Err(TransformError::InvalidFiles);
        }
        data.extend_from_slice(&names[..end * width]);
    }
    data.resize(data.len() + 1 + usize::from(data[16]), 0);
    let mut item = ClipItem::default();
    let win_format_id = formats::describe(&mut item, "CF_HDROP", &data);
    item.formats.push(ClipFormat {
        name: "CF_HDROP".into(),
        win_format_id,
        data,
        priority: 0,
    });
    Ok(item)
}

/// Merge in selection order and transform the whole result. Never paste a truncated preview.
pub fn combine(
    items: &[ClipItem],
    separator: &str,
    reverse: bool,
    steps: &[PasteTransform],
) -> Result<ClipItem, TransformError> {
    if items.is_empty() {
        return Err(TransformError::EmptySelection);
    }
    let plain = steps.is_empty() || steps == [PasteTransform::PlainText];
    if let [item] = items
        && (steps.is_empty() || (plain && !is_text(item.primary_kind)))
    {
        return Ok(item.clone());
    }
    let ordered = (0..items.len()).map(|i| &items[if reverse { items.len() - 1 - i } else { i }]);
    if plain
        && items
            .iter()
            .all(|item| item.primary_kind == FormatKind::Files)
    {
        return merge_files(ordered);
    }
    let mut text = String::new();
    for (i, item) in ordered.enumerate() {
        if i != 0 {
            text.push_str(separator);
        }
        append_text(&mut text, item)?;
    }
    if !plain {
        text = apply(&text, steps)?;
    }
    if text.contains('\0') {
        return Err(TransformError::InvalidText);
    }
    Ok(ClipItem::text(&text))
}

pub fn apply(input: &str, steps: &[PasteTransform]) -> Result<String, TransformError> {
    use PasteTransform::*;
    let mut text = input.to_owned();
    for step in steps {
        text = match step {
            PlainText => text,
            Trim => text.trim().to_owned(),
            JoinLines => text
                .split(['\r', '\n'])
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(" "),
            Uppercase => text.to_uppercase(),
            Lowercase => text.to_lowercase(),
            UrlEncode => utf8_percent_encode(&text, URL_COMPONENT).to_string(),
            UrlDecode => decode(&text)?,
            PrettyJson => format!("{:#}", serde_json::from_str::<serde_json::Value>(&text)?),
            MarkdownToText => markdown_text(&text),
        };
    }
    Ok(text)
}

const URL_COMPONENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'~');

fn decode(input: &str) -> Result<String, TransformError> {
    for (index, _) in input.match_indices('%') {
        if !matches!(input.as_bytes()[index..], [b'%', a, b, ..] if a.is_ascii_hexdigit() && b.is_ascii_hexdigit())
        {
            return Err(TransformError::InvalidEscape);
        }
    }
    Ok(percent_decode_str(input).decode_utf8()?.into_owned())
}

fn markdown_text(input: &str) -> String {
    let mut text = String::new();
    for event in Parser::new(input) {
        match event {
            Event::Text(s) | Event::Code(s) => text.push_str(&s),
            Event::SoftBreak
            | Event::HardBreak
            | Event::End(
                TagEnd::Paragraph | TagEnd::Heading(_) | TagEnd::Item | TagEnd::CodeBlock,
            ) if !text.ends_with('\n') => text.push('\n'),
            _ => {}
        }
    }
    if text.ends_with('\n') {
        text.pop();
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use PasteTransform::*;

    #[test]
    fn batch_uses_full_text_in_selection_order_then_transforms() {
        let text = format!("  {}尾😀", "汉".repeat(2200));
        let mut rich = ClipItem::text(&text);
        rich.primary_kind = FormatKind::Html;
        rich.formats.insert(
            0,
            ClipFormat {
                name: "HTML Format".into(),
                win_format_id: None,
                data: vec![0, 255, 0],
                priority: 2,
            },
        );
        let items = [rich, ClipItem::text("b  ")];
        let original = combine(&items[..1], "", false, &[]).unwrap();
        assert!(original.formats == items[0].formats);
        let plain = combine(&items[..1], "", false, &[PlainText]).unwrap();
        assert!(plain.formats == ClipItem::text(&text).formats);
        let merged = combine(&items, "\r\n", false, &[Trim, Uppercase]).unwrap();
        assert!(merged.formats == ClipItem::text(&format!("{}\r\nB", text.trim())).formats);
        let reverse = combine(&items, " ➜ ", true, &[]).unwrap();
        assert!(reverse.formats == ClipItem::text(&format!("b   ➜ {text}")).formats);
    }

    #[test]
    fn batch_never_silently_skips_an_item_or_uses_its_preview() {
        assert!(matches!(
            combine(&[], "", false, &[]),
            Err(TransformError::EmptySelection)
        ));
        let mut image = ClipItem::text("ignored");
        image.primary_kind = FormatKind::Image;
        image.formats[0].name = "PNG".into();
        let plain = combine(std::slice::from_ref(&image), "", false, &[PlainText]).unwrap();
        assert!(plain.formats == image.formats);
        assert!(combine(&[ClipItem::text("ok"), image], "", false, &[]).is_err());
        let mut broken = ClipItem::text("preview");
        broken.formats[0].data = vec![0, 0xd8, 0, 0];
        assert!(combine(std::slice::from_ref(&broken), "", false, &[Trim]).is_err());
        broken.formats.clear();
        assert!(combine(&[broken], "", false, &[Trim]).is_err());
        assert!(combine(&[ClipItem::text("foo%00bar")], "", false, &[UrlDecode]).is_err());
        assert!(combine(&[ClipItem::text("bad json")], "", false, &[PrettyJson]).is_err());
    }

    #[test]
    fn batch_accepts_legacy_text_and_prefers_unicode() {
        let mut legacy = ClipItem::text("ignored");
        legacy.formats[0].name = "CF_TEXT".into();
        legacy.formats[0].data = b"first\0padding".to_vec();
        let mut modern = ClipItem::text("二");
        modern.formats.insert(0, legacy.formats[0].clone());
        let joined = combine(&[legacy, modern], "", false, &[]).unwrap();
        assert_eq!(joined.preview_text, "first二");
    }

    #[test]
    fn merged_dropfiles_preserve_order_inside_each_list_and_discard_padding() {
        let files = |list: &str| {
            let mut data = vec![0; 24];
            data[0] = 24;
            data[16] = 1;
            data.extend(list.encode_utf16().flat_map(u16::to_le_bytes));
            ClipItem {
                primary_kind: FormatKind::Files,
                formats: vec![ClipFormat {
                    name: "CF_HDROP".into(),
                    win_format_id: Some(15),
                    data,
                    priority: 0,
                }],
                ..Default::default()
            }
        };
        let first = files("A\0B\0\0pad");
        let second = files("甲\0\0");
        let result = combine(&[first.clone(), second], "unused", true, &[PlainText]).unwrap();
        assert_eq!(result.file_paths, ["甲", "A", "B"]);
        assert_eq!(
            result.formats[0].data[20..],
            files("甲\0A\0B\0\0").formats[0].data[24..]
        );
        assert!(combine(&[first.clone(), files("truncated\0")], "", false, &[]).is_err());
        let mut ansi = files("");
        ansi.formats[0].data[16] = 0;
        ansi.formats[0].data.extend(b"path\0\0");
        assert!(combine(&[first, ansi.clone()], "", false, &[]).is_err());
        let merged = combine(&[ansi.clone(), ansi], "", false, &[]).unwrap();
        assert_eq!(&merged.formats[0].data[20..], b"path\0path\0\0");
    }

    #[test]
    fn plain_text_requires_an_eligible_kind_and_a_text_representation() {
        use FormatKind::*;
        for kind in [Text, Html, Rtf] {
            assert_eq!(plain_text(kind, Some("正文")), Some("正文"));
            assert_eq!(plain_text(kind, None), None);
        }
        for kind in [Image, Files, Custom] {
            assert_eq!(plain_text(kind, Some("预览")), None);
        }
    }

    #[test]
    fn pipeline_preserves_input_and_applies_steps_in_order() {
        let input = "  Straße\r\n  甲\r乙\n\nZ  ";
        assert_eq!(apply(input, &[]).unwrap(), input);
        assert_eq!(apply(input, &[PlainText]).unwrap(), input);
        assert_eq!(
            apply(input, &[Trim, JoinLines, Uppercase]).unwrap(),
            "STRASSE 甲 乙 Z"
        );
        assert_eq!(apply("\u{3000}É\t", &[Lowercase, Trim]).unwrap(), "é");
        assert_eq!(apply("\r\n", &[JoinLines]).unwrap(), "");
        assert_eq!(apply("%20a%20", &[Trim, UrlDecode]).unwrap(), " a ");
        assert_eq!(apply("%20a%20", &[UrlDecode, Trim]).unwrap(), "a");
    }

    #[test]
    fn url_component_round_trip_and_decode_errors() {
        let input = "中 +/%-_.~";
        let encoded = apply(input, &[UrlEncode]).unwrap();
        assert_eq!(encoded, "%E4%B8%AD%20%2B%2F%25-_.~");
        assert_eq!(apply(&encoded, &[UrlDecode]).unwrap(), input);
        assert_eq!(apply("+%2b", &[UrlDecode]).unwrap(), "++");
        for invalid in ["%", "%1", "%XY", "%0g", "%中"] {
            assert!(matches!(
                apply(invalid, &[UrlDecode]),
                Err(TransformError::InvalidEscape)
            ));
        }
        assert!(matches!(
            apply("%FF", &[UrlDecode]),
            Err(TransformError::InvalidUtf8(_))
        ));
    }

    #[test]
    fn json_is_pretty_printed_or_returns_a_typed_error() {
        assert_eq!(
            apply(
                r#"{"z":123456789012345678901234567890,"a":0}"#,
                &[PrettyJson]
            )
            .unwrap(),
            "{\n  \"z\": 123456789012345678901234567890,\n  \"a\": 0\n}"
        );
        assert_eq!(
            apply(r#"{"x":1}"#, &[PrettyJson]).unwrap(),
            "{\n  \"x\": 1\n}"
        );
        assert!(matches!(
            apply("{", &[PrettyJson, Trim]),
            Err(TransformError::Json(_))
        ));
    }

    #[test]
    fn markdown_preserves_visible_labels_code_and_block_boundaries() {
        let markdown = "# 标题\n\n**粗体** [标签](https://example.org) `x_y`\n下一行  \n结束\n\n- 甲\n- 乙\n\n```\nx*y\n```";
        assert_eq!(
            apply(markdown, &[MarkdownToText]).unwrap(),
            "标题\n粗体 标签 x_y\n下一行\n结束\n甲\n乙\nx*y"
        );
        assert_eq!(apply("", &[MarkdownToText]).unwrap(), "");
    }
}
