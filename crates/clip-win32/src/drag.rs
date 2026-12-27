//! OLE drag-out runs on the popup STA and never opens the clipboard.
use clip_core::model::ClipItem;
use windows::{
    Win32::{
        Foundation::HWND,
        System::{
            Com::{
                DVASPECT_CONTENT, FORMATETC, IDataObject, STGMEDIUM, STGMEDIUM_0, TYMED_HGLOBAL,
            },
            Ole::{DROPEFFECT_COPY, OleInitialize, OleUninitialize},
        },
        UI::{
            Input::KeyboardAndMouse::{
                GetAsyncKeyState, GetCapture, ReleaseCapture, VK_LBUTTON, VK_RBUTTON,
            },
            Shell::{SHCreateDataObject, SHDoDragDrop},
            WindowsAndMessaging::{GetSystemMetrics, SM_SWAPBUTTON},
        },
    },
    core::Owned,
};

use crate::{Error, Result, clipboard, i18n};

struct Apartment;

impl Apartment {
    fn enter() -> Result<Self> {
        // SAFETY: This thread initializes an STA and balances success with OleUninitialize.
        unsafe { OleInitialize(None).map_err(crate::native)? };
        Ok(Self)
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: Local to the popup thread and dropped after its IDataObject.
        unsafe { OleUninitialize() };
    }
}

fn descriptor(id: u16) -> FORMATETC {
    FORMATETC {
        cfFormat: id,
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
        ..Default::default()
    }
}

fn data_object(item: &ClipItem) -> Result<IDataObject> {
    if item.formats.is_empty() {
        return Err(Error::Invalid(i18n::drag_empty()));
    }
    // SAFETY: The Shell provides IDataObject in the current STA, with no initial PIDLs.
    let object: IDataObject =
        unsafe { SHCreateDataObject(None, None, None).map_err(crate::native)? };
    for (id, memory) in clipboard::prepare(&item.formats)? {
        let format = descriptor(id as u16);
        let medium = STGMEDIUM {
            tymed: TYMED_HGLOBAL.0 as u32,
            u: STGMEDIUM_0 { hGlobal: *memory },
            ..Default::default()
        };
        // SAFETY: The moveable HGLOBAL is unlocked. The object owns it only after success.
        unsafe {
            object
                .SetData(&format, &medium, true)
                .map_err(crate::native)?
        };
        let _ = Owned::into_raw(memory);
    }
    Ok(object)
}

pub fn run(hwnd: HWND, item: Box<ClipItem>) -> Result<bool> {
    let _apartment = Apartment::enter()?;
    let data = data_object(&item)?;
    drop(item);
    // Respect left-handed swapped primary mouse buttons.
    // SAFETY: GetSystemMetrics and GetAsyncKeyState are read-only input queries.
    let primary = if unsafe { GetSystemMetrics(SM_SWAPBUTTON) } != 0 {
        VK_RBUTTON
    } else {
        VK_LBUTTON
    };
    // SAFETY: Only hand off our own thread's capture, after loading the item. The
    // mouse may already have been released while the background read was pending.
    unsafe {
        if GetCapture() != hwnd || GetAsyncKeyState(primary.0.into()) >= 0 {
            return Ok(false);
        }
        ReleaseCapture().map_err(crate::native)?;
        // Keep the source and its message queue active until OLE sees button-up or Esc.
        let effect =
            SHDoDragDrop(Some(hwnd), &data, None, DROPEFFECT_COPY).map_err(crate::native)?;
        Ok(effect.0 & DROPEFFECT_COPY.0 != 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clip_core::model::ClipFormat;

    #[test]
    fn shell_object_advertises_each_saved_representation() -> Result<()> {
        let _apartment = Apartment::enter()?;
        let mut item = ClipItem::text("拖出");
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbImage::new(2, 1)
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        for (name, bytes) in [
            ("HTML Format", b"<p>example</p>\0".to_vec()),
            ("PNG", png.into_inner()),
            (
                "CF_HDROP",
                clip_core::formats::encode_dropfiles(&[r"C:\文件.txt", r"C:\b.png"]),
            ),
        ] {
            item.formats.push(ClipFormat {
                name: name.into(),
                win_format_id: None,
                data: bytes,
                priority: 1,
            });
        }
        let data = data_object(&item)?;
        for ((id, _), saved) in clipboard::prepare(&item.formats)?
            .into_iter()
            .zip(&item.formats)
        {
            let format = descriptor(id as u16);
            // SAFETY: Read only the requested TYMED_HGLOBAL on its owning STA, then release
            // the returned medium, including its optional pUnkForRelease.
            let bytes = unsafe {
                data.QueryGetData(&format).ok().map_err(crate::native)?;
                let mut medium = data.GetData(&format).map_err(crate::native)?;
                let bytes = clipboard::copy_global(medium.u.hGlobal, usize::MAX, &mut false);
                windows::Win32::System::Ole::ReleaseStgMedium(&mut medium);
                bytes
            };
            assert!(
                bytes.is_some_and(|b| b.starts_with(&saved.data)),
                "{}",
                saved.name
            );
        }
        Ok(())
    }
}
