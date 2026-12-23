use serde::Deserialize;
use windows::{
    Win32::{
        Foundation::{COLORREF, HWND, POINT, RECT},
        Graphics::Dwm::{DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute},
        System::{ProcessStatus::K32EmptyWorkingSet, Threading::GetCurrentProcess},
        UI::{
            HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI},
            Input::KeyboardAndMouse::{GetCapture, ReleaseCapture},
            WindowsAndMessaging::{
                GWL_EXSTYLE, GetCursorPos, GetForegroundWindow, GetWindowLongPtrW, GetWindowRect,
                HWND_TOPMOST, IsWindowVisible, LWA_ALPHA, MB_ICONERROR, MB_OK, MessageBoxW,
                SW_HIDE, SW_SHOW, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SetForegroundWindow,
                SetLayeredWindowAttributes, SetWindowLongPtrW, SetWindowPos, ShowWindow,
                USER_DEFAULT_SCREEN_DPI, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TRANSPARENT,
            },
        },
    },
    core::{HSTRING, w},
};

use crate::{
    Error, Placement, Result, Target, i18n,
    target::{clamp, identity, monitor_at},
};

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Anchor {
    #[default]
    Caret,
    Mouse,
    Center,
    Last,
}

/// A borrowed GPUI WindowKind::PopUp, which already has WS_EX_TOOLWINDOW and no title bar.
#[derive(Clone, Copy, Debug)]
pub struct Popup {
    handle: isize,
    thread: u32,
}

impl Popup {
    pub fn new(handle: isize) -> Result<Self> {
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

    pub fn logical_size(preview: bool) -> (u32, u32) {
        (if preview { 1020 } else { 660 }, 540)
    }

    /// Exercise the real DPI handler on a hidden test popup without changing desktop settings.
    #[cfg(feature = "test-support")]
    pub fn simulate_dpi(&self, dpi: u16, preview: bool) -> Result<(i32, i32)> {
        use windows::Win32::{
            Foundation::{LPARAM, WPARAM},
            UI::WindowsAndMessaging::{GetClientRect, SendMessageW, WM_DPICHANGED},
        };
        let hwnd = self.hwnd()?;
        let (width, height) = Self::logical_size(preview);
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
            GetClientRect(hwnd, &mut rect)?;
        }
        Ok((rect.right, rect.bottom))
    }

    /// Size the hidden swap chain without activation. Call outside GPUI updates, as
    /// native size and visibility changes synchronously re-enter GPUI's callbacks.
    pub fn prepare(&self, preview: bool) -> Result<()> {
        let hwnd = self.hwnd()?;
        round_corners(hwnd)?;
        position(hwnd, POINT::default(), None, preview)
    }

    pub fn show(&self, target: &Target, anchor: Anchor, preview: bool) -> Result<()> {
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
                    target.center(),
                    Some(POINT {
                        x: previous.left,
                        y: previous.top,
                    }),
                )
            }
        };
        position(hwnd, point, origin, preview)?;
        // SAFETY: The popup is still owned by GPUI. ShowWindow reports prior visibility.
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);
        }
        Ok(())
    }

    /// Hand the pointer from GPUI to the OLE drag loop before loading the payload.
    pub fn release_drag(&self) -> Result<()> {
        let hwnd = self.hwnd()?;
        // SAFETY: GetCapture only returns a window on this thread. Never release another drag.
        unsafe {
            if GetCapture() == hwnd {
                ReleaseCapture()?;
            }
        }
        Ok(())
    }

    pub fn resize_preview(&self, preview: bool) -> Result<()> {
        let hwnd = self.hwnd()?;
        let rect = bounds(hwnd)?;
        position(
            hwnd,
            center(rect),
            Some(POINT {
                x: rect.left,
                y: rect.top,
            }),
            preview,
        )
    }

    /// Fit physical image pixels on the monitor containing the pointer, without activation.
    pub fn show_pin(&self, width: u32, height: u32) -> Result<()> {
        let hwnd = self.hwnd()?;
        let point = pointer()?;
        apply(
            hwnd,
            pin_bounds(point, monitor_at(point)?.1, width, height)?,
        )?;
        // SAFETY: The window is a validated borrowed GPUI popup.
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
        Ok(())
    }

    pub fn resize_pin(&self, width: u32, height: u32) -> Result<()> {
        let hwnd = self.hwnd()?;
        let point = center(bounds(hwnd)?);
        apply(
            hwnd,
            pin_bounds(point, monitor_at(point)?.1, width, height)?,
        )
    }

    pub fn set_opacity(&self, alpha: u8) -> Result<()> {
        let hwnd = self.hwnd()?;
        // SAFETY: Only adjust this process's validated popup, preserving existing extended styles.
        unsafe {
            let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            if style & WS_EX_LAYERED.0 as isize == 0 {
                SetWindowLongPtrW(hwnd, GWL_EXSTYLE, style | WS_EX_LAYERED.0 as isize);
            }
            SetLayeredWindowAttributes(hwnd, COLORREF(0), alpha, LWA_ALPHA)?;
        }
        Ok(())
    }

    /// Place an input-transparent progress indicator near the bottom of the active work area.
    pub fn show_hud(&self, width: u32, height: u32) -> Result<()> {
        let hwnd = self.hwnd()?;
        let (work, dpi) = work_dpi(pointer()?)?;
        let (width, height) = (scaled(width, dpi), scaled(height, dpi));
        let point = POINT {
            x: work.right - width - scaled(20, dpi),
            y: work.bottom - height - scaled(20, dpi),
        };
        round_corners(hwnd)?;
        // SAFETY: Prevent activation even if the user clicks through the transient popup.
        unsafe {
            let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            SetWindowLongPtrW(
                hwnd,
                GWL_EXSTYLE,
                style | (WS_EX_NOACTIVATE | WS_EX_TRANSPARENT).0 as isize,
            );
        }
        apply(hwnd, clamp(point, work, width, height)?)?;
        // SAFETY: The caller retains the GPUI window. Showing the HUD never activates it.
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
        Ok(())
    }

    pub fn hide(&self) -> Result<()> {
        let hwnd = self.hwnd()?;
        // SAFETY: Hiding the borrowed native window preserves GPUI's ownership and renderer.
        unsafe {
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
        Ok(())
    }

    pub fn is_visible(&self) -> bool {
        self.hwnd().is_ok_and(|hwnd| {
            // SAFETY: The query takes a borrowed window identifier and does not retain it.
            unsafe { IsWindowVisible(hwnd).as_bool() }
        })
    }

    /// A single idle trim keeps the hidden renderer alive without pinning its resident pages.
    pub fn trim_if_hidden(&self) {
        if !self.is_visible() {
            // SAFETY: This affects only the current process. The pseudo-handle is borrowed.
            unsafe {
                let _ = K32EmptyWorkingSet(GetCurrentProcess());
            }
        }
    }

    pub fn is_foreground(&self) -> bool {
        self.hwnd().is_ok_and(|hwnd| {
            // SAFETY: Compare a borrowed foreground handle to this process's validated window.
            unsafe { GetForegroundWindow() == hwnd }
        })
    }
}

fn bounds(hwnd: HWND) -> Result<RECT> {
    let mut rect = RECT::default();
    // SAFETY: rect remains writable for the entire call.
    unsafe { GetWindowRect(hwnd, &mut rect)? };
    Ok(rect)
}

fn pointer() -> Result<POINT> {
    let mut point = POINT::default();
    // SAFETY: The output is writable and only used after a successful call.
    unsafe { GetCursorPos(&mut point)? };
    Ok(point)
}

fn center(rect: RECT) -> POINT {
    POINT {
        x: rect.left.midpoint(rect.right),
        y: rect.top.midpoint(rect.bottom),
    }
}

fn pin_bounds(point: POINT, work: RECT, width: u32, height: u32) -> Result<Placement> {
    if width == 0 || height == 0 {
        return Err(Error::Invalid(i18n::pin_size()));
    }
    let fit = ((work.right - work.left) as f64 / width as f64)
        .min((work.bottom - work.top) as f64 / height as f64)
        .min(1.);
    let width = ((width as f64 * fit).round() as i32).max(1);
    let height = ((height as f64 * fit).round() as i32).max(1);
    clamp(
        POINT {
            x: point.x - width / 2,
            y: point.y - height / 2,
        },
        work,
        width,
        height,
    )
}

fn scaled(pixels: u32, dpi: u32) -> i32 {
    let base = u64::from(USER_DEFAULT_SCREEN_DPI);
    ((u64::from(pixels) * u64::from(dpi) + base / 2) / base).min(i32::MAX as u64) as i32
}

fn placement(work: RECT, dpi: u32, origin: Option<POINT>, preview: bool) -> Result<Placement> {
    let (width, height) = Popup::logical_size(preview);
    let (width, height) = (scaled(width, dpi), scaled(height, dpi));
    let origin = origin.unwrap_or_else(|| POINT {
        x: work.left.midpoint(work.right) - width / 2,
        y: work.top.midpoint(work.bottom) - height / 2,
    });
    clamp(origin, work, width, height)
}

fn work_dpi(point: POINT) -> Result<(RECT, u32)> {
    let (monitor, work) = monitor_at(point)?;
    let (mut dx, mut dy) = (0, 0);
    // SAFETY: monitor was just queried and both DPI outputs are writable.
    unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dx, &mut dy)? };
    Ok((work, dx))
}

fn round_corners(hwnd: HWND) -> Result<()> {
    let round = DWMWCP_ROUND;
    // SAFETY: The verified GPUI window outlives this call. DWM copies the typed preference.
    unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&raw const round).cast(),
            size_of_val(&round) as u32,
        )?;
    }
    Ok(())
}

fn position(hwnd: HWND, point: POINT, origin: Option<POINT>, preview: bool) -> Result<()> {
    let (work, dpi) = work_dpi(point)?;
    apply(hwnd, placement(work, dpi, origin, preview)?)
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
    apply()?;
    // GPUI handles WM_DPICHANGED synchronously by applying Windows' suggested rect.
    let rect = bounds(hwnd)?;
    if (rect.left, rect.top, rect.right, rect.bottom) != (p.x, p.y, p.x + p.width, p.y + p.height) {
        apply()?;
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
    fn anchor_coordinates_are_physical_and_only_size_scales() -> Result<()> {
        let work = RECT {
            left: -1920,
            top: 42,
            right: 0,
            bottom: 1080,
        };
        let point = POINT { x: -1810, y: 47 };
        for (dpi, width, height) in [(96, 660, 540), (120, 825, 675), (144, 990, 810)] {
            assert_eq!(
                placement(work, dpi, Some(point), false)?,
                Placement {
                    x: point.x,
                    y: point.y,
                    width,
                    height
                }
            );
        }
        assert_eq!(
            placement(work, 144, None, false)?,
            Placement {
                x: -1455,
                y: 156,
                width: 990,
                height: 810
            }
        );
        Ok(())
    }

    #[test]
    fn expanded_preview_and_pin_keep_clear_of_the_taskbar() -> Result<()> {
        let work = RECT {
            left: -1920,
            top: 0,
            right: 0,
            bottom: 1040,
        };
        assert_eq!(placement(work, 144, None, true)?.width, 1530);
        let point = POINT { x: -5, y: 1030 };
        let pin = pin_bounds(point, work, 4000, 3000)?;
        assert_eq!((pin.width, pin.height), (1387, 1040));
        assert_eq!((pin.x, pin.y), (-1387, 0));
        assert!(pin_bounds(point, work, 0, 32).is_err());
        Ok(())
    }

    #[test]
    fn last_position_is_reclamped_when_the_display_changes() -> Result<()> {
        let work = RECT {
            left: 48,
            top: -800,
            right: 968,
            bottom: 0,
        };
        let last = POINT { x: -1780, y: 155 };
        assert_eq!(
            placement(work, 144, Some(last), false)?,
            Placement {
                x: 48,
                y: -800,
                width: 920,
                height: 800
            }
        );
        assert_eq!(
            placement(work, 192, None, false)?,
            Placement {
                x: 48,
                y: -800,
                width: 920,
                height: 800
            }
        );
        assert!(Popup::new(0).is_err());
        Ok(())
    }
}
