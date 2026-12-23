use std::borrow::Borrow;

use crate::{
    formats,
    model::{ClipFormat, ClipItem, FormatKind, PasteTransform},
};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};
use pulldown_cmark::{Event, Parser, TagEnd};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum TransformError {
    #[error("{}", crate::i18n::no_selection())]
    EmptySelection,
    #[error("{}", crate::i18n::unsupported())]
    Unsupported,
    #[error("{}", crate::i18n::invalid_text())]
    InvalidText,
    #[error("{}", crate::i18n::invalid_files())]
    InvalidFiles,
    #[error("{}", crate::i18n::invalid_escape())]
    InvalidEscape,
    #[error("{}", crate::i18n::invalid_utf8())]
    InvalidUtf8(#[from] std::str::Utf8Error),
    #[error("{}", crate::i18n::invalid_json(.0.line(), .0.column()))]
    Json(#[from] serde_json::Error),
}

pub fn plain_text(item: &ClipItem) -> Result<String, TransformError> {
    let mut text = String::new();
    append_text(&mut text, item)?;
    Ok(text)
}

fn append_text(text: &mut String, item: &ClipItem) -> Result<(), TransformError> {
    if !item.primary_kind.is_text() {
        return Err(TransformError::Unsupported);
    }
    let format = item.preferred_text().ok_or(TransformError::Unsupported)?;
    let bytes = &format.data;
    if format.name.eq_ignore_ascii_case("CF_UNICODETEXT") {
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
        let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
        text.push_str(std::str::from_utf8(&bytes[..end]).map_err(|_| TransformError::InvalidText)?);
    }
    Ok(())
}

// Keep each list's native ANSI or UTF-16 path bytes, including unpaired Windows surrogates.
// A clipboard allocation can contain extra padding beyond the two terminating NULs.
fn merge_files<T: Borrow<ClipItem>, E: From<TransformError>>(
    items: impl Iterator<Item = Result<T, E>>,
) -> Result<ClipItem, E> {
    let mut data = vec![0; 20];
    data[0] = 20;
    for item in items {
        let source = item?;
        let item = source.borrow();
        if item.primary_kind != FormatKind::Files {
            return Err(TransformError::Unsupported.into());
        }
        let (wide, names) = item
            .formats
            .iter()
            .find(|f| f.name.eq_ignore_ascii_case("CF_HDROP"))
            .and_then(|f| formats::drop_list(&f.data))
            .ok_or(TransformError::InvalidFiles)?;
        if data.len() > 20 && (data[16] != 0) != wide {
            return Err(TransformError::InvalidFiles.into());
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
            return Err(TransformError::InvalidFiles.into());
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
    try_combine(items.iter().map(Ok), separator, reverse, steps)
}

/// Read one source at a time in paste order. A read or transform error stops the merge.
pub fn try_combine<T: Borrow<ClipItem>, E: From<TransformError>>(
    mut items: impl DoubleEndedIterator<Item = Result<T, E>> + ExactSizeIterator,
    separator: &str,
    reverse: bool,
    steps: &[PasteTransform],
) -> Result<ClipItem, E> {
    let single = items.len() == 1;
    let mut ordered = std::iter::from_fn(|| {
        if reverse {
            items.next_back()
        } else {
            items.next()
        }
    });
    let first = ordered.next().ok_or(TransformError::EmptySelection)??;
    let plain = steps.is_empty() || steps == [PasteTransform::PlainText];
    let kind = first.borrow().primary_kind;
    if single && (steps.is_empty() || (plain && !kind.is_text())) {
        return Ok(first.borrow().clone());
    }
    let ordered = std::iter::once(Ok(first)).chain(ordered);
    if plain && kind == FormatKind::Files {
        return merge_files(ordered);
    }
    let mut text = String::new();
    for (i, item) in ordered.enumerate() {
        if i != 0 {
            text.push_str(separator);
        }
        append_text(&mut text, item?.borrow())?;
    }
    let text = apply_owned(text, steps)?;
    if text.contains('\0') {
        return Err(TransformError::InvalidText.into());
    }
    Ok(ClipItem::text(&text))
}

/// A small, deeply nested document can expand by orders of magnitude when indented.
/// Keep the original valid JSON if it would exceed the preview budget.
pub fn preview_json(text: &mut String, budget: usize) -> bool {
    use std::fmt::{self, Write};

    struct Output(String, usize);
    impl Write for Output {
        fn write_str(&mut self, s: &str) -> fmt::Result {
            if s.len() > self.1 - self.0.len() {
                return Err(fmt::Error);
            }
            self.0.push_str(s);
            Ok(())
        }
    }
    let Ok(value) = serde_json::from_str::<serde_json::Value>(text) else {
        return false;
    };
    let mut output = Output(String::new(), budget);
    if write!(output, "{value:#}").is_ok() {
        *text = output.0;
    }
    true
}

pub fn apply(input: &str, steps: &[PasteTransform]) -> Result<String, TransformError> {
    apply_owned(input.to_owned(), steps)
}

fn apply_owned(mut text: String, steps: &[PasteTransform]) -> Result<String, TransformError> {
    use PasteTransform::*;
    for step in steps {
        text = match step {
            PlainText => text,
            Trim => {
                text.truncate(text.trim_end().len());
                text.drain(..text.len() - text.trim_start().len());
                text
            }
            JoinLines => {
                let mut joined = String::new();
                for line in text
                    .split(['\r', '\n'])
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    if !joined.is_empty() {
                        joined.push(' ');
                    }
                    joined.push_str(line);
                }
                joined
            }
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
    fn streaming_releases_each_source_before_reading_the_next() {
        use std::rc::{Rc, Weak};
        let mut previous = Weak::new();
        let items = ["one", "", "three"].into_iter().map(|text| {
            assert!(previous.upgrade().is_none());
            let item = Rc::new(ClipItem::text(text));
            previous = Rc::downgrade(&item);
            Ok::<_, TransformError>(item)
        });
        let merged = try_combine(items, "/", true, &[Uppercase]).unwrap();
        assert_eq!(merged.preview_text, "THREE//ONE");
        assert!(previous.upgrade().is_none());
    }

    #[test]
    fn streaming_preserves_source_errors_and_stops_at_the_first_failure() {
        let items = (0..3).map(|i| match i {
            0 => Ok(ClipItem::text("valid")),
            1 => Err("read error".into()),
            _ => panic!("read past failure"),
        });
        let result: Result<_, Box<dyn std::error::Error>> = try_combine(items, "", false, &[]);
        assert_eq!(result.err().unwrap().to_string(), "read error");
    }

    #[test]
    fn editing_uses_the_complete_text_and_rejects_malformed_utf16() {
        let text = format!("{}尾部😀", "汉".repeat(2200));
        let mut item = ClipItem::text(&text);
        assert_eq!(plain_text(&item).unwrap(), text);
        item.formats[0].data = vec![0, 0xd8];
        assert!(matches!(
            plain_text(&item),
            Err(TransformError::InvalidText)
        ));
    }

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
        for reverse in [false, true] {
            assert!(matches!(
                combine(&[first.clone(), ClipItem::text("mixed")], "", reverse, &[]),
                Err(TransformError::Unsupported)
            ));
        }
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
    fn plain_text_exempts_non_text_formats() {
        use FormatKind::*;
        assert!([Text, Html, Rtf].into_iter().all(FormatKind::is_text));
        assert!(![Image, Files, Custom].into_iter().any(FormatKind::is_text));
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
