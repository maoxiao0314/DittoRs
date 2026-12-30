use std::time::Instant;

use serde::Deserialize;
use zeroize::{Zeroize, Zeroizing};

use crate::{
    formats::classify_name,
    model::{ClipItem, FormatKind},
    policy::{MIN_SENSITIVE_UNITS, PrivacyRules, SensitiveKind},
};

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum SensitivePolicy {
    #[default]
    Skip,
    Ephemeral,
    Vault,
}

pub struct Secret {
    pub text: Zeroizing<String>,
    pub policy: SensitivePolicy,
    pub captured_at: Instant,
}

impl Secret {
    pub fn new(text: String, policy: SensitivePolicy) -> Self {
        Self {
            text: Zeroizing::new(text),
            policy,
            captured_at: Instant::now(),
        }
    }
}

pub fn wipe(item: &mut ClipItem) {
    item.preview_text.zeroize();
    item.ocr_text.zeroize();
    item.note.zeroize();
    item.file_paths.zeroize();
    item.source_title.zeroize();
    item.quick_paste_key.zeroize();
    for format in &mut item.formats {
        format.data.zeroize();
    }
}

type Hit = (SensitiveKind, Zeroizing<String>);

// The store preserves the entire allocation, including bytes after a text terminator.
// Scan each possible match, but never copy padding or unrelated segments into the vault.
fn min_units(rules: &PrivacyRules) -> usize {
    if rules.options().keywords.is_empty() && rules.options().regex.is_empty() {
        MIN_SENSITIVE_UNITS
    } else {
        1
    }
}

fn sensitive_wide(rules: &PrivacyRules, bytes: &[u8], big_endian: bool) -> Option<Hit> {
    let decode = if big_endian {
        u16::from_be_bytes
    } else {
        u16::from_le_bytes
    };
    for units in bytes.as_chunks::<2>().0.split(|pair| *pair == [0, 0]) {
        if units.len() < min_units(rules) {
            continue;
        }
        // Reserve once so growth never leaves a copy outside the zeroizing buffer.
        // An unpaired surrogate needs three bytes, a pair needs four of its six.
        let capacity = units
            .iter()
            .copied()
            .map(decode)
            .map(|u| 1 + usize::from(u >= 0x80) + usize::from(u >= 0x800))
            .sum();
        let mut text = Zeroizing::new(String::with_capacity(capacity));
        text.extend(
            char::decode_utf16(units.iter().copied().map(decode))
                .map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER)),
        );
        if let Some(kind) = rules.detect(&text) {
            return Some((kind, text));
        }
    }
    None
}

fn sensitive_bytes(rules: &PrivacyRules, bytes: &[u8]) -> Option<Hit> {
    for segment in bytes
        .split(|b| *b == 0)
        .filter(|s| s.len() >= min_units(rules))
    {
        if let Ok(text) = std::str::from_utf8(segment) {
            if let Some(kind) = rules.detect(text) {
                return Some((kind, Zeroizing::new(text.to_owned())));
            }
            continue;
        }
        // Compute exact decoded UTF-8 length first so we never allocate 3x segment
        // bytes for a single bad byte and never reallocate unzeroized heap chunks.
        let capacity: usize = segment
            .utf8_chunks()
            .map(|c| c.valid().len() + if c.invalid().is_empty() { 0 } else { 3 })
            .sum();
        let mut text = Zeroizing::new(String::with_capacity(capacity));
        for chunk in segment.utf8_chunks() {
            text.push_str(chunk.valid());
            if !chunk.invalid().is_empty() {
                text.push(char::REPLACEMENT_CHARACTER);
            }
        }
        if let Some(kind) = rules.detect(&text) {
            return Some((kind, text));
        }
    }
    None
}

fn sensitive_encoded(
    rules: &PrivacyRules,
    bytes: &[u8],
    name: &str,
    parameters: &str,
) -> Option<Hit> {
    match bytes {
        [0xff, 0xfe, rest @ ..] => return sensitive_wide(rules, rest, false),
        [0xfe, 0xff, rest @ ..] => return sensitive_wide(rules, rest, true),
        _ => {}
    }
    // These native formats use UTF-16LE even without a BOM or charset parameter.
    if [
        "UniformResourceLocatorW",
        "FileNameW",
        "text/x-moz-url",
        "text/unicode",
    ]
    .iter()
    .any(|format| name.eq_ignore_ascii_case(format))
    {
        return sensitive_wide(rules, bytes, false);
    }
    for field in parameters.split(';') {
        let Some((key, value)) = field.split_once('=') else {
            continue;
        };
        if key.trim().eq_ignore_ascii_case("charset") {
            match value.trim().trim_matches('"').to_ascii_lowercase().as_str() {
                "utf-16le" => return sensitive_wide(rules, bytes, false),
                "utf-16be" => return sensitive_wide(rules, bytes, true),
                "utf-16" => {
                    return sensitive_wide(rules, bytes, false)
                        .or_else(|| sensitive_wide(rules, bytes, true));
                }
                _ => {}
            }
        }
    }
    None
}

fn sensitive_text(rules: &PrivacyRules, item: &ClipItem) -> Option<Hit> {
    const BYTE_FORMATS: &[&str] = &[
        "CF_TEXT",
        "CF_OEMTEXT",
        "CF_DSPTEXT",
        "HTML Format",
        "Rich Text Format",
        "application/json",
        "application/xml",
    ];
    // Prefer Unicode, but do not assume the different representations agree.
    for format in &item.formats {
        if format.name.eq_ignore_ascii_case("CF_UNICODETEXT")
            && let Some(text) = sensitive_wide(rules, &format.data, false)
        {
            return Some(text);
        }
    }
    for format in &item.formats {
        if format.name.eq_ignore_ascii_case("CF_UNICODETEXT") {
            continue;
        }
        let (name, parameters) = format.name.split_once(';').unwrap_or((&format.name, ""));
        let name = name.trim();
        let known_text = name
            .get(..5)
            .is_some_and(|p| p.eq_ignore_ascii_case("text/"))
            || BYTE_FORMATS
                .iter()
                .any(|kind| name.eq_ignore_ascii_case(kind));
        // Also scan custom (non-standard, non-image, non-file) formats so user-allowed
        // text-bearing formats (e.g. CSV, YAML, UniformResourceLocatorW) cannot bypass policy.
        let custom_format = matches!(classify_name(name), (FormatKind::Custom, None));
        if !known_text && !custom_format {
            continue;
        }
        // A charset label must never suppress scanning the original byte stream.
        if let Some(text) = sensitive_encoded(rules, &format.data, name, parameters)
            .or_else(|| sensitive_bytes(rules, &format.data))
        {
            return Some(text);
        }
    }
    if let Some(kind) = rules.detect(&item.ocr_text) {
        return Some((kind, Zeroizing::new(item.ocr_text.clone())));
    }
    let preview = &item.preview_text;
    if preview.is_empty()
        || item.preferred_text().is_some_and(|format| {
            format.name.eq_ignore_ascii_case("CF_UNICODETEXT")
                && crate::formats::matches_preview(
                    crate::formats::decoded_wide(&format.data),
                    preview,
                )
        })
    {
        return None;
    }
    rules
        .detect(preview)
        .map(|kind| (kind, Zeroizing::new(preview.clone())))
}

/// Recheck every text representation before staging a copy outside the profile.
pub fn contains_sensitive_text(rules: &PrivacyRules, item: &ClipItem) -> bool {
    sensitive_text(rules, item).is_some()
}

/// Ordinary clips retain all formats. A sensitive clip never leaves this boundary with
/// any secondary payloads attached. None means the user requested immediate disposal.
pub fn classify(
    item: Box<ClipItem>,
    policy: SensitivePolicy,
) -> Result<Box<ClipItem>, Option<Secret>> {
    classify_with(item, policy, PrivacyRules::standard()).map_err(|(_, secret)| secret)
}

pub fn classify_with(
    mut item: Box<ClipItem>,
    policy: SensitivePolicy,
    rules: &PrivacyRules,
) -> Result<Box<ClipItem>, (SensitiveKind, Option<Secret>)> {
    let Some((kind, text)) = sensitive_text(rules, &item) else {
        return Ok(item);
    };
    wipe(&mut item);
    Err((
        kind,
        (policy != SensitivePolicy::Skip).then(|| Secret {
            text,
            policy,
            captured_at: Instant::now(),
        }),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ClipFormat;
    use crate::policy::detect_sensitive;

    #[test]
    fn unicode_preview_is_not_a_second_end_of_string_but_titles_and_attachments_are_checked() {
        let rules = PrivacyRules::compile(crate::policy::PrivacySettings {
            regex: vec!["尾$".into()],
            allow_regex: vec!["豁免$".into()],
            ..Default::default()
        })
        .unwrap();
        let prefix = "文".repeat(crate::model::PREVIEW_CHARS - 1) + "尾";
        let classify = |item| classify_with(Box::new(item), SensitivePolicy::Skip, &rules);
        assert!(classify(ClipItem::text(&format!("{prefix}后续"))).is_ok());
        let item = ClipItem::text(&format!("password=demo {prefix}豁免"));
        assert!(classify(item.clone()).is_ok());
        let mut title = item.clone();
        title.preview_text = "独立标题尾".into();
        assert!(matches!(
            classify(title),
            Err((SensitiveKind::Regex(1), None))
        ));
        let mut ocr = item.clone();
        ocr.ocr_text = "识别尾".into();
        assert!(classify(ocr).is_err());
        let mut extra = item.clone();
        extra.formats.push(ClipFormat::unicode("独立文本尾"));
        assert!(classify(extra).is_err());
        let mut padded = item;
        padded.formats[0]
            .data
            .extend(ClipFormat::unicode("终止符后尾").data);
        assert!(classify(padded).is_err());
    }

    #[test]
    fn exemption_in_one_representation_cannot_override_a_custom_hit_in_another() {
        let rules = PrivacyRules::compile(crate::policy::PrivacySettings {
            keywords: vec!["密".into()],
            allow_keywords: vec!["example".into()],
            ..Default::default()
        })
        .unwrap();
        let mut item = ClipItem::text("password=example");
        assert!(classify_with(Box::new(item.clone()), SensitivePolicy::Skip, &rules).is_ok());
        item.formats.push(ClipFormat {
            name: "HTML Format".into(),
            win_format_id: None,
            data: "密".as_bytes().to_owned(),
            priority: 0,
        });
        let Err((SensitiveKind::Keyword(1), Some(secret))) =
            classify_with(Box::new(item), SensitivePolicy::Vault, &rules)
        else {
            panic!()
        };
        assert_eq!(*secret.text, "密");
        assert!(matches!(
            classify_with(
                Box::new(ClipItem::text("密")),
                SensitivePolicy::Skip,
                &rules
            ),
            Err((SensitiveKind::Keyword(1), None))
        ));
    }

    #[test]
    fn custom_rules_scan_malformed_secondary_segments_after_an_allowed_one() {
        let rules = PrivacyRules::compile(crate::policy::PrivacySettings {
            keywords: vec!["密".into()],
            allow_keywords: vec!["example".into()],
            ..Default::default()
        })
        .unwrap();
        let mut item = ClipItem::text("example");
        item.formats.push(ClipFormat {
            name: "Vendor Clipboard Text".into(),
            win_format_id: None,
            data: [b"example\0\xff".as_slice(), "密\0public".as_bytes()].concat(),
            priority: 0,
        });
        let Err((SensitiveKind::Keyword(1), Some(secret))) =
            classify_with(Box::new(item), SensitivePolicy::Ephemeral, &rules)
        else {
            panic!("custom format was not classified")
        };
        assert_eq!(*secret.text, "�密");
    }

    #[test]
    fn detects_credentials_past_preview_and_wipes_all_representations() {
        let text = format!(
            "{}\n-----BEGIN {}-----\nsynthetic",
            "中".repeat(40_000),
            "PRIVATE KEY"
        );
        let mut item = ClipItem::text(&text);
        assert!(detect_sensitive(&item.preview_text).is_none());
        assert!(matches!(
            classify(Box::new(item.clone()), SensitivePolicy::Skip),
            Err(None)
        ));
        for policy in [SensitivePolicy::Ephemeral, SensitivePolicy::Vault] {
            let Err(Some(secret)) = classify(Box::new(item.clone()), policy) else {
                panic!()
            };
            assert_eq!(secret.policy, policy);
            assert_eq!(*secret.text, text);
        }
        wipe(&mut item);
        assert!(item.preview_text.is_empty() && item.formats[0].data.is_empty());
    }

    #[test]
    fn scans_all_stored_text_but_returns_only_the_sensitive_segment() {
        let text = "public\0password=synthetic;\0ignored";
        for name in [
            "CF_UNICODETEXT",
            "CF_DSPTEXT",
            "text/plain",
            "HTML Format",
            "Text/CSV",
            "application/json",
            "text/uri-list",
        ] {
            let mut item = ClipItem::text("public");
            let mut format = ClipItem::text(text).formats.remove(0);
            if name != "CF_UNICODETEXT" {
                format.data = text.as_bytes().to_vec();
                format.name = name.into();
                format.win_format_id = None;
            }
            item.formats.push(format);
            let Err(Some(secret)) = classify(Box::new(item), SensitivePolicy::Ephemeral) else {
                panic!("missing credential in {name}");
            };
            assert_eq!(*secret.text, "password=synthetic;");
        }
        let mut padded = ClipItem::text("public");
        padded.formats[0].data.extend([0; 31]);
        assert!(classify(Box::new(padded), SensitivePolicy::Skip).is_ok());

        // User-allowed custom formats carrying credentials cannot bypass policy.
        let mut custom = ClipItem::text("public");
        custom.formats.push(ClipFormat {
            name: "UniformResourceLocatorW".into(),
            win_format_id: None,
            data: b"https://user:secret@example.test".to_vec(),
            priority: 0,
        });
        assert!(matches!(
            classify(Box::new(custom), SensitivePolicy::Skip),
            Err(None)
        ));
    }

    #[test]
    fn short_segments_do_not_mask_the_shortest_credential() {
        let text = "a\0pwd=\0".repeat(4096) + "pwd=x\0trailing";
        let wide = ClipItem::text(&text);
        assert_eq!(
            *sensitive_wide(&PrivacyRules::default(), &wide.formats[0].data, false)
                .unwrap()
                .1,
            "pwd=x"
        );
        assert_eq!(
            *sensitive_bytes(&PrivacyRules::default(), text.as_bytes())
                .unwrap()
                .1,
            "pwd=x"
        );
        assert!(sensitive_bytes(&PrivacyRules::default(), b"pwd=\0x").is_none());
    }

    #[test]
    fn registered_wide_text_is_checked_even_without_a_bom_or_mime_charset() {
        for name in ["UniformResourceLocatorW", "filenamew", "text/x-moz-url"] {
            let mut item = ClipItem::text("ordinary");
            item.formats.push(ClipFormat {
                name: name.into(),
                win_format_id: None,
                data: ClipFormat::unicode("public\0https://user:synthetic@example.test\0tail").data,
                priority: 0,
            });
            let Err(Some(secret)) = classify(Box::new(item), SensitivePolicy::Ephemeral) else {
                panic!("missing wide text in {name}");
            };
            assert_eq!(*secret.text, "https://user:synthetic@example.test");
        }
    }

    #[test]
    fn utf16_mime_payloads_cannot_bypass_capture_policy() {
        for (name, big_endian, bom) in [
            ("text/plain; charset=\"UTF-16LE\"", false, false),
            ("text/plain; Charset = utf-16be", true, false),
            ("text/plain; charset=utf-16", true, false),
            ("text/html", true, true),
            ("text/rtf; charset=utf-16", false, true),
        ] {
            let mut item = ClipItem::text("ordinary");
            let data = bom
                .then_some(0xfeff)
                .into_iter()
                .chain("public\0pwd=x\0unrelated".encode_utf16())
                .flat_map(|c| {
                    if big_endian {
                        c.to_be_bytes()
                    } else {
                        c.to_le_bytes()
                    }
                })
                .collect();
            item.formats.push(ClipFormat {
                name: name.into(),
                win_format_id: None,
                data,
                priority: 0,
            });
            let Err(Some(secret)) = classify(Box::new(item), SensitivePolicy::Vault) else {
                panic!("missed wide MIME text in {name}");
            };
            assert_eq!(*secret.text, "pwd=x");
        }
    }

    #[test]
    fn mime_parameters_cannot_hide_a_sensitive_secondary_payload() {
        for name in [
            "TEXT/PLAIN; charset=utf-8",
            "text/html ;charset=UTF-8",
            "text/rtf; version=1",
        ] {
            let mut item = ClipItem::text("ordinary");
            item.formats.push(ClipFormat {
                name: name.into(),
                win_format_id: None,
                data: b"public\0pwd=x\0unrelated".to_vec(),
                priority: 0,
            });
            let Err(Some(secret)) = classify(Box::new(item), SensitivePolicy::Vault) else {
                panic!("missing credential in {name}");
            };
            assert_eq!(*secret.text, "pwd=x");
        }
    }

    #[test]
    fn secondary_representations_and_ocr_cannot_leak_into_public_history() {
        for name in ["CF_TEXT", "CF_OEMTEXT", "HTML Format", "Rich Text Format"] {
            let mut item = ClipItem::text("ordinary");
            item.formats.push(ClipFormat {
                name: name.into(),
                win_format_id: None,
                data: b"\xff password=synthetic;\0".to_vec(),
                priority: 0,
            });
            assert!(matches!(
                classify(Box::new(item), SensitivePolicy::Skip),
                Err(None)
            ));
        }
        let mut item = ClipItem::text("ordinary");
        item.ocr_text = format!("AKIA{}", "A".repeat(16));
        assert!(classify(Box::new(item), SensitivePolicy::Vault).is_err());
        assert!(classify(Box::new(ClipItem::text("普通文本")), SensitivePolicy::Vault).is_ok());
    }

    #[test]
    fn wide_decoding_preserves_mixed_and_invalid_units() {
        for big_endian in [false, true] {
            let units = "ordinary\0字😀ß"
                .encode_utf16()
                .chain([0xd800])
                .chain(" pwd=x\0end".encode_utf16());
            let mut data: Vec<_> = units
                .flat_map(if big_endian {
                    u16::to_be_bytes
                } else {
                    u16::to_le_bytes
                })
                .collect();
            data.push(1);
            assert_eq!(
                *sensitive_wide(&PrivacyRules::default(), &data, big_endian)
                    .unwrap()
                    .1,
                "字😀ß� pwd=x"
            );
        }
    }
}
