use serde::Deserialize;
use windows::{
    Win32::{
        Foundation::{HWND, POINT, RECT},
        Graphics::Dwm::{DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute},
        System::{ProcessStatus::K32EmptyWorkingSet, Threading::GetCurrentProcess},
        UI::{
            HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI},
            WindowsAndMessaging::{
                GetCursorPos, GetForegroundWindow, GetWindowRect, HWND_TOPMOST, IsWindowVisible,
                MB_ICONERROR, MB_OK, MessageBoxW, SW_HIDE, SW_SHOW, SWP_NOACTIVATE,
                SetForegroundWindow, SetWindowPos, ShowWindow, USER_DEFAULT_SCREEN_DPI,
            },
        },
    },
    core::{HSTRING, w},
};

use crate::{
    Error, Placement, Result, Target,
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
        let (thread, pid) = identity(HWND(handle as _)).ok_or(Error::Invalid("invalid popup"))?;
        if pid != std::process::id() {
            return Err(Error::Invalid("popup belongs to another process"));
        }
        Ok(Self { handle, thread })
    }

    fn hwnd(&self) -> Result<HWND> {
        let hwnd = HWND(self.handle as _);
        if identity(hwnd) != Some((self.thread, std::process::id())) {
            return Err(Error::Invalid("popup has been closed"));
        }
        Ok(hwnd)
    }

    /// Size the hidden swap chain without activation. Call outside GPUI updates, as
    /// native size and visibility changes synchronously re-enter GPUI's callbacks.
    pub fn prepare(&self) -> Result<()> {
        let hwnd = self.hwnd()?;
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
        position(hwnd, POINT::default(), None)
    }

    pub fn show(&self, target: &Target, anchor: Anchor) -> Result<()> {
        let hwnd = self.hwnd()?;
        let (point, origin) = match anchor {
            Anchor::Caret => (target.anchor, Some(target.anchor)),
            Anchor::Mouse => {
                let mut mouse = POINT::default();
                // SAFETY: The output is writable and only used after a successful call.
                unsafe { GetCursorPos(&mut mouse)? };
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
        position(hwnd, point, origin)?;
        // SAFETY: The popup is still owned by GPUI. ShowWindow reports prior visibility.
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);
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

fn placement(work: RECT, dpi: u32, origin: Option<POINT>) -> Result<Placement> {
    let scale = |pixels: u32| {
        ((pixels * dpi + USER_DEFAULT_SCREEN_DPI / 2) / USER_DEFAULT_SCREEN_DPI) as i32
    };
    let (width, height) = (scale(620), scale(468));
    let origin = origin.unwrap_or_else(|| POINT {
        x: work.left.midpoint(work.right) - width / 2,
        y: work.top.midpoint(work.bottom) - height / 2,
    });
    clamp(origin, work, width, height)
}

fn position(hwnd: HWND, point: POINT, origin: Option<POINT>) -> Result<()> {
    let (monitor, work) = monitor_at(point)?;
    let (mut dx, mut dy) = (0, 0);
    // SAFETY: monitor was just queried and both DPI outputs are writable.
    unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dx, &mut dy)? };
    let p = placement(work, dx, origin)?;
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
        MessageBoxW(None, &message, w!("DittoRS"), MB_ICONERROR | MB_OK);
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
        for (dpi, width, height) in [(96, 620, 468), (120, 775, 585), (144, 930, 702)] {
            assert_eq!(
                placement(work, dpi, Some(point))?,
                Placement {
                    x: point.x,
                    y: point.y,
                    width,
                    height
                }
            );
        }
        assert_eq!(
            placement(work, 144, None)?,
            Placement {
                x: -1425,
                y: 210,
                width: 930,
                height: 702
            }
        );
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
            placement(work, 144, Some(last))?,
            Placement {
                x: 48,
                y: -702,
                width: 920,
                height: 702
            }
        );
        assert_eq!(
            placement(work, 192, None)?,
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
