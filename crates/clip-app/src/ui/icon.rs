use gpui_kit::*;

// Keep the path table limited to the icons embedded by design::AppAssets.
macro_rules! icons {
    ($($variant:ident => $filename:literal),+ $(,)?) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum IconName { $($variant,)+ }
        impl IconName {
            #[cfg(test)]
            pub const ALL: &[Self] = &[$(Self::$variant,)+];
            pub const fn path(self) -> &'static str {
                match self { $(Self::$variant => concat!("icons/", $filename),)+ }
            }
        }
    };
}

icons! {
    ArrowDown => "arrow-down.svg",
    ArrowUp => "arrow-up.svg",
    Asterisk => "asterisk.svg",
    CaseSensitive => "case-sensitive.svg",
    CircleAlert => "circle-alert.svg",
    CircleCheck => "circle-check.svg",
    Close => "close.svg",
    Copy => "copy.svg",
    Delete => "delete.svg",
    Ellipsis => "ellipsis.svg",
    EyeOff => "eye-off.svg",
    FileText => "file-text.svg",
    Folder => "folder.svg",
    FolderOpen => "folder-open.svg",
    Frame => "frame.svg",
    GalleryVerticalEnd => "gallery-vertical-end.svg",
    Globe => "globe.svg",
    HardDrive => "hard-drive.svg",
    Heart => "heart.svg",
    Inbox => "inbox.svg",
    Maximize => "maximize.svg",
    Palette => "palette.svg",
    PanelRight => "panel-right.svg",
    Pause => "pause.svg",
    Plus => "plus.svg",
    Search => "search.svg",
    Settings => "settings.svg",
    SquareTerminal => "square-terminal.svg",
    TriangleAlert => "triangle-alert.svg",
}

#[derive(IntoElement, Default)]
pub struct Icon {
    path: SharedString,
    size: Option<Pixels>,
    color: Option<Hsla>,
}

impl Icon {
    pub fn new(name: IconName) -> Self {
        Self::empty().path(SharedString::new_static(name.path()))
    }

    pub fn empty() -> Self {
        Self::default()
    }

    pub fn path(mut self, path: impl Into<SharedString>) -> Self {
        self.path = path.into();
        self
    }

    pub fn with_size(mut self, size: Pixels) -> Self {
        self.size = Some(size);
        self
    }

    pub fn text_color(mut self, color: Hsla) -> Self {
        self.color = Some(color);
        self
    }

    fn svg(self, color: Hsla, size: Pixels) -> Svg {
        svg()
            .path(self.path)
            .flex_shrink_0()
            .size(self.size.unwrap_or(size))
            .text_color(self.color.unwrap_or(color))
    }
}

impl RenderOnce for Icon {
    fn render(self, window: &mut Window, _: &mut App) -> impl IntoElement {
        let inherited = window.text_style();
        self.svg(
            inherited.color,
            inherited.font_size.to_pixels(window.rem_size()),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{Icon, IconName};
    use gpui_kit::{Styled, px, rgb};

    #[test]
    fn uncolored_icons_inherit_the_button_foreground() {
        let icon = || Icon::new(IconName::Search);
        let inherited = rgb(0x234abc).into();
        let explicit = rgb(0x8f2639).into();
        let mut implicit = icon().svg(inherited, px(14.));
        assert_eq!(implicit.style().text.color, Some(inherited));
        let mut specific = icon().text_color(explicit).svg(inherited, px(14.));
        assert_eq!(specific.style().text.color, Some(explicit));
    }
}
