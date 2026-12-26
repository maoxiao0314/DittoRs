use std::io::Cursor;

use image::{
    DynamicImage, ExtendedColorType, ImageDecoder,
    codecs::webp::{WebPDecoder, WebPEncoder},
};

pub(super) const MAX_DIB_BYTES: usize = 25 * 1024 * 1024;

fn word(bytes: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        bytes.get(offset..offset + 4)?.try_into().ok()?,
    ))
}

// Windows sometimes repeats the three embedded RGB masks after a V4/V5 header.
// Never consume matching pixel bytes unless a complete bitmap still follows.
pub(super) fn bitfield_pixels(bytes: &[u8]) -> Option<usize> {
    let header = word(bytes, 0)? as usize;
    if !matches!(header, 108 | 124) || word(bytes, 16)? != 3 {
        return None;
    }
    let tail = bytes.get(header..)?;
    let Some(pixels) = tail.strip_prefix(bytes.get(40..52)?) else {
        return Some(header);
    };
    let width = u64::from(word(bytes, 4)?);
    let height = (word(bytes, 8)? as i32).unsigned_abs();
    let bits = word(bytes, 12)? >> 16;
    let stride = (width * u64::from(bits)).div_ceil(32) * 4;
    let size = stride.checked_mul(u64::from(height))?;
    Some(if size > 0 && size <= pixels.len() as u64 {
        header + 12
    } else {
        header
    })
}

struct Layout {
    header: usize,
    width: usize,
    height: usize,
    bottom_up: bool,
    channels: usize,
    stride: usize,
}

impl Layout {
    fn parse(bytes: &[u8], size: usize) -> Option<Self> {
        let mut header = word(bytes, 0)? as usize;
        let width = word(bytes, 4)? as usize;
        let signed_height = word(bytes, 8)? as i32;
        let height = signed_height.unsigned_abs() as usize;
        if size > MAX_DIB_BYTES
            || !matches!(header, 40 | 108 | 124)
            || bytes.len() < header
            || !(1..=16384).contains(&width)
            || !(1..=16384).contains(&height)
            || word(bytes, 32)? != 0
        {
            return None;
        }
        let channels = match word(bytes, 12)? {
            0x0018_0001 => 3,
            0x0020_0001 => 4,
            _ => return None,
        };
        match word(bytes, 16)? {
            0 => {}
            3 if channels == 4
                && word(bytes, 40)? == 0xff0000
                && word(bytes, 44)? == 0xff00
                && word(bytes, 48)? == 0xff
                && (header == 40 || matches!(word(bytes, 52)?, 0 | 0xff000000)) =>
            {
                // BITMAPINFOHEADER stores three BI_BITFIELDS masks just after the header.
                if header == 40 {
                    header += 12;
                }
            }
            _ => return None,
        }
        let stride = (width * channels).next_multiple_of(4);
        if header + height * stride != size {
            return None;
        }
        Some(Self {
            header,
            width,
            height,
            bottom_up: signed_height > 0,
            channels,
            stride,
        })
    }

    fn row(&self, y: usize) -> std::ops::Range<usize> {
        let y = if self.bottom_up {
            self.height - 1 - y
        } else {
            y
        };
        let start = self.header + y * self.stride;
        start..start + self.stride
    }

    fn metadata_len(&self) -> usize {
        self.header + self.height * (self.stride - self.width * self.channels)
    }
}

pub(super) fn encode(bytes: &[u8]) -> Option<Vec<u8>> {
    let layout = Layout::parse(bytes, bytes.len())?;
    let row_bytes = layout.width * layout.channels;
    let mut pixels = Vec::with_capacity(row_bytes * layout.height);
    let mut metadata = bytes[..layout.header].to_vec();
    for y in 0..layout.height {
        let (row, padding) = bytes[layout.row(y)].split_at(row_bytes);
        pixels.extend_from_slice(row);
        metadata.extend_from_slice(padding);
    }
    for pixel in pixels.chunks_exact_mut(layout.channels) {
        pixel.swap(0, 2);
    }
    let color = if layout.channels == 3 {
        ExtendedColorType::Rgb8
    } else {
        ExtendedColorType::Rgba8
    };
    let mut webp = Vec::new();
    WebPEncoder::new_lossless(&mut webp)
        .encode(&pixels, layout.width as u32, layout.height as u32, color)
        .ok()?;

    // A private RIFF chunk carries the original header and each row's padding in display order.
    webp.extend_from_slice(b"DIB1");
    webp.extend_from_slice(&(metadata.len() as u32).to_le_bytes());
    webp.extend_from_slice(&metadata);
    if !metadata.len().is_multiple_of(2) {
        webp.push(0);
    }
    let riff_size = (webp.len() - 8) as u32;
    webp[4..8].copy_from_slice(&riff_size.to_le_bytes());
    if webp.len() >= bytes.len() {
        return None;
    }
    // Opaque 24-bit and 32-bit bitmaps cannot lose RGB under zero alpha; only verify
    // round-trip when a 32-bit DIB contains a transparent pixel with non-zero RGB.
    let needs_verify = layout.channels == 4
        && pixels
            .as_chunks::<4>()
            .0
            .iter()
            .any(|p| p[3] == 0 && (p[0] | p[1] | p[2]) != 0);
    if needs_verify && decode(&webp, bytes.len())?.as_slice() != bytes {
        return None;
    }
    Some(webp)
}

pub(super) fn decode(webp: &[u8], expected_size: usize) -> Option<Vec<u8>> {
    if webp.len() > MAX_DIB_BYTES
        || webp.get(..4)? != b"RIFF"
        || word(webp, 4)? as usize != webp.len().checked_sub(8)?
        || webp.get(8..16)? != b"WEBPVP8L"
    {
        return None;
    }
    let frame_size = word(webp, 16)? as usize;
    let chunk_offset = 20usize.checked_add(frame_size.checked_next_multiple_of(2)?)?;
    let chunk = webp.get(chunk_offset..)?;
    if chunk.get(..4)? != b"DIB1" {
        return None;
    }
    let len = word(chunk, 4)? as usize;
    let meta_end = 8usize.checked_add(len)?;
    let metadata = chunk.get(8..meta_end)?;
    let layout = Layout::parse(metadata, expected_size)?;
    if chunk.len() != 8usize.checked_add(len.checked_next_multiple_of(2)?)?
        || len != layout.metadata_len()
    {
        return None;
    }
    let decoder = WebPDecoder::new(Cursor::new(webp)).ok()?;
    if decoder.dimensions() != (layout.width as u32, layout.height as u32) {
        return None;
    }
    let image = DynamicImage::from_decoder(decoder).ok()?;
    let mut pixels = if layout.channels == 3 {
        image.into_rgb8().into_raw()
    } else {
        image.into_rgba8().into_raw()
    };
    for pixel in pixels.chunks_exact_mut(layout.channels) {
        pixel.swap(0, 2);
    }
    let mut bytes = vec![0; expected_size];
    bytes[..layout.header].copy_from_slice(&metadata[..layout.header]);
    let mut padding = &metadata[layout.header..];
    for (y, row) in pixels
        .chunks_exact(layout.width * layout.channels)
        .enumerate()
    {
        let (dst, pad) = bytes[layout.row(y)].split_at_mut(row.len());
        dst.copy_from_slice(row);
        pad.copy_from_slice(&padding[..pad.len()]);
        padding = &padding[pad.len()..];
    }
    Some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(header: usize, bits: u16, height: i32) -> Vec<u8> {
        let stride = (65 * usize::from(bits / 8)).next_multiple_of(4);
        let mut data = vec![0; header + stride * height.unsigned_abs() as usize];
        data[..4].copy_from_slice(&(header as u32).to_le_bytes());
        data[4..8].copy_from_slice(&65u32.to_le_bytes());
        data[8..12].copy_from_slice(&height.to_le_bytes());
        data[12] = 1;
        data[14..16].copy_from_slice(&bits.to_le_bytes());
        if header == 124 {
            data[16] = 3;
            data[42] = 255;
            data[45] = 255;
            data[48] = 255;
            data[55] = 255;
        }
        for (y, row) in data[header..].chunks_exact_mut(stride).enumerate() {
            row[..3].copy_from_slice(&[7, 20, 99]);
            row[stride - 1] = y as u8;
        }
        data
    }

    #[test]
    fn preserves_padding_orientation_masks_and_transparent_rgb() {
        for raw in [sample(40, 24, 65), sample(40, 32, -65), sample(124, 32, 65)] {
            let webp = encode(&raw).unwrap();
            let restored = decode(&webp, raw.len()).unwrap();
            assert_eq!(blake3::hash(&restored), blake3::hash(&raw));
            assert_eq!(restored, raw);
            assert!(decode(&webp, raw.len() + 1).is_none());
            assert!(decode(&webp[..webp.len() - 1], raw.len()).is_none());
        }
    }

    #[test]
    fn rejects_ambiguous_or_unbounded_layouts() {
        let mut raw = sample(124, 32, 64);
        assert!(encode(&raw[..120]).is_none());
        raw[42] = 0;
        assert!(encode(&raw).is_none());
        raw[8..12].copy_from_slice(&i32::MIN.to_le_bytes());
        assert!(encode(&raw).is_none());
        assert!(decode(b"RIFF", usize::MAX).is_none());
    }

    #[test]
    fn external_rgb_masks_are_preserved_before_the_first_pixel() {
        let mut raw = sample(124, 32, 65);
        raw.drain(52..124);
        raw[0] = 40;
        let webp = encode(&raw).unwrap();
        assert_eq!(decode(&webp, raw.len()).unwrap(), raw);
        raw[44] = 1;
        assert!(encode(&raw).is_none());
    }
}
