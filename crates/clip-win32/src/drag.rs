//! OLE drag-out owns its own STA and never opens the clipboard.
use std::thread;

use clip_core::model::ClipItem;
use windows::{
    Win32::{
        System::{
            Com::{
                DVASPECT_CONTENT, FORMATETC, IDataObject, STGMEDIUM, STGMEDIUM_0, TYMED_HGLOBAL,
            },
            Ole::{DROPEFFECT_COPY, OleInitialize, OleUninitialize},
        },
        UI::{
            Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON},
            Shell::{SHCreateDataObject, SHDoDragDrop},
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
        // SAFETY: Local to the drag thread and dropped after its IDataObject.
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

fn run(item: Box<ClipItem>) -> Result<()> {
    let _apartment = Apartment::enter()?;
    let data = data_object(&item)?;
    drop(item);
    // SAFETY: Do not start a late drag after the initiating mouse button was released.
    if unsafe { GetAsyncKeyState(VK_LBUTTON.0.into()) } < 0 {
        // SAFETY: Shell supplies the drop source. IDataObject stays in this STA for the modal loop.
        unsafe { SHDoDragDrop(None, &data, None, DROPEFFECT_COPY).map_err(crate::native)? };
    }
    Ok(())
}

pub fn start(item: Box<ClipItem>, on_error: impl FnOnce(Error) + Send + 'static) -> Result<()> {
    thread::Builder::new()
        .name("ole-drag".into())
        .spawn(move || {
            if let Err(error) = run(item) {
                on_error(error);
            }
        })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use clip_core::model::ClipFormat;

    #[test]
    fn shell_object_advertises_each_saved_representation() -> Result<()> {
        let _apartment = Apartment::enter()?;
        let mut item = ClipItem::text("拖出");
        item.formats.push(ClipFormat {
            name: "HTML Format".into(),
            win_format_id: None,
            data: b"<p>example</p>\0".to_vec(),
            priority: 1,
        });
        let data = data_object(&item)?;
        for (id, _) in clipboard::prepare(&item.formats)? {
            // SAFETY: Both the COM object and local descriptor remain live on this STA.
            unsafe {
                data.QueryGetData(&descriptor(id as u16))
                    .ok()
                    .map_err(crate::native)?
            };
        }
        Ok(())
    }
}
