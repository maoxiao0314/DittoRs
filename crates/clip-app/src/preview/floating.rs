use super::*;
use crate::quick_paste::{app_name, clip_icon};
use gpui_kit::base::h_flex;

const LINE: u32 = 20;
const HEADER: u32 = 32;
const GUTTER: u32 = 12;
const IMAGE_PAD: u32 = 4;
const PHOTO_MAX_WIDTH: u32 = 384;
const SCROLL_GUTTER: u32 = 12;
const PHOTO_MIN_HEIGHT: u32 = 48;

fn color_width(value: u32) -> u32 {
    104 + color::hsl(value).len().max(color::rgb(value).len()) as u32 * 7
}

fn ocr_height(lines: usize, height: u32) -> u32 {
    let available = height.saturating_sub(PHOTO_MIN_HEIGHT + 4 * IMAGE_PAD);
    let rows = (lines.min(6) as u32).min(available / LINE);
    if rows == 0 {
        0
    } else {
        rows * LINE + 2 * IMAGE_PAD
    }
}

// Some apps render a whole paragraph into a single horizontal bitmap. Once
// fitted below one line, that strip adds no detail to its readable OCR text.
fn show_photo((w, h): (u32, u32), width: u32, has_ocr: bool) -> bool {
    let fitted_width = width
        .saturating_sub(2 * IMAGE_PAD)
        .min(PHOTO_MAX_WIDTH)
        .min(w);
    !has_ocr || u64::from(h) * u64::from(fitted_width) >= u64::from(w) * u64::from(LINE)
}

fn image_size((w, h): (u32, u32), (max_w, max_h): (u32, u32)) -> (u32, u32) {
    let scale = (max_w as f64 / w.max(1) as f64)
        .min(max_h as f64 / h.max(1) as f64)
        .min(1.);
    let fit = |n| (n as f64 * scale).round() as u32;
    (fit(w).max(64), fit(h).max(PHOTO_MIN_HEIGHT))
}

impl Preview {
    fn floating_font(&self) -> (Font, Pixels) {
        if self.body.language.is_some() || self.kind == FormatKind::Files {
            (design::mono(), px(13.))
        } else {
            (design::ui(), px(14.))
        }
    }

    // Large clips already have a sparse line index from the media worker.
    fn flow_text(&self) -> bool {
        self.body.text.len() <= 4096 && self.body.wide.line_count <= 256
    }

    fn ocr_height(&self, height: u32) -> u32 {
        if self.has_ocr() {
            ocr_height(self.body.wide.line_count, height)
        } else {
            0
        }
    }

    pub(crate) fn floating_size(&self, window: &Window, (w, h): (u32, u32)) -> (u32, u32) {
        if let Some(dimensions) = self.dimensions
            && show_photo(dimensions, w, self.has_ocr())
        {
            let ocr = self.ocr_height(h);
            let inset = IMAGE_PAD * 2;
            let (width, height) = image_size(
                dimensions,
                ((w - inset).min(PHOTO_MAX_WIDTH), (h - inset - ocr).min(320)),
            );
            return (
                if ocr > 0 {
                    width.max(204).min(w - inset)
                } else {
                    width
                } + inset,
                height + inset + ocr,
            );
        }
        if let Some(value) = self.color {
            let width = color_width(value);
            return if w >= width {
                (width, 88)
            } else {
                let extra = [color::hsl(value), color::rgb(value)]
                    .iter()
                    .filter(|s| s.len() as u32 * 7 + 24 > w)
                    .count() as u32;
                (w, (88 + extra * LINE).min(h))
            };
        }

        let width = w.min(
            if self.body.language.is_some() || self.kind == FormatKind::Files {
                480
            } else {
                408
            },
        );
        let fixed = HEADER + GUTTER * 2;
        let max_rows = ((h - fixed) / LINE).clamp(1, 16);
        if self.flow_text() && !self.body.text.is_empty() {
            let text = self.body.text.trim_end_matches(['\r', '\n']);
            let (font, size) = self.floating_font();
            let run = TextRun {
                len: text.len(),
                font,
                ..Default::default()
            };
            let inset = GUTTER * 2 + SCROLL_GUTTER + 2;
            if let Ok(lines) = window.text_system().shape_text(
                text.to_owned().into(),
                size,
                &[run],
                Some(px((width - inset) as f32)),
                None,
            ) {
                let mut longest = 0.;
                let mut rows = 0;
                for line in lines {
                    longest = f32::max(longest, line.width().into());
                    rows += 1 + line.wrap_boundaries().len() as u32;
                }
                return (
                    (longest.ceil() as u32 + inset).max(184).min(width),
                    fixed + rows.clamp(1, max_rows) * LINE,
                );
            }
        }
        let width = width.min(328);
        let layout = self.body.layout(width < 328);
        let rows = layout.line_count as u32;
        let natural = 32 + 8 * layout.max_width as u32;
        (
            width.min(natural.max(184)),
            fixed + rows.min(max_rows) * LINE,
        )
    }

    fn floating_text(&self, width: Pixels) -> AnyElement {
        let paths = self.kind == FormatKind::Files;
        if !self.flow_text() {
            return self
                .body
                .render(self.id, paths, width < px(328.))
                .line_height(px(LINE as f32))
                .h_full()
                .into_any_element();
        }
        let (font, size) = self.floating_font();
        div()
            .id(("floating-body", self.id as u64))
            .size_full()
            .font(font)
            .text_size(size)
            .pr(px(SCROLL_GUTTER as f32))
            .child(self.body.line(0..self.body.text.len()))
            .preview_scrollbar()
            // GPUI converts wheel notches using the viewport's inherited line height.
            .line_height(px(LINE as f32))
            .into_any_element()
    }

    pub(crate) fn floating(
        &self,
        window: &Window,
        cx: &App,
        owner: WeakEntity<QuickPasteWindow>,
    ) -> AnyElement {
        let size = window.viewport_size();
        let theme = cx.theme();
        let pad = px(GUTTER as f32);
        if let Some((image, dimensions)) = self.image.as_ref().zip(self.dimensions)
            && show_photo(
                dimensions,
                f32::from(size.width).round() as u32,
                self.has_ocr(),
            )
        {
            let inset = px(IMAGE_PAD as f32);
            let id = self.id;
            let width = size.width - inset * 2;
            let ocr = px(self.ocr_height(f32::from(size.height).round() as u32) as f32);
            let height = size.height - inset * 2 - ocr;
            let (pixel_w, pixel_h) = dimensions;
            let photo = div()
                .group("photo")
                .relative()
                .flex()
                .items_center()
                .justify_center()
                .w_full()
                .h(height)
                .flex_none()
                .rounded(px(design::SMALL))
                .overflow_hidden()
                .on_scroll(move |event, _, cx| {
                    let delta = event.delta.pixel_delta(px(16.)).y.into();
                    let _ = owner.update(cx, |view, cx| view.zoom_image(id, delta, cx));
                    cx.stop_propagation();
                })
                .child(
                    div()
                        .flex_none()
                        .w(width.min(px(pixel_w as f32)) * self.zoom)
                        .h(height.min(px(pixel_h as f32)) * self.zoom)
                        .child(crate::ui::picture(
                            image.clone(),
                            ObjectFit::Contain,
                            px(4.),
                        )),
                )
                .when(width > px(128.) && height > px(64.), |photo| {
                    photo.child(
                        div()
                            .absolute()
                            .bottom(px(6.))
                            .right(px(6.))
                            .rounded(px(4.))
                            .bg(theme.popover.opacity(0.92))
                            .px(px(6.))
                            .line_height(px(20.))
                            .font(design::mono())
                            .text_size(px(11.))
                            .opacity(0.)
                            .group_hover("photo", |s| s.opacity(1.))
                            .child(self.caption()),
                    )
                });
            return v_flex()
                .size_full()
                .p(inset)
                .child(photo)
                .when(ocr > px(0.), |d| {
                    d.child(
                        div()
                            .flex_none()
                            .h(ocr)
                            .px(px(8.))
                            .py(inset)
                            .child(self.floating_text(width - px(16.))),
                    )
                })
                .into_any_element();
        }
        if let Some(value) = self.color {
            let compact = size.width + px(0.5) < px(color_width(value) as f32);
            let hex = h_flex()
                .gap(px(8.))
                .h(px(24.))
                .text_size(px(15.))
                .text_color(theme.foreground)
                .font_weight(FontWeight::SEMIBOLD)
                .when(compact, |d| d.child(swatch(value, 20., cx)))
                .child(color::hex(value));
            let values = v_flex()
                .font(design::mono())
                .text_size(px(11.))
                .line_height(px(20.))
                .text_color(theme.muted_foreground)
                .child(hex)
                .child(div().child(color::rgb(value)))
                .child(div().child(color::hsl(value)));
            return h_flex()
                .size_full()
                .p(pad)
                .gap(pad)
                .when(!compact, |d| d.child(swatch(value, 64., cx)))
                .child(
                    div()
                        .id("color-values")
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .child(values)
                        .overflow_y_scrollbar(),
                )
                .into_any_element();
        }
        let sample = &self.body.text[..self.body.text.floor_char_boundary(256)];
        let (icon, tint) = clip_icon(self.kind, sample, theme);
        let title = if self.has_ocr() {
            t::recognized().to_owned()
        } else if self.kind == FormatKind::Text && clip_core::query::is_link(sample.trim()) {
            t::popup::preview_link().to_owned()
        } else {
            self.caption()
        };
        let header = h_flex()
            .h(px(HEADER as f32))
            .flex_none()
            .px(pad)
            .gap(px(6.))
            .bg(theme.foreground.opacity(0.025))
            .border_b_1()
            .border_color(theme.border)
            .text_size(px(12.))
            .text_color(theme.muted_foreground)
            .child(icon.with_size(px(14.)).text_color(tint))
            .child(
                div()
                    .flex_none()
                    .font_weight(FontWeight::MEDIUM)
                    .child(title),
            )
            .when_some(self.metadata.app.as_deref(), |d, app| {
                d.child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_right()
                        .text_size(px(11.))
                        .child(app_name(app).to_owned()),
                )
            });
        v_flex()
            .size_full()
            .child(header)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .p(pad)
                    .child(self.floating_text(size.width)),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{IMAGE_PAD, LINE, PHOTO_MIN_HEIGHT, image_size, ocr_height, show_photo};

    #[test]
    fn a_strip_collapses_only_when_ocr_can_replace_it_at_this_width() {
        let strip = (4200, 30);
        for width in [184, 392, 800] {
            assert!(!show_photo(strip, width, true));
            assert!(show_photo(strip, width, false));
            assert!(show_photo((640, 480), width, true));
        }
        assert!(show_photo((3840, 200), 392, true));
        assert!(!show_photo((3840, 200), 216, true));
        assert!(!show_photo((160, 10), 392, true));
    }

    #[test]
    fn ocr_reservation_survives_refitting_a_small_picture() {
        for lines in 1..=8 {
            let reserved = ocr_height(lines, 360);
            let height = PHOTO_MIN_HEIGHT + 2 * IMAGE_PAD + reserved;
            assert_eq!(ocr_height(lines, height), reserved);
        }
        assert_eq!(ocr_height(5, 88), LINE + 2 * IMAGE_PAD);
        assert_eq!(ocr_height(99, 640), 6 * LINE + 2 * IMAGE_PAD);
    }

    #[test]
    fn fitted_photos_use_their_own_aspect_ratio_without_upscaling_small_images() {
        assert_eq!(image_size((960, 640), (384, 320)), (384, 256));
        assert_eq!(image_size((480, 960), (384, 320)), (160, 320));
        assert_eq!(image_size((960, 640), (252, 260)), (252, 168));
        assert_eq!(image_size((108, 64), (384, 320)), (108, 64));
    }
}
