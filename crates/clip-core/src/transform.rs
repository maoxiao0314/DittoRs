use crate::model::{FormatKind, PasteTransform};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};
use pulldown_cmark::{Event, Parser, TagEnd};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum TransformError {
    #[error("invalid URL percent escape")]
    InvalidEscape,
    #[error("URL does not decode to UTF-8")]
    InvalidUtf8(#[from] std::str::Utf8Error),
    #[error("invalid JSON: {0}")]
    Json(#[from] serde_json::Error),
}

/// Select the existing plain-text representation. None means paste the original formats.
pub fn plain_text(kind: FormatKind, text: Option<&str>) -> Option<&str> {
    match kind {
        FormatKind::Text | FormatKind::Html | FormatKind::Rtf => text,
        FormatKind::Image | FormatKind::Files | FormatKind::Custom => None,
    }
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
