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

impl Placement {
    fn rect(self) -> Rect {
        Rect {
            left: self.x,
            top: self.y,
            right: self.x + self.width,
            bottom: self.y + self.height,
        }
    }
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

#[derive(Clone, Copy, Debug, Default)]
pub struct PinAnchor {
    center: Point,
    applied: Rect,
}

impl PinAnchor {
    pub fn resize(
        &mut self,
        frame: Rect,
        work: Rect,
        width: u32,
        height: u32,
    ) -> Result<Placement> {
        // A native drag changes the frame outside the zoom loop. Only then
        // re-anchor, matching pin_bounds' half-size rounding on negative screens.
        if frame != self.applied {
            self.center = Point {
                x: frame.left + frame.right.saturating_sub(frame.left) / 2,
                y: frame.top + frame.bottom.saturating_sub(frame.top) / 2,
            };
        }
        let next = pin_bounds(self.center, work, width, height)?;
        self.applied = next.rect();
        Ok(next)
    }
}

pub fn scaled(pixels: u32, dpi: u32) -> i32 {
    let base = u64::from(BASE_DPI);
    ((u64::from(pixels) * u64::from(dpi) + base / 2) / base).min(i32::MAX as u64) as i32
}

pub const CAPSULE_SIZE: (u32, u32) = (124, 36);

pub fn capsule_bounds(owner: Rect, work: Rect, dpi: u32) -> Result<Placement> {
    let (width, height) = CAPSULE_SIZE;
    let margin = scaled(12, dpi);
    let center = owner.center();
    let x = if center.x < work.center().x {
        work.left.saturating_add(margin)
    } else {
        work.right
            .saturating_sub(margin)
            .saturating_sub(scaled(width, dpi))
    };
    let y = center.y.saturating_sub(scaled(height, dpi) / 2);
    placement(work, dpi, Some(Point { x, y }), CAPSULE_SIZE)
}

pub fn hud_bounds(work: Rect, dpi: u32, width: u32, height: u32) -> Result<Placement> {
    let (width, height) = (scaled(width, dpi), scaled(height, dpi));
    let margin = scaled(20, dpi);
    let origin = Point {
        x: work.left.midpoint(work.right).saturating_sub(width / 2),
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

pub const RESIZE_BAND: u32 = 6;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edge {
    TopLeft,
    Top,
    TopRight,
    Left,
    Right,
    BottomLeft,
    Bottom,
    BottomRight,
}

impl Edge {
    pub fn axes(self) -> (i32, i32) {
        match self {
            Self::TopLeft => (-1, -1),
            Self::Top => (0, -1),
            Self::TopRight => (1, -1),
            Self::Left => (-1, 0),
            Self::Right => (1, 0),
            Self::BottomLeft => (-1, 1),
            Self::Bottom => (0, 1),
            Self::BottomRight => (1, 1),
        }
    }

    pub fn hit(rect: Rect, point: Point, dpi: u32) -> Option<Self> {
        if !(rect.left..rect.right).contains(&point.x)
            || !(rect.top..rect.bottom).contains(&point.y)
        {
            return None;
        }
        let band = scaled(RESIZE_BAND, dpi);
        let axis = |start: i32, pos: i32, end: i32| {
            if pos < start.saturating_add(band) {
                -1
            } else if pos >= end.saturating_sub(band) {
                1
            } else {
                0
            }
        };
        let x = axis(rect.left, point.x, rect.right);
        let y = axis(rect.top, point.y, rect.bottom);
        Self::ALL.into_iter().find(|edge| edge.axes() == (x, y))
    }

    pub const ALL: [Self; 8] = [
        Self::TopLeft,
        Self::Top,
        Self::TopRight,
        Self::Left,
        Self::Right,
        Self::BottomLeft,
        Self::Bottom,
        Self::BottomRight,
    ];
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
    /// The DPI that produced the physical placement, even if the screen changes mid-drag.
    pub dpi: u32,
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

    /// Choose a side before measuring the content so browsing between rows
    /// never flips the card from one side of the list to the other.
    pub fn preview(
        &self,
        row_y: u32,
        measure: impl FnOnce((u32, u32)) -> (u32, u32),
    ) -> Result<NativeResize> {
        let Self {
            rect: r, work, dpi, ..
        } = *self;
        let gap = scaled(6, dpi);
        let left = r.left - work.left - gap;
        let right = work.right - r.right - gap;
        let above = r.top - work.top - gap;
        let below = work.bottom - r.bottom - gap;
        let beside = left.max(right) >= scaled(184, dpi);
        let (w, h) = if beside {
            (
                if right >= scaled(480, dpi) {
                    right
                } else {
                    left.max(right)
                },
                work.bottom - work.top,
            )
        } else {
            (work.right - work.left, above.max(below))
        };
        let logical =
            |px: i32| (i64::from(px) * i64::from(BASE_DPI) / i64::from(dpi)).max(0) as u32;
        let limit = (logical(w), logical(h));
        if limit.0 < 180 || limit.1 < 88 {
            return Err(Error::Unsupported);
        }
        let (width, height) = measure(limit);
        let logical = (width.min(limit.0), height.min(limit.1));
        let (width, height) = (scaled(logical.0, dpi), scaled(logical.1, dpi));
        let point = if beside {
            Point {
                x: if right == w {
                    r.right + gap
                } else {
                    r.left - gap - width
                },
                y: r.top + scaled(row_y, dpi) - height / 2,
            }
        } else {
            Point {
                x: r.center().x - width / 2,
                y: if below >= above {
                    r.bottom + gap
                } else {
                    r.top - gap - height
                },
            }
        };
        Ok(NativeResize {
            dpi,
            outer: clamp(point, work, width, height)?,
            logical,
        })
    }

    pub fn drag(&self, edge: Edge, dx: i32, dy: i32, released: bool) -> NativeResize {
        let (x, y) = edge.axes();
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
                if physical == initial {
                    return (physical, preferred.unwrap_or(logical));
                }
                // Snap once on release, so reopening at fractional scale reproduces
                // the same outer size without quantizing intermediate pointer moves.
                let physical = if released {
                    scaled(logical + extra, dpi).min(high)
                } else {
                    physical
                };
                (physical, logical)
            };
        let (width, w) = axis(
            r.right.saturating_sub(r.left),
            dx.saturating_mul(x),
            if x < 0 {
                r.right.saturating_sub(self.work.left)
            } else {
                self.work.right.saturating_sub(r.left)
            },
            Config::MIN_SIZE.0,
            Config::MAX_SIZE.0,
            if self.preview { PREVIEW_WIDTH } else { 0 },
            self.preferred.map(|s| s.0),
        );
        let (height, h) = axis(
            r.bottom.saturating_sub(r.top),
            dy.saturating_mul(y),
            if y < 0 {
                r.bottom.saturating_sub(self.work.top)
            } else {
                self.work.bottom.saturating_sub(r.top)
            },
            Config::MIN_SIZE.1,
            Config::MAX_SIZE.1,
            0,
            self.preferred.map(|s| s.1),
        );
        NativeResize {
            dpi,
            outer: Placement {
                x: if x < 0 {
                    r.right.saturating_sub(width)
                } else {
                    r.left
                },
                y: if y < 0 {
                    r.bottom.saturating_sub(height)
                } else {
                    r.top
                },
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
    fn capsule_stays_on_owners_monitor_at_the_nearest_edge() -> Result<()> {
        let work = Rect {
            left: -1920,
            top: -180,
            right: 0,
            bottom: 900,
        };
        let left = Rect {
            left: -1800,
            top: -170,
            right: -1500,
            bottom: 170,
        };
        let right = Rect {
            left: -420,
            top: 800,
            right: 20,
            bottom: 1050,
        };
        assert_eq!(
            capsule_bounds(left, work, 144)?,
            Placement {
                x: -1902,
                y: -27,
                width: 186,
                height: 54,
            }
        );
        let frame = capsule_bounds(right, work, 120)?;
        assert_eq!((frame.x + frame.width, frame.y + frame.height), (-15, 900));
        Ok(())
    }

    #[test]
    fn floating_preview_avoids_history_on_either_side_and_in_portrait() -> Result<()> {
        let work = Rect {
            left: -1400,
            top: 0,
            right: 0,
            bottom: 1100,
        };
        for dpi in [96, 120, 144] {
            for (left, right) in [(-1400, -840), (-560, 0), (-1330, -70)] {
                let owner = Rect {
                    left,
                    top: 50,
                    right,
                    bottom: 520,
                };
                let frame = ResizeFrame::new(owner, work, dpi, false, None);
                let p = frame.preview(190, |_| (480, 360))?.outer;
                assert!(
                    p.x >= work.left
                        && p.x + p.width <= work.right
                        && p.y >= work.top
                        && p.y + p.height <= work.bottom
                );
                assert!(p.x + p.width <= left || p.x >= right || p.y >= owner.bottom);
            }
        }
        assert!(
            ResizeFrame::new(work, work, 144, false, None)
                .preview(120, |_| (200, 100))
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn floating_preview_tracks_rows_and_keeps_a_stable_side_when_content_changes() -> Result<()> {
        let work = Rect {
            left: -1740,
            right: 0,
            top: -320,
            bottom: 960,
        };
        let owner = Rect {
            left: -1030,
            right: -480,
            top: -220,
            bottom: 760,
        };
        for dpi in [96, 120, 144] {
            let frame = ResizeFrame::new(owner, work, dpi, false, None);
            let small = frame.preview(110, |_| (200, 80))?.outer;
            let large = frame.preview(380, |(max, _)| (max.min(480), 300))?.outer;
            assert_eq!(small.x + small.width, owner.left - scaled(6, dpi));
            assert_eq!(large.x + large.width, small.x + small.width);
            assert_eq!(small.y + small.height / 2, owner.top + scaled(110, dpi));
            assert_eq!(large.y + large.height / 2, owner.top + scaled(380, dpi));
            assert!(large.x >= work.left);
            assert_eq!(frame.preview(0, |_| (260, 340))?.outer.y, work.top);
        }
        Ok(())
    }

    #[test]
    fn hud_stays_centered_away_from_the_tray_at_high_dpi() -> Result<()> {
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
                x: -750,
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
    fn all_eight_edges_hit_on_negative_monitors_and_keep_the_opposite_side_fixed() {
        let work = Rect {
            left: -3500,
            top: -2000,
            right: 0,
            bottom: 500,
        };
        let rect = Rect {
            left: -2200,
            top: -1400,
            right: -1000,
            bottom: -500,
        };
        for dpi in [96, 120, 144] {
            let band = scaled(RESIZE_BAND, dpi);
            let frame = ResizeFrame::new(rect, work, dpi, false, None);
            let mid = Point { x: -1600, y: -950 };
            for edge in Edge::ALL {
                let (x, y) = edge.axes();
                let point = Point {
                    x: [rect.left + band - 1, mid.x, rect.right - band][(x + 1) as usize],
                    y: [rect.top + band - 1, mid.y, rect.bottom - band][(y + 1) as usize],
                };
                assert_eq!(Edge::hit(rect, point, dpi), Some(edge));
                let next = frame.drag(edge, x * 12, y * 8, false).outer;
                assert_eq!(next.x, rect.left + x.min(0) * 12);
                assert_eq!(next.y, rect.top + y.min(0) * 8);
                assert_eq!(next.x + next.width, rect.right + x.max(0) * 12);
                assert_eq!(next.y + next.height, rect.bottom + y.max(0) * 8);
                let min = frame.drag(edge, -x * 2000, -y * 2000, false);
                if x != 0 {
                    assert_eq!(min.logical.0, Config::MIN_SIZE.0);
                }
                if y != 0 {
                    assert_eq!(min.logical.1, Config::MIN_SIZE.1);
                }
            }
            assert_eq!(
                Edge::hit(
                    rect,
                    Point {
                        x: rect.left + band,
                        ..mid
                    },
                    dpi
                ),
                None
            );
            assert_eq!(
                Edge::hit(
                    rect,
                    Point {
                        x: rect.right,
                        ..mid
                    },
                    dpi
                ),
                None
            );
        }
    }

    #[test]
    fn released_frame_round_trips_at_fractional_dpi_with_preview() -> Result<()> {
        let work = Rect {
            left: -3000,
            top: -1500,
            right: 3000,
            bottom: 1500,
        };
        for dpi in [120, 144] {
            let rect = Rect {
                left: -1100,
                top: -300,
                right: -1100 + scaled(1020, dpi),
                bottom: -300 + scaled(540, dpi),
            };
            let frame = ResizeFrame::new(rect, work, dpi, true, None);
            for dx in -20..=20 {
                let saved = frame.drag(Edge::TopLeft, dx, -dx, true);
                assert_eq!(saved.dpi, dpi);
                let again = placement(work, dpi, None, logical_size(saved.logical, true))?;
                assert_eq!(
                    (saved.outer.width, saved.outer.height),
                    (again.width, again.height)
                );
                assert_eq!(saved.outer.x + saved.outer.width, rect.right);
                assert_eq!(saved.outer.y + saved.outer.height, rect.bottom);
            }
        }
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
                    let next = frame.drag(Edge::BottomRight, 10, 8, false);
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
        assert_eq!(
            drag.drag(Edge::BottomRight, 0, 0, false).logical,
            (660, 540)
        );
        assert_eq!(
            drag.drag(Edge::BottomRight, 0, 35, false).logical,
            (660, 495)
        );
        assert_eq!(
            drag.drag(Edge::BottomRight, 118, 0, false).logical,
            (578, 540)
        );
        assert_eq!(
            drag.drag(Edge::BottomRight, -833, -451, false).logical,
            Config::MIN_SIZE
        );
        assert_eq!(
            drag.drag(Edge::BottomRight, 9000, 9000, false).logical,
            Config::MAX_SIZE
        );
        let work = Rect {
            right: 820,
            bottom: 600,
            ..rect
        };
        let constrained = ResizeFrame::new(rect, work, 96, true, Some((660, 540)));
        assert_eq!(
            constrained.drag(Edge::BottomRight, 250, 230, false).logical,
            (660, 600)
        );
    }

    #[test]
    fn mini_popup_round_trips_across_dpi_and_preview_toggles() -> Result<()> {
        let config = Config::parse("width=336\nheight=256")?;
        assert_eq!(config.popup_size(), Config::MIN_SIZE);
        assert!(Config::parse("width=335").is_err());
        assert!(Config::parse("height=255").is_err());
        let work = Rect {
            right: 1920,
            bottom: 1080,
            ..Rect::default()
        };
        for dpi in [96, 120, 144] {
            for preview in [false, true] {
                let size = logical_size(config.popup_size(), preview);
                let initial = placement(work, dpi, Some(Point::default()), (980, 600))?;
                let frame = ResizeFrame::new(initial.rect(), work, dpi, preview, None);
                let saved = frame.drag(Edge::BottomRight, -2000, -2000, true);
                assert_eq!(saved.logical, config.popup_size());
                assert_eq!(
                    saved.outer,
                    placement(work, dpi, Some(Point::default()), size)?
                );
            }
        }
        Ok(())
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
    fn pin_zoom_restores_position_and_size_at_every_corner() -> Result<()> {
        let work = Rect {
            left: -1920,
            top: -1000,
            right: 0,
            bottom: 40,
        };
        for x in [work.left, work.right] {
            for y in [work.top, work.bottom] {
                let original = pin_bounds(Point { x, y }, work, 301, 201)?;
                let mut anchor = PinAnchor::default();
                let mut current = original;
                for _ in 0..5 {
                    current = anchor.resize(current.rect(), work, 331, 221)?;
                    current = anchor.resize(current.rect(), work, 301, 201)?;
                    assert_eq!(current, original);
                    for (width, height) in [(331, 221), (364, 243), (331, 221), (301, 201)] {
                        current = anchor.resize(current.rect(), work, width, height)?;
                    }
                    assert_eq!(current, original);
                }
            }
        }
        Ok(())
    }

    #[test]
    fn dragging_a_clamped_pin_reanchors_the_next_zoom() -> Result<()> {
        let work = Rect {
            left: 0,
            top: 0,
            right: 1600,
            bottom: 900,
        };
        let original = pin_bounds(Point::default(), work, 400, 300)?;
        let mut anchor = PinAnchor::default();
        let large = anchor.resize(original.rect(), work, 440, 330)?;
        let dragged = Placement {
            x: 610,
            y: 380,
            ..large
        };
        let smaller = anchor.resize(dragged.rect(), work, 400, 300)?;
        assert_eq!((smaller.x, smaller.y), (630, 395));
        assert_eq!(anchor.resize(smaller.rect(), work, 440, 330)?, dragged);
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
