//! Offline Windows recognition on the dedicated OCR worker.

use std::{borrow::Borrow, sync::LazyLock};

use image::{GrayImage, RgbaImage, imageops};
use windows::{
    Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap},
    Media::Ocr::OcrEngine,
    Security::Cryptography::CryptographicBuffer,
    Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL},
};
use zeroize::Zeroizing;

use crate::{Error, Result, i18n};

pub fn installed_languages() -> Result<Vec<String>> {
    // The WinRT factory cache outlives both the language probe and idle OCR workers.
    static MTA: LazyLock<windows::core::Result<()>> = LazyLock::new(windows::core::init_mta);
    MTA.clone().map_err(crate::native)?;
    let mut tags = recognizer_languages()?;
    if let Ok(engine) = OcrEngine::TryCreateFromUserProfileLanguages() {
        let tag = engine
            .RecognizerLanguage()
            .and_then(|lang| lang.LanguageTag())
            .map_err(crate::native)?
            .to_string_lossy();
        tags.retain(|name| !name.eq_ignore_ascii_case(&tag));
        tags.insert(0, tag);
    }
    Ok(tags)
}

fn recognizer_languages() -> Result<Vec<String>> {
    let languages = OcrEngine::AvailableRecognizerLanguages().map_err(crate::native)?;
    let mut tags = Vec::new();
    for i in 0..languages.Size().map_err(crate::native)? {
        tags.push(
            languages
                .GetAt(i)
                .map_err(crate::native)?
                .LanguageTag()
                .map_err(crate::native)?
                .to_string_lossy(),
        );
    }
    tags.sort_by_key(|tag| rank(tag));
    Ok(tags)
}

pub struct Engine {
    recognizer: OcrEngine,
    alternate: Option<OcrEngine>,
    primary_chinese: bool,
    limit: u32,
}

fn recognizer(tag: &str) -> Result<OcrEngine> {
    let language =
        windows::Globalization::Language::CreateLanguage(&windows::core::HSTRING::from(tag))
            .map_err(crate::native)?;
    OcrEngine::TryCreateFromLanguage(&language).map_err(|_| Error::Invalid(i18n::no_ocr()))
}

fn rank(tag: &str) -> u8 {
    match tag.split('-').next() {
        Some("zh") if tag.contains("Hans") || tag.ends_with("-CN") => 0,
        Some("zh") => 1,
        Some("en") => 2,
        _ => 3,
    }
}

impl clip_platform::OcrEngine for Engine {
    type Image = RgbaImage;
    /// Call on a dedicated worker. Recognition waits for the local WinRT operation.
    fn new() -> Result<Self> {
        Self::for_language("auto")
    }

    fn for_language(tag: &str) -> Result<Self> {
        // SAFETY: This pseudo-handle refers to the calling worker and must not be closed.
        unsafe {
            SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL)
                .map_err(crate::native)?;
        }
        let languages = installed_languages()?;
        let selected = clip_platform::select_ocr_language(&languages, tag)
            .ok_or(Error::Invalid(i18n::no_ocr()))?;
        let companion = match (tag, selected.split('-').next()) {
            ("auto", Some("zh")) => Some("en-"),
            ("auto", Some("en")) => Some("zh-"),
            _ => None,
        };
        let alternate = companion.and_then(|prefix| {
            languages
                .iter()
                .find(|lang| lang.starts_with(prefix))
                .and_then(|lang| recognizer(lang).ok())
        });
        Ok(Self {
            recognizer: recognizer(selected)?,
            alternate,
            primary_chinese: selected.starts_with("zh-"),
            limit: OcrEngine::MaxImageDimension().map_err(crate::native)?,
        })
    }

    fn max_dimension(&self) -> u32 {
        self.limit
    }

    /// Pass an owned frame to release its RGBA storage before creating WinRT copies.
    fn recognize(&mut self, pixels: impl Borrow<RgbaImage>) -> Result<String> {
        let gray = grayscale(pixels.borrow(), self.limit)?;
        drop(pixels);
        let gray = prepare(gray, self.limit);
        let (w, h) = gray.dimensions();
        let buffer =
            CryptographicBuffer::CreateFromByteArray(gray.as_raw()).map_err(crate::native)?;
        drop(gray);
        let bitmap = SoftwareBitmap::CreateCopyFromBuffer(
            &buffer,
            BitmapPixelFormat::Gray8,
            w as i32,
            h as i32,
        )
        .map_err(crate::native)?;
        drop(buffer);
        let primary = read_lines(&self.recognizer, &bitmap)?;
        // The Chinese model reads mixed lines, but often confuses Latin-only text.
        if let Some(alternate) = &self.alternate
            && u64::from(w) * u64::from(h) <= 4_194_304
            && (!self.primary_chinese
                || primary.is_empty()
                || primary.iter().any(|line| !line.text.contains(han)))
            && let Ok(other) = read_lines(alternate, &bitmap)
        {
            return Ok(bilingual_text(&primary, &other, self.primary_chinese));
        }
        Ok(bilingual_text(&primary, &[], self.primary_chinese))
    }
}

struct Line {
    text: Zeroizing<String>,
    left: f32,
    center: f32,
    height: f32,
}

fn bilingual_text(primary: &[Line], other: &[Line], primary_chinese: bool) -> String {
    // One recognizer can omit entire lines. Match the first word of each row
    // rather than aligning by index, which could replace an unrelated row.
    let (base, alternate, base_zh) =
        if primary.len() > other.len() || (primary.len() == other.len() && primary_chinese) {
            (primary, other, primary_chinese)
        } else {
            (other, primary, !primary_chinese)
        };
    let mut rows = alternate.iter().peekable();
    let mut result = Vec::with_capacity(base.len());
    for line in base {
        let mut text = line.text.as_str();
        while let Some(next) = rows.peek() {
            let delta = next.center - line.center;
            let height = line.height.max(next.height);
            if delta < -height / 2.0 {
                rows.next();
                continue;
            }
            if line.height > 0.
                && next.height > 0.
                && delta.abs() <= height / 2.0
                && (line.left - next.left).abs() <= height
            {
                let has_han = if base_zh {
                    line.text.contains(han)
                } else {
                    next.text.contains(han)
                };
                if has_han != base_zh && !next.text.is_empty() {
                    text = next.text.as_str();
                }
                rows.next();
            }
            break;
        }
        result.push(text);
    }
    result.join("\n")
}

fn read_lines(engine: &OcrEngine, bitmap: &SoftwareBitmap) -> Result<Vec<Line>> {
    let lines = engine
        .RecognizeAsync(bitmap)
        .map_err(crate::native)?
        .join()
        .and_then(|result| result.Lines())
        .map_err(crate::native)?;
    let mut text = Vec::new();
    for i in 0..lines.Size().map_err(crate::native)? {
        let line = lines.GetAt(i).map_err(crate::native)?;
        let bounds = line
            .Words()
            .and_then(|words| words.GetAt(0))
            .and_then(|word| word.BoundingRect())
            .unwrap_or_default();
        let raw = Zeroizing::new(line.Text().map_err(crate::native)?.to_string_lossy());
        text.push(Line {
            text: Zeroizing::new(join_han(&raw)),
            left: bounds.X,
            center: bounds.Y + bounds.Height / 2.0,
            height: bounds.Height,
        });
    }
    Ok(text)
}

fn prepare(mut image: GrayImage, limit: u32) -> GrayImage {
    let (w, h) = image.dimensions();
    // Bound the resampler's floating-point intermediate to 32 MiB.
    if w.max(h) <= limit / 2 && image.len() <= 1_048_576 {
        image = imageops::resize(&image, w * 2, h * 2, imageops::FilterType::CatmullRom);
        // Thicken antialiased fine strokes on bright backgrounds only.
        let sample = image.iter().step_by((image.len() / 4096).max(1));
        if sample.clone().filter(|&&p| p >= 240).count() > sample.len() / 2 {
            for p in image.iter_mut() {
                *p = (128 + 2 * (i32::from(*p) - 178)).clamp(0, 255) as u8;
            }
        }
    }
    image
}

fn grayscale(pixels: &RgbaImage, limit: u32) -> Result<GrayImage> {
    let (w, h) = pixels.dimensions();
    if w == 0 || h == 0 || limit == 0 {
        return Err(Error::Invalid(i18n::ocr_size()));
    }
    let resized;
    let image = if w.max(h) > limit {
        let scale = |n: u32| (n as u64 * limit as u64 / w.max(h) as u64).max(1) as u32;
        resized = image::imageops::thumbnail(pixels, scale(w), scale(h));
        &resized
    } else {
        pixels
    };
    // Composite light glyphs onto black, then invert to dark ink on white.
    let (mut brightness, mut opacity, mut count) = (0u64, 0u64, 0u64);
    for pixel in image.pixels().step_by((image.len() / 16384).max(1)) {
        let [r, g, b, a] = pixel.0.map(u64::from);
        brightness += ((77 * r + 150 * g + 29 * b) >> 8) * a;
        opacity += a;
        count += 1;
    }
    let invert = if opacity < count * 128 {
        brightness > opacity * 128
    } else {
        opacity >= count * 224 && brightness < opacity * 100
    };
    Ok(GrayImage::from_fn(image.width(), image.height(), |x, y| {
        let [r, g, b, a] = image.get_pixel(x, y).0.map(u32::from);
        let luma = (77 * r + 150 * g + 29 * b) >> 8;
        let ink = if invert { luma } else { 255 - luma };
        image::Luma([(255 - ink * a / 255) as u8])
    }))
}

fn han(c: char) -> bool {
    matches!(c, '㐀'..='鿿' | '豈'..='﫿')
}

// Some Chinese language packs return a space between every pair of characters.
fn join_han(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut after_han = false;
    while let Some(c) = chars.next() {
        if after_han && c == ' ' && chars.peek().copied().is_some_and(han) {
            continue;
        }
        after_han = han(c);
        result.push(c);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use clip_platform::OcrEngine as _;
    use windows::{
        Win32::Graphics::Gdi::*,
        core::{Owned, w},
    };

    #[test]
    fn language_priority_and_cjk_word_spacing() {
        assert!(rank("zh-Hans-CN") < rank("zh-Hant-TW"));
        assert!(rank("zh-Hant-TW") < rank("en-US"));
        assert!(rank("en-US") < rank("de-DE"));
        assert_eq!(
            join_han("中 文 截 图 GPUI Kit 1.0"),
            "中文截图 GPUI Kit 1.0"
        );
    }

    #[test]
    fn grayscale_preserves_alpha_and_clamps_both_axes() -> Result<()> {
        let rgba = RgbaImage::from_fn(5, 1, |x, _| {
            image::Rgba(
                [
                    [255, 0, 0, 255],
                    [0, 255, 0, 255],
                    [0, 0, 255, 255],
                    [0, 0, 0, 128],
                    [0, 0, 0, 0],
                ][x as usize],
            )
        });
        assert_eq!(grayscale(&rgba, 5)?.as_raw(), &[76, 149, 28, 127, 255]);
        for (w, h, expected) in [(10, 1, (3, 1)), (1, 10, (1, 3)), (10, 7, (3, 2))] {
            let gray = grayscale(&RgbaImage::new(w, h), 3)?;
            assert_eq!(gray.dimensions(), expected);
            assert!(gray.iter().all(|&p| p == 255));
        }
        assert!(grayscale(&rgba, 0).is_err());
        assert!(grayscale(&RgbaImage::new(0, 1), 5).is_err());
        assert!(grayscale(&RgbaImage::new(1, 0), 5).is_err());
        Ok(())
    }

    #[test]
    fn auto_selects_chinese_for_mixed_lines_and_english_for_latin_lines() {
        let row = |y: f32, text: &str| Line {
            text: Zeroizing::new(text.into()),
            left: 5.,
            center: y,
            height: 12.,
        };
        let zh = [row(10., "截图 DittoRs"), row(28., "CIipboard")];
        let en = [row(10., "DittoRs"), row(28., "Clipboard")];
        let expected = "截图 DittoRs\nClipboard";
        assert_eq!(bilingual_text(&zh, &en, true), expected);
        assert_eq!(bilingual_text(&en, &zh, false), expected);
        assert_eq!(bilingual_text(&en[1..], &zh, false), expected);
        let shifted = [
            Line {
                left: 150.,
                ..row(10., "DittoRs")
            },
            row(28., "Clipboard"),
        ];
        assert_eq!(bilingual_text(&shifted, &zh, false), expected);
        assert_eq!(bilingual_text(&en, &[], false), "DittoRs\nClipboard");
        assert_eq!(bilingual_text(&zh, &[], true), "截图 DittoRs\nCIipboard");
    }

    #[test]
    fn white_ink_on_transparent_and_dark_background_matches_black_on_white() -> Result<()> {
        for transparent in [false, true] {
            let rgba = RgbaImage::from_fn(10, 1, |x, _| {
                let c = if x == 1 { 255 } else { 0 };
                image::Rgba(if transparent {
                    [255, 255, 255, c]
                } else {
                    [c, c, c, 255]
                })
            });
            assert_eq!(
                grayscale(&rgba, 10)?.as_raw(),
                &[255, 0, 255, 255, 255, 255, 255, 255, 255, 255]
            );
        }
        Ok(())
    }

    #[test]
    fn small_text_scaling_respects_engine_and_memory_limits() {
        assert_eq!(
            prepare(GrayImage::new(90, 55), 180).dimensions(),
            (180, 110)
        );
        assert_eq!(prepare(GrayImage::new(90, 55), 179).dimensions(), (90, 55));
        assert_eq!(
            prepare(GrayImage::new(1300, 900), 10000).dimensions(),
            (1300, 900)
        );
    }

    fn sample(text: &str, height: i32) -> Result<RgbaImage> {
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: 560,
                biHeight: -120,
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        // SAFETY: Render a fixed synthetic phrase in a private, top-down memory DIB. Flush
        // drawing and release the DC before reading the bitmap; no live screen or clipboard access.
        unsafe {
            let bitmap = Owned::new(
                CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0)
                    .map_err(crate::native)?,
            );
            let font = Owned::new(CreateFontW(
                -height,
                0,
                0,
                0,
                400,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_DEFAULT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                ANTIALIASED_QUALITY,
                0,
                w!("Microsoft YaHei UI"),
            ));
            assert!(!bits.is_null() && !font.is_invalid());
            bits.cast::<u8>().write_bytes(255, 560 * 120 * 4);
            let dc = CreateCompatibleDC(None);
            assert!(!dc.is_invalid());
            SelectObject(dc, (*bitmap).into());
            SelectObject(dc, (*font).into());
            let drawn = text.lines().enumerate().try_for_each(|(i, line)| {
                TextOutW(
                    dc,
                    24,
                    14 + i as i32 * (height + 8),
                    &line.encode_utf16().collect::<Vec<_>>(),
                )
                .ok()
            });
            let _ = GdiFlush();
            let _ = DeleteDC(dc);
            drawn.map_err(crate::native)?;
            let buffer = std::slice::from_raw_parts(bits.cast::<u8>(), 560 * 120 * 4);
            Ok(RgbaImage::from_fn(560, 120, |x, y| {
                let i = (y * 560 + x) as usize * 4;
                image::Rgba([buffer[i + 2], buffer[i + 1], buffer[i], 255])
            }))
        }
    }

    #[test]
    fn offline_recognizer_reads_synthetic_bitmap_when_installed() -> Result<()> {
        let mut engine = match Engine::new() {
            Ok(engine) => engine,
            Err(Error::Invalid(_)) => return Ok(()),
            Err(error) => return Err(error),
        };
        let tag = engine
            .recognizer
            .RecognizerLanguage()
            .map_err(crate::native)?
            .LanguageTag()
            .map_err(crate::native)?
            .to_string_lossy();
        let expected = match rank(&tag) {
            0 => "中文截图",
            1 => "中文截圖",
            2 => "HELLO",
            _ => return Ok(()),
        };
        let pixels = sample(expected, 62)?;
        let text = engine.recognize(&pixels)?;
        assert_eq!(engine.recognize(pixels)?, text);
        assert!(
            text.contains(expected),
            "OCR language={tag} expected={expected:?}"
        );
        Ok(())
    }

    #[test]
    fn language_probe_then_manual_ocr_reads_transparent_lines() -> Result<()> {
        let languages = installed_languages()?;
        let Some(english) = languages.iter().find(|lang| rank(lang) == 2) else {
            return Ok(());
        };
        let mut engine = Engine::for_language(english)?;
        assert!(engine.alternate.is_none());
        let mut rgba = sample("HELLO\nWORLD", 26)?;
        for pixel in rgba.pixels_mut() {
            *pixel = image::Rgba([255, 255, 255, 255 - pixel[0]]);
        }
        let text = engine.recognize(rgba)?;
        assert_eq!(text.trim().to_ascii_uppercase(), "HELLO\nWORLD");
        Ok(())
    }
}
