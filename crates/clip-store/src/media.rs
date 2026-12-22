//! Read-only media access for preview, overlays and OCR workers.

use std::{io::Cursor, path::Path};

use clip_core::model::FormatKind;
use html5ever::tokenizer::{
    BufferQueue, StartTag, Token, TokenSink, TokenSinkResult, Tokenizer, states::RawKind,
};
use image::{DynamicImage, ImageDecoder, ImageReader, Limits, RgbaImage, codecs::bmp::BmpDecoder};
use rusqlite::{Connection, OptionalExtension, params};

use crate::{Reader, Result, Store, StoreError, blob, kind};

const MAX_PAYLOAD: u64 = 128 * 1024 * 1024;
const MAX_EDGE: u32 = 16_384;

pub struct FormatInfo {
    pub name: String,
    pub raw_bytes: u64,
    pub stored_bytes: u64,
    pub compression: String,
    hash: String,
    pub(super) priority: i32,
    pub(super) win_format_id: Option<u32>,
}

pub struct Details {
    pub id: i64,
    pub kind: FormatKind,
    pub text: String,
    pub ocr_text: String,
    pub source_app: Option<String>,
    pub source_title: Option<String>,
    pub created_at_ms: i64,
    pub last_used_at_ms: i64,
    pub formats: Vec<FormatInfo>,
}

pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub pixels: RgbaImage,
}

impl Store {
    pub fn set_ocr(&self, id: i64, text: &str) -> Result<()> {
        let rows = self.db.execute(
            "UPDATE clips SET ocr_text=? WHERE id=? AND primary_kind='image'",
            params![text, id],
        )?;
        if rows == 0 {
            return Err(StoreError::Edit("图片条目已不存在"));
        }
        Ok(())
    }
}

impl FormatInfo {
    pub(super) fn data(&self, root: &Path) -> Result<Vec<u8>> {
        blob::read(root, &self.hash, self.raw_bytes as i64, &self.compression)
    }
}

pub(super) fn formats(db: &Connection, id: i64, preferred: &[&str]) -> Result<Vec<FormatInfo>> {
    let mut stmt = db.prepare_cached(
        "SELECT f.format_name, f.raw_size, b.stored_size, b.compression, f.blob_hash,
                f.priority, f.win_format_id
         FROM clip_formats f LEFT JOIN blobs b ON b.hash=f.blob_hash
         WHERE f.clip_id=?1 AND (?2 IS NULL OR f.format_name=?2 COLLATE NOCASE)
         ORDER BY f.priority DESC, f.id",
    )?;
    let info = |row: &rusqlite::Row<'_>| {
        let size = |index: usize| {
            let n = row.get::<_, i64>(index)?;
            u64::try_from(n).map_err(|_| rusqlite::Error::IntegralValueOutOfRange(index, n))
        };
        Ok(FormatInfo {
            name: row.get(0)?,
            raw_bytes: size(1)?,
            stored_bytes: size(2)?,
            compression: row.get(3)?,
            hash: row.get(4)?,
            priority: row.get(5)?,
            win_format_id: row.get(6)?,
        })
    };
    if preferred.is_empty() {
        return Ok(stmt
            .query_map(params![id, rusqlite::types::Null], info)?
            .collect::<rusqlite::Result<_>>()?);
    }
    for name in preferred {
        if let Some(format) = stmt.query_row(params![id, name], info).optional()? {
            return Ok(vec![format]);
        }
    }
    Ok(Vec::new())
}

impl Reader {
    fn read_format(&self, format: &FormatInfo) -> Result<Vec<u8>> {
        if format.raw_bytes > MAX_PAYLOAD {
            return Err(StoreError::Edit("载荷过大，无法预览"));
        }
        format.data(&self.blobs)
    }

    pub fn details(&self, id: i64) -> Result<Details> {
        let formats = formats(&self.db, id, &[])?;
        let mut details = self
            .db
            .prepare_cached(
                "SELECT primary_kind,preview_text,ocr_text,source_app,source_title,
                    created_at_ms,last_used_at_ms,file_paths FROM clips WHERE id=?",
            )?
            .query_row([id], |row| {
                let kind = kind(&row.get::<_, String>(0)?);
                Ok(Details {
                    id,
                    kind,
                    text: row.get(if kind == FormatKind::Files { 7 } else { 1 })?,
                    ocr_text: row.get(2)?,
                    source_app: row.get(3)?,
                    source_title: row.get(4)?,
                    created_at_ms: row.get(5)?,
                    last_used_at_ms: row.get(6)?,
                    formats,
                })
            })?;
        if details.kind.is_text() {
            for name in [
                "CF_UNICODETEXT",
                "CF_TEXT",
                "CF_OEMTEXT",
                "HTML Format",
                "text/html",
                "Rich Text Format",
                "text/rtf",
            ] {
                if let Some(format) = details
                    .formats
                    .iter()
                    .find(|f| f.name.eq_ignore_ascii_case(name))
                {
                    let bytes = self.read_format(format)?;
                    details.text = if name == "CF_UNICODETEXT" {
                        clip_core::formats::decoded_wide(&bytes)
                            .take_while(|&c| c != '\0')
                            .collect()
                    } else {
                        let end = bytes.iter().position(|&v| v == 0).unwrap_or(bytes.len());
                        let text = String::from_utf8_lossy(&bytes[..end]);
                        if matches!(name, "HTML Format" | "text/html") {
                            html_text(&text)
                        } else {
                            text.into_owned()
                        }
                    };
                    break;
                }
            }
        }
        Ok(details)
    }

    /// Prefer the lossless PNG representation; a broken alternate must not hide a valid bitmap.
    pub fn picture(&self, id: i64, max_edge: Option<u32>) -> Result<Picture> {
        let mut formats = formats(&self.db, id, &[])?;
        formats.sort_by_key(|format| match format.name.to_ascii_uppercase().as_str() {
            "PNG" | "IMAGE/PNG" => 0,
            "CF_DIBV5" => 1,
            "CF_DIB" => 2,
            _ => 3,
        });
        let mut error = StoreError::Edit("未找到支持的图片格式");
        for format in formats {
            let dib = match format.name.to_ascii_uppercase().as_str() {
                "CF_DIB" | "CF_DIBV5" => true,
                "PNG" | "IMAGE/PNG" | "JPEG" | "IMAGE/JPEG" | "WEBP" | "IMAGE/WEBP" | "BMP"
                | "IMAGE/BMP" | "GIF" | "IMAGE/GIF" => false,
                _ => continue,
            };
            match self.read_format(&format).and_then(|mut data| {
                let payload = if dib { bitmap_header(&mut data) } else { &data };
                decode(payload, dib, max_edge)
            }) {
                Ok(image) => return Ok(image),
                Err(e) => error = e,
            }
        }
        Err(error)
    }
}

// image 0.25.10 skips twelve extra mask bytes even for V4/V5 DIBs where
// masks are inline. Present the same 56-byte V3 prefix immediately before
// the pixels in the worker's private buffer, without copying the pixel array.
fn bitmap_header(data: &mut [u8]) -> &[u8] {
    if let Some(size @ (108 | 124)) = data.first_chunk().copied().map(u32::from_le_bytes)
        && data.len() >= size as usize
        && data[16..20] == 3u32.to_le_bytes()
    {
        let start = size as usize - 56;
        data.copy_within(..56, start);
        data[start..start + 4].copy_from_slice(&56u32.to_le_bytes());
        return &data[start..];
    }
    data
}

pub fn decode_image(data: &[u8], max_edge: Option<u32>) -> Result<Picture> {
    decode(data, false, max_edge)
}

fn decode(data: &[u8], dib: bool, max_edge: Option<u32>) -> Result<Picture> {
    if max_edge == Some(0) || data.len() as u64 > MAX_PAYLOAD {
        return Err(StoreError::Edit("图片载荷过大或尺寸无效"));
    }
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_EDGE);
    limits.max_image_height = Some(MAX_EDGE);
    limits.max_alloc = Some(MAX_PAYLOAD);
    let cursor = Cursor::new(data);
    let decoder: Box<dyn ImageDecoder + '_> = if dib {
        Box::new(BmpDecoder::new_without_file_header(cursor)?)
    } else {
        let mut reader = ImageReader::new(cursor).with_guessed_format()?;
        reader.limits(limits.clone());
        Box::new(reader.into_decoder()?)
    };
    let (width, height) = decoder.dimensions();
    limits.check_dimensions(width, height)?;
    limits.reserve(
        decoder
            .total_bytes()
            .max(u64::from(width) * u64::from(height) * 4),
    )?;
    let image = DynamicImage::from_decoder(decoder)?;
    let pixels = match max_edge {
        Some(edge) if edge < width.max(height) => image.thumbnail(edge, edge).into_rgba8(),
        _ => image.into_rgba8(),
    };
    Ok(Picture {
        width,
        height,
        pixels,
    })
}

#[derive(Default)]
struct VisibleText {
    text: String,
    hidden: bool,
}

impl TokenSink for VisibleText {
    type Handle = ();

    fn process_token(&mut self, token: Token, _: u64) -> TokenSinkResult<()> {
        match token {
            Token::CharacterTokens(s) if !self.hidden => self.text.push_str(&s),
            Token::TagToken(tag) => match &*tag.name {
                "script" | "style" | "title" | "template" | "noscript" => {
                    self.hidden = tag.kind == StartTag;
                    if self.hidden {
                        return TokenSinkResult::RawData(RawKind::Rawtext);
                    }
                }
                "p" | "br" | "div" | "li" | "tr" | "h1" | "h2" | "h3"
                    if !self.text.ends_with('\n') =>
                {
                    self.text.push('\n')
                }
                "td" | "th" if tag.kind == StartTag && !self.text.ends_with('\n') => {
                    self.text.push('\t')
                }
                _ => {}
            },
            _ => {}
        }
        TokenSinkResult::Continue
    }
}

fn html_text(html: &str) -> String {
    let fragment = html
        .split_once("<!--StartFragment-->")
        .map(|(_, rest)| {
            rest.split_once("<!--EndFragment-->")
                .map_or(rest, |(body, _)| body)
        })
        .unwrap_or_else(|| {
            if html.starts_with("Version:") {
                html.trim_start_matches(|c| c != '<')
            } else {
                html
            }
        });
    let mut input = BufferQueue::default();
    input.push_back(fragment.into());
    let mut parser = Tokenizer::new(VisibleText::default(), Default::default());
    let _ = parser.feed(&mut input);
    parser.end();
    parser.sink.text.trim().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use clip_core::{
        model::{ClipFormat, ClipItem},
        query::Query,
    };
    use image::{ImageFormat, Rgba};

    fn format(name: &str, data: Vec<u8>) -> ClipFormat {
        ClipFormat {
            name: name.into(),
            data,
            priority: 1,
            win_format_id: None,
        }
    }

    fn image(formats: Vec<ClipFormat>) -> ClipItem {
        ClipItem {
            primary_kind: FormatKind::Image,
            formats,
            ..Default::default()
        }
    }

    #[test]
    fn ocr_replacement_refreshes_fts_and_short_queries_without_affecting_text() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut db = Store::open(dir.path())?;
        let ids =
            db.insert_batch(&[image(vec![format("PNG", vec![1])]), ClipItem::text("正文")])?;
        let reader = db.reader()?;
        let count = |q| reader.count_in(&Query::parse(q).unwrap(), &crate::Scope::default());
        db.set_ocr(ids[0], "完整截图中的中文")?;
        assert_eq!(count("ocr:完整截图")?, 1);
        assert_eq!(count("截图中")?, 1);
        assert_eq!(count("ocr:中文")?, 1);
        assert_eq!(count("图")?, 1);
        assert!(db.set_ocr(ids[1], "中文").is_err());
        db.set_ocr(ids[0], "替换结果")?;
        assert_eq!(count("完整截图")?, 0);
        assert_eq!(count("中文")?, 0);
        assert_eq!(count("type:img ocr:替换结果")?, 1);
        assert_eq!(reader.details(ids[0])?.ocr_text, "替换结果");
        db.set_ocr(ids[0], "")?;
        assert_eq!(count("替换")?, 0);
        Ok(())
    }

    #[test]
    fn metadata_includes_private_formats_and_full_text_not_preview() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut db = Store::open(dir.path())?;
        let full = format!("{}🚲", "长行".repeat(2500));
        let mut text = ClipItem::text(&full);
        text.source_app = Some("code.exe".into());
        text.primary_kind = FormatKind::Html;
        text.formats
            .push(format("HTML Format", b"<script>test</script>".to_vec()));
        text.formats.push(format("Private", vec![23; 3000]));
        let id = db.insert_batch(&[text])?[0];
        let reader = db.reader()?;
        let details = reader.details(id)?;
        assert_eq!(details.source_app.as_deref(), Some("code.exe"));
        assert_eq!(details.text, full);
        assert_eq!(details.formats.len(), 3);
        assert_eq!(details.formats[1].name, "Private");
        assert_eq!(details.formats[1].raw_bytes, 3000);
        assert!(details.formats[1].stored_bytes < 3000);
        assert_eq!(details.formats[1].compression, "zstd");
        Ok(())
    }

    #[test]
    fn html_is_inert_and_keeps_visible_lines_and_decoded_entities() {
        let html = "Version:1.0\nSourceURL:file://example\n<html><!--StartFragment--><style>body{}</style><b>甲 &amp; 乙</b><br><script>if (a < b) f()</script><a href='url'>示例</a><!--EndFragment-->ignored</html>";
        assert_eq!(html_text(html), "甲 & 乙\n示例");
    }

    #[test]
    fn decode_supported_images_and_limit_dimensions() -> Result<()> {
        let source = RgbaImage::from_pixel(64, 32, Rgba([128, 64, 32, 255]));
        for codec in [
            ImageFormat::Png,
            ImageFormat::Jpeg,
            ImageFormat::WebP,
            ImageFormat::Gif,
            ImageFormat::Bmp,
        ] {
            let mut data = Cursor::new(Vec::new());
            DynamicImage::ImageRgba8(source.clone()).write_to(&mut data, codec)?;
            let thumb = decode_image(data.get_ref(), Some(16))?;
            assert_eq!((thumb.width, thumb.height), (64, 32));
            assert_eq!(thumb.pixels.dimensions(), (16, 8));
            let original = decode_image(data.get_ref(), None)?;
            assert_eq!(original.pixels.dimensions(), source.dimensions());
            assert!(decode_image(data.get_ref(), Some(0)).is_err());
        }
        let mut oversized = dib(40, 2);
        oversized[4..8].copy_from_slice(&((MAX_EDGE + 1) as i32).to_le_bytes());
        assert!(decode(&oversized, true, None).is_err());
        assert!(decode_image(&[1, 2, 3], None).is_err());
        Ok(())
    }

    fn dib(header: u32, height: i32) -> Vec<u8> {
        let mut data = vec![0; header as usize];
        data[..4].copy_from_slice(&header.to_le_bytes());
        data[4..8].copy_from_slice(&1i32.to_le_bytes());
        data[8..12].copy_from_slice(&height.to_le_bytes());
        data[12] = 1;
        data[14] = 24;
        data.extend_from_slice(&[0, 0, 255, 0, 255, 0, 0, 0]);
        data
    }

    #[test]
    fn bitfield_headers_contain_their_own_masks_and_alpha() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut db = Store::open(dir.path())?;
        let reader = db.reader()?;
        for header in [108, 124] {
            let mut data = dib(header, -2);
            data[14] = 32;
            data[16] = 3;
            data[40..56].copy_from_slice(&[0, 0, 255, 0, 0, 255, 0, 0, 255, 0, 0, 0, 0, 0, 0, 255]);
            data[header as usize + 3] = 227;
            let id = db.insert_batch(&[image(vec![format("CF_DIBV5", data.clone())])])?[0];
            assert_eq!(
                reader.picture(id, None)?.pixels[(0, 0)],
                Rgba([255, 0, 0, 227])
            );
            assert_eq!(db.load(id)?.formats[0].data, data);
        }
        Ok(())
    }

    #[test]
    fn dib_orientation_and_invalid_png_fallback() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut db = Store::open(dir.path())?;
        let ids = db.insert_batch(&[
            image(vec![
                format("PNG", vec![1, 2, 3]),
                format("CF_DIB", dib(40, 2)),
            ]),
            image(vec![format("CF_DIBV5", dib(124, -2))]),
        ])?;
        let reader = db.reader()?;
        let blue = Rgba([0, 0, 255, 255]);
        let red = Rgba([255, 0, 0, 255]);
        assert_eq!(reader.picture(ids[0], None)?.pixels[(0, 0)], blue);
        assert_eq!(reader.picture(ids[1], None)?.pixels[(0, 0)], red);
        Ok(())
    }
}
