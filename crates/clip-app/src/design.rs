use std::sync::OnceLock;

use clip_win32::{Config, ThemeMode};
use gpui_kit::{
    App, Font, FontFallbacks, FontFeatures, Hsla, WindowAppearance,
    component::{Theme, ThemeMode as Appearance},
    font, px, rgb,
};

pub const GRID: f32 = 4.;
pub const ROW: f32 = 40.;
pub const FOOTER: f32 = 26.;
pub const CORNER: f32 = 8.;
pub const SMALL: f32 = 4.;

const UI: &[&str] = &[
    "Segoe UI Variable",
    "Segoe UI Variable Text",
    "Microsoft YaHei UI",
    "Segoe UI",
];
const MONO: &[&str] = &[
    "JetBrains Mono",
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

fn accent_label(accent: Hsla) -> Hsla {
    let luminance = |color: Hsla| {
        let rgb = color.to_rgb();
        let [r, g, b] = [rgb.r, rgb.g, rgb.b].map(|v| {
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        });
        0.2126 * r + 0.7152 * g + 0.0722 * b
    };
    // Compare the contrast ratios for the two label colors in linear sRGB.
    let dark = rgb(0x101720).into();
    let background = luminance(accent) + 0.05;
    if background / (luminance(dark) + 0.05) > 1.05 / background {
        dark
    } else {
        rgb(0xffffff).into()
    }
}

pub fn apply(config: &Config, system: WindowAppearance, cx: &mut App) {
    let fonts = FONTS.get_or_init(|| {
        let installed = cx.text_system().all_font_names();
        let mut mono = stack(MONO, &installed);
        mono.features = FontFeatures::disable_ligatures();
        Fonts {
            ui: stack(UI, &installed),
            mono,
        }
    });
    let mode = match config.theme {
        ThemeMode::System => system.into(),
        ThemeMode::Light => Appearance::Light,
        ThemeMode::Dark => Appearance::Dark,
    };
    let colors = config.colors;
    Theme::change(mode, None, cx);
    Theme::update(cx, |theme| {
        theme.font_family = fonts.ui.family.clone();
        theme.mono_font_family = fonts.mono.family.clone();
        theme.font_size = px(14.);
        theme.mono_font_size = px(13.);
        theme.radius = px(CORNER);
        theme.radius_lg = px(CORNER + GRID);
        let dark = mode.is_dark();
        let tone = |light, night| -> Hsla { rgb(if dark { night } else { light }).into() };
        let accent = colors
            .accent
            .map_or(tone(0x305eca, 0x94b6ff), |v| rgb(v.0).into());
        let c = &mut theme.colors;
        c.background = colors
            .background
            .map_or(tone(0xfafafc, 0x181a1f), |v| rgb(v.0).into());
        c.foreground = colors
            .foreground
            .map_or(tone(0x20232b, 0xe9ecf2), |v| rgb(v.0).into());
        c.muted = colors
            .muted
            .map_or(tone(0xeff1f5, 0x22252c), |v| rgb(v.0).into());
        c.muted_foreground = colors
            .muted_foreground
            .map_or(tone(0x5c6575, 0xa4adbd), |v| rgb(v.0).into());
        c.popover = if colors.background.is_some() {
            c.background
                .blend(c.foreground.opacity(if dark { 0.085 } else { 0.035 }))
        } else {
            tone(0xffffff, 0x2b2f38)
        };
        c.popover_foreground = c.foreground;
        c.border = colors
            .border
            .map_or(tone(0xdfe3eb, 0x353a44), |v| rgb(v.0).into());
        c.cyan = tone(0x087288, 0x71cee3);
        c.magenta = tone(0x854893, 0xd3a4eb);
        c.green = tone(0x12734e, 0x70d6ac);
        c.warning = tone(0x946011, 0xefbd70);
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
        c.list = c.background;
        c.list_hover = c.muted;
        c.list_active = colors.selection.map_or_else(
            || {
                c.background
                    .blend(accent.opacity(if dark { 0.16 } else { 0.10 }))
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
    });
}

#[cfg(test)]
mod tests {
    use super::*;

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
