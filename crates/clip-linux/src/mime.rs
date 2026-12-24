//! Translate selections once, at the boundary with the shared history format.
use std::path::PathBuf;

use clip_core::{
    formats,
    model::{ClipItem, FormatKind, PREVIEW_CHARS},
    policy::CapturePolicy,
};
use clip_platform::{Error, PasteMode, Result};
use url::Url;
use zeroize::{Zeroize, Zeroizing};

use crate::{MIMES, Offer, SECRET};

fn paths(data: &[u8]) -> Option<Vec<String>> {
    let paths = std::str::from_utf8(data)
        .ok()?
        .lines()
        .filter(|s| !s.is_empty() && !s.starts_with('#'))
        .take(65_537)
        .map(|line| {
            let uri = Url::parse(line).ok()?;
            if uri.scheme() != "file" || uri.query().is_some() || uri.fragment().is_some() {
                return None;
            }
            let path = uri
                .to_file_path()
                .ok()?
                .into_os_string()
                .into_string()
                .ok()?;
            (!path.contains('\0')).then_some(path)
        })
        .collect::<Option<Vec<_>>>()?;
    (1..=65_536).contains(&paths.len()).then_some(paths)
}

fn file_list(names: &[String]) -> Vec<u8> {
    let mut data = vec![0; 20];
    data[0] = 20;
    data[16] = 1;
    for name in names {
        data.extend(name.encode_utf16().chain([0]).flat_map(u16::to_le_bytes));
    }
    data.extend([0, 0]);
    data
}

pub fn decode(mut offer: Offer, app: String, policy: &CapturePolicy) -> Option<Box<ClipItem>> {
    let now = jiff::Timestamp::now().as_millisecond();
    let mut item = Box::new(ClipItem {
        created_at_ms: now,
        last_used_at_ms: now,
        source_app: (!app.is_empty()).then_some(app),
        ..ClipItem::default()
    });
    let mut formats = Vec::new();
    let mut payloads = Vec::new();
    let mut plain = false;
    for &mime in MIMES {
        let Some(data) = offer.remove(mime) else {
            continue;
        };
        let data = Zeroizing::new(data);
        if data.is_empty()
            || data.len() > policy.max_format_bytes
            || policy
                .blocked_formats
                .iter()
                .any(|name| name.eq_ignore_ascii_case(mime))
        {
            continue;
        }
        let (id, name, bytes) = match mime {
            "text/uri-list" => {
                let Some(paths) = paths(&data) else {
                    continue;
                };
                (15, "CF_HDROP", Zeroizing::new(file_list(&paths)))
            }
            "image/png" => (0, "PNG", data),
            "text/html" => (0, "HTML Format", data),
            _ if !plain => {
                let Ok(text) = std::str::from_utf8(&data) else {
                    continue;
                };
                plain = true;
                (
                    13,
                    "CF_UNICODETEXT",
                    Zeroizing::new(clip_core::model::ClipFormat::unicode(text).data),
                )
            }
            _ => continue,
        };
        let index = if id == 0 {
            100 + formats.len() as u32
        } else {
            id
        };
        formats.push((index, name.to_owned()));
        payloads.push((index, bytes));
    }
    policy.capture_formats(&mut item, &formats, |id, limit| {
        let (_, bytes) = payloads.iter_mut().find(|(key, _)| *key == id)?;
        (bytes.len() <= limit).then(|| std::mem::take(&mut **bytes))
    });
    if item.preview_text.is_empty()
        && item.primary_kind == FormatKind::Html
        && let Some(html) = item.formats.iter().find(|f| f.name == "HTML Format")
    {
        item.preview_text = String::from_utf8_lossy(&html.data)
            .chars()
            .take(PREVIEW_CHARS)
            .collect();
    }
    (!item.formats.is_empty()).then_some(item)
}

pub fn files(paths: &[PathBuf]) -> Result<Offer> {
    let mut uris = String::new();
    for path in paths {
        let url = Url::from_file_path(path).map_err(|_| Error::Unsupported)?;
        uris.push_str(url.as_str());
        uris.push_str("\r\n");
    }
    Ok(Offer::from([("text/uri-list".into(), uris.into_bytes())]))
}

pub fn text(text: &[u8], private: bool) -> Offer {
    let mut data = Offer::new();
    if private {
        data.insert(SECRET.into(), b"secret".to_vec());
    }
    for &name in &MIMES[..3] {
        data.insert(name.to_owned(), text.to_vec());
    }
    data
}

pub fn encode(item: &ClipItem, mode: PasteMode) -> Result<Offer> {
    let mut offer = Offer::new();
    if let Some(format) = item.preferred_text() {
        let mut raw = if format.name.eq_ignore_ascii_case("CF_UNICODETEXT") {
            formats::decoded_wide(&format.data)
                .take_while(|&c| c != '\0')
                .collect::<String>()
                .into_bytes()
        } else {
            format
                .data
                .split(|&b| b == 0)
                .next()
                .unwrap_or_default()
                .to_vec()
        };
        offer = text(&raw, false);
        raw.zeroize();
    }
    if mode != PasteMode::PlainText || !item.primary_kind.is_text() || offer.is_empty() {
        for f in &item.formats {
            let mime = match f.name.to_ascii_lowercase().as_str() {
                "png" | "image/png" => "image/png",
                "html format" | "text/html" => "text/html",
                "text/uri-list" => "text/uri-list",
                _ => continue,
            };
            offer.insert(mime.to_owned(), f.data.clone());
        }
        if !offer.contains_key("text/uri-list") {
            let names = formats::replay_paths(item).ok_or(Error::Unsupported)?;
            if !names.is_empty() {
                let paths = names.iter().map(PathBuf::from).collect::<Vec<_>>();
                offer.extend(files(&paths)?);
            }
        }
    }
    if offer.is_empty() {
        return Err(Error::Unsupported);
    }
    Ok(offer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linux_selections_use_searchable_and_replayable_formats() -> Result<()> {
        let mut offer = text("hello 世界".as_bytes(), false);
        offer.insert("text/html".into(), b"<b>hello</b>".to_vec());
        let item = decode(offer.clone(), "editor".into(), &CapturePolicy::default()).unwrap();
        assert_eq!(item.preview_text, "hello 世界");
        assert_eq!(item.formats.len(), 2);
        assert_eq!(encode(&item, PasteMode::AllFormats)?, offer);
        assert!(!encode(&item, PasteMode::PlainText)?.contains_key("text/html"));
        let offer = files(&["/folder/a b".into(), "/folder/示例".into()])?;
        let mut item = decode(offer.clone(), String::new(), &CapturePolicy::default()).unwrap();
        assert_eq!(item.primary_kind, FormatKind::Files);
        item.file_paths.clear(); // The store's replay plan returns payloads only.
        assert_eq!(encode(&item, PasteMode::PlainText)?, offer);
        assert!(paths(b"file://remote/path").is_none());
        assert!(paths(b"file:///a%00b").is_none());
        assert_eq!(text(b"private", true)[SECRET], b"secret");
        Ok(())
    }
}
