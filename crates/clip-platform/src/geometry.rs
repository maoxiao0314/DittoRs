//! Physical desktop coordinates. Window preferences use logical pixels at 96 DPI.
use serde::Deserialize;

use crate::{Config, Error, Result, i18n};

const BASE_DPI: u32 = 96;

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Anchor {
    #[default]
    Caret,
    Mouse,
    Center,
    Last,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Point {
    pub x: i32,
    pub y: i32,
}

/// Physical extents of a monitor work area or a window frame, excluding right and bottom.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Rect {
    pub fn center(self) -> Point {
        Point {
            x: self.left.midpoint(self.right),
            y: self.top.midpoint(self.bottom),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Placement {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

pub const PREVIEW_WIDTH: u32 = 360;

pub fn logical_size((width, height): (u32, u32), preview: bool) -> (u32, u32) {
    (
        width.saturating_add(if preview { PREVIEW_WIDTH } else { 0 }),
        height,
    )
}

pub fn clamp(point: Point, work: Rect, width: i32, height: i32) -> Result<Placement> {
    let width = width.min(work.right.saturating_sub(work.left));
    let height = height.min(work.bottom.saturating_sub(work.top));
    if width <= 0 || height <= 0 {
        return Err(Error::Invalid(i18n::work_area()));
    }
    Ok(Placement {
        x: point.x.clamp(work.left, work.right - width),
        y: point.y.clamp(work.top, work.bottom - height),
        width,
        height,
    })
}

pub fn pin_scale_limit(work: Rect, width: u32, height: u32) -> Result<f64> {
    if width == 0 || height == 0 {
        return Err(Error::Invalid(i18n::pin_size()));
    }
    if work.right <= work.left || work.bottom <= work.top {
        return Err(Error::Invalid(i18n::work_area()));
    }
    Ok((work.right.saturating_sub(work.left) as f64 / width as f64)
        .min((work.bottom.saturating_sub(work.top)) as f64 / height as f64))
}

pub fn pin_bounds(point: Point, work: Rect, width: u32, height: u32) -> Result<Placement> {
    let fit = pin_scale_limit(work, width, height)?.min(1.);
    let width = ((width as f64 * fit).round() as i32).max(1);
    let height = ((height as f64 * fit).round() as i32).max(1);
    clamp(
        Point {
            x: point.x.saturating_sub(width / 2),
            y: point.y.saturating_sub(height / 2),
        },
        work,
        width,
        height,
    )
}

pub fn scaled(pixels: u32, dpi: u32) -> i32 {
    let base = u64::from(BASE_DPI);
    ((u64::from(pixels) * u64::from(dpi) + base / 2) / base).min(i32::MAX as u64) as i32
}

pub fn hud_bounds(work: Rect, dpi: u32, width: u32, height: u32) -> Result<Placement> {
    let (width, height) = (scaled(width, dpi), scaled(height, dpi));
    let margin = scaled(20, dpi);
    let origin = Point {
        x: work.right.saturating_sub(width).saturating_sub(margin),
        y: work.bottom.saturating_sub(height).saturating_sub(margin),
    };
    clamp(origin, work, width, height)
}

pub fn placement(
    work: Rect,
    dpi: u32,
    origin: Option<Point>,
    (width, height): (u32, u32),
) -> Result<Placement> {
    let (width, height) = (scaled(width, dpi), scaled(height, dpi));
    let origin = origin.unwrap_or_else(|| Point {
        x: work.left.midpoint(work.right).saturating_sub(width / 2),
        y: work.top.midpoint(work.bottom).saturating_sub(height / 2),
    });
    clamp(origin, work, width, height)
}

/// Geometry sampled once on mouse-down. Native positioning stays in device pixels.
pub struct ResizeFrame {
    rect: Rect,
    work: Rect,
    dpi: u32,
    preview: bool,
    preferred: Option<(u32, u32)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NativeResize {
    pub outer: Placement,
    pub logical: (u32, u32),
}

impl ResizeFrame {
    pub fn new(
        rect: Rect,
        work: Rect,
        dpi: u32,
        preview: bool,
        preferred: Option<(u32, u32)>,
    ) -> Self {
        Self {
            rect,
            work,
            dpi: if dpi == 0 { BASE_DPI } else { dpi },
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
                let logical = (i64::from(physical) * i64::from(BASE_DPI) + i64::from(dpi / 2))
                    / i64::from(dpi);
                let logical = u32::try_from(logical.max(0))
                    .unwrap_or(u32::MAX)
                    .saturating_sub(extra)
                    .clamp(min, max);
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
            r.right.saturating_sub(r.left),
            dx,
            self.work.right.saturating_sub(r.left),
            Config::MIN_SIZE.0,
            Config::MAX_SIZE.0,
            if self.preview { PREVIEW_WIDTH } else { 0 },
            self.preferred.map(|s| s.0),
        );
        let (height, h) = axis(
            r.bottom.saturating_sub(r.top),
            dy,
            self.work.bottom.saturating_sub(r.top),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hud_scales_offset_before_clamping_to_work_area() -> Result<()> {
        let work = Rect {
            left: -1200,
            top: 30,
            right: 0,
            bottom: 900,
        };
        let hud = hud_bounds(work, 144, 200, 40)?;
        assert_eq!(
            hud,
            Placement {
                x: -330,
                y: 810,
                width: 300,
                height: 60
            }
        );
        assert_eq!(hud_bounds(work, 144, 1200, 800)?.y, 30);
        Ok(())
    }

    #[test]
    fn physical_bounds_handle_portrait_left_display_and_taskbar() -> Result<()> {
        let work = Rect {
            left: -1032,
            top: -760,
            right: 0,
            bottom: 1120,
        };
        assert_eq!(
            clamp(Point { x: -5, y: 1090 }, work, 720, 900)?,
            Placement {
                x: -720,
                y: 220,
                width: 720,
                height: 900
            }
        );
        assert_eq!(
            clamp(Point { x: -1080, y: -800 }, work, 1440, 2200)?,
            Placement {
                x: -1032,
                y: -760,
                width: 1032,
                height: 1880
            }
        );
        assert!(clamp(Point::default(), work, 0, 5).is_err());
        assert!(clamp(Point::default(), Rect::default(), 80, 90).is_err());
        Ok(())
    }

    #[test]
    fn repeated_small_drags_grow_the_outer_frame_at_100_and_150_percent() {
        for dpi in [96, 144] {
            for preview in [false, true] {
                let (w, h) = logical_size(Config::DEFAULT_SIZE, preview);
                let mut rect = Rect {
                    left: -3000,
                    top: 24,
                    right: -3000 + scaled(w, dpi),
                    bottom: 24 + scaled(h, dpi),
                };
                let work = Rect {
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
        let rect = Rect {
            left: 0,
            top: 0,
            right: 820,
            bottom: 460,
        };
        let work = Rect {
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
        let work = Rect {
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
        let size = logical_size(config.popup_size(), true);
        assert_eq!(size, (1090, 500));
        let work = Rect {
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
        let work = Rect {
            left: -1920,
            top: 42,
            right: 0,
            bottom: 1080,
        };
        let point = Point { x: -1810, y: 47 };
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
        let work = Rect {
            left: -1920,
            top: 0,
            right: 0,
            bottom: 1040,
        };
        assert_eq!(
            placement(work, 144, None, logical_size(Config::DEFAULT_SIZE, true))?.width,
            1530
        );
        let point = Point { x: -5, y: 1030 };
        let pin = pin_bounds(point, work, 4000, 3000)?;
        assert_eq!((pin.width, pin.height), (1387, 1040));
        assert_eq!((pin.x, pin.y), (-1387, 0));
        assert!(pin_bounds(point, work, 0, 32).is_err());
        Ok(())
    }

    #[test]
    fn last_position_is_reclamped_when_the_display_changes() -> Result<()> {
        let work = Rect {
            left: 48,
            top: -800,
            right: 968,
            bottom: 0,
        };
        let last = Point { x: -1780, y: 155 };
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
        Ok(())
    }
}
