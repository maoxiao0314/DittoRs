//! The preference is persisted. Only its resolved value is shared with the UI and workers.
use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
pub enum Locale {
    #[default]
    #[serde(rename = "auto")]
    Auto,
    #[serde(rename = "en")]
    En,
    #[serde(rename = "zh-CN")]
    ZhCn,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Language {
    En,
    ZhCn,
}

impl Locale {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::En => "en",
            Self::ZhCn => "zh-CN",
        }
    }

    pub const fn resolve(self, ui_lang_id: u16) -> Language {
        match self {
            // LANGID's low ten bits hold the primary language, independent of region.
            Self::Auto if ui_lang_id & 0x03ff == 0x04 => Language::ZhCn,
            Self::ZhCn => Language::ZhCn,
            Self::Auto | Self::En => Language::En,
        }
    }

    pub fn resolve_tag(self, tag: Option<&str>) -> Language {
        match self {
            Self::En => Language::En,
            Self::ZhCn => Language::ZhCn,
            Self::Auto => match tag {
                Some(raw)
                    if raw.get(..2).is_some_and(|p| p.eq_ignore_ascii_case("zh"))
                        && raw
                            .as_bytes()
                            .get(2)
                            .is_none_or(|b| matches!(b, b'-' | b'_' | b'.' | b'@')) =>
                {
                    Language::ZhCn
                }
                _ => Language::En,
            },
        }
    }
}

impl Language {
    pub const fn tag(self) -> &'static str {
        match self {
            Self::En => Locale::En.as_str(),
            Self::ZhCn => Locale::ZhCn.as_str(),
        }
    }
}

static CHINESE: AtomicBool = AtomicBool::new(false);

pub fn language() -> Language {
    if CHINESE.load(Ordering::Relaxed) {
        Language::ZhCn
    } else {
        Language::En
    }
}

pub fn set_language(language: Language) {
    CHINESE.store(language == Language::ZhCn, Ordering::Relaxed);
}

/// Both literals are mandatory. Named parameters are checked by format! in both branches.
#[macro_export]
macro_rules! messages {
    ($($name:ident $(($($arg:ident : $ty:ty),+ $(,)?))? => $en:literal, $zh:literal;)+) => {
        $(
            const _: () = assert!(!$en.is_empty() && !$zh.is_empty());
            $crate::messages!(@entry $name $(($($arg : $ty),+))? => $en, $zh);
        )+
    };
    (@entry $name:ident => $en:literal, $zh:literal) => {
        pub(crate) fn $name() -> &'static str {
            match $crate::i18n::language() {
                $crate::i18n::Language::En => $en,
                $crate::i18n::Language::ZhCn => $zh,
            }
        }
    };
    (@entry $name:ident ($($arg:ident : $ty:ty),+) => $en:literal, $zh:literal) => {
        pub(crate) fn $name($($arg: $ty),+) -> String {
            match $crate::i18n::language() {
                $crate::i18n::Language::En => format!($en, $($arg=$arg),+),
                $crate::i18n::Language::ZhCn => format!($zh, $($arg=$arg),+),
            }
        }
    };
}

messages! {
    no_selection => "Select a clip to paste.", "请先选择要粘贴的条目";
    unsupported => "Select clips with complete text or select files only.", "无法合并或转换这些格式，请选择带有完整文本的条目或仅选择文件";
    paste_size => "Paste exceeds 512 MiB or memory is unavailable.", "粘贴数据超过 512 MiB 或内存不足";
    invalid_text => "Invalid text encoding or embedded NUL.", "文本编码无效或含有嵌入的空字符";
    invalid_files => "The file list is damaged or uses mixed encodings.", "文件列表损坏或编码不一致";
    invalid_escape => "Invalid URL percent escape.", "URL 百分号转义无效";
    invalid_utf8 => "The decoded URL is not valid UTF-8.", "URL 解码结果不是有效的 UTF-8";
    invalid_json(line: usize, column: usize) => "Invalid JSON at line {line}, column {column}.", "JSON 格式错误，位于第 {line} 行第 {column} 列";
    missing_quote => "Close the double quote in your search.", "请补全搜索词右侧的双引号";
    invalid_filter(key: &str) => "Check the value after {key}:", "请检查 {key}: 后的筛选值";
    invalid_query => "Search terms cannot contain NUL.", "搜索词包含无法处理的空字符";
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_uses_chinese_for_all_regions_and_english_as_fallback() {
        for lang_id in [0x0804, 0x0404, 0x0c04, 0x1004, 0x1404, 0x7804, 0x7c04] {
            assert_eq!(Locale::Auto.resolve(lang_id), Language::ZhCn);
            assert_eq!(Locale::En.resolve(lang_id), Language::En);
        }
        for lang_id in [0, 0x0409, 0x040c, 0x0411, 0xffff] {
            assert_eq!(Locale::Auto.resolve(lang_id), Language::En);
            assert_eq!(Locale::ZhCn.resolve(lang_id), Language::ZhCn);
        }
    }

    #[test]
    fn locale_identifiers_round_trip_without_changing_auto() -> serde_json::Result<()> {
        assert_eq!(Locale::default(), Locale::Auto);
        for language in [Locale::Auto, Locale::En, Locale::ZhCn] {
            let value = serde_json::to_value(language)?;
            assert_eq!(value, language.as_str());
            assert_eq!(serde_json::from_value::<Locale>(value)?, language);
        }
        assert!(serde_json::from_str::<Locale>("\"fr\"").is_err());
        Ok(())
    }

    #[test]
    fn messages_switch_languages_and_keep_format_arguments() {
        use crate::{query::QueryError, transform::TransformError};
        let error = QueryError::InvalidValue("group".into());
        set_language(Language::ZhCn);
        assert_eq!(error.to_string(), "请检查 group: 后的筛选值");
        assert_eq!(
            TransformError::EmptySelection.to_string(),
            "请先选择要粘贴的条目"
        );
        assert_eq!(invalid_json(12, 3), "JSON 格式错误，位于第 12 行第 3 列");
        set_language(Language::En);
        assert_eq!(error.to_string(), "Check the value after group:");
        assert_eq!(
            TransformError::EmptySelection.to_string(),
            "Select a clip to paste."
        );
        assert_eq!(invalid_json(12, 3), "Invalid JSON at line 12, column 3.");
    }
}
