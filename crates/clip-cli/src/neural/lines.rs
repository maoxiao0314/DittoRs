//! Split horizontal screenshot text into the single-line crops expected by CTC.
use image::{GrayImage, Luma};
use std::ops::Range;

pub(super) fn lines(tile: &GrayImage) -> Option<Vec<GrayImage>> {
    let (w, h) = (tile.width() as usize, tile.height() as usize);
    if w == 0 || h == 0 {
        return Some(Vec::new());
    }
    if w.max(h) > 16_384 || w * h > 4_194_304 {
        return None;
    }
    let pixels = &tile.as_raw()[..w * h];
    let mut low = 255;
    let mut high = 0;
    let mut sum = 0u64;
    for &value in pixels {
        low = low.min(value);
        high = high.max(value);
        sum += u64::from(value);
    }
    if high - low < 16 {
        return Some(Vec::new());
    }
    let mid = low.midpoint(high);
    // A tight, bold line can have more ink than paper. Its outer rows
    // usually still carry the background color.
    let edge: u64 = pixels[..w]
        .iter()
        .chain(&pixels[pixels.len() - w..])
        .map(|&v| u64::from(v))
        .sum();
    let dark = 2 * (sum / pixels.len() as u64) + edge / ((2 * w) as u64) < 3 * u64::from(mid);
    let ink = |v: u8| if dark { v > mid } else { v <= mid };
    let mut bands: Vec<Range<usize>> = Vec::new();
    for (y, row) in pixels.chunks_exact(w).enumerate() {
        if row.iter().filter(|&&v| ink(v)).nth(1).is_none() {
            continue;
        }
        // Bridge small gaps between accents, detached dots or horizontal strokes.
        if let Some(last) = bands.last_mut()
            && y <= last.end + 2
        {
            last.end = y + 1;
        } else {
            bands.push(y..y + 1);
        }
    }

    let mut crops = Vec::new();
    let mut scaled_width = 65_536usize;
    let mut pixels_left = 8_388_608usize;
    let mut columns = vec![0u32; w];
    for band in bands.into_iter().filter(|b| b.len() >= 3) {
        let rows = pixels[band.start * w..band.end * w].chunks_exact(w);
        columns.fill(0);
        for row in rows.clone() {
            for (n, &v) in columns.iter_mut().zip(row) {
                *n += u32::from(ink(v));
            }
        }
        let pad = (band.len() / 8).max(1);
        let height = band.len() + pad * 2;
        let mut left = 0;
        while let Some(skip) = columns[left..].iter().position(|&n| n != 0) {
            left += skip;
            // Limit the scaled width to 1,200 at height 48. Prefer the last
            // blank column. For touching glyphs split where ink is thinnest.
            let limit = left + height * 25 - 2 * pad;
            let split = if limit < w {
                ((left + limit) / 2..=limit)
                    .rev()
                    .min_by_key(|&i| columns[i])?
            } else {
                w
            };
            let width = columns[left..split].iter().rposition(|&n| n != 0)? + 1;
            let stride = width + pad * 2;
            scaled_width = scaled_width.checked_sub((stride * 48).div_ceil(height))?;
            pixels_left = pixels_left.checked_sub(stride * height)?;
            if crops.len() == 128 {
                return None;
            }
            let mut crop = GrayImage::from_pixel(stride as u32, height as u32, Luma([255]));
            for (src, dst) in rows.clone().zip(crop.chunks_exact_mut(stride).skip(pad)) {
                let dst = &mut dst[pad..pad + width];
                dst.copy_from_slice(&src[left..left + width]);
                if dark {
                    dst.iter_mut().for_each(|v| *v = 255 - *v);
                }
            }
            crops.push(crop);
            left = split;
        }
    }
    Some(crops)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn separates_lines_in_order_and_keeps_detached_strokes_and_tight_edges() {
        let tile = GrayImage::from_fn(40, 24, |x, y| {
            let ink = (x < 10 && (y < 2 || (4..10).contains(&y))) || (x >= 12 && y >= 16);
            Luma([if ink { 0 } else { 255 }])
        });
        let out = lines(&tile).unwrap();
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].dimensions(), (12, 12));
        assert_eq!(out[1].dimensions(), (30, 10));
        assert_eq!(out[0].get_pixel(1, 1)[0], 0);
        assert_eq!(out[1].get_pixel(28, 8)[0], 0);
        assert_eq!(out[1].get_pixel(29, 9)[0], 255);
        let mut dark = tile;
        image::imageops::invert(&mut dark);
        assert_eq!(lines(&dark).unwrap(), out);
    }

    #[test]
    fn long_line_splits_at_whitespace_without_losing_ink() {
        let tile = GrayImage::from_fn(400, 16, |x, y| {
            Luma([if (3..13).contains(&y) && !(220..240).contains(&x) {
                0
            } else {
                255
            }])
        });
        let out = lines(&tile).unwrap();
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].width(), 222);
        assert_eq!(out[1].width(), 162);
        assert_eq!(
            out.iter()
                .flat_map(|im| im.iter())
                .filter(|&&v| v == 0)
                .count(),
            3800
        );
    }

    #[test]
    fn blank_frames_and_isolated_noise_do_not_trigger_inference() {
        let mut tile = GrayImage::from_pixel(64, 64, Luma([220]));
        assert!(lines(&tile).unwrap().is_empty());
        tile.put_pixel(0, 0, Luma([0]));
        tile.put_pixel(42, 39, Luma([20]));
        assert!(lines(&tile).unwrap().is_empty());
    }

    #[test]
    fn over_budget_is_an_error_not_a_partial_transcript() {
        for width in [16, 4000] {
            let tile = GrayImage::from_fn(width, 1032, |x, y| {
                Luma([if x % 3 == 0 && y % 8 < 4 { 0 } else { 255 }])
            });
            assert!(lines(&tile).is_none());
        }
    }
}
