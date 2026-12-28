use std::{
    ffi::{OsStr, c_void},
    os::unix::ffi::OsStrExt,
    path::PathBuf,
};

use clip_platform::{
    Anchor, Error, NativeResize, Placement, PopupWindow, ResizeFrame, Result,
    geometry::{self, PinAnchor, Point, Rect},
};
use raw_window_handle::RawWindowHandle;

use crate::desktop::Target;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Frame {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

impl Frame {
    fn rect(self, scale: f64) -> Rect {
        let px = |point: f64| (point * scale).round() as i32;
        Rect {
            left: px(self.x),
            top: px(self.y),
            right: px(self.x + self.width),
            bottom: px(self.y + self.height),
        }
    }

    fn from_drag(resize: NativeResize) -> Self {
        Self::from_pixels(resize.outer, f64::from(resize.dpi) / 96.)
    }

    fn from_pixels(p: Placement, scale: f64) -> Self {
        Self {
            x: f64::from(p.x) / scale,
            y: f64::from(p.y) / scale,
            width: f64::from(p.width) / scale,
            height: f64::from(p.height) / scale,
        }
    }
}

#[repr(C)]
#[derive(Default)]
struct Geometry {
    frame: Frame,
    work: Frame,
    mouse_x: f64,
    mouse_y: f64,
    scale: f64,
}

impl Geometry {
    fn mouse(&self) -> Point {
        Point {
            x: self.mouse_x.round() as i32,
            y: self.mouse_y.round() as i32,
        }
    }
    fn origin(&self) -> Point {
        let r = self.frame.rect(1.);
        Point {
            x: r.left,
            y: r.top,
        }
    }
}

#[repr(C)]
enum Action {
    Resize,
    Present,
    Pin,
    Hud,
    Hide,
    Visible,
    Focused,
    Opacity,
    Theme,
}

unsafe extern "C" {
    fn dt_window(address: *const c_void) -> usize;
    fn dt_geometry(token: usize, pointer: bool, out: *mut Geometry) -> bool;
    fn dt_window_action(token: usize, action: Action, bounds: Frame, value: u8) -> bool;
    fn dt_save_image(token: usize, path: *mut u8, capacity: usize) -> i32;
}

pub(super) fn placement(width: i32, height: i32) -> Result<Placement> {
    let g = Popup(0).geometry(true)?;
    geometry::clamp(g.mouse(), g.work.rect(1.), width, height)
}

#[derive(Clone, Copy)]
pub struct Popup(usize);

impl Popup {
    fn geometry(self, pointer: bool) -> Result<Geometry> {
        let mut value = Geometry::default();
        // SAFETY: Cocoa resolves the token on the main queue and synchronously fills this buffer.
        if unsafe { dt_geometry(self.0, pointer, &mut value) } {
            Ok(value)
        } else {
            Err(Error::Unsupported)
        }
    }
    fn action(self, action: Action, bounds: Frame, value: u8) -> bool {
        // SAFETY: Only values cross the boundary. The main queue checks the weak window reference.
        unsafe { dt_window_action(self.0, action, bounds, value) }
    }
    fn apply(self, action: Action, bounds: Frame, value: u8) -> Result<()> {
        if self.action(action, bounds, value) {
            Ok(())
        } else {
            Err(Error::Stopped)
        }
    }
    fn position(self, action: Action, bounds: Placement) -> Result<()> {
        self.apply(action, Frame::from_pixels(bounds, 1.), 0)
    }
}

impl PopupWindow for Popup {
    type Target = Target;
    fn from_handle(handle: RawWindowHandle) -> Result<Self> {
        let RawWindowHandle::AppKit(view) = handle else {
            return Err(Error::Unsupported);
        };
        // SAFETY: The bridge compares the address with live AppKit views without dereferencing it.
        let token = unsafe { dt_window(view.ns_view.as_ptr()) };
        if token == 0 {
            Err(Error::Unsupported)
        } else {
            Ok(Self(token))
        }
    }
    fn set_frame_theme(&self, dark: bool) {
        self.action(Action::Theme, Frame::default(), u8::from(dark));
    }
    fn prepare(&self, size: (u32, u32)) -> Result<()> {
        self.hide()?;
        self.resize(size)
    }
    fn show(&self, _target: &Target, anchor: Anchor, size: (u32, u32)) -> Result<()> {
        let g = self.geometry(anchor != Anchor::Last)?;
        let origin = match anchor {
            Anchor::Caret | Anchor::Mouse => Some(g.mouse()),
            Anchor::Center => None,
            Anchor::Last => Some(g.origin()),
        };
        self.position(
            Action::Present,
            geometry::placement(g.work.rect(1.), 96, origin, size)?,
        )
    }
    fn hide(&self) -> Result<()> {
        self.apply(Action::Hide, Frame::default(), 0)
    }
    fn is_visible(&self) -> bool {
        self.action(Action::Visible, Frame::default(), 0)
    }
    fn is_foreground(&self) -> bool {
        self.action(Action::Focused, Frame::default(), 0)
    }
    fn resize_frame(&self, preview: bool, preferred: Option<(u32, u32)>) -> Result<ResizeFrame> {
        let g = self.geometry(false)?;
        Ok(ResizeFrame::new(
            g.frame.rect(g.scale),
            g.work.rect(g.scale),
            (96. * g.scale).round() as u32,
            preview,
            preferred,
        ))
    }
    fn apply_drag(&self, resize: NativeResize) -> Result<()> {
        self.apply(Action::Resize, Frame::from_drag(resize), 0)
    }
    fn resize(&self, size: (u32, u32)) -> Result<()> {
        let g = self.geometry(false)?;
        self.position(
            Action::Resize,
            geometry::placement(g.work.rect(1.), 96, Some(g.origin()), size)?,
        )
    }
    fn show_pin(&self, width: u32, height: u32) -> Result<()> {
        let g = self.geometry(true)?;
        let scale = g.scale.max(1.);
        let mouse = Point {
            x: (g.mouse_x * scale).round() as i32,
            y: (g.mouse_y * scale).round() as i32,
        };
        let bounds = geometry::pin_bounds(mouse, g.work.rect(scale), width, height)?;
        self.apply(Action::Pin, Frame::from_pixels(bounds, scale), 0)
    }
    fn pin_scale_limit(&self, width: u32, height: u32) -> Result<f64> {
        let g = self.geometry(false)?;
        let scale = g.scale.max(1.);
        geometry::pin_scale_limit(g.work.rect(scale), width, height)
    }
    fn resize_pin(&self, anchor: &mut PinAnchor, width: u32, height: u32) -> Result<()> {
        let g = self.geometry(false)?;
        let scale = g.scale.max(1.);
        let bounds = anchor.resize(g.frame.rect(scale), g.work.rect(scale), width, height)?;
        self.apply(Action::Resize, Frame::from_pixels(bounds, scale), 0)
    }
    fn set_opacity(&self, alpha: u8) -> Result<()> {
        self.apply(Action::Opacity, Frame::default(), alpha)
    }
    fn show_hud(&self, width: u32, height: u32, dark: bool) -> Result<()> {
        let work = self.geometry(true)?.work.rect(1.);
        self.set_frame_theme(dark);
        self.position(Action::Hud, geometry::hud_bounds(work, 96, width, height)?)
    }
    fn show_preview(&self, owner: Self, dark: bool) -> Result<()> {
        let g = owner.geometry(false)?;
        self.set_frame_theme(dark);
        self.position(
            Action::Pin,
            geometry::preview_bounds(g.frame.rect(1.), g.work.rect(1.), 96)?,
        )
    }
    fn show_capsule(&self, owner: Self, dark: bool) -> Result<()> {
        let g = owner.geometry(false)?;
        self.set_frame_theme(dark);
        self.position(
            Action::Pin,
            geometry::capsule_bounds(g.frame.rect(1.), g.work.rect(1.), 96)?,
        )
    }
    fn save_image_path(&self) -> Result<Option<PathBuf>> {
        let mut path = [0; 4096];
        // SAFETY: The main queue fills at most path.len() bytes before returning to the dialog worker.
        match unsafe { dt_save_image(self.0, path.as_mut_ptr(), path.len()) } {
            0 => Ok(None),
            1 => path
                .split(|b| *b == 0)
                .next()
                .filter(|p| !p.is_empty())
                .map(|p| Some(PathBuf::from(OsStr::from_bytes(p))))
                .ok_or(Error::Unsupported),
            _ => Err(Error::Unsupported),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retina_drag_preserves_origin_and_excludes_menu_bar_and_dock() {
        let work = Frame {
            x: -1200.,
            y: -840.,
            width: 1200.,
            height: 800.,
        };
        let original = Frame {
            x: -900.,
            y: -780.,
            width: 660.,
            height: 540.,
        };
        let drag = ResizeFrame::new(original.rect(2.), work.rect(2.), 192, false, None);
        let next = Frame::from_drag(drag.drag(geometry::Edge::BottomRight, 20, 16, false));
        assert_eq!((next.x, next.y), (original.x, original.y));
        assert_eq!((next.width, next.height), (670., 548.));
        let opposite = Frame::from_drag(drag.drag(geometry::Edge::TopLeft, -20, -16, true));
        assert_eq!((opposite.x, opposite.y), (-910., -788.));
        assert_eq!((opposite.width, opposite.height), (670., 548.));
        let edge = Frame::from_drag(drag.drag(geometry::Edge::BottomRight, 2000, 2000, false));
        assert_eq!((edge.x + edge.width, edge.y + edge.height), (0., -40.));
    }
}
