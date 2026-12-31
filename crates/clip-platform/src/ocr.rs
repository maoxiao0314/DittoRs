//! Bounded screenshot preparation shared by all offline recognizers.
use std::borrow::Borrow;

use image::{GrayImage, RgbaImage, imageops};
use zeroize::Zeroizing;

use crate::{Error, Result, i18n};

#[cfg(any(windows, target_os = "macos", target_os = "linux"))]
mod local;
#[cfg(any(windows, target_os = "macos", target_os = "linux"))]
pub use local::{LocalModel, ModelRevision, installed_languages};

/// The reader limits the whole frame separately from each engine request.
pub const MAX_EDGE: u32 = 16_384;
pub const BUILTIN_NAME: &str = "PP-OCRv6 Tiny";

/// Engines that return plain text preserve reading order by processing each column first.
pub fn recognize_text(
    pixels: impl Borrow<RgbaImage>,
    limit: u32,
    mut read: impl FnMut(GrayImage) -> Result<String>,
) -> Result<String> {
    let parts = recognize_rows(
        pixels,
        limit,
        |tile, _, _| {
            let text = Zeroizing::new(read(tile)?);
            Ok(if text.trim().is_empty() {
                Vec::new()
            } else {
                vec![text]
            })
        },
        |mut a, b| {
            a.extend(b);
            a
        },
    )?;
    Ok(parts
        .iter()
        .map(|s| s.trim_end())
        .collect::<Vec<_>>()
        .join("\n"))
}

/// A recognizer with line boxes gets the tile's original top and inverse scale.
/// It can match baselines across a vertical seam instead of appending whole columns.
pub fn recognize_rows<T>(
    pixels: impl Borrow<RgbaImage>,
    limit: u32,
    mut read: impl FnMut(GrayImage, u32, f32) -> Result<Vec<T>>,
    join_columns: fn(Vec<T>, Vec<T>) -> Vec<T>,
) -> Result<Vec<T>> {
    if limit == 0 {
        return Err(Error::Invalid(i18n::ocr_size()));
    }
    let gray = grayscale(pixels.borrow(), MAX_EDGE)?;
    drop(pixels);
    region(gray, 0, limit, &mut read, join_columns)
}

fn region<T>(
    gray: GrayImage,
    top: u32,
    limit: u32,
    read: &mut impl FnMut(GrayImage, u32, f32) -> Result<Vec<T>>,
    join_columns: fn(Vec<T>, Vec<T>) -> Vec<T>,
) -> Result<Vec<T>> {
    let Some((gray, offset)) = trim_margins(gray) else {
        return Ok(Vec::new());
    };
    let top = top + offset;
    let (w, h) = gray.dimensions();
    let strip = h > 3 * w && h > 2048;
    if w.max(h) <= limit && gray.len() <= 4_194_304 && !strip {
        let tile = prepare(gray, limit);
        let scale = h as f32 / tile.height() as f32;
        return read(tile, top, scale);
    }
    let vertical = w > limit;
    let cut = seam(&gray, vertical);
    let (a, b) = if vertical {
        ((0, 0, cut, h), (cut, 0, w - cut, h))
    } else {
        ((0, 0, w, cut), (0, cut, w, h - cut))
    };
    let mut half = |(x, y, width, height)| {
        let tile = imageops::crop_imm(&gray, x, y, width, height).to_image();
        region(tile, top + y, limit, read, join_columns)
    };
    let mut first = half(a)?;
    let second = half(b)?;
    if vertical {
        return Ok(join_columns(first, second));
    }
    first.extend(second);
    Ok(first)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blank_frames_do_not_start_recognition() -> Result<()> {
        assert_eq!(
            recognize_text(RgbaImage::new(50, 60), 64, |_| panic!("blank tile"))?,
            ""
        );
        assert!(recognize_text(RgbaImage::new(1, 1), 0, |_| unreachable!()).is_err());
        Ok(())
    }

    #[test]
    fn long_frames_keep_order_and_abort_on_a_failed_tile() -> Result<()> {
        let frame = RgbaImage::from_fn(100, 6000, |x, y| {
            let v = if x < 25 && y % 2000 < 30 { 0 } else { 255 };
            image::Rgba([v, v, v, 255])
        });
        let mut n = 0;
        let output = recognize_text(&frame, 1600, |tile| {
            n += 1;
            assert!(tile.width().max(tile.height()) <= 1600);
            Ok(format!("part {n}\n"))
        })?;
        assert_eq!(output, "part 1\npart 2\npart 3");
        let mut count = 0;
        assert!(
            recognize_text(frame, 1600, |_| {
                count += 1;
                if count == 2 {
                    Err(Error::Unsupported)
                } else {
                    Ok(String::from("partial"))
                }
            })
            .is_err()
        );
        assert_eq!(count, 2);
        Ok(())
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
}
