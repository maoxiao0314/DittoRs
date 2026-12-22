use std::{borrow::Cow, time::Instant};

use serde::Deserialize;
use zeroize::{Zeroize, Zeroizing};

use crate::{
    formats::decoded_wide,
    model::ClipItem,
    policy::{MIN_SENSITIVE_UNITS, detect_sensitive},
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

// The store preserves the entire allocation, including bytes after a text terminator.
// Scan each possible match, but never copy padding or unrelated segments into the vault.
fn sensitive_bytes(bytes: &[u8], unicode: bool) -> Option<Zeroizing<String>> {
    if unicode {
        for units in bytes.as_chunks::<2>().0.split(|pair| *pair == [0, 0]) {
            if units.len() < MIN_SENSITIVE_UNITS {
                continue;
            }
            let mut text = Zeroizing::new(String::with_capacity(units.len() * 3));
            text.extend(decoded_wide(units.as_flattened()));
            if detect_sensitive(&text).is_some() {
                return Some(text);
            }
        }
        return None;
    }
    for segment in bytes
        .split(|b| *b == 0)
        .filter(|s| s.len() >= MIN_SENSITIVE_UNITS)
    {
        match String::from_utf8_lossy(segment) {
            Cow::Borrowed(text) => {
                if detect_sensitive(text).is_some() {
                    return Some(Zeroizing::new(text.to_owned()));
                }
            }
            Cow::Owned(text) => {
                let text = Zeroizing::new(text);
                if detect_sensitive(&text).is_some() {
                    return Some(text);
                }
            }
        }
    }
    None
}

fn sensitive_text(item: &ClipItem) -> Option<Zeroizing<String>> {
    // Prefer Unicode, but do not assume the different representations agree.
    for name in [
        "CF_UNICODETEXT",
        "CF_TEXT",
        "CF_OEMTEXT",
        "CF_DSPTEXT",
        "HTML Format",
        "Rich Text Format",
        "text/html",
        "text/rtf",
        "text/plain",
    ] {
        for format in item.formats.iter().filter(|f| {
            let mut actual = f.name.as_str();
            if name.starts_with("text/")
                && let Some((mime, _)) = actual.split_once(';')
            {
                actual = mime.trim();
            }
            actual.eq_ignore_ascii_case(name)
        }) {
            if let Some(text) = sensitive_bytes(&format.data, name == "CF_UNICODETEXT") {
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
        for name in ["CF_UNICODETEXT", "CF_DSPTEXT", "text/plain", "HTML Format"] {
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
    }

    #[test]
    fn short_segments_do_not_mask_the_shortest_credential() {
        let text = "a\0pwd=\0".repeat(4096) + "pwd=x\0trailing";
        let wide = ClipItem::text(&text);
        for (bytes, unicode) in [(&wide.formats[0].data[..], true), (text.as_bytes(), false)] {
            assert_eq!(*sensitive_bytes(bytes, unicode).unwrap(), "pwd=x");
        }
        assert!(sensitive_bytes(b"pwd=\0x", false).is_none());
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
}
