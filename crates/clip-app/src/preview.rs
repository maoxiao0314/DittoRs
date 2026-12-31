use gpui_kit::base::v_flex;
mod floating;
mod syntax;

use std::{ops::Range, sync::Arc};

#[cfg(windows)]
use crate::native::format_local_timestamp;
use crate::ui::{ActiveTheme, scroll::ScrollableElement, theme::SyntaxPalette};
use clip_core::{color, model::FormatKind, transform};
#[cfg(unix)]
use clip_platform::format_local_timestamp;
use clip_store::{Reader, media::Details};
use gpui_kit::{prelude::FluentBuilder as _, *};

use crate::{QuickPasteWindow, design, i18n as t};

pub struct Preview {
    pub id: i64,
    pub(crate) sensitive: bool,
    pub image: Option<Arc<RenderImage>>,
    pub(crate) thumbnail: Option<crate::media::Thumbnail>,
    original: bool,
    zoom: f32,
    kind: FormatKind,
    dimensions: Option<(u32, u32)>,
    image_error: Option<clip_store::StoreError>,
    color: Option<u32>,
    body: Arc<Body>,
    metadata: Metadata,
}

pub fn render_image(mut pixels: image::RgbaImage) -> Arc<RenderImage> {
    for pixel in pixels.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Arc::new(RenderImage::new([image::Frame::new(pixels)]))
}

struct Metadata {
    app: Option<SharedString>,
    imported: bool,
    title: Option<SharedString>,
    created: Option<SharedString>,
    last_used: Option<SharedString>,
    sizes: SharedString,
    formats: Vec<(SharedString, SharedString)>,
}

fn time(ms: i64) -> Option<SharedString> {
    format_local_timestamp(ms).map(Into::into)
}

impl Metadata {
    fn new(details: Details) -> Self {
        let mut raw = 0;
        let mut stored = 0;
        let inline = matches!(details.formats.as_slice(), [f] if f.compression == "utf8");
        let formats = details
            .formats
            .into_iter()
            .map(|f| {
                raw += u128::from(f.raw_bytes);
                stored += u128::from(f.stored_bytes);
                let sizes = match f.compression.as_str() {
                    "utf8" => t::inline_summary(format!("{} B", f.stored_bytes)),
                    "raw" => format!("{} B · raw", f.raw_bytes),
                    _ => format!(
                        "{} B → {} B · {}",
                        f.raw_bytes, f.stored_bytes, f.compression
                    ),
                };
                (SharedString::from(f.name), SharedString::from(sizes))
            })
            .collect();
        Self {
            app: details
                .source_app
                .filter(|app| !app.trim().is_empty())
                .map(SharedString::from),
            imported: details.imported,
            title: details.source_title.map(SharedString::from),
            created: time(details.created_at_ms),
            last_used: time(details.last_used_at_ms),
            sizes: if inline {
                format!("UTF-16 · {raw} B")
            } else if raw == stored {
                format!("{raw} B")
            } else {
                format!("{raw} B → {stored} B")
            }
            .into(),
            formats,
        }
    }

    fn rows(&self) -> impl Iterator<Item = (&'static str, SharedString)> + '_ {
        let value = |s: &Option<SharedString>| {
            s.clone()
                .unwrap_or_else(|| SharedString::new_static(t::unknown()))
        };
        [
            (
                t::source(),
                self.app.clone().unwrap_or_else(|| {
                    SharedString::new_static(if self.imported {
                        t::source_imported()
                    } else {
                        t::source_missing()
                    })
                }),
            ),
            (t::created(), value(&self.created)),
            (t::last_used(), value(&self.last_used)),
        ]
        .into_iter()
        .chain(
            self.title
                .as_ref()
                .map(|title| (t::window(), title.clone())),
        )
    }
}

/// Run from the media worker, including all text shaping inputs and bitmap conversion.
pub fn build(
    db: &Reader,
    id: i64,
    original: bool,
    theme: &SyntaxPalette,
    cached: Option<crate::media::Thumbnail>,
    rules: &clip_core::policy::PrivacyRules,
) -> Result<Preview> {
    let mut details = db.details(id)?;
    let sensitive = crate::media::sensitive(&details, rules);
    let mut thumbnail = None;
    let mut image = None;
    let mut dimensions = None;
    let mut image_error = None;
    let text = if details.kind == FormatKind::Image {
        match crate::media::preview_image(db, &details, original, cached, sensitive) {
            Ok(picture) => {
                dimensions = Some(picture.dimensions);
                image = Some(picture.image.clone());
                thumbnail = picture.hash.is_some().then_some(picture);
            }
            Err(error) => image_error = Some(error),
        }
        std::mem::take(&mut details.ocr_text)
    } else {
        std::mem::take(&mut details.text)
    };
    Ok(Preview {
        id,
        sensitive,
        image,
        thumbnail,
        original,
        zoom: 1.,
        kind: details.kind,
        dimensions,
        image_error,
        color: if details.kind.is_text() && text.len() <= 96 {
            color::parse(&text)
        } else {
            None
        },
        body: Arc::new(Body::for_kind(text, theme, details.kind.is_text())),
        metadata: Metadata::new(details),
    })
}

const SYNTAX_BYTES: usize = 1024 * 1024;

fn language(text: &mut String) -> Option<&'static str> {
    if text.trim_start().starts_with(['{', '[']) && transform::preview_json(text, SYNTAX_BYTES) {
        return Some("json");
    }
    snippet_language(text.trim_start())
}

pub(super) use clip_core::query::snippet_language;

pub(crate) fn swatch(value: u32, size: f32, cx: &App) -> Div {
    let radius = px(design::SMALL);
    let theme = cx.theme();
    div()
        .size(px(size))
        .flex_none()
        .rounded(radius)
        .when(value as u8 != 255, |d| {
            d.bg(checkerboard(
                theme.foreground.opacity(0.08),
                if size < 64. { 4. } else { 8. },
            ))
        })
        .child(
            div()
                .size_full()
                .rounded(radius)
                .bg(rgba(value))
                .border_1()
                .border_color(theme.foreground.opacity(0.16)),
        )
}

const BLOCK_ROWS: usize = 128;

// Keep the grammar's hue distinctions without the default pure red/green on white.
fn syntax_color(mut color: Hsla, dark: bool) -> Hsla {
    color.s = color.s.min(if dark { 0.60 } else { 0.58 });
    color.l = if dark {
        color.l.max(0.74)
    } else {
        color.l.min(0.30)
    };
    color
}

// Both indexing and scrolling use the same byte boundaries. Keep line endings
// in the source range so syntax spans stay relative to the original text.
fn wrapped_lines(
    text: &str,
    start: usize,
    columns: usize,
) -> impl Iterator<Item = (Range<usize>, usize)> {
    let mut next = Some(start);
    std::iter::from_fn(move || {
        let start = next.take()?;
        let mut width = 0;
        let mut word_break = None;
        for (offset, c) in text[start..].char_indices() {
            let advance = if c.is_ascii() { 1 } else { 2 };
            if c != '\n'
                && width + advance > columns
                && let Some((end, used)) = word_break
            {
                next = Some(end);
                return Some((start..end, used));
            }
            if c == '\n' || width + advance > columns {
                let end = start + offset + usize::from(c == '\n');
                next = Some(end);
                return Some((start..end, width));
            }
            width += advance;
            if c == ' ' && width >= columns / 2 {
                word_break = Some((start + offset + 1, width));
            }
        }
        Some((start..text.len(), width))
    })
}

// Build sparse offsets off the UI thread. Both widths share the source and syntax spans.
struct Lines {
    columns: usize,
    max_width: usize,
    blocks: Box<[usize]>,
    line_count: usize,
    widest: usize,
}

impl Lines {
    fn new(text: &str, columns: usize) -> Self {
        let mut blocks = Vec::new();
        let mut line_count = 0usize;
        let mut widest = 0;
        let mut max_width = 0;
        for (row, width) in wrapped_lines(text, 0, columns) {
            if line_count.is_multiple_of(BLOCK_ROWS) {
                blocks.push(row.start);
            }
            if width > max_width {
                max_width = width;
                widest = line_count;
            }
            line_count += 1;
        }
        Self {
            columns,
            max_width,
            blocks: blocks.into_boxed_slice(),
            line_count,
            widest,
        }
    }

    fn rows(&self, text: &str, range: Range<usize>) -> impl Iterator<Item = Range<usize>> {
        // Seek once per viewport, then walk at most one partial block before it.
        let start = self
            .blocks
            .get(range.start / BLOCK_ROWS)
            .copied()
            .unwrap_or(text.len());
        wrapped_lines(text, start, self.columns)
            .skip(range.start % BLOCK_ROWS)
            .take(range.len().min(self.line_count.saturating_sub(range.start)))
            .map(|(row, _)| row)
    }
}

struct Body {
    text: String,
    language: Option<&'static str>,
    wide: Lines,
    narrow: Option<Lines>,
    styles: Vec<(Range<usize>, HighlightStyle)>,
}

impl Body {
    #[cfg(test)]
    fn new(text: String, theme: &SyntaxPalette) -> Self {
        Self::for_kind(text, theme, true)
    }

    fn for_kind(mut text: String, theme: &SyntaxPalette, highlight: bool) -> Self {
        // Bound highlighting work for large captures. All source bytes remain available to the list.
        let language = if highlight && text.len() <= SYNTAX_BYTES {
            language(&mut text)
        } else {
            None
        };
        let palette: [HighlightStyle; syntax::TokenKind::COUNT] = theme.styles.map(|mut style| {
            style.color = style.color.map(|color| syntax_color(color, theme.dark));
            style
        });
        let styles: Vec<_> = language
            .into_iter()
            .flat_map(|lang| syntax::tokens(&text, lang))
            .take(32_768)
            .map(|(range, kind)| (range, palette[kind as usize]))
            .collect();
        let wide = Lines::new(&text, if language.is_some() { 34 } else { 38 });
        let narrow = (wide.max_width > 19).then(|| Lines::new(&text, 19));
        Self {
            text,
            language,
            wide,
            narrow,
            styles,
        }
    }

    fn layout(&self, narrow: bool) -> &Lines {
        if narrow {
            self.narrow.as_ref().unwrap_or(&self.wide)
        } else {
            &self.wide
        }
    }

    fn line(&self, row: Range<usize>) -> StyledText {
        let start = row.start;
        let line = self.text[row].trim_end_matches(['\r', '\n']);
        let end = start + line.len();
        let first = self.styles.partition_point(|(r, _)| r.end <= start);
        let spans = self.styles[first..]
            .iter()
            .take_while(|(r, _)| r.start < end)
            .map(|(range, style)| {
                (
                    range.start.saturating_sub(start)..range.end.min(end) - start,
                    *style,
                )
            });
        StyledText::new(line.to_owned()).with_highlights(spans)
    }

    fn render(self: &Arc<Self>, id: i64, paths: bool, narrow: bool) -> UniformList {
        let body = Arc::clone(self);
        let lines = self.layout(narrow);
        uniform_list(
            ("preview-lines", id as u64),
            lines.line_count,
            move |range, _, _| {
                body.layout(narrow)
                    .rows(&body.text, range)
                    .map(|row| {
                        div()
                            .h(px(20.))
                            .line_height(px(20.))
                            .whitespace_nowrap()
                            .child(body.line(row))
                    })
                    .collect()
            },
        )
        .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained)
        .with_width_from_item(Some(lines.widest))
        .w_full()
        .h(px(
            (lines.line_count.min(if narrow { 5 } else { 10 }) * 20) as f32
        ))
        .flex_none()
        .text_size(px(13.))
        .when(self.language.is_some() || paths, |d| d.font(design::mono()))
    }
}

// Let the virtual list handle the wheel, then stop it before it reaches metadata.
fn contain_wheel(card: Div) -> Div {
    card.on_scroll(|_, _, cx| cx.stop_propagation())
}

fn zoom_step(scale: f32, delta: f32) -> f32 {
    (scale * 2.0_f32.powf(delta / 320.)).clamp(0.125, 4.)
}

impl Preview {
    pub fn ocr_text(&self) -> &str {
        &self.body.text
    }

    pub fn has_ocr(&self) -> bool {
        self.kind == FormatKind::Image && !self.body.text.is_empty()
    }

    pub fn caption(&self) -> String {
        if let Some((width, height)) = self.dimensions {
            return format!("{width} × {height} px");
        }
        if self.color.is_some() {
            return t::color().into();
        }
        if let Some(language) = self.body.language {
            return match language {
                "json" => "JSON",
                "javascript" => "JavaScript",
                "python" => "Python",
                "rust" => "Rust",
                "sql" => "SQL",
                other => other,
            }
            .to_owned();
        }
        match self.kind {
            FormatKind::Files => t::paths(),
            FormatKind::Custom => t::custom(),
            kind => t::kind(kind),
        }
        .into()
    }

    pub fn zoom_by(&mut self, delta: f32) {
        self.zoom = zoom_step(self.zoom, delta);
    }

    pub fn render(
        &self,
        window: &mut Window,
        cx: &Context<QuickPasteWindow>,
        ocr_language: std::result::Result<&str, &str>,
        small: bool,
    ) -> AnyElement {
        let theme = cx.theme();
        let id = self.id;
        let narrow = small || window.viewport_size().width < px(812.);
        let (fraction, min) = if small { (0.32, 80.) } else { (0.4, 128.) };
        let height = (f32::from(window.viewport_size().height) * fraction).clamp(min, 240.);
        // Wrapped image actions can otherwise occupy the entire short inspector.
        let image_first = small && self.image.is_some();
        let actions = |d: Div| {
            d.when(self.color.is_none(), |d| {
                d.child(QuickPasteWindow::preview_bar(
                    id,
                    self.kind,
                    self.image.as_ref().map(|_| self.original),
                    self.has_ocr(),
                    ocr_language.is_ok(),
                    cx,
                ))
            })
            .when(
                self.kind == FormatKind::Image && crate::capabilities().offline_ocr,
                |d| {
                    d.child(
                        div()
                            .flex_none()
                            .w_full()
                            .truncate()
                            .text_color(theme.muted_foreground)
                            .child(ocr_language.map_or_else(str::to_owned, |tag| {
                                format!("{} · {tag}", t::settings::ocr())
                            })),
                    )
                },
            )
        };
        let card = || {
            div()
                .flex_none()
                .rounded(px(design::CORNER))
                .bg(theme.popover)
                .border_1()
                .border_color(theme.border)
                .overflow_hidden()
        };
        v_flex()
            .size_full()
            .gap(px(if small { 4. } else { 12. }))
            .px(px(if small { 12. } else { 16. }))
            .pb(px(16.))
            .text_size(px(12.))
            .text_color(theme.foreground)
            .when_some(self.image_error.as_ref(), |d, error| {
                d.child(div().text_color(theme.danger).child(t::image_failed(error)))
            })
            .when(!image_first, actions)
            .when_some(self.color, |d, value| {
                d.child(
                    card()
                        .p(px(8.))
                        .flex()
                        .flex_col()
                        .gap(px(8.))
                        .child(swatch(value, if small { 56. } else { 112. }, cx).w_full())
                        .child(QuickPasteWindow::color_actions(id, value, cx)),
                )
            })
            .when_some(
                self.image.as_ref().zip(self.dimensions),
                |d, (image, (w, h))| {
                    let picture =
                        crate::ui::picture(image.clone(), ObjectFit::Contain, px(0.)).flex_none();
                    let picture = if self.original {
                        let factor = self.zoom / window.scale_factor();
                        div()
                            .w_full()
                            .h(px(height))
                            .child(
                                div()
                                    .flex_none()
                                    .w(px(w as f32 * factor))
                                    .h(px(h as f32 * factor))
                                    .on_scroll(cx.listener(
                                        move |view, event: &ScrollEvent, _, cx| {
                                            if design::primary_modifier(event.modifiers) {
                                                view.zoom_image(
                                                    id,
                                                    event.delta.pixel_delta(px(16.)).y.into(),
                                                    cx,
                                                );
                                                cx.stop_propagation();
                                            }
                                        },
                                    ))
                                    .child(picture),
                            )
                            .id(("original", id as u64))
                            .overflow_scrollbar()
                            .into_any_element()
                    } else {
                        div()
                            .w_full()
                            .h(px(height))
                            .child(picture)
                            .into_any_element()
                    };
                    d.child(card().p(px(6.)).child(picture))
                        .when(self.original, |d| {
                            d.child(
                                div()
                                    .text_color(theme.muted_foreground)
                                    .child(t::zoom(self.zoom * 100.)),
                            )
                        })
                },
            )
            .when(image_first, actions)
            .when(self.color.is_none() && !self.body.text.is_empty(), |d| {
                d.when(self.image.is_some(), |d| {
                    d.child(
                        div()
                            .text_color(theme.muted_foreground)
                            .child(t::recognized()),
                    )
                })
                .child(
                    card()
                        .p(px(if narrow { 8. } else { 16. }))
                        .when(self.has_ocr(), contain_wheel)
                        .child(self.body.render(id, self.kind == FormatKind::Files, narrow)),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_none()
                    .flex_col()
                    .gap(px(8.))
                    .line_height(px(18.))
                    .children(self.metadata.rows().map(|(key, value)| {
                        div()
                            .flex()
                            .flex_wrap()
                            .justify_between()
                            .gap(px(design::GRID))
                            .child(div().text_color(theme.muted_foreground).child(key))
                            .child(
                                div()
                                    .min_w_0()
                                    .max_w_full()
                                    .when(narrow, |v| v.w_full())
                                    .font(design::mono())
                                    .child(value),
                            )
                    })),
            )
            .child(
                v_flex()
                    .flex_none()
                    .border_t_1()
                    .border_color(theme.border)
                    .pt(px(12.))
                    .gap(px(8.))
                    .line_height(px(18.))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .justify_between()
                            .gap(px(design::GRID))
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(t::formats(self.metadata.formats.len())),
                            )
                            .child(
                                div()
                                    .font(design::mono())
                                    .child(self.metadata.sizes.clone()),
                            ),
                    )
                    .children(self.metadata.formats.iter().map(|(name, sizes)| {
                        div()
                            .flex()
                            .flex_wrap()
                            .justify_between()
                            .gap(px(design::GRID))
                            .text_color(theme.muted_foreground)
                            .child(name.clone())
                            .child(div().font(design::mono()).child(sizes.clone()))
                    })),
            )
            .child(div().flex_none().h(px(4.)))
            .id(("preview", id as u64))
            .preview_scrollbar()
            .into_any_element()
    }
}

#[cfg(all(test, windows))]
pub(crate) mod scroll_test;

#[cfg(test)]
mod tests {
    use super::{Body, SyntaxPalette, build, render_image};
    use clip_core::model::ClipItem;
    use clip_store::Store;
    use gpui_kit::{Result, rgb};
    use image::{Rgba, RgbaImage};

    #[test]
    fn syntax_preserves_token_hues_and_softens_both_palettes() {
        for source in [0xff0000, 0x00ff00, 0x0000ff] {
            let token = rgb(source).into();
            let light = super::syntax_color(token, false);
            let dark = super::syntax_color(token, true);
            assert_eq!((light.h, dark.h), (token.h, token.h));
            assert!(light.s < token.s && dark.s < token.s);
            assert!(light.l < token.l && dark.l > token.l);
        }
    }

    #[test]
    fn zoom_changes_continuously_with_scroll_and_clamps_extremes() {
        assert_eq!(super::zoom_step(1., 0.), 1.);
        assert_eq!(super::zoom_step(1., 320.), 2.);
        assert_eq!(super::zoom_step(2., -320.), 1.);
        assert_eq!(super::zoom_step(1., 4096.), 4.);
        assert_eq!(super::zoom_step(1., -4096.), 0.125);
    }

    #[test]
    fn preview_converts_rgba_once_and_preserves_alpha() {
        let pixel = RgbaImage::from_pixel(1, 1, Rgba([211, 73, 37, 190]));
        let image = render_image(pixel);
        assert_eq!(image.as_bytes(0), Some([37, 73, 211, 190].as_slice()));
    }

    #[test]
    fn missing_app_explains_imports_without_creating_an_app_name() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut db = Store::open(dir.path())?;
        let batch = db.import_batch("synthetic")?;
        for id in 1..=2 {
            let mut item = ClipItem::text(&format!("synthetic {id}"));
            item.source_app = (id == 2).then(|| "Example.exe".to_owned());
            batch.item(
                clip_store::import::SourceRow {
                    id,
                    parent: None,
                    metadata: "{}".into(),
                    large_fields: Vec::new(),
                },
                item,
            )?;
        }
        batch.commit()?;
        let local = db.insert_batch(&[ClipItem::text("local")])?[0];
        let reader = db.reader()?;
        for (id, label) in [
            (1, super::t::source_imported()),
            (2, "Example.exe"),
            (local, super::t::source_missing()),
        ] {
            let meta = super::Metadata::new(reader.details(id)?);
            assert_eq!(meta.rows().next().unwrap().1.as_ref(), label);
            assert_eq!(meta.app.is_some(), id == 2);
        }
        Ok(())
    }

    #[test]
    fn inline_preview_distinguishes_shared_text_from_compression() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut db = Store::open(dir.path())?;
        let id = db.insert_batch(&[ClipItem::text("中文私有预览")])?[0];
        let meta = super::Metadata::new(db.reader()?.details(id)?);
        assert_eq!(meta.sizes.as_ref(), "UTF-16 · 14 B");
        let size = &meta.formats[0].1;
        assert!(size.contains("UTF-8") && size.contains("18 B") && !size.contains('→'));
        Ok(())
    }

    #[test]
    fn preview_totals_do_not_overflow_on_damaged_blob_metadata() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut db = Store::open(dir.path())?;
        let mut item = ClipItem::text("one");
        for name in ["two", "three"] {
            let mut format = ClipItem::text(name).formats.remove(0);
            format.name = name.into();
            item.formats.push(format);
        }
        let id = db.insert_batch(&[item])?[0];
        rusqlite::Connection::open(dir.path().join("history.db"))?
            .execute("UPDATE blobs SET stored_size = ?", [i64::MAX])?;
        let details = db.reader()?.details(id)?;
        let sizes = super::Metadata::new(details).sizes;
        assert!(sizes.ends_with(&format!("{} B", 3 * i128::from(i64::MAX))));
        Ok(())
    }

    #[test]
    fn preview_uses_both_theme_palettes_and_bounds_dense_lists() {
        let sql = "SELECT count(名字), '值' FROM 记录 -- 注释";
        for theme in [
            SyntaxPalette::default_dark(),
            SyntaxPalette::default_light(),
        ] {
            let body = Body::new(sql.into(), &theme);
            assert_eq!(body.language, Some("sql"));
            for token in ["SELECT", "count", "'值'", "-- 注释"] {
                assert!(body.styles.iter().any(|(range, style)| &sql[range.clone()] == token && style.color.is_some()), "{token}");
            }
        }
        for prefix in [
            "select ",
            "fn main() {",
            "const values = [",
            "def check():\n    return [",
        ] {
            let dense = format!("{prefix}{}", "1,".repeat(40_000));
            let body = Body::new(dense.clone(), &SyntaxPalette::default_light());
            assert!(!body.styles.is_empty() && body.styles.len() <= 32_768);
            assert_eq!(body.text, dense);
        }
    }

    #[test]
    fn preview_highlights_formatted_json_and_never_drops_long_utf8_lines() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut db = Store::open(dir.path())?;
        let text = format!("{}末尾", "中文🦀".repeat(50_000));
        let ids = db.insert_batch(&[
            ClipItem::text(r#"{"名称":"示例","n":1}"#),
            ClipItem::text(&text),
            ClipItem::text("hsl(120, 100%, 50%)"),
        ])?;
        let reader = db.reader()?;
        let theme = SyntaxPalette::default_light();
        let rules = clip_core::policy::PrivacyRules::default();
        let json = build(&reader, ids[0], false, &theme, None, &rules)?;
        assert_eq!(json.body.language, Some("json"));
        assert_eq!(json.caption(), "JSON");
        for token in [r#""名称""#, r#""示例""#, "1"] {
            assert!(
                json.body
                    .styles
                    .iter()
                    .any(|(range, style)| &json.body.text[range.clone()] == token
                        && style.color.is_some()),
                "{token}"
            );
        }
        assert!(json.body.text.contains("\n  \"名称\": \"示例\""));
        for row in json
            .body
            .wide
            .rows(&json.body.text, 0..json.body.wide.line_count)
        {
            let _line = json.body.line(row);
        }
        let long = build(&reader, ids[1], false, &theme, None, &rules)?;
        assert_eq!(long.body.text, text);
        assert!(long.body.wide.line_count > 1000);
        assert!(
            long.body
                .wide
                .rows(&long.body.text, 0..long.body.wide.line_count)
                .all(|r| text.is_char_boundary(r.start) && text.is_char_boundary(r.end))
        );
        let swatch = build(&reader, ids[2], false, &theme, None, &rules)?;
        assert_eq!(swatch.color, Some(0x00ff00ff));
        assert!(matches!(swatch.caption().as_str(), "Color" | "颜色"));
        assert_eq!(swatch.body.text, "hsl(120, 100%, 50%)");
        Ok(())
    }

    #[test]
    fn narrow_preview_wraps_code_and_all_file_paths_without_changing_ocr_json() {
        let theme = SyntaxPalette::default_light();
        let code = Body::new(
            "fn main() { println!(\"金额 🦀 1234567890\"); }".into(),
            &theme,
        );
        let paths = Body::for_kind(
            "C:\\a long directory\\test note.txt\n/tmp/README.md".into(),
            &theme,
            false,
        );
        for body in [&code, &paths] {
            let layout = body.layout(true);
            assert!(layout.max_width <= 19);
            let visible = layout
                .rows(&body.text, 0..layout.line_count)
                .map(|row| &body.text[row])
                .collect::<String>();
            assert_eq!(visible, body.text);
        }
        let json = r#"{"receipt":10}"#;
        assert_eq!(Body::for_kind(json.into(), &theme, false).text, json);
    }

    #[test]
    fn large_preview_wraps_at_word_boundaries_without_losing_text() {
        let text = "Review the next items before Friday. ".repeat(2048);
        let body = Body::new(text.clone(), &SyntaxPalette::default_light());
        for layout in [&body.wide, body.layout(true)] {
            let lines = layout
                .rows(&text, 0..layout.line_count)
                .map(|row| &text[row])
                .collect::<Vec<_>>();
            assert!(lines.iter().all(|s| s.ends_with(' ')));
            assert_eq!(lines.concat(), text);
        }
    }

    #[test]
    fn sparse_lines_cover_wraps_blank_rows_and_random_access() {
        let text = format!(
            "{}{}中🦀\r\n\n{}\n",
            "\n".repeat(127),
            "a".repeat(37),
            "字".repeat(19)
        );
        let body = Body::new(text, &SyntaxPalette::default_dark());
        assert_eq!(body.wide.line_count, 132);
        assert_eq!(body.wide.widest, 130);
        assert_eq!(body.wide.blocks.len(), 2);
        let rows = |range| {
            body.wide
                .rows(&body.text, range)
                .map(|r| &body.text[r])
                .collect::<Vec<_>>()
        };
        assert_eq!(
            rows(127..132),
            [
                "a".repeat(37),
                "中🦀\r\n".into(),
                "\n".into(),
                format!("{}\n", "字".repeat(19)),
                String::new()
            ]
        );
        assert_eq!(rows(128..130), ["中🦀\r\n", "\n"]);
        assert_eq!(rows(131..132), [""]);
        assert!(rows(132..132).is_empty());
        assert!(rows(256..257).is_empty());
        assert_eq!(rows(0..132).concat(), body.text);
    }

    #[test]
    fn newline_dense_preview_stores_one_offset_per_block() {
        let body = Body::new("\n".repeat(1 << 20), &SyntaxPalette::default_dark());
        assert_eq!(body.wide.line_count, (1 << 20) + 1);
        assert_eq!(body.wide.blocks.len(), (1 << 13) + 1);
        assert_eq!(body.wide.widest, 0);
        assert_eq!(
            body.wide
                .rows(&body.text, (1 << 20)..body.wide.line_count)
                .next(),
            Some(body.text.len()..body.text.len())
        );
    }

    #[test]
    fn preview_keeps_original_json_when_indentation_exceeds_the_budget() {
        let source = format!("{}{}0{}", "[".repeat(80), "0,".repeat(8000), "]".repeat(80));
        let body = Body::new(source.clone(), &SyntaxPalette::default_light());
        assert_eq!(body.language, Some("json"));
        assert_eq!(body.text.len(), source.len());
        assert_eq!(body.text, source);
    }

    #[test]
    fn syntax_selection_handles_common_snippets_and_invalid_json() {
        let theme = SyntaxPalette::default_dark();
        for (source, language) in [
            ("fn main() {}", Some("rust")),
            ("def hello():\n    pass", Some("python")),
            ("const add = (x) => x + 1", Some("javascript")),
            ("SELECT id FROM clips", Some("sql")),
            ("{missing", None),
        ] {
            let body = Body::new(source.into(), &theme);
            assert_eq!(body.text, source);
            assert_eq!(body.language, language);
            if let Some(language) = language {
                assert!(
                    body.styles.iter().any(|(_, style)| style.color.is_some()),
                    "{language}"
                );
            }
        }
    }
}
