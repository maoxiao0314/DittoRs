//! Application-owned controls over GPUI 0.3 and the GPUI Kit base layer.
mod icon;
pub mod input;
pub mod scroll;
mod switch;
pub mod theme;
pub mod tooltip;

pub use icon::{Icon, IconName};
pub use switch::Switch;
pub use theme::{ActiveTheme, AppTheme};

use gpui_kit::{Canvas, ObjectFit, Pixels, RenderImage, Styled, canvas};
use std::sync::Arc;

/// Thumbnails, pinned pictures and previews are already decoded into one BGRA
/// frame. Draw that frame directly, without a second resource loader/cache.
pub fn picture(image: Arc<RenderImage>, fit: ObjectFit, radius: Pixels) -> Canvas<()> {
    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            if image.frame_count() != 0 {
                let fitted = fit.get_bounds(bounds, image.size(0));
                let _ = window.paint_image(bounds, fitted, radius.into(), image, 0, false);
            }
        },
    )
    .size_full()
}
