mod frame;

use clip_platform::geometry::{
    PinAnchor, Rect, hud_bounds, pin_bounds, pin_scale_limit, placement,
};
#[cfg(feature = "test-support")]
use clip_platform::{
    Config,
    geometry::{logical_size, scaled},
};
use windows::{
    Win32::{
        Foundation::{COLORREF, E_INVALIDARG, HWND, POINT, RECT},
        Graphics::Dwm::{
            DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
            DWMWINDOWATTRIBUTE, DwmSetWindowAttribute,
        },
        System::{
            Memory::{HeapOptimizeResources, HeapSetInformation},
            ProcessStatus::K32EmptyWorkingSet,
            SystemServices::{
                HEAP_OPTIMIZE_RESOURCES_CURRENT_VERSION, HEAP_OPTIMIZE_RESOURCES_INFORMATION,
            },
            Threading::{GetCurrentProcess, GetCurrentThreadId},
        },
        UI::{
            HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI},
            Input::{
                Ime::{CPS_CANCEL, HIMC, ImmAssociateContext, ImmNotifyIME, NI_COMPOSITIONSTR},
                KeyboardAndMouse::GetFocus,
            },
            WindowsAndMessaging::{
                GWL_EXSTYLE, GetCursorPos, GetForegroundWindow, GetWindowLongPtrW, GetWindowRect,
                HWND_TOPMOST, IsWindowVisible, LWA_ALPHA, MB_ICONERROR, MB_OK, MessageBoxW,
                SW_HIDE, SW_SHOW, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SetForegroundWindow,
                SetLayeredWindowAttributes, SetWindowLongPtrW, SetWindowPos, ShowWindow,
                WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TRANSPARENT,
            },
        },
    },
    core::{HSTRING, w},
};

use crate::{
    Anchor, Error, NativeResize, Placement, ResizeFrame, Result, Target, i18n,
    target::{identity, monitor_at, screen_point, screen_rect},
};

/// A borrowed GPUI WindowKind::PopUp, which already has WS_EX_TOOLWINDOW and no title bar.
#[derive(Clone, Copy, Debug)]
pub struct Popup {
    handle: isize,
    thread: u32,
}

impl Popup {
    fn show_nonactivating(&self, bounds: Placement, dark: bool, click_through: bool) -> Result<()> {
        let hwnd = self.hwnd()?;
        frame_style(dark, |attr, value| set_attribute(hwnd, attr, value));
        // SAFETY: The validated window belongs to this thread. Only the transient
        // status HUD ignores pointer input. None of these windows takes focus.
        unsafe {
            let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) | WS_EX_NOACTIVATE.0 as isize;
            let transparent = WS_EX_TRANSPARENT.0 as isize;
            let style = if click_through {
                style | transparent
            } else {
                style & !transparent
            };
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, style);
        }
        apply(hwnd, bounds)?;
        // SAFETY: The caller retains the GPUI window. Showing the passive window never activates it.
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
        Ok(())
    }

    fn new(handle: isize) -> Result<Self> {
        let (thread, pid) =
            identity(HWND(handle as _)).ok_or(Error::Invalid(i18n::popup_invalid()))?;
        if pid != std::process::id() {
            return Err(Error::Invalid(i18n::popup_owner()));
        }
        Ok(Self { handle, thread })
    }

    fn hwnd(&self) -> Result<HWND> {
        let hwnd = HWND(self.handle as _);
        if identity(hwnd) != Some((self.thread, std::process::id())) {
            return Err(Error::Invalid(i18n::popup_closed()));
        }
        Ok(hwnd)
    }
}

#[cfg(feature = "test-support")]
impl clip_platform::DesktopTest for crate::Windows {
    fn process_sample() -> std::io::Result<String> {
        use std::{os::windows::process::CommandExt, process::Command};
        let pid = std::process::id();
        let command = format!(
            "$p=Get-Process -Id {pid}; $p.Refresh(); Write-Output \"ws=$($p.WorkingSet64) private=$($p.PrivateMemorySize64) handles=$($p.HandleCount)\""
        );
        let output = Command::new("powershell.exe")
            .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
            .args(["-NoProfile", "-NonInteractive", "-Command", &command])
            .output()?;
        if !output.status.success() {
            return Err(std::io::Error::other(output.status.to_string()));
        }
        String::from_utf8(output.stdout).map_err(std::io::Error::other)
    }

    fn check_frame_and_close(popup: Self::Popup) -> Result<()> {
        use windows::Win32::{
            Foundation::{LPARAM, WPARAM},
            UI::WindowsAndMessaging::*,
        };
        let hwnd = popup.hwnd()?;
        let r = bounds(hwnd)?;
        let mut client = RECT::default();
        // SAFETY: A hidden test HWND owned by this process fills this stack RECT synchronously.
        unsafe {
            GetClientRect(hwnd, &mut client).map_err(crate::native)?;
        }
        assert_eq!(
            (client.right, client.bottom),
            (r.right - r.left, r.bottom - r.top)
        );
        let (x, y) = (r.left.midpoint(r.right), r.top.midpoint(r.bottom));
        for (x, y, expected) in [
            (r.left + 2, r.top + 2, HTTOPLEFT),
            (x, r.top + 2, HTTOP),
            (r.right - 3, r.top + 2, HTTOPRIGHT),
            (r.left + 2, y, HTLEFT),
            (r.right - 3, y, HTRIGHT),
            (r.left + 2, r.bottom - 3, HTBOTTOMLEFT),
            (x, r.bottom - 3, HTBOTTOM),
            (r.right - 3, r.bottom - 3, HTBOTTOMRIGHT),
        ] {
            let point = LPARAM((x as u16 as isize) | ((y as isize) << 16));
            // SAFETY: Scalar hit tests target only this process's hidden, borrowed GPUI window.
            let result = unsafe { SendMessageW(hwnd, WM_NCHITTEST, None, Some(point)) };
            assert_eq!(result.0 as u32, expected);
        }
        // Exercise the actual HWND and swap chain without touching the desktop cursor.
        use clip_platform::{PopupWindow as _, geometry::Edge};
        let (work, dpi) = work_dpi(center(r))?;
        let start = Rect {
            left: work.right - scaled(Config::MIN_SIZE.0, dpi),
            top: work.top,
            right: work.right,
            bottom: work.top + scaled(Config::MIN_SIZE.1, dpi),
        };
        let frame = ResizeFrame::new(start, work, dpi, false, None);
        for dx in [0, -1, -3, -24, -96, -195, -320] {
            let next = frame.drag(Edge::Left, dx, 0, false);
            popup.apply_drag(next)?;
            let actual = bounds(hwnd)?;
            assert_eq!((actual.left, actual.right), (next.outer.x, start.right));
        }
        // SAFETY: The test owns this popup. GPUI must defer destruction to its normal exit path.
        unsafe {
            SendMessageW(hwnd, WM_CLOSE, Some(WPARAM(0)), None);
        }
        Ok(())
    }

    /// Exercise the real DPI handler on a hidden test popup without changing desktop settings.
    fn simulate_dpi(popup: Self::Popup, dpi: u16, preview: bool) -> Result<(i32, i32)> {
        use windows::Win32::{
            Foundation::{LPARAM, WPARAM},
            UI::WindowsAndMessaging::{GetClientRect, SendMessageW, WM_DPICHANGED},
        };
        let hwnd = popup.hwnd()?;
        let (width, height) = logical_size(Config::DEFAULT_SIZE, preview);
        let mut rect = bounds(hwnd)?;
        rect.right = rect.left + scaled(width, dpi.into());
        rect.bottom = rect.top + scaled(height, dpi.into());
        let axes = usize::from(dpi) * 0x10001;
        // SAFETY: hwnd belongs to this process. SendMessageW is synchronous and the
        // suggested RECT stays valid for the entire WM_DPICHANGED handler.
        unsafe {
            SendMessageW(
                hwnd,
                WM_DPICHANGED,
                Some(WPARAM(axes)),
                Some(LPARAM((&raw mut rect) as isize)),
            );
            // SAFETY: The local RECT is writable and the window is still owned by the test.
            GetClientRect(hwnd, &mut rect).map_err(crate::native)?;
        }
        Ok((rect.right, rect.bottom))
    }
}

/// Borrow the association, never destroy an IMC owned by the system or another control.
pub struct ImeGuard(Popup, HIMC);

impl Drop for ImeGuard {
    fn drop(&mut self) {
        if let Ok(hwnd) = self.0.hwnd() {
            // SAFETY: this non-Send guard stays on the window thread and restores the exact
            // association returned by ImmAssociateContext, including a previously null one.
            unsafe {
                ImmAssociateContext(hwnd, self.1);
            }
        }
    }
}

impl clip_platform::PopupWindow for Popup {
    type Target = Target;
    type ImeGuard = ImeGuard;
    fn suspend_ime(&self) -> Option<ImeGuard> {
        let hwnd = self.hwnd().ok()?;
        // SAFETY: the HWND is ours. Detach only on its owning thread and cancel only
        // our own preedit, since the default input context is shared by a thread.
        unsafe {
            if GetCurrentThreadId() != self.thread {
                return None;
            }
            let previous = ImmAssociateContext(hwnd, HIMC::default());
            if !previous.0.is_null() && GetFocus() == hwnd {
                let _ = ImmNotifyIME(previous, NI_COMPOSITIONSTR, CPS_CANCEL, 0);
            }
            Some(ImeGuard(*self, previous))
        }
    }
    fn from_handle(handle: raw_window_handle::RawWindowHandle) -> Result<Self> {
        let raw_window_handle::RawWindowHandle::Win32(window) = handle else {
            return Err(Error::Invalid(i18n::no_handle()));
        };
        Self::new(window.hwnd.get())
    }

    fn save_image_path(&self) -> Result<Option<std::path::PathBuf>> {
        crate::save_dialog::choose(self.hwnd()?)
    }

    fn set_frame_theme(&self, dark: bool) {
        if let Ok(hwnd) = self.hwnd() {
            frame_style(dark, |attr, value| set_attribute(hwnd, attr, value));
        }
    }

    /// Size the hidden swap chain without activation. Call outside GPUI updates, as
    /// native size and visibility changes synchronously re-enter GPUI's callbacks.
    fn prepare(&self, size: (u32, u32)) -> Result<()> {
        let hwnd = self.hwnd()?;
        frame::install(hwnd)?;
        position(hwnd, POINT::default(), None, size)
    }

    fn show(&self, target: &Target, anchor: Anchor, size: (u32, u32)) -> Result<()> {
        let hwnd = self.hwnd()?;
        let (point, origin) = match anchor {
            Anchor::Caret => (target.anchor, Some(target.anchor)),
            Anchor::Mouse => {
                let mouse = pointer()?;
                (mouse, Some(mouse))
            }
            Anchor::Center => (target.center(), None),
            Anchor::Last => {
                let previous = bounds(hwnd)?;
                (
                    center(previous),
                    Some(POINT {
                        x: previous.left,
                        y: previous.top,
                    }),
                )
            }
        };
        position(hwnd, point, origin, size)?;
        // SAFETY: The popup is still owned by GPUI. ShowWindow reports prior visibility.
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);
        }
        Ok(())
    }

    fn drag_out(&self, item: Box<clip_core::model::ClipItem>) -> Result<bool> {
        crate::drag::run(self.hwnd()?, item)
    }

    /// Sample the physical outer frame and work area once at the start of the gesture.
    fn resize_frame(&self, preview: bool, preferred: Option<(u32, u32)>) -> Result<ResizeFrame> {
        let rect = bounds(self.hwnd()?)?;
        let (work, dpi) = work_dpi(center(rect))?;
        Ok(ResizeFrame::new(
            screen_rect(rect),
            work,
            dpi,
            preview,
            preferred,
        ))
    }

    fn apply_drag(&self, resize: NativeResize) -> Result<()> {
        use windows::Win32::UI::WindowsAndMessaging::{SWP_NOCOPYBITS, SWP_NOZORDER};

        let hwnd = self.hwnd()?;
        let p = resize.outer;
        let rect = bounds(hwnd)?;
        if (rect.left, rect.top, rect.right, rect.bottom)
            == (p.x, p.y, p.x + p.width, p.y + p.height)
        {
            return Ok(());
        }
        // SAFETY: The drag is clamped to the original monitor. Preserve the popup's Z order
        // and discard stale client pixels instead of shifting them with the left/top edge.
        unsafe {
            SetWindowPos(
                hwnd,
                None,
                p.x,
                p.y,
                p.width,
                p.height,
                SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOCOPYBITS,
            )
            .map_err(crate::native)
        }
    }

    fn resize(&self, size: (u32, u32)) -> Result<()> {
        let hwnd = self.hwnd()?;
        let rect = bounds(hwnd)?;
        position(
            hwnd,
            center(rect),
            Some(POINT {
                x: rect.left,
                y: rect.top,
            }),
            size,
        )
    }

    /// Fit physical image pixels on the monitor containing the pointer, without activation.
    fn show_pin(&self, width: u32, height: u32) -> Result<()> {
        let hwnd = self.hwnd()?;
        let point = pointer()?;
        apply(
            hwnd,
            pin_bounds(screen_point(point), monitor_at(point)?.1, width, height)?,
        )?;
        // SAFETY: The window is a validated borrowed GPUI popup.
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
        Ok(())
    }

    fn pin_scale_limit(&self, width: u32, height: u32) -> Result<f64> {
        let point = center(bounds(self.hwnd()?)?);
        pin_scale_limit(monitor_at(point)?.1, width, height)
    }

    fn resize_pin(&self, anchor: &mut PinAnchor, width: u32, height: u32) -> Result<()> {
        let hwnd = self.hwnd()?;
        let rect = bounds(hwnd)?;
        let work = monitor_at(center(rect))?.1;
        apply(hwnd, anchor.resize(screen_rect(rect), work, width, height)?)
    }

    fn set_opacity(&self, alpha: u8) -> Result<()> {
        let hwnd = self.hwnd()?;
        // SAFETY: Only adjust this process's validated popup, preserving existing extended styles.
        unsafe {
            let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            if style & WS_EX_LAYERED.0 as isize == 0 {
                SetWindowLongPtrW(hwnd, GWL_EXSTYLE, style | WS_EX_LAYERED.0 as isize);
            }
            SetLayeredWindowAttributes(hwnd, COLORREF(0), alpha, LWA_ALPHA)
                .map_err(crate::native)?;
        }
        Ok(())
    }

    /// Place an input-transparent progress indicator near the bottom of the active work area.
    fn show_hud(&self, width: u32, height: u32, dark: bool) -> Result<()> {
        let (work, dpi) = work_dpi(pointer()?)?;
        self.show_nonactivating(hud_bounds(work, dpi, width, height)?, dark, true)
    }

    fn show_preview(&self, owner: Self, dark: bool) -> Result<()> {
        let rect = bounds(owner.hwnd()?)?;
        let (work, dpi) = work_dpi(center(rect))?;
        let frame = clip_platform::geometry::preview_bounds(screen_rect(rect), work, dpi)?;
        self.show_nonactivating(frame, dark, false)
    }

    fn show_capsule(&self, owner: Self, dark: bool) -> Result<()> {
        let rect = bounds(owner.hwnd()?)?;
        let (work, dpi) = work_dpi(center(rect))?;
        let frame = clip_platform::geometry::capsule_bounds(screen_rect(rect), work, dpi)?;
        self.show_nonactivating(frame, dark, false)
    }

    fn hide(&self) -> Result<()> {
        let hwnd = self.hwnd()?;
        // SAFETY: Hiding the borrowed native window preserves GPUI's ownership and renderer.
        unsafe {
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
        Ok(())
    }

    fn is_visible(&self) -> bool {
        self.hwnd().is_ok_and(|hwnd| {
            // SAFETY: The query takes a borrowed window identifier and does not retain it.
            unsafe { IsWindowVisible(hwnd).as_bool() }
        })
    }

    /// A single idle trim keeps the hidden renderer alive without pinning its resident pages.
    fn trim_if_hidden(&self) {
        if self.is_visible() {
            return;
        }
        let info = HEAP_OPTIMIZE_RESOURCES_INFORMATION {
            Version: HEAP_OPTIMIZE_RESOURCES_CURRENT_VERSION,
            Flags: 0,
        };
        // SAFETY: NULL selects this process's heaps. The versioned input remains valid
        // for this synchronous request to decommit unused heap pages.
        unsafe {
            let _ = HeapSetInformation(
                None,
                HeapOptimizeResources,
                Some(std::ptr::from_ref(&info).cast()),
                size_of_val(&info),
            );
        }
        if !self.is_visible() {
            // SAFETY: This affects only the current process. The pseudo-handle is borrowed.
            unsafe {
                let _ = K32EmptyWorkingSet(GetCurrentProcess());
            }
        }
    }

    fn is_foreground(&self) -> bool {
        self.hwnd().is_ok_and(|hwnd| {
            // SAFETY: Compare a borrowed foreground handle to this process's validated window.
            unsafe { GetForegroundWindow() == hwnd }
        })
    }
}

fn bounds(hwnd: HWND) -> Result<RECT> {
    let mut rect = RECT::default();
    // SAFETY: rect remains writable for the entire call.
    unsafe { GetWindowRect(hwnd, &mut rect).map_err(crate::native)? };
    Ok(rect)
}

fn pointer() -> Result<POINT> {
    let mut point = POINT::default();
    // SAFETY: The output is writable and only used after a successful call.
    unsafe { GetCursorPos(&mut point).map_err(crate::native)? };
    Ok(point)
}

fn center(rect: RECT) -> POINT {
    POINT {
        x: rect.left.midpoint(rect.right),
        y: rect.top.midpoint(rect.bottom),
    }
}

fn work_dpi(point: POINT) -> Result<(Rect, u32)> {
    let (monitor, work) = monitor_at(point)?;
    let (mut dx, mut dy) = (0, 0);
    // SAFETY: monitor was just queried and both DPI outputs are writable.
    unsafe {
        GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dx, &mut dy).map_err(crate::native)?
    };
    Ok((work, dx))
}

fn set_attribute(hwnd: HWND, attr: DWMWINDOWATTRIBUTE, value: i32) -> windows::core::Result<()> {
    // SAFETY: A validated GPUI window is borrowed for the call. Both the DWM corner
    // preference and BOOL are 32-bit values, copied synchronously by DWM.
    unsafe {
        DwmSetWindowAttribute(
            hwnd,
            attr,
            (&raw const value).cast(),
            size_of_val(&value) as u32,
        )
    }
}

fn frame_style(
    dark: bool,
    mut set: impl FnMut(DWMWINDOWATTRIBUTE, i32) -> windows::core::Result<()>,
) {
    // Both effects are optional. Older Windows 10 builds used attribute 19 for dark mode.
    let _ = set(DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND.0);
    if set(DWMWA_USE_IMMERSIVE_DARK_MODE, dark.into()).is_err_and(|e| e.code() == E_INVALIDARG) {
        let _ = set(DWMWINDOWATTRIBUTE(19), dark.into());
    }
}

fn position(hwnd: HWND, point: POINT, origin: Option<POINT>, size: (u32, u32)) -> Result<()> {
    let (work, dpi) = work_dpi(point)?;
    apply(hwnd, placement(work, dpi, origin.map(screen_point), size)?)
}

fn apply(hwnd: HWND, p: Placement) -> Result<()> {
    let apply = || {
        // SAFETY: These physical bounds apply to the validated popup without activation.
        unsafe {
            SetWindowPos(
                hwnd,
                Some(HWND_TOPMOST),
                p.x,
                p.y,
                p.width,
                p.height,
                SWP_NOACTIVATE,
            )
        }
    };
    apply().map_err(crate::native)?;
    // GPUI handles WM_DPICHANGED synchronously by applying Windows' suggested rect.
    let rect = bounds(hwnd)?;
    if (rect.left, rect.top, rect.right, rect.bottom) != (p.x, p.y, p.x + p.width, p.y + p.height) {
        apply().map_err(crate::native)?;
    }
    Ok(())
}

pub fn show_error(message: &str) {
    let message = HSTRING::from(message);
    // SAFETY: Both strings outlive the synchronous message box, which has no parent.
    unsafe {
        MessageBoxW(None, &message, w!("DittoRs"), MB_ICONERROR | MB_OK);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn win10_rejected_corners_do_not_block_dark_or_light_fallback() {
        for dark in [true, false] {
            let mut calls = Vec::new();
            frame_style(dark, |attr, value| {
                calls.push((attr.0, value));
                Err(E_INVALIDARG.into())
            });
            assert_eq!(
                calls,
                [(33, DWMWCP_ROUND.0), (20, dark.into()), (19, dark.into())]
            );
        }
    }

    #[test]
    fn accepted_dark_mode_never_writes_legacy_attribute() {
        for corners_supported in [false, true] {
            let mut calls = Vec::new();
            frame_style(true, |attr, _| {
                calls.push(attr.0);
                if attr == DWMWA_WINDOW_CORNER_PREFERENCE && !corners_supported {
                    return Err(E_INVALIDARG.into());
                }
                Ok(())
            });
            assert_eq!(calls, [33, 20]);
        }
    }

    #[test]
    fn password_input_detaches_and_restores_the_same_ime_context() -> Result<()> {
        use clip_platform::PopupWindow as _;
        use windows::Win32::UI::{
            Input::Ime::{ImmCreateContext, ImmDestroyContext},
            WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WS_POPUP},
        };
        // SAFETY: the hidden STATIC control and optional private context belong to
        // this test thread. Restore the original association before destroying either.
        let (original, during, restored) = unsafe {
            let hwnd = CreateWindowExW(
                Default::default(),
                w!("STATIC"),
                w!(""),
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                None,
                None,
            )
            .map_err(crate::native)?;
            let popup = Popup::new(hwnd.0 as isize)?;
            let custom = ImmCreateContext();
            let previous = ImmAssociateContext(hwnd, custom);
            let guard = popup.suspend_ime().unwrap();
            let detached = ImmAssociateContext(hwnd, HIMC::default());
            drop(guard);
            let after = ImmAssociateContext(hwnd, previous);
            if !custom.0.is_null() {
                let _ = ImmDestroyContext(custom);
            }
            DestroyWindow(hwnd).map_err(crate::native)?;
            (custom, detached, after)
        };
        assert!(during.0.is_null());
        assert_eq!(restored, original);
        Ok(())
    }

    #[test]
    fn null_popup_handle_is_rejected() {
        assert!(Popup::new(0).is_err());
    }
}
