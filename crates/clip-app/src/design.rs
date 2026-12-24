use std::{borrow::Cow, sync::OnceLock, time::Duration};

use crate::ui::{AppTheme, Icon, theme::SyntaxPalette};
use clip_platform::{Colors, Config, ThemeMode};
use gpui_kit::{
    Animation, App, AssetSource, Font, FontFallbacks, FontFeatures, Hsla, Modifiers, SharedString,
    WindowAppearance,
    base::{ScrollbarStyles, ScrollbarTheme, Theme, ThemeAppearance},
    font, rgb,
};

gpui_kit::assets::icon_assets!(
    LucideAssets,
    [
        ArrowDown,
        ArrowUp,
        Asterisk,
        CaseSensitive,
        ChevronDown,
        ChevronLeft,
        ChevronRight,
        CircleAlert,
        CircleCheck,
        Close,
        Copy,
        Delete,
        Ellipsis,
        Eye,
        EyeOff,
        File,
        FileText,
        Folder,
        FolderOpen,
        Frame,
        GalleryVerticalEnd,
        Globe,
        HardDrive,
        Heart,
        Inbox,
        Maximize,
        Minus,
        Palette,
        PanelRight,
        Pause,
        Plus,
        Replace,
        Search,
        Settings,
        SquareTerminal,
        TriangleAlert,
        WholeWord,
    ]
);

macro_rules! app_icons {
    ($($variant:ident => $file:literal),* $(,)?) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum AppIcon { $($variant,)* }

        impl AppIcon {
            const ALL: &[Self] = &[$(Self::$variant,)*];

            pub const fn path(self) -> &'static str {
                match self {
                    $(Self::$variant => concat!("app-icons/", $file),)*
                }
            }

            const fn bytes(self) -> &'static [u8] {
                match self {
                    $(Self::$variant => include_bytes!(concat!("../../../assets/icons/", $file)),)*
                }
            }

            pub fn icon(self) -> Icon {
                Icon::empty().path(SharedString::new_static(self.path()))
            }
        }
    };
}

app_icons! {
    Braces => "braces.svg",
    Code => "code.svg",
    Database => "database.svg",
    Edit => "edit.svg",
    History => "history.svg",
    KeepOpen => "keep-open.svg",
    Link => "link.svg",
    Pin => "pin.svg",
    Queue => "queue.svg",
    Special => "special.svg",
    Text => "text.svg",
    Trash => "trash.svg",
    Vault => "vault.svg",
}

#[derive(Clone, Copy, Debug, Default)]
pub struct AppAssets;

impl AssetSource for AppAssets {
    fn load(&self, path: &str) -> gpui_kit::Result<Option<Cow<'static, [u8]>>> {
        if let Some(icon) = AppIcon::ALL.iter().find(|icon| icon.path() == path) {
            return Ok(Some(Cow::Borrowed(icon.bytes())));
        }
        LucideAssets.load(path)
    }

    fn list(&self, path: &str) -> gpui_kit::Result<Vec<SharedString>> {
        let mut items = LucideAssets.list(path)?;
        items.extend(
            AppIcon::ALL
                .iter()
                .map(|icon| icon.path())
                .filter(|name| name.starts_with(path))
                .map(SharedString::new_static),
        );
        Ok(items)
    }
}

pub fn primary_modifier(m: Modifiers) -> bool {
    if cfg!(target_os = "macos") {
        m.platform && !m.control
    } else {
        m.control && !m.platform
    }
}

pub const GRID: f32 = 4.;
pub const ROW: f32 = 50.;
pub const FOOTER: f32 = 34.;
pub const CORNER: f32 = 8.;
pub const SMALL: f32 = 6.;

pub fn transition() -> Animation {
    Animation::new(Duration::from_millis(105)).with_easing(|t| 1. - (1. - t).powi(3))
}

const UI: &[&str] = &[
    #[cfg(target_os = "macos")]
    "Helvetica Neue",
    #[cfg(target_os = "macos")]
    "PingFang SC",
    #[cfg(target_os = "linux")]
    "Noto Sans",
    #[cfg(target_os = "linux")]
    "DejaVu Sans",
    #[cfg(target_os = "linux")]
    "Noto Sans CJK SC",
    "Segoe UI Variable",
    "Segoe UI Variable Text",
    "Microsoft YaHei UI",
    "Segoe UI",
];
const MONO: &[&str] = &[
    #[cfg(target_os = "macos")]
    "Menlo",
    #[cfg(target_os = "macos")]
    "PingFang SC",
    "JetBrains Mono",
    #[cfg(target_os = "linux")]
    "DejaVu Sans Mono",
    #[cfg(target_os = "linux")]
    "Noto Sans Mono CJK SC",
    "Cascadia Mono",
    "Consolas",
    "Microsoft YaHei UI",
];

struct Fonts {
    ui: Font,
    mono: Font,
}

static FONTS: OnceLock<Fonts> = OnceLock::new();

fn stack(names: &[&'static str], installed: &[String]) -> Font {
    let family = names
        .iter()
        .copied()
        .find(|candidate| installed.iter().any(|s| s.eq_ignore_ascii_case(candidate)))
        .unwrap_or(names[0]);
    Font {
        fallbacks: Some(FontFallbacks::from_fonts(
            names
                .iter()
                .filter(|&&f| f != family)
                .map(|&f| f.to_owned())
                .collect(),
        )),
        ..font(family)
    }
}

pub fn ui() -> Font {
    FONTS
        .get()
        .map_or_else(|| stack(UI, &[]), |fonts| fonts.ui.clone())
}

pub fn mono() -> Font {
    FONTS
        .get()
        .map_or_else(|| stack(MONO, &[]), |fonts| fonts.mono.clone())
}

fn luminance(color: Hsla) -> f32 {
    let rgb = color.to_rgb();
    let [r, g, b] = [rgb.r, rgb.g, rgb.b].map(|v| {
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    });
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

fn accent_label(accent: Hsla) -> Hsla {
    // Compare the contrast ratios for the two label colors in linear sRGB.
    let dark = rgb(0x101720).into();
    let background = luminance(accent) + 0.05;
    if background / (luminance(dark) + 0.05) > 1.05 / background {
        dark
    } else {
        rgb(0xffffff).into()
    }
}

pub fn init(cx: &mut App) {
    gpui_kit::init(cx);
    cx.set_global(palette(Colors::default(), false));
}

pub fn apply(config: &Config, system: WindowAppearance, cx: &mut App) {
    let fonts = FONTS.get_or_init(|| {
        let installed = cx.text_system().all_font_names();
        crate::startup::mark("fonts");
        let mut mono = stack(MONO, &installed);
        mono.features = FontFeatures::disable_ligatures();
        Fonts {
            ui: stack(UI, &installed),
            mono,
        }
    });
    let dark = match config.theme {
        ThemeMode::System => matches!(
            system,
            WindowAppearance::Dark | WindowAppearance::VibrantDark
        ),
        ThemeMode::Light => false,
        ThemeMode::Dark => true,
    };
    let mut theme = palette(config.colors, dark);
    theme.font_family = fonts.ui.family.clone();
    theme.mono_font_family = fonts.mono.family.clone();
    let base = Theme::global_mut(cx);
    base.appearance = if dark {
        ThemeAppearance::Dark
    } else {
        ThemeAppearance::Light
    };
    base.tokens.colors.foreground = theme.foreground;
    base.tokens.colors.background = theme.background;
    base.scrollbar = ScrollbarTheme::new().with_styles(
        ScrollbarStyles::default()
            .thumb(|s| s.bg(theme.scrollbar_thumb))
            .thumb_hover(|s| s.bg(theme.scrollbar_thumb_hover))
            .thumb_active(|s| s.bg(theme.primary)),
    );
    cx.set_global(theme);
    cx.refresh_windows();
}

fn palette(colors: Colors, dark: bool) -> AppTheme {
    let mut c = AppTheme {
        highlight_theme: if dark {
            SyntaxPalette::default_dark()
        } else {
            SyntaxPalette::default_light()
        },
        ..Default::default()
    };
    let tone = |light, night| -> Hsla { rgb(if dark { night } else { light }).into() };
    let accent = colors
        .accent
        .map_or(tone(0x215cb3, 0x94bdff), |v| rgb(v.0).into());
    c.background = colors
        .background
        .map_or(tone(0xfcfcfd, 0x1c1e22), |v| rgb(v.0).into());
    c.foreground = colors
        .foreground
        .map_or(tone(0x1b1e26, 0xf1f2f6), |v| rgb(v.0).into());
    c.muted = colors
        .muted
        .map_or(tone(0xf3f5f8, 0x16181b), |v| rgb(v.0).into());
    c.muted_foreground = colors
        .muted_foreground
        .map_or(tone(0x565f6f, 0xafb5c0), |v| rgb(v.0).into());
    c.popover = if colors.background.is_some() {
        c.background
            .blend(c.foreground.opacity(if dark { 0.085 } else { 0.035 }))
    } else {
        tone(0xffffff, 0x292c31)
    };
    c.popover_foreground = c.foreground;
    c.border = colors
        .border
        .map_or(tone(0xe2e5eb, 0x33373e), |v| rgb(v.0).into());
    c.cyan = tone(0x087288, 0x71cee3);
    c.magenta = tone(0x854893, 0xd3a4eb);
    c.green = tone(0x12734e, 0x70d6ac);
    c.warning = tone(0x83530a, 0xf1c079);
    c.red = tone(0xb83242, 0xff939e);
    c.success = c.green;
    c.info = accent;
    c.danger = c.red;
    c.danger_foreground = tone(0xffffff, 0x211012);
    c.blue = accent;
    c.primary = accent;
    c.primary_foreground = accent_label(accent);
    c.primary_hover = accent.blend(c.foreground.opacity(0.08));
    c.primary_active = accent.blend(c.foreground.opacity(0.16));
    c.ring = accent;
    c.caret = accent;
    c.input = c.border;
    c.switch = tone(0x7c8492, 0x7b879b);
    c.switch_thumb = c.primary_foreground;
    c.list = c.background;
    c.list_hover = c
        .background
        .blend(c.foreground.opacity(if dark { 0.064 } else { 0.044 }));
    c.list_active = colors.selection.map_or_else(
        || {
            c.background
                .blend(accent.opacity(if dark { 0.145 } else { 0.092 }))
        },
        |v| rgb(v.0).into(),
    );
    c.accent = c.list_active;
    c.accent_foreground = c.foreground;
    c.secondary = c.muted;
    c.secondary_foreground = c.foreground;
    c.list_active_border = accent;
    c.list_highlight_foreground = accent;
    c.selection = accent.opacity(0.27);
    c.scrollbar_thumb = c.muted_foreground.opacity(0.34);
    c.scrollbar_thumb_hover = c.muted_foreground.opacity(0.62);
    c
}

#[cfg(all(test, windows))]
pub(super) fn check_contrast(cx: &App) {
    check_palette(AppTheme::global(cx));
}

#[cfg(test)]
fn check_palette(c: &AppTheme) {
    let contrast = |a, b| {
        let a = luminance(a) + 0.05;
        let b = luminance(b) + 0.05;
        a.max(b) / a.min(b)
    };
    for surface in [c.background, c.popover, c.muted, c.list_active] {
        for text in [
            c.foreground,
            c.muted_foreground,
            c.primary,
            c.success,
            c.warning,
        ] {
            assert!(
                contrast(text, surface) >= 4.5,
                "low contrast {text:?} on {surface:?}"
            );
        }
        assert!(contrast(c.ring, surface) >= 3.);
    }
    assert!(contrast(c.primary_foreground, c.primary) >= 4.5);
    assert_eq!(c.list_active_border, c.ring);
    assert!(contrast(c.switch, c.switch_thumb) >= 3.);
    assert!(contrast(c.switch, c.popover) >= 3.);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn popup_icons_are_available_without_the_build_directory() -> gpui_kit::Result<()> {
        use crate::ui::IconName;

        for icon in IconName::ALL {
            let bytes = AppAssets.load(icon.path())?;
            assert!(matches!(bytes, Some(Cow::Borrowed(svg)) if !svg.is_empty()));
        }
        for icon in AppIcon::ALL {
            let bytes = AppAssets.load(icon.path())?;
            assert!(matches!(bytes, Some(Cow::Borrowed(svg)) if !svg.is_empty()));
        }
        Ok(())
    }

    #[test]
    fn both_palettes_are_readable_on_each_surface() {
        for dark in [false, true] {
            let theme = palette(Colors::default(), dark);
            assert_eq!(theme.is_dark(), dark);
            check_palette(&theme);
            for style in theme.highlight_theme.styles {
                let foreground = luminance(style.color.unwrap()) + 0.05;
                for surface in [theme.background, theme.muted, theme.popover] {
                    let background = luminance(surface) + 0.05;
                    assert!(foreground.max(background) / foreground.min(background) >= 4.5);
                }
            }
        }
    }

    #[test]
    fn accent_labels_account_for_the_brightness_of_saturated_colors() {
        for (color, foreground) in [
            (0xffff00, 0x101720),
            (0x00ff00, 0x101720),
            (0x0000ff, 0xffffff),
            (0x305eca, 0xffffff),
            (0x94b6ff, 0x101720),
        ] {
            assert_eq!(accent_label(rgb(color).into()), Hsla::from(rgb(foreground)));
        }
    }

    #[test]
    fn font_selection_keeps_the_stack_order_when_jetbrains_is_absent() {
        let available = ["Consolas".into(), "Cascadia Mono".into()];
        let selected = stack(MONO, &available);
        assert_eq!(selected.family.as_ref(), "Cascadia Mono");
        assert!(
            selected
                .fallbacks
                .is_some_and(|f| f.fallback_list().contains(&"Microsoft YaHei UI".to_owned()))
        );
    }
}
