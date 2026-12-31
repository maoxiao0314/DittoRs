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
        // The reader caps decoded images at 16K / 128 MiB. The native
        // dimension limit applies to a single request, not an entire scroll capture.
        16_384
    }

    /// Pass an owned frame to release its RGBA storage before creating WinRT copies.
    fn recognize(&mut self, pixels: impl Borrow<RgbaImage>) -> Result<String> {
        self.partial = false;
        if self.limit == 0 {
            return Err(Error::Invalid(i18n::ocr_size()));
        }
        let gray = grayscale(pixels.borrow(), self.max_dimension())?;
        drop(pixels);
        Ok(join_lines(&self.read_region(gray, 0)?))
    }

    fn is_partial(&self) -> bool {
        self.partial
    }
}

impl Engine {
    fn read_region(&mut self, gray: GrayImage, top: u32) -> Result<Vec<Line>> {
        let Some((gray, offset)) = trim_margins(gray) else {
            return Ok(Vec::new());
        };
        let top = top + offset;
        let (w, h) = gray.dimensions();
        // Stay within the WinRT request limit and keep both language passes
        // available. Split scrolling pages between lines, panoramas between columns.
        let strip = h > 3 * w && h > 2048;
        if w.max(h) > self.limit || gray.len() > 4_194_304 || strip {
            let vertical = w > self.limit;
            let cut = seam(&gray, vertical);
            let (left, right) = if vertical {
                ((0, 0, cut, h), (cut, 0, w - cut, h))
            } else {
                ((0, 0, w, cut), (0, cut, w, h - cut))
            };
            let mut read = |(x, y, width, height)| {
                self.read_region(
                    imageops::crop_imm(&gray, x, y, width, height).to_image(),
                    top + y,
                )
            };
            let mut first = read(left)?;
            let second = read(right)?;
            if vertical {
                return Ok(merge_lines(first, second, true));
            }
            first.extend(second);
            return Ok(first);
        }
        let gray = prepare(gray, self.limit);
        let scale = h as f32 / gray.height() as f32;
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

// Trim only uniform margins. A narrow label on a long canvas should get
// the same sampling resolution as a tight crop of that label.
fn trim_margins(image: GrayImage) -> Option<(GrayImage, u32)> {
    let (w, h) = image.dimensions();
    let background = *image.as_raw().first()?;
    let mut left = w as usize;
    let mut right = 0;
    let mut top = h;
    let mut bottom = 0;
    for (y, row) in image.chunks_exact(w as usize).enumerate() {
        if let Some(first) = row.iter().position(|&p| p != background) {
            left = left.min(first);
            right = right.max(row.iter().rposition(|&p| p != background).unwrap_or(first) + 1);
            top = top.min(y as u32);
            bottom = y as u32 + 1;
        }
    }
    if bottom == 0 {
        return None;
    }
    let (x, y) = ((left as u32).saturating_sub(24), top.saturating_sub(24));
    let (width, height) = ((right as u32 + 24).min(w) - x, (bottom + 24).min(h) - y);
    if width * height < w * h / 2 {
        Some((
            imageops::crop_imm(&image, x, y, width, height).to_image(),
            y,
        ))
    } else {
        Some((image, 0))
    }
}

fn seam(image: &GrayImage, vertical: bool) -> u32 {
    let (w, h) = image.dimensions();
    let (mid, span) = if vertical { (w / 2, h) } else { (h / 2, w) };
    let pixel = |at, i| {
        if vertical {
            image.get_pixel(at, i)[0]
        } else {
            image.get_pixel(i, at)[0]
        }
    };
    // A table border or a scrollbar can span every row. Minimize changes along
    // the cut so those fixed edges do not hide the gaps between glyphs.
    let mut best = (u32::MAX, mid);
    'scan: for d in 0..(mid / 2).clamp(1, 96) {
        for at in [mid - d, mid + d] {
            let mut cost = 0;
            let mut prev = pixel(at, 0);
            for i in 1..span {
                let p = pixel(at, i);
                cost += u32::from(p.abs_diff(prev));
                if cost >= best.0 {
                    break;
                }
                prev = p;
            }
            if cost < best.0 {
                best = (cost, at);
                if cost == 0 {
                    break 'scan;
                }
            }
        }
    }
    // Leave a little room on both sides of the split.
    let at = best.1;
    let same = |line: &u32| (0..span).all(|i| pixel(*line, i) == pixel(at, i));
    let before = (1..at).rev().take(16).take_while(same).count() as u32;
    let after = (at + 1..mid * 2).take(16).take_while(same).count() as u32;
    (2 * at - before + after) / 2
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

fn prepare(mut image: GrayImage, limit: u32) -> GrayImage {
    let (w, h) = image.dimensions();
    let mut low = 255u8;
    let mut high = 0;
    for &value in image.iter() {
        low = low.min(value);
        high = high.max(value);
    }
    if (16..232).contains(&high.saturating_sub(low)) {
        for p in image.iter_mut() {
            *p = (u16::from(*p - low) * 255 / u16::from(high - low)) as u8;
        }
    }
    // Bound the resampler's floating-point intermediate to 32 MiB.
    if w.max(h) <= limit / 2 && image.len() <= 1_048_576 {
        image = imageops::resize(&image, w * 2, h * 2, imageops::FilterType::CatmullRom);
        // Thicken antialiased fine strokes on bright backgrounds only.
        let sample = image.iter().step_by((image.len() / 4096).max(1));
        if sample.clone().filter(|&&p| p >= 240).count() > sample.len() / 2 {
            let (gain, threshold) = if high < 240 && low > 0 {
                (3, 205)
            } else {
                (2, 178)
            };
            for p in image.iter_mut() {
                *p = (128 + gain * (i32::from(*p) - threshold)).clamp(0, 255) as u8;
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
    #[test]
    fn margins_seams_and_faint_ink_preserve_the_source() {
        let page = GrayImage::from_fn(100, 500, |x, y| {
            image::Luma([if x < 20 && (248..=252).contains(&y) {
                182
            } else {
                238
            }])
        });
        assert!(seam(&page, false) < 248);
        let (cropped, top) = trim_margins(page).unwrap();
        assert_eq!(top, 224);
        assert_eq!(cropped.dimensions(), (44, 53));
        let adjusted = prepare(cropped, 64);
        assert_eq!(adjusted.get_pixel(5, 26)[0], 0);
        assert_eq!(adjusted.get_pixel(43, 26)[0], 255);
        assert!(trim_margins(GrayImage::new(8000, 12)).is_none());
        let wide = GrayImage::from_fn(300, 10, |x, y| image::Luma([u8::from(x == 150 && y == 2)]));
        assert!(seam(&wide, true) < 150);
    }

    #[test]
    fn long_tables_split_between_glyphs_even_with_a_solid_border() {
        let pixel = |x, y| {
            let ink = x == 0 || ((2038..=2058).contains(&y) && (50..100).contains(&x));
            image::Luma([if ink { 0 } else { 255 }])
        };
        for split in [
            seam(&GrayImage::from_fn(800, 4096, pixel), false),
            seam(&GrayImage::from_fn(4096, 800, |x, y| pixel(y, x)), true),
        ] {
            assert!(!(2038..=2058).contains(&split));
        }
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
