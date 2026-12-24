//! An OCR engine and its WinRT apartment belong to one background worker.

use std::{borrow::Borrow, marker::PhantomData, rc::Rc};

use image::RgbaImage;
use windows::{
    Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap},
    Media::Ocr::OcrEngine,
    Security::Cryptography::CryptographicBuffer,
    Win32::System::{
        Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL},
        WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize},
    },
};

use crate::{Error, Result, i18n};

struct Apartment(PhantomData<Rc<()>>);

impl Apartment {
    fn enter() -> Result<Self> {
        // SAFETY: Enter MTA on this worker; Drop balances each successful initialization.
        unsafe { RoInitialize(RO_INIT_MULTITHREADED).map_err(crate::native)? };
        Ok(Self(PhantomData))
    }
}

pub fn installed_languages() -> Result<Vec<String>> {
    let _apartment = Apartment::enter()?;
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

impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: Constructed only after successful RoInitialize, and cannot leave that thread.
        unsafe { RoUninitialize() }
    }
}

pub struct Engine {
    recognizer: OcrEngine,
    limit: u32,
    // Drop WinRT interfaces before uninitializing the worker apartment.
    _apartment: Apartment,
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
        // SAFETY: This pseudo-handle refers to the calling worker and must not be closed.
        unsafe {
            SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL)
                .map_err(crate::native)?;
        }
        let apartment = Apartment::enter()?;
        let languages = OcrEngine::AvailableRecognizerLanguages().map_err(crate::native)?;
        let mut candidates = Vec::new();
        for i in 0..languages.Size().map_err(crate::native)? {
            let language = languages.GetAt(i).map_err(crate::native)?;
            candidates.push((
                rank(
                    &language
                        .LanguageTag()
                        .map_err(crate::native)?
                        .to_string_lossy(),
                ),
                language,
            ));
        }
        candidates.sort_by_key(|(order, _)| *order);
        let recognizer = candidates
            .iter()
            .find_map(|(_, lang)| OcrEngine::TryCreateFromLanguage(lang).ok())
            .ok_or(Error::Invalid(i18n::no_ocr()))?;
        let limit = OcrEngine::MaxImageDimension().map_err(crate::native)?;
        Ok(Self {
            recognizer,
            limit,
            _apartment: apartment,
        })
    }

    fn max_dimension(&self) -> u32 {
        self.limit
    }

    /// Pass an owned frame to release its RGBA storage before creating WinRT copies.
    fn recognize(&mut self, pixels: impl Borrow<RgbaImage>) -> Result<String> {
        let (w, h, gray) = grayscale(pixels.borrow(), self.limit)?;
        drop(pixels);
        let buffer = CryptographicBuffer::CreateFromByteArray(&gray).map_err(crate::native)?;
        drop(gray);
        let bitmap = SoftwareBitmap::CreateCopyFromBuffer(&buffer, BitmapPixelFormat::Gray8, w, h)
            .map_err(crate::native)?;
        drop(buffer);
        let text = self
            .recognizer
            .RecognizeAsync(&bitmap)
            .map_err(crate::native)?
            .join()
            .map_err(crate::native)?
            .Text()
            .map_err(crate::native)?
            .to_string_lossy();
        Ok(join_han(&text))
    }
}

fn grayscale(pixels: &RgbaImage, limit: u32) -> Result<(i32, i32, Vec<u8>)> {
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
    let size = |_| Error::Invalid(i18n::ocr_size());
    let width = i32::try_from(image.width()).map_err(size)?;
    let height = i32::try_from(image.height()).map_err(size)?;
    let gray: Vec<_> = image
        .pixels()
        .map(|p| {
            let [r, g, b, a] = p.0.map(u32::from);
            let luma = (77 * r + 150 * g + 29 * b) >> 8;
            (255 - (255 - luma) * a / 255) as u8
        })
        .collect();
    Ok((width, height, gray))
}

// Some Chinese language packs return a space between every pair of characters.
fn join_han(text: &str) -> String {
    let han = |c: char| matches!(c, '㐀'..='鿿' | '豈'..='﫿');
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
        assert_eq!(grayscale(&rgba, 5)?, (5, 1, vec![76, 149, 28, 127, 255]));
        for (w, h, expected) in [(10, 1, (3, 1)), (1, 10, (1, 3)), (10, 7, (3, 2))] {
            let (x, y, bytes) = grayscale(&RgbaImage::new(w, h), 3)?;
            assert_eq!((x, y), expected);
            assert_eq!(bytes, vec![255; (x * y) as usize]);
        }
        assert!(grayscale(&rgba, 0).is_err());
        assert!(grayscale(&RgbaImage::new(0, 1), 5).is_err());
        assert!(grayscale(&RgbaImage::new(1, 0), 5).is_err());
        Ok(())
    }

    fn sample(text: &str) -> Result<RgbaImage> {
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
                -62,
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
            let drawn = TextOutW(dc, 24, 18, &text.encode_utf16().collect::<Vec<_>>());
            let _ = GdiFlush();
            let _ = DeleteDC(dc);
            drawn.ok().map_err(crate::native)?;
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
        let pixels = sample(expected)?;
        let text = engine.recognize(&pixels)?;
        assert_eq!(engine.recognize(pixels)?, text);
        assert!(
            text.contains(expected),
            "OCR language={tag} expected={expected:?}"
        );
        Ok(())
    }
}
