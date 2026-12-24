use gpui_kit::*;
use std::sync::Arc;

/// The slot order follows preview::syntax::TokenKind. No per-token parsing or lookup.
#[derive(Clone)]
pub struct SyntaxPalette {
    pub dark: bool,
    pub styles: [HighlightStyle; 10],
}

impl SyntaxPalette {
    pub fn default_light() -> Arc<Self> {
        Arc::default()
    }

    pub fn default_dark() -> Arc<Self> {
        Arc::new(Self::from_colors(
            true,
            [
                0xafb7c6, 0x9edbb5, 0x9dc9f5, 0xe7c37e, 0xf9b98c, 0xd4aaf4, 0xffacb7, 0x84d7dc,
                0xacc5ff, 0xdce2ec,
            ],
        ))
    }

    fn from_colors(dark: bool, colors: [u32; 10]) -> Self {
        Self {
            dark,
            styles: colors.map(|color| HighlightStyle {
                color: Some(rgb(color).into()),
                ..Default::default()
            }),
        }
    }
}

impl Default for SyntaxPalette {
    fn default() -> Self {
        Self::from_colors(
            false,
            [
                0x52616b, 0x145b39, 0x1a4f85, 0x744a0c, 0x8a3f15, 0x713586, 0x963149, 0x08616a,
                0x274e9c, 0x323e50,
            ],
        )
    }
}

#[derive(Default, Clone)]
pub struct AppTheme {
    pub font_family: SharedString,
    pub mono_font_family: SharedString,
    pub highlight_theme: Arc<SyntaxPalette>,
    pub accent: Hsla,
    pub accent_foreground: Hsla,
    pub background: Hsla,
    pub blue: Hsla,
    pub border: Hsla,
    pub caret: Hsla,
    pub cyan: Hsla,
    pub danger: Hsla,
    pub danger_foreground: Hsla,
    pub foreground: Hsla,
    pub green: Hsla,
    pub info: Hsla,
    pub input: Hsla,
    pub list: Hsla,
    pub list_active: Hsla,
    pub list_active_border: Hsla,
    pub list_highlight_foreground: Hsla,
    pub list_hover: Hsla,
    pub magenta: Hsla,
    pub muted: Hsla,
    pub muted_foreground: Hsla,
    pub popover: Hsla,
    pub popover_foreground: Hsla,
    pub primary: Hsla,
    pub primary_active: Hsla,
    pub primary_foreground: Hsla,
    pub primary_hover: Hsla,
    pub red: Hsla,
    pub ring: Hsla,
    pub scrollbar_thumb: Hsla,
    pub scrollbar_thumb_hover: Hsla,
    pub secondary: Hsla,
    pub secondary_foreground: Hsla,
    pub selection: Hsla,
    pub success: Hsla,
    pub switch: Hsla,
    pub switch_thumb: Hsla,
    pub warning: Hsla,
}

impl Global for AppTheme {}

impl AppTheme {
    pub fn global(cx: &App) -> &Self {
        cx.global::<Self>()
    }
    pub fn is_dark(&self) -> bool {
        self.highlight_theme.dark
    }
}

pub trait ActiveTheme {
    fn theme(&self) -> &AppTheme;
}

impl ActiveTheme for App {
    fn theme(&self) -> &AppTheme {
        AppTheme::global(self)
    }
}
