use std::path::PathBuf;

use clip_platform::{
    Anchor, Error, NativeResize, Placement, PopupWindow, ResizeFrame, Result,
    geometry::{self, PinAnchor, Point, Rect},
};
use raw_window_handle::RawWindowHandle;
use x11rb::{
    CURRENT_TIME, NONE,
    protocol::{randr::ConnectionExt as _, xproto::*},
    wrapper::ConnectionExt as _,
};

use super::{Display, Target, XResult, display};
use crate::{native, surface};

impl Display {
    pub(super) fn work(&self, point: Point) -> XResult<Rect> {
        let root = self.conn.get_geometry(self.root)?.reply()?;
        let mut work = Rect {
            left: 0,
            top: 0,
            right: root.width.into(),
            bottom: root.height.into(),
        };
        if let Ok(request) = self.conn.randr_get_monitors(self.root, true)
            && let Ok(monitors) = request.reply()
            && let Some(rect) = monitors
                .monitors
                .into_iter()
                .map(|m| Rect {
                    left: m.x.into(),
                    top: m.y.into(),
                    right: i32::from(m.x) + i32::from(m.width),
                    bottom: i32::from(m.y) + i32::from(m.height),
                })
                .find(|r| {
                    (r.left..r.right).contains(&point.x) && (r.top..r.bottom).contains(&point.y)
                })
        {
            work = rect;
        }
        let desktop = self
            .property(
                self.root,
                self.atoms._NET_CURRENT_DESKTOP,
                AtomEnum::CARDINAL,
            )?
            .unwrap_or(0);
        let data = self
            .conn
            .get_property(
                false,
                self.root,
                self.atoms._NET_WORKAREA,
                AtomEnum::CARDINAL,
                desktop.saturating_mul(4),
                4,
            )?
            .reply()?;
        if let Some(mut values) = data.value32()
            && let (Some(x), Some(y), Some(w), Some(h)) =
                (values.next(), values.next(), values.next(), values.next())
        {
            let clipped = Rect {
                left: work.left.max(x as i32),
                top: work.top.max(y as i32),
                right: work.right.min((x as i32).saturating_add_unsigned(w)),
                bottom: work.bottom.min((y as i32).saturating_add_unsigned(h)),
            };
            if clipped.right > clipped.left && clipped.bottom > clipped.top {
                return Ok(clipped);
            }
        }
        Ok(work)
    }

    fn bounds(&self, window: Window) -> XResult<Rect> {
        let geo = self.conn.get_geometry(window)?.reply()?;
        let pos = self
            .conn
            .translate_coordinates(window, self.root, 0, 0)?
            .reply()?;
        Ok(Rect {
            left: pos.dst_x.into(),
            top: pos.dst_y.into(),
            right: i32::from(pos.dst_x) + i32::from(geo.width),
            bottom: i32::from(pos.dst_y) + i32::from(geo.height),
        })
    }
}

#[derive(Clone, Copy)]
pub struct Popup {
    window: Window,
    dpi: u32,
}

impl Popup {
    pub fn with_scale(mut self, scale: f32) -> Self {
        self.dpi = (scale * 96.).round() as u32;
        self
    }

    fn x11(&self) -> Result<&'static Display> {
        if self.window == NONE {
            return Err(Error::Unsupported);
        }
        display()
    }

    fn frame(&self) -> Result<(Rect, Rect)> {
        let d = self.x11()?;
        let bounds = d.bounds(self.window).map_err(native)?;
        Ok((bounds, d.work(bounds.center()).map_err(native)?))
    }

    // Override-redirect pins are not managed by the WM. Use root coordinates
    // so queued motion events never accumulate offsets from a moving window.
    pub fn drag_pin(&self, offset: Point) -> Result<()> {
        let d = self.x11()?;
        let pointer = d.pointer().map_err(native)?;
        let position = ConfigureWindowAux::new()
            .x(pointer.x - offset.x)
            .y(pointer.y - offset.y);
        d.conn
            .configure_window(self.window, &position)
            .map_err(native)?
            .check()
            .map_err(native)
    }

    fn apply(&self, bounds: Placement, show: bool) -> Result<()> {
        let conn = &display()?.conn;
        let config = ConfigureWindowAux::new()
            .x(bounds.x)
            .y(bounds.y)
            .width(bounds.width as u32)
            .height(bounds.height as u32)
            .stack_mode(StackMode::ABOVE);
        conn.configure_window(self.window, &config)
            .map_err(native)?
            .check()
            .map_err(native)?;
        if show {
            conn.map_window(self.window)
                .map_err(native)?
                .check()
                .map_err(native)?;
        }
        Ok(())
    }
}

impl PopupWindow for Popup {
    type Target = Target;

    fn from_handle(handle: RawWindowHandle) -> Result<Self> {
        let window = match handle {
            RawWindowHandle::Xcb(w) => w.window.get(),
            RawWindowHandle::Xlib(w) => w.window as u32,
            RawWindowHandle::Wayland(_) => NONE,
            _ => return Err(Error::Unsupported),
        };
        Ok(Self { window, dpi: 96 })
    }
    fn set_frame_theme(&self, _dark: bool) {}
    fn prepare(&self, size: (u32, u32)) -> Result<()> {
        if self.window == NONE {
            return Ok(());
        }
        self.hide()?;
        self.resize(size)
    }
    fn show(&self, target: &Target, anchor: Anchor, size: (u32, u32)) -> Result<()> {
        if self.window == NONE {
            surface::show();
            return Ok(());
        }
        let d = display()?;
        let (point, origin) = match anchor {
            Anchor::Caret => (target.anchor, Some(target.anchor)),
            Anchor::Mouse => {
                let p = d.pointer().map_err(native)?;
                (p, Some(p))
            }
            Anchor::Center => (
                d.bounds(target.window)
                    .map(Rect::center)
                    .unwrap_or(target.anchor),
                None,
            ),
            Anchor::Last => {
                let r = d.bounds(self.window).map_err(native)?;
                (
                    r.center(),
                    Some(Point {
                        x: r.left,
                        y: r.top,
                    }),
                )
            }
        };
        let work = d.work(point).map_err(native)?;
        self.apply(geometry::placement(work, self.dpi, origin, size)?, true)?;
        // GPUI PopUps are override-redirect windows, so the WM cannot activate them.
        d.conn
            .set_input_focus(InputFocus::PARENT, self.window, CURRENT_TIME)
            .map_err(native)?
            .check()
            .map_err(native)
    }
    fn hide(&self) -> Result<()> {
        if self.window == NONE {
            surface::hide();
            return Ok(());
        }
        display()?
            .conn
            .unmap_window(self.window)
            .map_err(native)?
            .check()
            .map_err(native)
    }
    fn is_visible(&self) -> bool {
        if self.window == NONE {
            return surface::visible();
        }
        display().is_ok_and(|d| {
            d.conn
                .get_window_attributes(self.window)
                .is_ok_and(|c| c.reply().is_ok_and(|a| a.map_state == MapState::VIEWABLE))
        })
    }
    fn is_foreground(&self) -> bool {
        if self.window == NONE {
            return surface::focused();
        }
        display().is_ok_and(|d| d.focus().ok() == Some(self.window))
    }
    fn resize_frame(&self, preview: bool, preferred: Option<(u32, u32)>) -> Result<ResizeFrame> {
        let (r, work) = self.frame()?;
        Ok(ResizeFrame::new(r, work, self.dpi, preview, preferred))
    }
    fn apply_drag(&self, resize: NativeResize) -> Result<()> {
        if self.window == NONE {
            return Err(Error::Unsupported);
        }
        self.apply(resize.outer, false)
    }
    fn resize(&self, size: (u32, u32)) -> Result<()> {
        if self.window == NONE {
            return Ok(());
        }
        let (r, work) = self.frame()?;
        self.apply(
            geometry::placement(
                work,
                self.dpi,
                Some(Point {
                    x: r.left,
                    y: r.top,
                }),
                size,
            )?,
            false,
        )
    }
    fn show_pin(&self, width: u32, height: u32) -> Result<()> {
        let d = self.x11()?;
        let p = d.pointer().map_err(native)?;
        self.apply(
            geometry::pin_bounds(p, d.work(p).map_err(native)?, width, height)?,
            true,
        )
    }
    fn pin_scale_limit(&self, width: u32, height: u32) -> Result<f64> {
        geometry::pin_scale_limit(self.frame()?.1, width, height)
    }
    fn resize_pin(&self, anchor: &mut PinAnchor, width: u32, height: u32) -> Result<()> {
        let (r, work) = self.frame()?;
        self.apply(anchor.resize(r, work, width, height)?, false)
    }
    fn set_opacity(&self, alpha: u8) -> Result<()> {
        let d = self.x11()?;
        d.conn
            .change_property32(
                PropMode::REPLACE,
                self.window,
                d.atoms._NET_WM_WINDOW_OPACITY,
                AtomEnum::CARDINAL,
                &[u32::from_ne_bytes([alpha; 4])],
            )
            .map_err(native)?
            .check()
            .map_err(native)
    }
    fn show_hud(&self, width: u32, height: u32, _dark: bool) -> Result<()> {
        let d = self.x11()?;
        let work = d.work(d.pointer().map_err(native)?).map_err(native)?;
        self.apply(geometry::hud_bounds(work, self.dpi, width, height)?, true)
    }
    fn show_preview(&self, owner: Self, _dark: bool) -> Result<()> {
        let (rect, work) = owner.frame()?;
        self.apply(geometry::preview_bounds(rect, work, owner.dpi)?, true)
    }
    fn show_capsule(&self, owner: Self, _dark: bool) -> Result<()> {
        let (rect, work) = owner.frame()?;
        self.apply(geometry::capsule_bounds(rect, work, owner.dpi)?, true)
    }
    fn save_image_path(&self) -> Result<Option<PathBuf>> {
        crate::save_image_path()
    }
}
