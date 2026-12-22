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

use crate::Message;

pub struct Preview {
    pub id: i64,
    pub image: Option<Arc<RenderImage>>,
    original: bool,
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
        (details.text, details.kind.as_str().to_owned())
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

struct Body {
    text: String,
    language: Option<&'static str>,
    starts: Vec<usize>,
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
        // Long single-line payloads also need virtualization. Split only at UTF-8 boundaries.
        let mut starts = vec![0];
        let mut widest = 0;
        let mut max_width = 0;
        let mut width = 0;
        let max_columns = if language.is_some() { 512 } else { 38 };
        for (i, c) in text.char_indices() {
            if c == '\n' {
                starts.push(i + 1);
                width = 0;
                continue;
            }
            let advance = if c.is_ascii() { 1 } else { 2 };
            if width + advance > max_columns {
                starts.push(i);
                width = 0;
            }
            width += advance;
            if width > max_width {
                max_width = width;
                widest = starts.len() - 1;
            }
        }
        Self {
            text,
            language,
            starts,
            widest,
            styles,
        }
    }

    fn line(&self, index: usize) -> StyledText {
        let start = self.starts[index];
        let end = self
            .starts
            .get(index + 1)
            .copied()
            .unwrap_or(self.text.len());
        let line = self.text[start..end].trim_end_matches(['\r', '\n']);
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

    fn render(self: &Arc<Self>, id: i64) -> impl IntoElement + use<> {
        let body = Arc::clone(self);
        uniform_list(
            ("preview-lines", id as u64),
            self.starts.len(),
            move |range, _, _| {
                range
                    .map(|i| {
                        div()
                            .h(px(20.))
                            .line_height(px(20.))
                            .whitespace_nowrap()
                            .child(body.line(i))
                    })
                    .collect()
            },
        )
        .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained)
        .with_width_from_item(Some(self.widest))
        .w_full()
        .h(px((self.starts.len().min(12) * 20) as f32))
        .flex_none()
        .text_size(px(13.))
        .when(self.language.is_some(), |d| d.font_family("Consolas"))
    }
}

impl Preview {
    pub fn render(&self, ui: &Sender<Message>, window: &mut Window, cx: &App) -> AnyElement {
        let theme = cx.theme();
        let id = self.id;
        let button = |label: &'static str, event: fn(i64) -> Message| {
            let ui = ui.clone();
            div()
                .id(label)
                .cursor_pointer()
                .rounded_md()
                .px(px(6.))
                .py(px(3.))
                .bg(theme.muted)
                .text_color(theme.blue)
                .hover(|s| s.bg(theme.list_active))
                .on_click(move |_, _, _| {
                    let _ = ui.try_send(event(id));
                })
                .child(label)
        };
        let scale = window.scale_factor();
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap(px(9.))
            .p(px(12.))
            .text_size(px(12.))
            .text_color(theme.foreground)
            .child(
                div()
                    .flex_none()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(self.caption.clone()),
            )
            .when_some(self.color, |d, value| {
                d.child(
                    div()
                        .h(px(76.))
                        .flex_none()
                        .rounded_md()
                        .border_1()
                        .border_color(theme.border)
                        .bg(rgba(value)),
                )
            })
            .when_some(
                self.image.as_ref().zip(self.dimensions),
                |d, (image, (w, h))| {
                    let picture = img(image.clone())
                        .object_fit(ObjectFit::Contain)
                        .flex_none();
                    let picture = if self.original {
                        div()
                            .w_full()
                            .h(px(214.))
                            .child(picture.w(px(w as f32 / scale)).h(px(h as f32 / scale)))
                            .overflow_scrollbar()
                            .id(("original", id as u64))
                            .into_any_element()
                    } else {
                        picture.w_full().h(px(180.)).into_any_element()
                    };
                    d.child(
                        div()
                            .flex_none()
                            .rounded_md()
                            .bg(theme.muted)
                            .overflow_hidden()
                            .child(picture),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .flex_wrap()
                            .gap(px(5.))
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
                d.child(self.body.render(id))
            })
            .child(div().flex_none().border_t_1().border_color(theme.border))
            .children(self.metadata.iter().map(|(key, value)| {
                div()
                    .flex()
                    .flex_none()
                    .flex_wrap()
                    .justify_between()
                    .gap(px(4.))
                    .text_size(px(12.))
                    .child(div().text_color(theme.muted_foreground).child(key.clone()))
                    .child(div().child(value.clone()))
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
        for i in 0..json.body.starts.len() {
            let _line = json.body.line(i);
        }
        let long = build(&reader, ids[1], false, &theme)?;
        assert_eq!(long.body.text, text);
        assert!(long.body.starts.len() > 1000);
        assert!(long.body.starts.iter().all(|&p| text.is_char_boundary(p)));
        let swatch = build(&reader, ids[2], false, &theme)?;
        assert_eq!(swatch.color, Some(0x00ff00ff));
        Ok(())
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
