use jiff::Timestamp;
use serde::{Deserialize, Serialize};

pub const PREVIEW_CHARS: usize = 2_000;
pub const INDEX_CHARS: usize = 131_072;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FormatKind {
    #[default]
    Text,
    Html,
    Rtf,
    Image,
    Files,
    Custom,
}

/// Fallback labels stay distinct from copied text until the view picks a language.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClipLabel {
    Text(String),
    Kind(FormatKind),
    Image(u32, u32),
}

impl FormatKind {
    pub fn is_text(self) -> bool {
        matches!(self, Self::Text | Self::Html | Self::Rtf)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Html => "html",
            Self::Rtf => "rtf",
            Self::Image => "image",
            Self::Files => "files",
            Self::Custom => "custom",
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct ClipFormat {
    pub name: String,
    pub win_format_id: Option<u32>,
    pub data: Vec<u8>,
    pub priority: i32,
}

impl ClipFormat {
    pub fn unicode(text: &str) -> Self {
        Self {
            name: "CF_UNICODETEXT".into(),
            win_format_id: Some(13),
            data: text
                .encode_utf16()
                .chain([0])
                .flat_map(u16::to_le_bytes)
                .collect(),
            priority: 0,
        }
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ClipItem {
    pub group_id: Option<i64>,
    pub primary_kind: FormatKind,
    #[serde(skip)] // Binary representations travel as separate content-addressed assets.
    pub formats: Vec<ClipFormat>,
    pub preview_text: String,
    pub ocr_text: String,
    pub file_paths: Vec<String>,
    pub note: String,
    pub quick_paste_key: Option<String>,
    pub source_app: Option<String>,
    pub source_title: Option<String>,
    pub image_width: Option<u32>,
    pub image_height: Option<u32>,
    pub is_sticky: bool,
    pub sticky_order: f64,
    pub dont_auto_delete: bool,
    pub custom_hotkey: Option<String>,
    pub paste_count: u32,
    pub created_at_ms: i64,
    pub last_used_at_ms: i64,
}

impl ClipItem {
    /// Prefer Unicode over legacy text regardless of the source's enumeration order.
    pub fn preferred_text(&self) -> Option<&ClipFormat> {
        crate::formats::PLAIN_TEXT.iter().find_map(|name| {
            self.formats
                .iter()
                .find(|f| f.name.eq_ignore_ascii_case(name))
        })
    }

    pub fn text(text: &str) -> Self {
        let now = Timestamp::now().as_millisecond();
        Self {
            formats: vec![ClipFormat::unicode(text)],
            preview_text: text.chars().take(PREVIEW_CHARS).collect(),
            created_at_ms: now,
            last_used_at_ms: now,
            ..Self::default()
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct GroupNode {
    pub parent_id: Option<i64>,
    pub name: String,
    pub sort_order: f64,
    pub color: Option<String>,
    pub hotkey: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasteTransform {
    PlainText,
    Trim,
    JoinLines,
    Uppercase,
    Lowercase,
    UrlEncode,
    UrlDecode,
    PrettyJson,
    MarkdownToText,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_is_bounded_without_truncating_the_utf16_payload() {
        let item = ClipItem::text(&format!("{}😀", "字".repeat(2_000)));
        assert_eq!(item.preview_text.chars().count(), 2_000);
        assert_eq!(item.primary_kind, FormatKind::Text);
        assert_eq!(item.created_at_ms, item.last_used_at_ms);
        assert_eq!(item.formats[0].win_format_id, Some(13));
        assert_eq!(&item.formats[0].data[4_000..], &[0x3d, 0xd8, 0, 0xde, 0, 0]);
    }
}
