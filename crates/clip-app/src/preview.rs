use std::{
    ops::Range,
    sync::{Arc, Once},
    time::Duration,
};

use async_channel::Sender;
use clip_core::{
    color,
    model::{FormatKind, PasteTransform},
    transform,
};
use clip_store::{Reader, media::Details};
use gpui_kit::{
    component::{
        ActiveTheme, Rope,
        highlighter::{GrammarConfig, HighlightTheme, LanguageRegistry, SyntaxHighlighter},
        scroll::ScrollableElement,
    },
    prelude::FluentBuilder as _,
    *,
};
use jiff::{Timestamp, tz::TimeZone};

use crate::{Message, QuickPasteWindow, design, i18n as t};

pub struct Preview {
    pub id: i64,
    pub image: Option<Arc<RenderImage>>,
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
    app: Option<String>,
    title: Option<String>,
    created: Option<String>,
    last_used: Option<String>,
    sizes: String,
    formats: Vec<(String, String)>,
}

fn time(ms: i64) -> Option<String> {
    Timestamp::from_millisecond(ms).ok().map(|t| {
        t.to_zoned_datetime(TimeZone::system())
            .strftime("%Y-%m-%d %H:%M:%S")
            .to_string()
    })
}

impl Metadata {
    fn new(details: Details) -> Self {
        let mut raw = 0;
        let mut stored = 0;
        let formats = details
            .formats
            .into_iter()
            .map(|f| {
                raw += u128::from(f.raw_bytes);
                stored += u128::from(f.stored_bytes);
                (
                    f.name,
                    format!(
                        "{} B → {} B · {}",
                        f.raw_bytes, f.stored_bytes, f.compression
                    ),
                )
            })
            .collect();
        Self {
            app: details.source_app,
            title: details.source_title,
            created: time(details.created_at_ms),
            last_used: time(details.last_used_at_ms),
            sizes: format!("{raw} B → {stored} B"),
            formats,
        }
    }

    fn rows(&self) -> impl Iterator<Item = (&'static str, String)> + '_ {
        let value = |s: &Option<String>| s.clone().unwrap_or_else(|| t::unknown().into());
        [
            (t::source(), value(&self.app)),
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
pub fn build(db: &Reader, id: i64, original: bool, theme: &HighlightTheme) -> Result<Preview> {
    let mut details = db.details(id)?;
    let mut image = None;
    let mut dimensions = None;
    let mut image_error = None;
    let text = if details.kind == FormatKind::Image {
        match db.picture(id, (!original).then_some(720)) {
            Ok(picture) => {
                dimensions = Some((picture.width, picture.height));
                image = Some(render_image(picture.pixels));
            }
            Err(error) => image_error = Some(error),
        }
        std::mem::take(&mut details.ocr_text)
    } else {
        std::mem::take(&mut details.text)
    };
    Ok(Preview {
        id,
        image,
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
        body: Arc::new(Body::new(text, theme)),
        metadata: Metadata::new(details),
    })
}

fn language(text: &mut String) -> Option<&'static str> {
    let start = text.trim_start();
    if start.starts_with(['{', '['])
        && let Ok(pretty) = transform::apply(text, &[PasteTransform::PrettyJson])
    {
        *text = pretty;
        return Some("json");
    }
    snippet_language(start)
}

pub(super) fn snippet_language(start: &str) -> Option<&'static str> {
    let first = start
        .lines()
        .take(12)
        .find(|s| !s.trim().is_empty() && !s.starts_with("//") && !s.starts_with("# "))
        .unwrap_or(start);
    let prefix = first.split_whitespace().next()?.to_ascii_lowercase();
    match prefix.as_str() {
        "use" | "mod" | "fn" | "impl" | "pub" | "struct" | "enum" | "trait" | "let"
            if !first.contains("=>") =>
        {
            Some("rust")
        }
        "def" | "class" | "from" | "import" | "print" | "elif" => Some("python"),
        "export" | "var" | "let" | "const" | "function" | "document" | "async" => {
            Some("javascript")
        }
        "select" | "with" | "insert" | "update" | "create" | "delete" | "alter" | "drop" => {
            Some("sql")
        }
        _ if start.starts_with("print(") || start.starts_with("#!/usr/bin/env python") => {
            Some("python")
        }
        _ if start.starts_with("console.") || start.contains("=>") => Some("javascript"),
        _ if start.starts_with("#[") || start.starts_with("println!(") => Some("rust"),
        _ => None,
    }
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
    code: bool,
) -> impl Iterator<Item = (Range<usize>, usize)> {
    let columns = if code { 512 } else { 38 };
    let mut next = Some(start);
    std::iter::from_fn(move || {
        let start = next.take()?;
        let mut width = 0;
        for (offset, c) in text[start..].char_indices() {
            let advance = if c.is_ascii() { 1 } else { 2 };
            if c == '\n' || width + advance > columns {
                let end = start + offset + usize::from(c == '\n');
                next = Some(end);
                return Some((start..end, width));
            }
            width += advance;
        }
        Some((start..text.len(), width))
    })
}

struct Body {
    text: String,
    language: Option<&'static str>,
    blocks: Box<[usize]>,
    line_count: usize,
    widest: usize,
    styles: Vec<(Range<usize>, HighlightStyle)>,
}

impl Body {
    fn new(mut text: String, theme: &HighlightTheme) -> Self {
        // Bound parser work for large captures. All source bytes remain available to the list.
        let language = if text.len() <= 1024 * 1024 {
            language(&mut text)
        } else {
            None
        };
        let mut styles = Vec::new();
        if let Some(lang) = language {
            static REGISTER: Once = Once::new();
            REGISTER.call_once(|| {
                let registry = LanguageRegistry::singleton();
                registry.register(
                    "python",
                    &GrammarConfig::new(
                        "python",
                        tree_sitter_python::LANGUAGE.into(),
                        vec![],
                        tree_sitter_python::HIGHLIGHTS_QUERY,
                        "",
                        "",
                    ),
                );
                registry.register(
                    "javascript",
                    &GrammarConfig::new(
                        "javascript",
                        tree_sitter_javascript::LANGUAGE.into(),
                        vec![],
                        tree_sitter_javascript::HIGHLIGHT_QUERY,
                        "",
                        tree_sitter_javascript::LOCALS_QUERY,
                    ),
                );
            });
            let mut highlighter = SyntaxHighlighter::new(lang);
            let rope = Rope::from(text.as_str());
            if highlighter.update(None, &rope, Some(Duration::from_millis(150))) {
                styles = highlighter.styles(&(0..text.len()), theme);
                for (_, style) in &mut styles {
                    style.color = style
                        .color
                        .map(|color| syntax_color(color, theme.appearance.is_dark()));
                }
            }
        }
        let mut blocks = Vec::new();
        let mut line_count = 0usize;
        let mut widest = 0;
        let mut max_width = 0;
        for (row, width) in wrapped_lines(&text, 0, language.is_some()) {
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
            text,
            language,
            blocks: blocks.into_boxed_slice(),
            line_count,
            widest,
            styles,
        }
    }

    fn rows(&self, range: Range<usize>) -> impl Iterator<Item = Range<usize>> {
        // Seek once per viewport, then walk at most one partial block before it.
        let start = self
            .blocks
            .get(range.start / BLOCK_ROWS)
            .copied()
            .unwrap_or(self.text.len());
        wrapped_lines(&self.text, start, self.language.is_some())
            .skip(range.start % BLOCK_ROWS)
            .take(range.len().min(self.line_count.saturating_sub(range.start)))
            .map(|(row, _)| row)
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

    fn render(self: &Arc<Self>, id: i64, paths: bool) -> impl IntoElement + use<> {
        let body = Arc::clone(self);
        uniform_list(
            ("preview-lines", id as u64),
            self.line_count,
            move |range, _, _| {
                body.rows(range)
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
        .with_width_from_item(Some(self.widest))
        .w_full()
        .h(px((self.line_count.min(12) * 20) as f32))
        .flex_none()
        .text_size(px(13.))
        .when(self.language.is_some() || paths, |d| d.font(design::mono()))
    }
}

fn zoom_step(scale: f32, delta: f32) -> f32 {
    (scale * 2.0_f32.powf(delta / 320.)).clamp(0.125, 4.)
}

impl Preview {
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
        ui: &Sender<Message>,
        window: &mut Window,
        cx: &Context<QuickPasteWindow>,
    ) -> AnyElement {
        let theme = cx.theme();
        let id = self.id;
        let button = |label: &'static str, event: fn(i64) -> Message| {
            let ui = ui.clone();
            div()
                .id(label)
                .flex_none()
                .whitespace_nowrap()
                .cursor_pointer()
                .rounded(px(design::SMALL))
                .px(px(8.))
                .py(px(4.))
                .text_color(theme.primary)
                .hover(|s| s.bg(theme.list_active))
                .on_click(move |_, _, _| {
                    let _ = ui.try_send(event(id));
                })
                .child(label)
        };
        let height = (f32::from(window.viewport_size().height) * 0.4).clamp(128., 240.);
        let card = || {
            div()
                .flex_none()
                .rounded(px(design::CORNER))
                .bg(theme.popover)
                .border_1()
                .border_color(theme.border)
                .overflow_hidden()
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap(px(12.))
            .px(px(16.))
            .pb(px(16.))
            .text_size(px(12.))
            .text_color(theme.foreground)
            .when_some(self.image_error.as_ref(), |d, error| {
                d.child(div().text_color(theme.danger).child(t::image_failed(error)))
            })
            .when_some(self.color, |d, value| {
                let [r, g, b, a] = value.to_be_bytes();
                let hex = if a == 255 {
                    format!("#{:06X}", value >> 8)
                } else {
                    format!("#{value:08X}")
                };
                let literal = self.body.text.trim();
                let detail = if !literal.starts_with('#') {
                    literal.to_owned()
                } else if a == 255 {
                    format!("rgb({r}, {g}, {b})")
                } else {
                    format!("rgba({r}, {g}, {b}, {:.3})", f32::from(a) / 255.)
                };
                d.child(
                    card()
                        .p(px(12.))
                        .child(
                            div()
                                .rounded(px(design::SMALL))
                                .bg(checkerboard(theme.border, 8.))
                                .child(
                                    div().h(px(112.)).rounded(px(design::SMALL)).bg(rgba(value)),
                                ),
                        )
                        .child(
                            div()
                                .pt(px(12.))
                                .font(design::mono())
                                .flex()
                                .items_center()
                                .justify_between()
                                .flex_wrap()
                                .gap(px(design::GRID))
                                .child(hex)
                                .child(div().text_color(theme.muted_foreground).child(detail)),
                        ),
                )
            })
            .when_some(
                self.image.as_ref().zip(self.dimensions),
                |d, (image, (w, h))| {
                    let picture = img(image.clone())
                        .object_fit(ObjectFit::Contain)
                        .size_full()
                        .flex_none();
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
                                            if event.modifiers.control {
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
                            .overflow_scrollbar()
                            .id(("original", id as u64))
                            .into_any_element()
                    } else {
                        div()
                            .w_full()
                            .h(px(height))
                            .child(picture)
                            .into_any_element()
                    };
                    d.child(card().p(px(6.)).child(picture))
                        .child(
                            div()
                                .flex()
                                .flex_none()
                                .flex_wrap()
                                .gap(px(design::GRID))
                                .child(button(if self.original { t::fit() } else { "1:1" }, |_| {
                                    Message::ToggleZoom
                                }))
                                .child(button(t::popup::overlay(), Message::Pin))
                                .child(button(t::editor::save_image(), Message::SaveImage))
                                .child(button(t::recognize(), Message::Ocr))
                                .when(!self.body.text.is_empty(), |d| {
                                    d.child(button(t::copy_ocr(), Message::CopyOcr))
                                }),
                        )
                        .when(self.original, |d| {
                            d.child(
                                div()
                                    .text_color(theme.muted_foreground)
                                    .child(t::zoom(self.zoom * 100.)),
                            )
                        })
                },
            )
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
                        .p(px(12.))
                        .child(self.body.render(id, self.kind == FormatKind::Files)),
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
                            .child(div().font(design::mono()).child(value))
                    })),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_col()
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
            .overflow_y_scrollbar()
            .id(("preview", id as u64))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{Body, HighlightTheme, build, render_image};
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
        let theme = HighlightTheme::default_light();
        let json = build(&reader, ids[0], false, &theme)?;
        assert_eq!(json.body.language, Some("json"));
        assert_eq!(json.caption(), "JSON");
        assert!(
            json.body
                .styles
                .iter()
                .any(|(_, style)| style.color.is_some())
        );
        assert!(json.body.text.contains("\n  \"名称\": \"示例\""));
        for row in json.body.rows(0..json.body.line_count) {
            let _line = json.body.line(row);
        }
        let long = build(&reader, ids[1], false, &theme)?;
        assert_eq!(long.body.text, text);
        assert!(long.body.line_count > 1000);
        assert!(
            long.body
                .rows(0..long.body.line_count)
                .all(|r| text.is_char_boundary(r.start) && text.is_char_boundary(r.end))
        );
        let swatch = build(&reader, ids[2], false, &theme)?;
        assert_eq!(swatch.color, Some(0x00ff00ff));
        assert!(matches!(swatch.caption().as_str(), "Color" | "颜色"));
        assert_eq!(swatch.body.text, "hsl(120, 100%, 50%)");
        Ok(())
    }

    #[test]
    fn sparse_lines_cover_wraps_blank_rows_and_random_access() {
        let text = format!(
            "{}{}中🦀\r\n\n{}\n",
            "\n".repeat(127),
            "a".repeat(37),
            "字".repeat(19)
        );
        let body = Body::new(text, &HighlightTheme::default_dark());
        assert_eq!(body.line_count, 132);
        assert_eq!(body.widest, 130);
        assert_eq!(body.blocks.len(), 2);
        let rows = |range| body.rows(range).map(|r| &body.text[r]).collect::<Vec<_>>();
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
        let body = Body::new("\n".repeat(1 << 20), &HighlightTheme::default_dark());
        assert_eq!(body.line_count, (1 << 20) + 1);
        assert_eq!(body.blocks.len(), (1 << 13) + 1);
        assert_eq!(body.widest, 0);
        assert_eq!(
            body.rows((1 << 20)..body.line_count).next(),
            Some(body.text.len()..body.text.len())
        );
    }

    #[test]
    fn syntax_selection_handles_common_snippets_and_invalid_json() {
        let theme = HighlightTheme::default_dark();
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
