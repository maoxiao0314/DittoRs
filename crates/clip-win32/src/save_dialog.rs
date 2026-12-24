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

use crate::Result;

struct ComGuard;
impl Drop for ComGuard {
    fn drop(&mut self) {
        // SAFETY: Balances the successful CoInitializeEx on this thread.
        unsafe { CoUninitialize() };
    }
}

struct TaskMem(*mut std::ffi::c_void);
impl Drop for TaskMem {
    fn drop(&mut self) {
        // SAFETY: The pointer was allocated by the shell task allocator.
        unsafe { CoTaskMemFree(Some(self.0)) };
    }
}

/// Run on a dedicated worker so the native modal loop never occupies GPUI.
pub(super) fn choose(owner: HWND) -> Result<Option<PathBuf>> {
    // SAFETY: This thread owns the STA and drops every COM object before uninitializing.
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED)
            .ok()
            .map_err(crate::native)?
    };
    let _com = ComGuard;
    choose_image(owner)
}

fn choose_image(owner: HWND) -> Result<Option<PathBuf>> {
    // SAFETY: COM is initialized on the calling thread. The owner was checked by Popup,
    // and all filter strings remain valid throughout the modal dialog.
    unsafe {
        let dialog: IFileSaveDialog =
            CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER).map_err(crate::native)?;
        dialog
            .SetOptions(
                dialog.GetOptions().map_err(crate::native)?
                    | FOS_FORCEFILESYSTEM
                    | FOS_OVERWRITEPROMPT
                    | FOS_STRICTFILETYPES
                    | FOS_DONTADDTORECENT,
            )
            .map_err(crate::native)?;
        dialog
            .SetFileTypes(&[
                COMDLG_FILTERSPEC {
                    pszName: w!("PNG"),
                    pszSpec: w!("*.png"),
                },
                COMDLG_FILTERSPEC {
                    pszName: w!("WebP"),
                    pszSpec: w!("*.webp"),
                },
            ])
            .map_err(crate::native)?;
        dialog
            .SetDefaultExtension(w!("png"))
            .map_err(crate::native)?;
        dialog.SetFileName(w!("DittoRs")).map_err(crate::native)?;
        if let Err(error) = dialog.Show(Some(owner)) {
            if error.code() == ERROR_CANCELLED.to_hresult() {
                return Ok(None);
            }
            return Err(crate::native(error));
        }
        let path = dialog
            .GetResult()
            .map_err(crate::native)?
            .GetDisplayName(SIGDN_FILESYSPATH)
            .map_err(crate::native)?;
        let _mem = TaskMem(path.0.cast());
        // The shell returns a task-allocated, NUL-terminated UTF-16 string.
        let owned = OsString::from_wide(path.as_wide());
        Ok(Some(owned.into()))
    }
}
