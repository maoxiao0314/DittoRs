//! Offline Windows recognition on the dedicated OCR worker.

use std::{borrow::Borrow, sync::LazyLock};

use clip_platform::ocr;
use image::{GrayImage, RgbaImage};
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
    partial: bool,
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
            partial: false,
            limit: OcrEngine::MaxImageDimension().map_err(crate::native)?,
        })
    }

    fn max_dimension(&self) -> u32 {
        ocr::MAX_EDGE
    }

    fn recognize(&mut self, pixels: impl Borrow<RgbaImage>) -> Result<String> {
        self.partial = false;
        let lines = ocr::recognize_rows(
            pixels,
            self.limit,
            |gray, top, scale| self.read_tile(gray, top, scale),
            |a, b| merge_lines(a, b, true),
        )?;
        Ok(join_lines(&lines))
    }

    fn is_partial(&self) -> bool {
        self.partial
    }
}

impl Engine {
    fn read_tile(&mut self, gray: GrayImage, top: u32, scale: f32) -> Result<Vec<Line>> {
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
        let mut rows = if let Some(engine) = &self.alternate
            && !self.partial
        {
            match read_lines(engine, &bitmap) {
                Ok(other) if self.primary_chinese => merge_lines(primary, other, false),
                Ok(other) => merge_lines(other, primary, false),
                Err(_) => {
                    self.partial = true;
                    primary
                }
            }
        } else {
            primary
        };
        for row in &mut rows {
            row.center = row.center * scale + top as f32;
            row.height *= scale;
        }
        Ok(rows)
    }
}

#[cfg_attr(test, derive(Clone))]
struct Line {
    text: Zeroizing<String>,
    left: f32,
    right: f32,
    center: f32,
    height: f32,
}

fn join_lines(lines: &[Line]) -> String {
    lines
        .iter()
        .map(|line| line.text.as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

// Merge left/right tiles or Chinese/English results by baseline. Never
// discard a row seen by only one recognizer or repeat overlapping text.
fn merge_lines(first: Vec<Line>, second: Vec<Line>, tiles: bool) -> Vec<Line> {
    let mut result = Vec::with_capacity(first.len().max(second.len()));
    let (mut first, mut second) = (first.into_iter().peekable(), second.into_iter().peekable());
    while let (Some(a), Some(b)) = (first.peek(), second.peek()) {
        let height = a.height.max(b.height);
        if a.center + height / 2.0 < b.center {
            result.extend(first.next());
        } else if b.center + height / 2.0 < a.center {
            result.extend(second.next());
        } else if let (Some(a), Some(b)) = (first.next(), second.next()) {
            result.push(merge_row(a, b, tiles));
        }
    }
    result.extend(first.chain(second));
    result
}

fn merge_row(mut a: Line, mut b: Line, tiles: bool) -> Line {
    if !tiles {
        if a.right > b.left && b.right > a.left {
            if !a.text.contains(han) && !b.text.is_empty() {
                return b;
            }
            align_numbers(&mut a.text, &b.text);
            return a;
        }
        if b.left < a.left {
            std::mem::swap(&mut a, &mut b);
        }
        // WinRT can offset the English suffix of a mixed line. Numeric cells
        // in a separate column are independent even if a value repeats.
        if b.text.chars().any(|c| c.is_ascii_alphabetic())
            && a.text
                .strip_suffix(b.text.as_str())
                .is_some_and(|s| s.ends_with(' '))
        {
            return a;
        }
    }
    a.text.push(' ');
    a.text.push_str(&b.text);
    a
}

// The Chinese recognizer often inserts spaces and full-width punctuation in
// dates and prices. Prefer the English spacing only if both read the same value.
fn align_numbers(text: &mut String, english: &str) {
    let span = |line: &str| {
        let digit = |c: char| c.is_ascii_digit();
        Some(line.find(digit)?..line.rfind(digit)? + 1)
    };
    let (Some(range), Some(other)) = (span(text), span(english)) else {
        return;
    };
    let value = &english[other];
    if !value.contains(['.', ',', ':', '/'])
        || !value
            .bytes()
            .all(|b| b.is_ascii_digit() || b".,:/ -".contains(&b))
    {
        return;
    }
    fn normalized(s: &str) -> impl Iterator<Item = char> + '_ {
        let mut digits = false;
        let mut chars = s.chars().peekable();
        std::iter::from_fn(move || {
            loop {
                let c = chars.next()?;
                if c == ' ' && !(digits && chars.peek().is_some_and(char::is_ascii_digit)) {
                    continue;
                }
                digits = c.is_ascii_digit();
                return Some(match c {
                    '．' | '·' => '.',
                    '，' => ',',
                    '：' => ':',
                    _ => c,
                });
            }
        })
    }
    if normalized(&text[range.clone()]).eq(normalized(value)) {
        text.replace_range(range, value);
    }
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
        let words = line.Words().map_err(crate::native)?;
        let count = words.Size().map_err(crate::native)?;
        if count == 0 {
            continue;
        }
        let bounds = |i| {
            words
                .GetAt(i)
                .and_then(|w| w.BoundingRect())
                .map_err(crate::native)
        };
        let first = bounds(0)?;
        let last = if count == 1 {
            first
        } else {
            bounds(count - 1)?
        };
        let raw = Zeroizing::new(line.Text().map_err(crate::native)?.to_string_lossy());
        text.push(Line {
            text: Zeroizing::new(join_han(&raw)),
            left: first.X.min(last.X),
            right: (first.X + first.Width).max(last.X + last.Width),
            center: first.Y + first.Height / 2.0,
            height: first.Height,
        });
    }
    Ok(text)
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
    use image::imageops;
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
    fn auto_selects_chinese_for_mixed_lines_and_english_for_latin_lines() {
        let bilingual_text = |primary: &[Line], other: &[Line], zh| {
            let (a, b) = if zh {
                (primary, other)
            } else {
                (other, primary)
            };
            join_lines(&merge_lines(a.to_vec(), b.to_vec(), false))
        };
        let row = |y: f32, text: &str| Line {
            text: Zeroizing::new(text.into()),
            left: 5.,
            right: 99.,
            center: y,
            height: 12.,
        };
        let zh = [row(10., "截图 DittoRs"), row(28., "CIipboard")];
        let en = [row(10., "DittoRs"), row(28., "Clipboard")];
        let expected = "截图 DittoRs\nClipboard";
        assert_eq!(bilingual_text(&zh, &en, true), expected);
        assert_eq!(bilingual_text(&en, &zh, false), expected);
        assert_eq!(bilingual_text(&en[1..], &zh, false), expected);
        let left = [row(10., "标题"), row(54., "结尾")];
        let right = [row(28., "Only English"), row(54., "wrong")];
        for (a, b, primary_zh) in [(&left, &right, true), (&right, &left, false)] {
            assert_eq!(bilingual_text(a, b, primary_zh), "标题\nOnly English\n结尾");
        }
        let suffix = [Line {
            left: 52.,
            ..row(10., "1234")
        }];
        assert_eq!(
            bilingual_text(&[row(10., "金额 123.4")], &suffix, true),
            "金额 123.4"
        );
        let columns = [Line {
            left: 250.,
            right: 310.,
            ..row(10., "Project 314")
        }];
        assert_eq!(
            bilingual_text(&left, &columns, true),
            "标题 Project 314\n结尾"
        );
        let shifted = [
            Line {
                left: 150.,
                right: 220.,
                ..row(10., "DittoRs")
            },
            row(28., "Clipboard"),
        ];
        assert_eq!(bilingual_text(&shifted, &zh, false), expected);
        assert_eq!(bilingual_text(&en, &[], false), "DittoRs\nClipboard");
        assert_eq!(bilingual_text(&zh, &[], true), "截图 DittoRs\nCIipboard");
    }

    #[test]
    fn bilingual_numbers_only_change_spacing_and_confirmed_punctuation() {
        for (source, other, expected) in [
            ("总额 14 ， 523 · 65 元", "14,523.65", "总额 14,523.65 元"),
            (
                "今天 2026 / 12 / 31 12 ： 42",
                "2026/12/31 12:42",
                "今天 2026/12/31 12:42",
            ),
            ("价格 123 ． 50", "128.50", "价格 123 ． 50"),
            ("金额 1 23.45", "123.45", "金额 1 23.45"),
            ("项目 12 数量 30", "12:30", "项目 12 数量 30"),
            ("时间 12 ： 31", "12.31", "时间 12 ： 31"),
            ("编号 42", "42", "编号 42"),
        ] {
            let mut text = source.to_owned();
            align_numbers(&mut text, other);
            assert_eq!(text, expected);
        }
    }

    #[test]
    fn distinct_columns_keep_close_and_repeated_numbers() {
        let cell = |left, text: &str| Line {
            text: Zeroizing::new(text.into()),
            left,
            right: left + 50.,
            center: 10.,
            height: 20.,
        };
        let merge = |x, text| {
            join_lines(&merge_lines(
                vec![cell(0., "订单 12345")],
                vec![cell(x, text)],
                false,
            ))
        };
        assert_eq!(merge(60., "42"), "订单 12345 42");
        assert_eq!(merge(90., "123"), "订单 12345 123");
        assert_eq!(merge(90., "12345"), "订单 12345 12345");
        assert_eq!(merge(0., "12345"), "订单 12345");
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
    #[test]
    fn long_capture_keeps_first_middle_and_last_lines_when_installed() -> Result<()> {
        let Some(en) = installed_languages()?
            .into_iter()
            .find(|lang| rank(lang) == 2)
        else {
            return Ok(());
        };
        let mut engine = Engine::for_language(&en)?;
        let parts = [
            sample("HELLO", 34)?,
            sample("SCREEN", 34)?,
            sample("WORLD", 34)?,
        ];
        let page = RgbaImage::from_fn(400, 11200, |x, y| {
            for (i, top) in [0, 5566, 11080].into_iter().enumerate() {
                if (top..top + 120).contains(&y) {
                    return *parts[i].get_pixel(x, y - top);
                }
            }
            image::Rgba([255; 4])
        });
        let result = engine.recognize(page)?;
        assert_eq!(
            result.split_whitespace().collect::<Vec<_>>(),
            ["HELLO", "SCREEN", "WORLD"]
        );
        let left = sample("HELLO\nWORLD", 32)?;
        let right = sample("FIRST\nLAST", 32)?;
        let wide = RgbaImage::from_fn(11520, 120, |x, y| match x {
            0..560 => *left.get_pixel(x, y),
            10960.. => *right.get_pixel(x - 10960, y),
            _ => image::Rgba([255; 4]),
        });
        assert_eq!(engine.recognize(wide)?, "HELLO FIRST\nWORLD LAST");
        Ok(())
    }

    mod quality;
}
