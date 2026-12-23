use std::{ffi::OsString, os::windows::ffi::OsStringExt, path::PathBuf};
use windows::{
    Win32::{
        Foundation::{ERROR_CANCELLED, HWND},
        System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
            CoTaskMemFree, CoUninitialize,
        },
        UI::Shell::{
            Common::COMDLG_FILTERSPEC, FOS_DONTADDTORECENT, FOS_FORCEFILESYSTEM,
            FOS_OVERWRITEPROMPT, FOS_STRICTFILETYPES, FileSaveDialog, IFileSaveDialog,
            SIGDN_FILESYSPATH,
        },
    },
    core::w,
};

use crate::{Popup, Result};

impl Popup {
    /// Run on a dedicated worker so the native modal loop never occupies GPUI.
    pub fn save_image_path(&self) -> Result<Option<PathBuf>> {
        let owner = self.hwnd()?;
        // SAFETY: This thread owns the STA and drops every COM object before uninitializing.
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()? };
        let result = choose_image(owner);
        // SAFETY: Balances the successful CoInitializeEx on this thread.
        unsafe { CoUninitialize() };
        result
    }
}

fn choose_image(owner: HWND) -> Result<Option<PathBuf>> {
    // SAFETY: COM is initialized on the calling thread. The owner was checked by Popup,
    // and all filter strings remain valid throughout the modal dialog.
    unsafe {
        let dialog: IFileSaveDialog =
            CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER)?;
        dialog.SetOptions(
            dialog.GetOptions()?
                | FOS_FORCEFILESYSTEM
                | FOS_OVERWRITEPROMPT
                | FOS_STRICTFILETYPES
                | FOS_DONTADDTORECENT,
        )?;
        dialog.SetFileTypes(&[
            COMDLG_FILTERSPEC {
                pszName: w!("PNG"),
                pszSpec: w!("*.png"),
            },
            COMDLG_FILTERSPEC {
                pszName: w!("WebP"),
                pszSpec: w!("*.webp"),
            },
        ])?;
        dialog.SetDefaultExtension(w!("png"))?;
        dialog.SetFileName(w!("DittoRs"))?;
        if let Err(error) = dialog.Show(Some(owner)) {
            if error.code() == ERROR_CANCELLED.to_hresult() {
                return Ok(None);
            }
            return Err(error.into());
        }
        let path = dialog.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
        // The shell returns a task-allocated, NUL-terminated UTF-16 string.
        let owned = OsString::from_wide(path.as_wide());
        CoTaskMemFree(Some(path.0.cast()));
        Ok(Some(owned.into()))
    }
}
