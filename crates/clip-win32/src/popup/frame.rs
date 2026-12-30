use clip_platform::{
    Result,
    geometry::{Edge, Point, Rect},
};
use windows::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, WPARAM},
    Graphics::Dwm::{DWMWA_BORDER_COLOR, DWMWA_COLOR_DEFAULT},
    UI::{
        HiDpi::GetDpiForWindow,
        Input::KeyboardAndMouse::SetCapture,
        Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
        WindowsAndMessaging::*,
    },
};

use super::{bounds, screen_rect, set_attribute};

pub(super) fn install(hwnd: HWND, resizable: bool) -> Result<()> {
    // SAFETY: Installation runs on GPUI's HWND thread before showing the popup.
    // The subclass stores no application pointer and detaches on WM_NCDESTROY.
    unsafe {
        SetWindowSubclass(hwnd, Some(frame_proc), 1, usize::from(resizable))
            .ok()
            .map_err(crate::native)?;
        SetWindowPos(
            hwnd,
            None,
            0,
            0,
            0,
            0,
            SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        )
        .map_err(crate::native)?;
    }
    // GPUI disables the PopUp outline. Let DWM paint the single system hairline
    // around the full-bleed client surface on Windows 11.
    let _ = set_attribute(hwnd, DWMWA_BORDER_COLOR, DWMWA_COLOR_DEFAULT as i32);
    Ok(())
}

fn hit(rect: Rect, packed: LPARAM, dpi: u32) -> Option<u32> {
    let point = Point {
        x: i32::from(packed.0 as i16),
        y: i32::from((packed.0 >> 16) as i16),
    };
    Some(match Edge::hit(rect, point, dpi)? {
        Edge::Left => HTLEFT,
        Edge::Right => HTRIGHT,
        Edge::Top => HTTOP,
        Edge::Bottom => HTBOTTOM,
        Edge::TopLeft => HTTOPLEFT,
        Edge::TopRight => HTTOPRIGHT,
        Edge::BottomLeft => HTBOTTOMLEFT,
        Edge::BottomRight => HTBOTTOMRIGHT,
    })
}

unsafe extern "system" fn frame_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    id: usize,
    resizable: usize,
) -> LRESULT {
    match msg {
        WM_NCCALCSIZE => return LRESULT(0),
        // GPUI repaints the entire swap chain. Its Win32 class background is black.
        WM_ERASEBKGND => return LRESULT(1),
        // GPUI normally activates popups on mouse-down. An inspector must
        // receive the press without deactivating its source history window.
        WM_MOUSEACTIVATE if resizable == 0 => return LRESULT(MA_NOACTIVATE as isize),
        WM_NCHITTEST if resizable == 0 => return LRESULT(HTCLIENT as isize),
        WM_NCHITTEST => {
            // SAFETY: The subclass receives a live HWND. Coordinates are physical signed screen pixels.
            let dpi = unsafe { GetDpiForWindow(hwnd) };
            if let Ok(rect) = bounds(hwnd)
                && let Some(code) = hit(screen_rect(rect), lp, dpi)
            {
                return LRESULT(code as isize);
            }
        }
        WM_NCLBUTTONDOWN | WM_NCLBUTTONDBLCLK
            if (HTLEFT..=HTBOTTOMRIGHT).contains(&(wp.0 as u32)) =>
        {
            // GPUI translates non-client presses but captures only client presses.
            // SAFETY: The HWND belongs to the input thread. GPUI releases on WM_LBUTTONUP.
            unsafe {
                SetCapture(hwnd);
            }
        }
        WM_QUERYENDSESSION => return LRESULT(1),
        WM_ENDSESSION if wp.0 != 0 => {
            // SAFETY: Send a normal close through GPUI after the broadcast returns.
            unsafe {
                let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
            return LRESULT(0);
        }
        WM_NCDESTROY => {
            // SAFETY: The callback and ID are the pair registered on this HWND.
            unsafe {
                let _ = RemoveWindowSubclass(hwnd, Some(frame_proc), id);
            }
        }
        _ => {}
    }
    // SAFETY: Forward unchanged parameters while the subclass chain is live.
    unsafe { DefSubclassProc(hwnd, msg, wp, lp) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inspector_press_is_delivered_without_activating_the_preview() {
        // SAFETY: This message returns a constant before consulting the HWND.
        let reply = unsafe {
            frame_proc(
                HWND::default(),
                WM_MOUSEACTIVATE,
                WPARAM(0),
                LPARAM(0),
                1,
                0,
            )
        };
        assert_eq!(reply, LRESULT(MA_NOACTIVATE as isize));
    }

    #[test]
    fn signed_screen_coordinates_map_to_all_native_resize_cursors() {
        let rect = Rect {
            left: -1080,
            top: -810,
            right: -20,
            bottom: -10,
        };
        let pack = |x: i16, y: i16| LPARAM((x as u16 as isize) | (isize::from(y) << 16));
        for (x, y, code) in [
            (-1080, -810, HTTOPLEFT),
            (-500, -810, HTTOP),
            (-21, -810, HTTOPRIGHT),
            (-1080, -300, HTLEFT),
            (-21, -300, HTRIGHT),
            (-1080, -11, HTBOTTOMLEFT),
            (-500, -11, HTBOTTOM),
            (-21, -11, HTBOTTOMRIGHT),
        ] {
            assert_eq!(hit(rect, pack(x, y), 144), Some(code));
        }
        assert_eq!(hit(rect, pack(-29, -300), 144), Some(HTRIGHT));
        assert_eq!(hit(rect, pack(-30, -300), 144), None);
    }
}
