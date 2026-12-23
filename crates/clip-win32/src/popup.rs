use serde::Deserialize;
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
            Threading::GetCurrentProcess,
        },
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
    Config, Error, Placement, Result, Target, i18n,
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

/// Geometry sampled once on mouse-down. Native positioning stays in device pixels.
pub struct ResizeFrame {
    rect: RECT,
    work: RECT,
    dpi: u32,
    preview: bool,
    preferred: Option<(u32, u32)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NativeResize {
    outer: Placement,
    pub logical: (u32, u32),
}

impl ResizeFrame {
    fn new(rect: RECT, work: RECT, dpi: u32, preview: bool, preferred: Option<(u32, u32)>) -> Self {
        Self {
            rect,
            work,
            dpi,
            preview,
            preferred,
        }
    }

    pub fn drag(&self, dx: i32, dy: i32) -> NativeResize {
        let r = self.rect;
        let dpi = self.dpi;
        let axis =
            |initial: i32, delta: i32, room: i32, min, max, extra, preferred: Option<u32>| {
                let low = scaled(min + extra, dpi);
                let high = room.min(scaled(max + extra, dpi));
                let changed = delta != 0 && high >= low;
                let physical = if changed {
                    initial.saturating_add(delta).clamp(low, high)
                } else {
                    initial
                };
                let logical = (i64::from(physical) * i64::from(USER_DEFAULT_SCREEN_DPI)
                    + i64::from(dpi / 2))
                    / i64::from(dpi);
                let logical = (logical as u32).saturating_sub(extra).clamp(min, max);
                (
                    physical,
                    if changed {
                        logical
                    } else {
                        preferred.unwrap_or(logical)
                    },
                )
            };
        let (width, w) = axis(
            r.right - r.left,
            dx,
            self.work.right - r.left,
            Config::MIN_SIZE.0,
            Config::MAX_SIZE.0,
            if self.preview {
                Popup::PREVIEW_WIDTH
            } else {
                0
            },
            self.preferred.map(|s| s.0),
        );
        let (height, h) = axis(
            r.bottom - r.top,
            dy,
            self.work.bottom - r.top,
            Config::MIN_SIZE.1,
            Config::MAX_SIZE.1,
            0,
            self.preferred.map(|s| s.1),
        );
        NativeResize {
            outer: Placement {
                x: r.left,
                y: r.top,
                width,
                height,
            },
            logical: (w, h),
        }
    }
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

    pub(crate) fn hwnd(&self) -> Result<HWND> {
        let hwnd = HWND(self.handle as _);
        if identity(hwnd) != Some((self.thread, std::process::id())) {
            return Err(Error::Invalid(i18n::popup_closed()));
        }
        Ok(hwnd)
    }

    pub const PREVIEW_WIDTH: u32 = 360;

    pub fn logical_size((width, height): (u32, u32), preview: bool) -> (u32, u32) {
        (
            width.saturating_add(if preview { Self::PREVIEW_WIDTH } else { 0 }),
            height,
        )
    }

    /// Exercise the real DPI handler on a hidden test popup without changing desktop settings.
    #[cfg(feature = "test-support")]
    pub fn simulate_dpi(&self, dpi: u16, preview: bool) -> Result<(i32, i32)> {
        use windows::Win32::{
            Foundation::{LPARAM, WPARAM},
            UI::WindowsAndMessaging::{GetClientRect, SendMessageW, WM_DPICHANGED},
        };
        let hwnd = self.hwnd()?;
        let (width, height) = Self::logical_size(Config::DEFAULT_SIZE, preview);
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

    pub fn set_frame_theme(&self, dark: bool) {
        if let Ok(hwnd) = self.hwnd() {
            frame_style(dark, |attr, value| set_attribute(hwnd, attr, value));
        }
    }

    /// Size the hidden swap chain without activation. Call outside GPUI updates, as
    /// native size and visibility changes synchronously re-enter GPUI's callbacks.
    pub fn prepare(&self, size: (u32, u32)) -> Result<()> {
        let hwnd = self.hwnd()?;
        position(hwnd, POINT::default(), None, size)
    }

    pub fn show(&self, target: &Target, anchor: Anchor, size: (u32, u32)) -> Result<()> {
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
        position(hwnd, point, origin, size)?;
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

    /// Keep the top-left corner fixed while the user drags the bottom-right grip.
    pub fn resize_frame(
        &self,
        preview: bool,
        preferred: Option<(u32, u32)>,
    ) -> Result<ResizeFrame> {
        let rect = bounds(self.hwnd()?)?;
        let (work, dpi) = work_dpi(center(rect))?;
        Ok(ResizeFrame::new(rect, work, dpi, preview, preferred))
    }

    pub fn apply_drag(&self, resize: NativeResize) -> Result<()> {
        apply(self.hwnd()?, resize.outer)
    }

    pub fn resize(&self, size: (u32, u32)) -> Result<()> {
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

    pub fn pin_scale_limit(&self, width: u32, height: u32) -> Result<f64> {
        let point = center(bounds(self.hwnd()?)?);
        pin_scale_limit(monitor_at(point)?.1, width, height)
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
    pub fn show_hud(&self, width: u32, height: u32, dark: bool) -> Result<()> {
        let hwnd = self.hwnd()?;
        let (work, dpi) = work_dpi(pointer()?)?;
        let (width, height) = (scaled(width, dpi), scaled(height, dpi));
        let point = POINT {
            x: work.right - width - scaled(20, dpi),
            y: work.bottom - height - scaled(20, dpi),
        };
        frame_style(dark, |attr, value| set_attribute(hwnd, attr, value));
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

fn pin_scale_limit(work: RECT, width: u32, height: u32) -> Result<f64> {
    if width == 0 || height == 0 {
        return Err(Error::Invalid(i18n::pin_size()));
    }
    Ok(((work.right - work.left) as f64 / width as f64)
        .min((work.bottom - work.top) as f64 / height as f64))
}

fn pin_bounds(point: POINT, work: RECT, width: u32, height: u32) -> Result<Placement> {
    let fit = pin_scale_limit(work, width, height)?.min(1.);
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

fn placement(
    work: RECT,
    dpi: u32,
    origin: Option<POINT>,
    (width, height): (u32, u32),
) -> Result<Placement> {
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
    apply(hwnd, placement(work, dpi, origin, size)?)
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
    fn repeated_small_drags_grow_the_outer_frame_at_100_and_150_percent() {
        for dpi in [96, 144] {
            for preview in [false, true] {
                let (w, h) = Popup::logical_size(Config::DEFAULT_SIZE, preview);
                let mut rect = RECT {
                    left: -3000,
                    top: 24,
                    right: -3000 + scaled(w, dpi),
                    bottom: 24 + scaled(h, dpi),
                };
                let work = RECT {
                    left: -3200,
                    top: 0,
                    right: 0,
                    bottom: 2000,
                };
                for i in 1..=5 {
                    let frame = ResizeFrame::new(rect, work, dpi, preview, None);
                    let next = frame.drag(10, 8);
                    assert_eq!(next.outer.width, rect.right - rect.left + 10);
                    assert_eq!(next.outer.height, rect.bottom - rect.top + 8);
                    let logical = |n: u32| (n * 96 + dpi / 2) / dpi;
                    assert_eq!(next.logical, (660 + logical(i * 10), 540 + logical(i * 8)));
                    rect.right += 10;
                    rect.bottom += 8;
                }
            }
        }
    }

    #[test]
    fn drag_changes_only_moved_axes_and_never_persists_a_clamped_axis() {
        let rect = RECT {
            left: 0,
            top: 0,
            right: 820,
            bottom: 460,
        };
        let work = RECT {
            right: 10000,
            bottom: 10000,
            ..rect
        };
        let drag = ResizeFrame::new(rect, work, 96, true, Some((660, 540)));
        assert_eq!(drag.drag(0, 0).logical, (660, 540));
        assert_eq!(drag.drag(0, 35).logical, (660, 495));
        assert_eq!(drag.drag(118, 0).logical, (578, 540));
        assert_eq!(drag.drag(-833, -451).logical, Config::MIN_SIZE);
        assert_eq!(drag.drag(9000, 9000).logical, Config::MAX_SIZE);
        let work = RECT {
            right: 820,
            bottom: 600,
            ..rect
        };
        let constrained = ResizeFrame::new(rect, work, 96, true, Some((660, 540)));
        assert_eq!(constrained.drag(250, 230).logical, (660, 600));
    }

    #[test]
    fn remembered_size_is_logical_and_preview_is_added_once() -> Result<()> {
        let mut config = Config::parse("width=730\nheight=500")?;
        assert_eq!(config.popup_size(), (730, 500));
        let size = Popup::logical_size(config.popup_size(), true);
        assert_eq!(size, (1090, 500));
        let work = RECT {
            left: -1920,
            top: 0,
            right: 0,
            bottom: 1040,
        };
        assert_eq!(placement(work, 144, None, size)?.width, 1635);
        config.remember_size = false;
        assert_eq!(config.popup_size(), Config::DEFAULT_SIZE);
        assert_eq!((config.width, config.height), (730, 500));
        Ok(())
    }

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
                placement(work, dpi, Some(point), Config::DEFAULT_SIZE)?,
                Placement {
                    x: point.x,
                    y: point.y,
                    width,
                    height
                }
            );
        }
        assert_eq!(
            placement(work, 144, None, Config::DEFAULT_SIZE)?,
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
        assert_eq!(
            placement(
                work,
                144,
                None,
                Popup::logical_size(Config::DEFAULT_SIZE, true)
            )?
            .width,
            1530
        );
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
            placement(work, 144, Some(last), Config::DEFAULT_SIZE)?,
            Placement {
                x: 48,
                y: -800,
                width: 920,
                height: 800
            }
        );
        assert_eq!(
            placement(work, 192, None, Config::DEFAULT_SIZE)?,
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
