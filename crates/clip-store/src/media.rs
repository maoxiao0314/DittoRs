//! Read-only media access for preview, overlays and OCR workers.

use std::{
    cell::{Cell, RefCell},
    io::{self, BufRead, Cursor, Read, Seek, SeekFrom},
};

use clip_core::{
    formats::{decode_text, image_order, is_dib},
    model::FormatKind,
};
use html5ever::tokenizer::{
    BufferQueue, StartTag, Token, TokenSink, TokenSinkResult, Tokenizer, states::RawKind,
};
use image::{DynamicImage, ImageDecoder, ImageReader, Limits, RgbaImage, codecs::bmp::BmpDecoder};
use rusqlite::{OptionalExtension, TransactionBehavior, params};
use zeroize::Zeroizing;

use crate::{Reader, ReplayKey, Result, Store, StoreError, blob, i18n, kind};

const MAX_PAYLOAD: u64 = 128 * 1024 * 1024;
const MAX_EDGE: u32 = 16_384;

pub struct FormatInfo {
    pub name: String,
    pub raw_bytes: u64,
    pub stored_bytes: u64,
    pub compression: String,
    hash: String,
    location: Option<crate::pack::Location>,
}

impl FormatInfo {
    pub fn is_image(&self) -> bool {
        is_dib(&self.name).is_some()
    }
}

pub struct Details {
    pub id: i64,
    pub kind: FormatKind,
    pub content_hash: String,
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

/// The exact representation that decoded successfully, including when a
/// preferred format failed. The cached text belongs to the same SQL snapshot.
pub struct OcrSource {
    key: crate::ReplayKey,
    format: String,
    hash: String,
    cached: Zeroizing<String>,
}

impl OcrSource {
    pub fn cached(&self) -> &str {
        &self.cached
    }
    pub fn id(&self) -> i64 {
        self.key.id
    }
}

impl Store {
    /// None validates cached copies and private results without writing text.
    pub fn commit_ocr(
        &mut self,
        source: &OcrSource,
        text: Option<&str>,
        current: impl FnOnce() -> bool,
    ) -> Result<bool> {
        if text.is_some_and(|s| clip_core::policy::detect_sensitive(s).is_some()) {
            return Ok(false);
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let id = source.id();
        match crate::replay::keys(&tx, self.generation, &[id]) {
            Ok(keys) if keys[0] == source.key => {}
            Ok(_) | Err(StoreError::HistoryChanged) => return Ok(false),
            Err(e) => return Err(e),
        }
        let predicate = "id=?1 AND primary_kind='image' AND ocr_text=?2 AND EXISTS (
            SELECT 1 FROM clip_formats WHERE clip_id=?1 AND format_name=?3 AND blob_hash=?4)";
        let accepted = if let Some(text) = text {
            tx.execute(
                &format!("UPDATE clips SET ocr_text=?5 WHERE {predicate}"),
                params![id, source.cached(), source.format, source.hash, text],
            )? == 1
        } else {
            tx.prepare(&format!("SELECT 1 FROM clips WHERE {predicate}"))?
                .exists(params![id, source.cached(), source.format, source.hash])?
        };
        // Policy or lock state can change while the writer waits on SQLite.
        if !accepted || !current() {
            return Ok(false);
        }
        tx.commit()?;
        Ok(true)
    }
}

impl Reader {
    // A preview can use any intact representation, even if another format
    // has no backing blob or invalid Windows replay metadata.
    fn formats(&self, id: i64) -> Result<Vec<FormatInfo>> {
        let mut stmt = self.db.prepare_cached(
            "SELECT f.format_name,f.raw_size,b.stored_size,b.compression,f.blob_hash,b.pack_id,b.pack_offset,b.stored_size
             FROM clip_formats f JOIN blobs b ON b.hash=f.blob_hash
             WHERE f.clip_id=? AND f.raw_size=b.raw_size AND f.raw_size>=0
                AND typeof(b.stored_size)='integer' AND b.stored_size>=0
             ORDER BY f.priority DESC, f.id",
        )?;
        let mut rows = stmt.query([id])?;
        let mut formats = Vec::new();
        while let Some(row) = rows.next()? {
            formats.push(FormatInfo {
                name: row.get(0)?,
                raw_bytes: row.get::<_, i64>(1)? as u64,
                stored_bytes: row.get::<_, i64>(2)? as u64,
                compression: row.get(3)?,
                hash: row.get(4)?,
                location: crate::pack::Location::from_row(row, 5)?,
            });
        }
        Ok(formats)
    }

    fn read_format(&self, format: &FormatInfo) -> Result<Vec<u8>> {
        if format.raw_bytes > MAX_PAYLOAD {
            return Err(StoreError::Edit(i18n::preview_limit()));
        }
        blob::read(
            &self.blobs,
            &format.hash,
            format.raw_bytes as i64,
            &format.compression,
            format.location,
        )
    }

    pub fn details(&self, id: i64) -> Result<Details> {
        let _lease = blob::snapshot(&self.blobs)?;
        let (mut details, inline) = crate::in_read_tx(&self.db, || {
            let formats = self.formats(id)?;
            let details = self
                .db
                .prepare_cached(
                    "SELECT primary_kind,preview_text,ocr_text,source_app,source_title,
                        created_at_ms,last_used_at_ms,file_paths,
                        CASE typeof(content_hash) WHEN 'blob' THEN lower(hex(content_hash)) ELSE content_hash END
                        FROM clips WHERE id=?",
                )?
                .query_row([id], |row| {
                    let kind = kind(&row.get::<_, String>(0)?);
                    Ok(Details {
                        id,
                        kind,
                        content_hash: row.get(8)?,
                        text: row.get(if kind == FormatKind::Files { 7 } else { 1 })?,
                        ocr_text: row.get(2)?,
                        source_app: row.get(3)?,
                        source_title: row.get(4)?,
                        created_at_ms: row.get(5)?,
                        last_used_at_ms: row.get(6)?,
                        formats,
                    })
                })?;
            let inline = crate::inline_format(&self.db, id)?;
            Ok((details, inline))
        })?;
        if let Some(format) = inline {
            details.formats.push(FormatInfo {
                name: format.name,
                raw_bytes: format.data.len() as u64,
                stored_bytes: details.text.len() as u64,
                compression: "utf8".into(),
                hash: String::new(),
                location: None,
            });
        } else if details.kind.is_text() {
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
                    // A damaged descriptor must not hide the remaining metadata.
                    // Try the next representation, retaining the SQLite preview if
                    // none is intact. Replay still requires full integrity checks.
                    let bytes = match self.read_format(format) {
                        Err(StoreError::InvalidBlob) => continue,
                        result => result?,
                    };
                    let decoded = decode_text(name, &bytes, None);
                    details.text = if matches!(name, "HTML Format" | "text/html") {
                        html_text(&decoded)
                    } else {
                        decoded
                    };
                    break;
                }
            }
        }
        Ok(details)
    }

    /// Prefer the lossless PNG representation; a broken alternate must not hide a valid bitmap.
    pub fn picture(&self, id: i64, max_edge: Option<u32>) -> Result<Picture> {
        let _lease = blob::snapshot(&self.blobs)?;
        self.decode_picture(self.formats(id)?, max_edge)
            .map(|(image, _)| image)
    }

    /// Verify the displayed identity in the same read snapshot as the image descriptors.
    pub fn selected_picture(&self, key: ReplayKey) -> Result<Picture> {
        let _lease = blob::snapshot(&self.blobs)?;
        let tx = self.db.unchecked_transaction()?;
        if self.key(key.id)? != key {
            return Err(StoreError::HistoryChanged);
        }
        let formats = self.formats(key.id)?;
        tx.commit()?;
        self.decode_picture(formats, None).map(|(image, _)| image)
    }

    pub fn ocr_frame(&self, id: i64, max_edge: Option<u32>) -> Result<(OcrSource, Picture)> {
        self.ocr_frame_for(id, None, |_| Ok(max_edge))
    }

    /// Resolve the decoder bound after checking the selected source and cache,
    /// outside the SQL transaction but before allocating the returned bitmap.
    pub fn ocr_frame_for<E: From<StoreError>>(
        &self,
        id: i64,
        selected: Option<ReplayKey>,
        max_edge: impl FnOnce(bool) -> std::result::Result<Option<u32>, E>,
    ) -> std::result::Result<(OcrSource, Picture), E> {
        let _lease = blob::snapshot(&self.blobs).map_err(StoreError::from)?;
        let tx = self.db.unchecked_transaction().map_err(StoreError::from)?;
        let key = self.key(id)?;
        if selected.is_some_and(|expected| expected != key) {
            return Err(StoreError::HistoryChanged.into());
        }
        let cached: Zeroizing<String> = Zeroizing::new(
            tx.query_row(
                "SELECT ocr_text FROM clips WHERE id=? AND primary_kind='image'",
                [id],
                |row| row.get(0),
            )
            .optional()
            .map_err(StoreError::from)?
            .ok_or(StoreError::Edit(i18n::image_missing()))?,
        );
        let formats = self.formats(id)?;
        tx.commit().map_err(StoreError::from)?;
        let edge = max_edge(!cached.is_empty())?;
        let (picture, format) = self.decode_picture(formats, edge)?;
        Ok((
            OcrSource {
                key,
                format: format.name,
                hash: format.hash,
                cached,
            },
            picture,
        ))
    }

    fn decode_picture(
        &self,
        mut formats: Vec<FormatInfo>,
        max_edge: Option<u32>,
    ) -> Result<(Picture, FormatInfo)> {
        formats.sort_by_key(|format| image_order(&format.name));
        let mut error = StoreError::Edit(i18n::unsupported_image());
        for format in formats {
            let Some(dib) = is_dib(&format.name) else {
                continue;
            };
            match self
                .read_format(&format)
                .and_then(|data| decode_payload(&data, dib, max_edge))
            {
                Ok(image) => return Ok((image, format)),
                Err(e) => error = e,
            }
        }
        Err(error)
    }
}

pub(crate) fn capture_pixels(item: &clip_core::model::ClipItem) -> Option<Picture> {
    let mut formats: Vec<_> = item.formats.iter().collect();
    formats.sort_by_key(|f| image_order(&f.name));
    formats.into_iter().find_map(|f| {
        let dib = is_dib(&f.name)?;
        decode_payload(&f.data, dib, None).ok()
    })
}

/// Zero-copy `Read + Seek` view presenting a synthesized 56-byte V3 BITMAPINFOHEADER
/// directly in front of the pixel slice without cloning the entire DIB buffer.
struct PrefixedSlice<'a> {
    prefix: [u8; 56],
    tail: &'a [u8],
    pos: usize,
}

impl Read for PrefixedSlice<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let mut written = 0;
        if self.pos < self.prefix.len() {
            let avail = &self.prefix[self.pos..];
            let n = avail.len().min(buf.len());
            buf[..n].copy_from_slice(&avail[..n]);
            self.pos += n;
            written += n;
        }
        if written < buf.len() {
            let tail_pos = self.pos - self.prefix.len();
            if tail_pos < self.tail.len() {
                let avail = &self.tail[tail_pos..];
                let n = avail.len().min(buf.len() - written);
                buf[written..written + n].copy_from_slice(&avail[..n]);
                self.pos += n;
                written += n;
            }
        }
        Ok(written)
    }
}

impl BufRead for PrefixedSlice<'_> {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        if self.pos < self.prefix.len() {
            Ok(&self.prefix[self.pos..])
        } else {
            let tail_pos = self.pos - self.prefix.len();
            Ok(self.tail.get(tail_pos..).unwrap_or(&[]))
        }
    }

    fn consume(&mut self, amt: usize) {
        let total = self.prefix.len() + self.tail.len();
        self.pos = self.pos.saturating_add(amt).min(total);
    }
}

impl Seek for PrefixedSlice<'_> {
    fn seek(&mut self, style: SeekFrom) -> io::Result<u64> {
        let total = self.prefix.len() + self.tail.len();
        let next = match style {
            SeekFrom::Start(n) => i64::try_from(n).ok(),
            SeekFrom::End(off) => i64::try_from(total).ok().and_then(|t| t.checked_add(off)),
            SeekFrom::Current(off) => i64::try_from(self.pos)
                .ok()
                .and_then(|p| p.checked_add(off)),
        }
        .and_then(|v| usize::try_from(v).ok())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid seek"))?;
        self.pos = next;
        Ok(next as u64)
    }
}

fn decode_payload(data: &[u8], dib: bool, max_edge: Option<u32>) -> Result<Picture> {
    // Present a V3 header directly before the pixels for both Windows layouts.
    // Keep the original DIB untouched for replay without cloning pixel bytes.
    if dib
        && data.len() as u64 <= MAX_PAYLOAD
        && let Some(offset) = crate::dib::bitfield_pixels(data)
    {
        let mut prefix = [0u8; 56];
        prefix.copy_from_slice(&data[..56]);
        prefix[..4].copy_from_slice(&56u32.to_le_bytes());
        return decode_reader(
            PrefixedSlice {
                prefix,
                tail: &data[offset..],
                pos: 0,
            },
            data.len() as u64,
            true,
            max_edge,
        );
    }
    decode(data, dib, max_edge)
}

pub fn decode_image(data: &[u8], max_edge: Option<u32>) -> Result<Picture> {
    decode(data, false, max_edge)
}

fn decode(data: &[u8], dib: bool, max_edge: Option<u32>) -> Result<Picture> {
    decode_reader(Cursor::new(data), data.len() as u64, dib, max_edge)
}

fn decode_reader<'a>(
    cursor: impl BufRead + Seek + 'a,
    len: u64,
    dib: bool,
    max_edge: Option<u32>,
) -> Result<Picture> {
    if max_edge == Some(0) || len > MAX_PAYLOAD {
        return Err(StoreError::Edit(i18n::image_size()));
    }
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_EDGE);
    limits.max_image_height = Some(MAX_EDGE);
    limits.max_alloc = Some(MAX_PAYLOAD);
    let decoder: Box<dyn ImageDecoder + 'a> = if dib {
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
    text: RefCell<String>,
    hidden: Cell<usize>,
}

impl TokenSink for VisibleText {
    type Handle = ();

    fn process_token(&self, token: Token, _: u64) -> TokenSinkResult<()> {
        let mut text = self.text.borrow_mut();
        match token {
            Token::CharacterTokens(s) if self.hidden.get() == 0 => text.push_str(&s),
            Token::TagToken(tag) => match &*tag.name {
                "script" | "style" | "title" | "template" | "noscript" => {
                    if tag.kind == StartTag {
                        self.hidden.set(self.hidden.get().saturating_add(1));
                        if &*tag.name != "template" {
                            return TokenSinkResult::RawData(RawKind::Rawtext);
                        }
                    } else {
                        self.hidden.set(self.hidden.get().saturating_sub(1));
                    }
                }
                "p" | "br" | "div" | "li" | "tr" | "h1" | "h2" | "h3"
                    if self.hidden.get() == 0 && !text.ends_with('\n') =>
                {
                    text.push('\n')
                }
                "td" | "th"
                    if self.hidden.get() == 0 && tag.kind == StartTag && !text.ends_with('\n') =>
                {
                    text.push('\t')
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
    let input = BufferQueue::default();
    input.push_back(fragment.into());
    let parser = Tokenizer::new(VisibleText::default(), Default::default());
    let _ = parser.feed(&input);
    parser.end();
    parser.sink.text.into_inner().trim().to_owned()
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
    fn pin_and_ocr_require_the_displayed_formats_and_resolve_limits_before_decode() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut db = Store::open(dir.path())?;
        let id = db.insert_batch(&[image(vec![format("CF_DIB", dib(40, 2))])])?[0];
        let reader = db.reader()?;
        let key = reader.key(id)?;
        let full = reader.selected_picture(key)?;
        assert_eq!(full.pixels.height(), 2);
        let (source, frame) = reader.ocr_frame_for(id, Some(key), |cached| -> Result<_> {
            assert!(!cached);
            Ok(Some(1))
        })?;
        assert_eq!(frame.pixels.dimensions(), (1, 1));
        assert!(db.commit_ocr(&source, Some("synthetic"), || true)?);
        let (cached, _) = reader.ocr_frame_for(id, Some(key), |cached| -> Result<_> {
            assert!(cached);
            Ok(Some(1))
        })?;
        assert_eq!(cached.cached(), "synthetic");
        db.db.execute(
            "UPDATE clip_formats SET priority=priority+1 WHERE clip_id=?",
            [id],
        )?;
        assert!(matches!(
            reader.selected_picture(key),
            Err(StoreError::HistoryChanged)
        ));
        assert!(matches!(
            reader.ocr_frame_for(id, Some(key), |_| -> Result<_> {
                panic!("stale selection initialized OCR")
            }),
            Err(StoreError::HistoryChanged)
        ));
        Ok(())
    }

    #[test]
    fn conditional_ocr_preserves_newer_work_and_checks_the_decoded_fallback() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut db = Store::open(dir.path())?;
        let id = db.insert_batch(&[image(vec![
            format("PNG", vec![1]),
            format("CF_DIB", dib(40, 2)),
        ])])?[0];
        let reader = db.reader()?;
        let (source, _) = reader.ocr_frame(id, None)?;
        assert_eq!(source.format, "CF_DIB");
        assert!(!db.commit_ocr(&source, Some("cancelled"), || false)?);
        assert!(reader.details(id)?.ocr_text.is_empty());
        assert!(!db.commit_ocr(&source, Some("password=synthetic;"), || true)?);
        assert!(db.commit_ocr(&source, Some("new text"), || true)?);
        assert!(!db.commit_ocr(&source, Some("stale"), || true)?);
        let (current, _) = reader.ocr_frame(id, None)?;
        assert_eq!(current.cached(), "new text");
        assert!(db.commit_ocr(&current, None, || true)?);
        assert!(!Store::open(dir.path())?.commit_ocr(&current, None, || true)?);
        db.db.execute(
            "UPDATE clip_formats SET priority=priority+1 WHERE clip_id=?",
            [id],
        )?;
        assert!(!db.commit_ocr(&current, None, || true)?);
        let (edited, _) = reader.ocr_frame(id, None)?;
        db.db.execute(
            "DELETE FROM clip_formats WHERE clip_id=? AND format_name='CF_DIB'",
            [id],
        )?;
        assert!(!db.commit_ocr(&edited, Some("stale"), || true)?);
        assert_eq!(reader.details(id)?.ocr_text, "new text");
        db.db.execute("DELETE FROM clips WHERE id=?", [id])?;
        assert!(!db.commit_ocr(&edited, None, || true)?);
        Ok(())
    }

    #[test]
    fn ocr_replacement_refreshes_fts_and_short_queries_without_affecting_text() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut db = Store::open(dir.path())?;
        let ids = db.insert_batch(&[
            image(vec![format("CF_DIB", dib(40, 2))]),
            ClipItem::text("正文"),
        ])?;
        let reader = db.reader()?;
        let count = |q| reader.count_in(&Query::parse(q).unwrap(), &crate::Scope::default());
        let mut write = |s: &str| -> Result<()> {
            let (source, _) = reader.ocr_frame(ids[0], None)?;
            assert!(db.commit_ocr(&source, Some(s), || true)?);
            Ok(())
        };
        write("完整截图中的中文")?;
        assert_eq!(count("ocr:完整截图")?, 1);
        assert_eq!(count("截图中")?, 1);
        assert_eq!(count("ocr:中文")?, 1);
        assert_eq!(count("图")?, 1);
        assert!(reader.ocr_frame(ids[1], None).is_err());
        write("替换结果")?;
        assert_eq!(count("完整截图")?, 0);
        assert_eq!(count("中文")?, 0);
        assert_eq!(count("type:img ocr:替换结果")?, 1);
        assert_eq!(reader.details(ids[0])?.ocr_text, "替换结果");
        write("")?;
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
        let html = "Version:1.0\nSourceURL:file://example\n<html><!--StartFragment--><style>body{}</style><b>甲 &amp; 乙</b><br><script>if (a < b) f()</script><template><style>a{}</style>hidden</template><a href='url'>示例</a><!--EndFragment-->ignored</html>";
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
    fn staged_dib_dibv5_and_png_share_pixels_and_preserve_ocr() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut db = Store::open(dir.path())?;
        let id = db.capture(&image(vec![format("CF_DIB", dib(40, 2))]))?;
        let (source, _) = db.reader()?.ocr_frame(id, None)?;
        assert!(db.commit_ocr(&source, Some("识别文字"), || true)?);
        let mut pixels = db.reader()?.picture(id, None)?.pixels;
        let mut png = Cursor::new(Vec::new());
        pixels.write_to(&mut png, ImageFormat::Png)?;
        assert_eq!(
            db.capture(&image(vec![format("CF_DIBV5", dib(124, 2))]))?,
            id
        );
        assert_eq!(
            db.capture(&image(vec![format("PNG", png.into_inner())]))?,
            id
        );
        let merged = db.load(id)?;
        assert_eq!(merged.ocr_text, "识别文字");
        assert_eq!(merged.formats.len(), 3);
        assert_eq!(db.reader()?.stats()?.clips, 1);
        assert_eq!(db.reader()?.stats()?.references, 3);
        let mut different = Cursor::new(Vec::new());
        pixels[(0, 0)].0[3] = 123;
        pixels.write_to(&mut different, ImageFormat::Png)?;
        assert_ne!(
            db.capture(&image(vec![format("PNG", different.into_inner())]))?,
            id
        );
        let damaged = image(vec![format("PNG", vec![1, 2, 3])]);
        let bad = db.capture(&damaged)?;
        assert_ne!(bad, id);
        assert_eq!(bad, db.capture(&damaged)?);
        Ok(())
    }

    #[test]
    fn windows_dibv5_with_repeated_masks_merges_with_png_without_shifting_pixels() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut db = Store::open(dir.path())?;
        let mut bitmap = dib(124, 2);
        bitmap[14] = 32;
        bitmap[16] = 3;
        let masks = [0, 0, 255, 0, 0, 255, 0, 0, 255, 0, 0, 0];
        bitmap[40..52].copy_from_slice(&masks);
        bitmap.splice(124..124, masks);
        let id = db.capture(&image(vec![format("CF_DIBV5", bitmap.clone())]))?;
        let pixels = RgbaImage::from_fn(1, 2, |_, y| {
            if y == 0 {
                Rgba([0, 0, 255, 255])
            } else {
                Rgba([255, 0, 0, 255])
            }
        });
        assert_eq!(db.reader()?.picture(id, None)?.pixels, pixels);
        let mut png = Cursor::new(Vec::new());
        pixels.write_to(&mut png, ImageFormat::Png)?;
        assert_eq!(
            db.capture(&image(vec![format("PNG", png.into_inner())]))?,
            id
        );
        assert!(db.load(id)?.formats.iter().any(|f| f.data == bitmap));

        // The first three pixels of a valid inline-only DIB may also look like masks.
        bitmap.truncate(136);
        bitmap[8..12].copy_from_slice(&3i32.to_le_bytes());
        let inline = image(vec![format("CF_DIBV5", bitmap)]);
        assert_eq!(capture_pixels(&inline).map(|p| p.height), Some(3));
        Ok(())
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
    fn damaged_alternate_does_not_block_preview_or_allow_partial_replay() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut db = Store::open(dir.path())?;
        let id = db.insert_batch(&[image(vec![
            format("CF_DIB", dib(40, 2)),
            format("Biff12", vec![1]),
        ])])?[0];
        let reader = db.reader()?;
        db.db.execute(
            "UPDATE clip_formats SET win_format_id=-1 WHERE format_name='Biff12'",
            [],
        )?;
        assert_eq!(reader.details(id)?.formats.len(), 2);
        assert_eq!(reader.picture(id, None)?.pixels.dimensions(), (1, 2));
        assert!(db.load(id).is_err());
        db.db.execute(
            "UPDATE clip_formats SET win_format_id=NULL, raw_size=-1 WHERE format_name='Biff12'",
            [],
        )?;
        assert_eq!(reader.details(id)?.formats.len(), 1);
        assert_eq!(reader.picture(id, None)?.pixels.dimensions(), (1, 2));
        assert!(db.load(id).is_err());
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
