use std::{borrow::Borrow, ffi::c_void};

use clip_platform::{Error, OcrEngine, Result};
use image::RgbaImage;
use objc2::rc::Retained;
use objc2_foundation::NSString;

use crate::native;

unsafe extern "C" {
    fn dittors_vision_languages() -> *mut c_void;
    fn dittors_vision_read(pixels: *const u8, width: u32, height: u32) -> *mut c_void;
}

pub(crate) fn installed_languages() -> Result<Vec<String>> {
    // SAFETY: The bridge transfers a retained NSString or null on failure.
    let value = unsafe { Retained::<NSString>::from_raw(dittors_vision_languages().cast()) };
    Ok(value
        .ok_or(Error::Unsupported)?
        .to_string()
        .lines()
        .map(str::to_owned)
        .collect())
}

pub struct Ocr;

impl OcrEngine for Ocr {
    type Image = RgbaImage;

    fn new() -> Result<Self> {
        if installed_languages()?.is_empty() {
            return Err(Error::Unsupported);
        }
        Ok(Self)
    }

    fn max_dimension(&self) -> u32 {
        8192
    }

    fn recognize(&mut self, pixels: impl Borrow<Self::Image>) -> Result<String> {
        let pixels = pixels.borrow();
        let (width, height) = pixels.dimensions();
        if width == 0 || height == 0 || width.max(height) > self.max_dimension() {
            return Err(Error::Invalid("Invalid Vision input dimensions"));
        }
        // SAFETY: The synchronous bridge reads exactly width * height RGBA pixels
        // from the borrowed buffer and transfers a retained NSString or null.
        let result = unsafe {
            Retained::<NSString>::from_raw(
                dittors_vision_read(pixels.as_ptr(), width, height).cast(),
            )
        };
        Ok(result
            .ok_or_else(|| native("Vision text recognition failed"))?
            .to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::ImageFormat;
    use std::io::Cursor;

    unsafe extern "C" {
        fn dittors_vision_fixture(pixels: *mut u8, width: u32, height: u32) -> bool;
    }

    #[test]
    fn vision_recognizes_synthetic_png_without_a_display() -> Result<()> {
        let mut pixels = RgbaImage::new(880, 196);
        // SAFETY: The destination is an exclusively borrowed packed RGBA bitmap.
        assert!(unsafe {
            dittors_vision_fixture(pixels.as_mut_ptr(), pixels.width(), pixels.height())
        });
        let mut png = Cursor::new(Vec::new());
        pixels.write_to(&mut png, ImageFormat::Png).unwrap();
        let image = image::load_from_memory(png.get_ref()).unwrap().into_rgba8();
        let text = Ocr::new()?.recognize(image)?;
        assert!(text.to_ascii_uppercase().contains("HELLO"), "{text}");
        Ok(())
    }
}
