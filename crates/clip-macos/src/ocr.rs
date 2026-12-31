use std::{borrow::Borrow, ffi::c_void};

use clip_platform::{Error, OcrEngine, Result, ocr, select_ocr_language};
use image::RgbaImage;
use objc2::rc::Retained;
use objc2_foundation::{NSArray, NSString};

use crate::native;

unsafe extern "C" {
    fn dittors_vision_languages() -> *mut c_void;
    fn dittors_vision_read(
        pixels: *const u8,
        width: u32,
        height: u32,
        languages: *const c_void,
        automatic: bool,
    ) -> *mut c_void;
}

pub(crate) fn installed_languages() -> Result<Vec<String>> {
    // SAFETY: The bridge transfers a retained NSString or null on failure.
    let value = unsafe { Retained::<NSString>::from_raw(dittors_vision_languages().cast()) };
    let available = value.ok_or(Error::Unsupported)?.to_string();
    Ok(["en-US", "zh-Hans", "zh-Hant"]
        .into_iter()
        .filter(|tag| available.lines().any(|id| id == *tag))
        .map(str::to_owned)
        .collect())
}

pub struct Ocr {
    languages: Retained<NSArray<NSString>>,
    automatic: bool,
}

impl OcrEngine for Ocr {
    type Image = RgbaImage;

    fn new() -> Result<Self> {
        Self::for_language("auto")
    }

    fn for_language(tag: &str) -> Result<Self> {
        let installed = installed_languages()?;
        let selected = select_ocr_language(&installed, tag).ok_or(Error::Unsupported)?;
        let automatic = tag == "auto";
        let languages = if automatic {
            installed.iter().map(|s| NSString::from_str(s)).collect()
        } else {
            vec![NSString::from_str(selected)]
        };
        Ok(Self {
            languages: NSArray::from_retained_slice(&languages),
            automatic,
        })
    }

    fn max_dimension(&self) -> u32 {
        ocr::MAX_EDGE
    }

    fn recognize(&mut self, pixels: impl Borrow<Self::Image>) -> Result<String> {
        ocr::recognize_text(pixels, 8192, |tile| {
            // SAFETY: The bridge copies width * height Gray8 bytes synchronously.
            // The language array lives through the call. A non-null result is retained.
            let result = unsafe {
                Retained::<NSString>::from_raw(
                    dittors_vision_read(
                        tile.as_ptr(),
                        tile.width(),
                        tile.height(),
                        Retained::as_ptr(&self.languages).cast(),
                        self.automatic,
                    )
                    .cast(),
                )
            };
            Ok(result
                .ok_or_else(|| native("Vision text recognition failed"))?
                .to_string())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageFormat, Rgba, imageops};
    use std::io::Cursor;

    unsafe extern "C" {
        fn dittors_vision_fixture(pixels: *mut u8, width: u32, height: u32, footer: bool) -> bool;
    }

    fn fixture(footer: bool) -> RgbaImage {
        let mut pixels = RgbaImage::new(880, 196);
        // SAFETY: The destination is an exclusively borrowed packed RGBA bitmap.
        assert!(unsafe {
            dittors_vision_fixture(pixels.as_mut_ptr(), pixels.width(), pixels.height(), footer)
        });
        pixels
    }

    #[test]
    fn vision_recognizes_synthetic_png_without_a_display() -> Result<()> {
        let mut png = Cursor::new(Vec::new());
        fixture(false).write_to(&mut png, ImageFormat::Png).unwrap();
        let image = image::load_from_memory(png.get_ref()).unwrap().into_rgba8();
        let text = Ocr::new()?.recognize(image)?;
        assert!(text.to_ascii_uppercase().contains("HELLO"), "{text}");
        Ok(())
    }

    #[test]
    fn vision_honors_explicit_languages_and_rejects_missing_packs() -> Result<()> {
        let installed = installed_languages()?;
        assert_eq!(installed.first().map(String::as_str), Some("en-US"));
        let auto = Ocr::new()?;
        assert!(auto.automatic);
        assert_eq!(auto.languages.count(), installed.len());
        for tag in installed {
            let engine = Ocr::for_language(&tag.to_ascii_lowercase())?;
            assert!(!engine.automatic);
            assert_eq!(engine.languages.count(), 1);
            assert_eq!(engine.languages.objectAtIndex(0).to_string(), tag);
        }
        assert!(matches!(
            Ocr::for_language("zz-ZZ"),
            Err(Error::Unsupported)
        ));
        Ok(())
    }

    #[test]
    fn vision_reads_light_ink_on_dark_and_transparent_screenshots() -> Result<()> {
        let mut engine = Ocr::for_language("en-US")?;
        let base = fixture(false);
        for transparent in [true, false] {
            let image = RgbaImage::from_fn(base.width(), base.height(), |x, y| {
                let ink = 255 - base.get_pixel(x, y)[0];
                if transparent {
                    Rgba([255, 255, 255, ink])
                } else {
                    Rgba([ink, ink, ink, 255])
                }
            });
            let text = engine.recognize(image)?;
            assert!(text.to_ascii_uppercase().contains("HELLO"), "{text}");
        }
        Ok(())
    }

    #[test]
    fn vision_reads_both_ends_of_a_scrolling_capture() -> Result<()> {
        let mut page = RgbaImage::from_pixel(880, 9600, Rgba([255; 4]));
        imageops::replace(&mut page, &fixture(false), 0, 0);
        imageops::replace(&mut page, &fixture(true), 0, 9404);
        let text = Ocr::new()?.recognize(page)?.to_ascii_uppercase();
        let (first, _) = text.split_once("SECOND").expect("missing footer");
        assert!(first.contains("HELLO"), "{text}");
        Ok(())
    }
}
