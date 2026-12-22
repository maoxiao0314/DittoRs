use std::time::Instant;

use serde::Deserialize;
use zeroize::{Zeroize, Zeroizing};

use crate::{formats::wide, model::ClipItem, policy::detect_sensitive};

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

fn sensitive_text(item: &ClipItem) -> Option<Zeroizing<String>> {
    // Prefer Unicode, but do not assume the different representations agree.
    for name in [
        "CF_UNICODETEXT",
        "CF_TEXT",
        "CF_OEMTEXT",
        "HTML Format",
        "Rich Text Format",
        "text/html",
        "text/rtf",
        "text/plain",
    ] {
        for format in item
            .formats
            .iter()
            .filter(|f| f.name.eq_ignore_ascii_case(name))
        {
            let bytes = &format.data;
            let text = if name == "CF_UNICODETEXT" {
                let mut text = Zeroizing::new(String::with_capacity(bytes.len() / 2 * 3));
                text.extend(
                    char::decode_utf16(wide(bytes).take_while(|&c| c != 0))
                        .map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER)),
                );
                text
            } else {
                let bytes = bytes.split(|b| *b == 0).next().unwrap_or_default();
                Zeroizing::new(String::from_utf8_lossy(bytes).into_owned())
            };
            if detect_sensitive(&text).is_some() {
                return Some(text);
            }
        }
    }
    [&item.ocr_text, &item.preview_text]
        .into_iter()
        .find(|text| detect_sensitive(text).is_some())
        .map(|text| Zeroizing::new(text.clone()))
}

/// Ordinary clips retain all formats. A sensitive clip never leaves this boundary with
/// any secondary payloads attached. None means the user requested immediate disposal.
pub fn classify(
    mut item: Box<ClipItem>,
    policy: SensitivePolicy,
) -> Result<Box<ClipItem>, Option<Secret>> {
    let Some(text) = sensitive_text(&item) else {
        return Ok(item);
    };
    wipe(&mut item);
    Err((policy != SensitivePolicy::Skip).then(|| Secret {
        text,
        policy,
        captured_at: Instant::now(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ClipFormat;

    #[test]
    fn detects_credentials_past_preview_and_wipes_all_representations() {
        let text = format!(
            "{}\n-----BEGIN PRIVATE KEY-----\nsynthetic",
            "中".repeat(40_000)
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
        item.ocr_text = "AKIAIOSFODNN7EXAMPLE".into();
        assert!(classify(Box::new(item), SensitivePolicy::Vault).is_err());
        assert!(classify(Box::new(ClipItem::text("普通文本")), SensitivePolicy::Vault).is_ok());
    }
}
