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

use crate::{Message, QuickPasteWindow, design};

pub struct Preview {
    pub id: i64,
    pub image: Option<Arc<RenderImage>>,
    original: bool,
    zoom: f32,
    paths: bool,
    dimensions: Option<(u32, u32)>,
    caption: String,
    color: Option<u32>,
    body: Arc<Body>,
    metadata: Vec<(String, String)>,
}

pub fn render_image(mut pixels: image::RgbaImage) -> Arc<RenderImage> {
    for pixel in pixels.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Arc::new(RenderImage::new([image::Frame::new(pixels)]))
}

fn time(ms: i64) -> String {
    Timestamp::from_millisecond(ms)
        .map(|t| {
            t.to_zoned_datetime(TimeZone::system())
                .strftime("%Y-%m-%d %H:%M:%S")
                .to_string()
        })
        .unwrap_or_else(|_| "未知".into())
}

fn metadata(details: &Details) -> Vec<(String, String)> {
    let mut rows = vec![
        (
            "来源".into(),
            details.source_app.clone().unwrap_or_else(|| "未知".into()),
        ),
        ("创建".into(), time(details.created_at_ms)),
        ("最近使用".into(), time(details.last_used_at_ms)),
    ];
    if let Some(title) = &details.source_title {
        rows.push(("窗口".into(), title.clone()));
    }
    let mut raw = 0;
    let mut stored = 0;
    for f in &details.formats {
        raw += f.raw_bytes;
        stored += f.stored_bytes;
    }
    rows.push((
        format!("{} 种格式", details.formats.len()),
        format!("{raw} B → {stored} B"),
    ));
    rows.extend(details.formats.iter().map(|f| {
        (
            f.name.clone(),
            format!(
                "{} B → {} B · {}",
                f.raw_bytes, f.stored_bytes, f.compression
            ),
        )
    }));
    rows
}

/// Run from the media worker, including all text shaping inputs and bitmap conversion.
pub fn build(db: &Reader, id: i64, original: bool, theme: &HighlightTheme) -> Result<Preview> {
    let details = db.details(id)?;
    let metadata = metadata(&details);
    let mut image = None;
    let mut dimensions = None;
    let (text, caption) = if details.kind == FormatKind::Image {
        let caption = match db.picture(id, (!original).then_some(720)) {
            Ok(picture) => {
                dimensions = Some((picture.width, picture.height));
                image = Some(render_image(picture.pixels));
                format!("{} × {} px", picture.width, picture.height)
            }
            Err(error) => format!("图片不可用 · {error}"),
        };
        (details.ocr_text, caption)
    } else {
        let label = match details.kind {
            FormatKind::Text => "文本",
            FormatKind::Files => "文件路径",
            FormatKind::Rtf => "RTF",
            FormatKind::Html => "HTML",
            _ => "自定义格式",
        };
        (details.text, label.to_owned())
    };
    let color = color::parse(&text);
    let body = Body::new(text, theme);
    let caption = body
        .language
        .filter(|_| dimensions.is_none())
        .map_or(caption, str::to_owned);
    Ok(Preview {
        id,
        image,
        original,
        zoom: 1.,
        paths: details.kind == FormatKind::Files,
        dimensions,
        caption,
        color,
        body: Arc::new(body),
        metadata,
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
                .cursor_pointer()
                .rounded(px(design::SMALL))
                .px(px(8.))
                .py(px(4.))
                .bg(theme.popover)
                .text_color(theme.blue)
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
            .px(px(12.))
            .pb(px(12.))
            .text_size(px(12.))
            .text_color(theme.foreground)
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_between()
                    .flex_wrap()
                    .gap(px(design::GRID))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .when(
                                self.dimensions.is_some() || self.body.language.is_some(),
                                |d| d.font(design::mono()),
                            )
                            .child(self.caption.clone()),
                    )
                    .when(self.original && self.image.is_some(), |d| {
                        d.child(
                            div()
                                .text_size(px(11.))
                                .text_color(theme.muted_foreground)
                                .child(format!("{:.0}% · Ctrl + 滚轮", self.zoom * 100.)),
                        )
                    }),
            )
            .when_some(self.color, |d, value| {
                let [r, g, b, a] = value.to_be_bytes();
                let hex = if a == 255 {
                    format!("#{:06X}", value >> 8)
                } else {
                    format!("#{value:08X}")
                };
                d.child(
                    card().child(div().h(px(88.)).bg(rgba(value))).child(
                        div()
                            .p(px(8.))
                            .font(design::mono())
                            .flex()
                            .items_center()
                            .justify_between()
                            .flex_wrap()
                            .gap(px(design::GRID))
                            .child(hex)
                            .child(
                                div()
                                    .text_color(theme.muted_foreground)
                                    .child(format!("rgb({r}, {g}, {b})")),
                            ),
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
                    d.child(card().child(picture)).child(
                        div()
                            .flex()
                            .flex_none()
                            .flex_wrap()
                            .gap(px(design::GRID))
                            .child(button(if self.original { "适应" } else { "1:1" }, |_| {
                                Message::ToggleZoom
                            }))
                            .child(button("贴图", Message::Pin))
                            .child(button("重新识别", Message::Ocr))
                            .when(!self.body.text.is_empty(), |d| {
                                d.child(button("复制 OCR", Message::CopyOcr))
                            }),
                    )
                },
            )
            .when(!self.body.text.is_empty(), |d| {
                d.when(self.image.is_some(), |d| {
                    d.child(div().text_color(theme.muted_foreground).child("识别文字"))
                })
                .child(card().p(px(8.)).child(self.body.render(id, self.paths)))
            })
            .child(div().flex_none().border_t_1().border_color(theme.border))
            .children(self.metadata.iter().map(|(key, value)| {
                div()
                    .flex()
                    .flex_none()
                    .flex_wrap()
                    .justify_between()
                    .gap(px(design::GRID))
                    .text_size(px(12.))
                    .child(div().text_color(theme.muted_foreground).child(key.clone()))
                    .child(div().font(design::mono()).child(value.clone()))
            }))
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
    use gpui_kit::Result;
    use image::{Rgba, RgbaImage};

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
