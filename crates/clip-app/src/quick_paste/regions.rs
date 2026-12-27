use super::*;
use gpui_kit::base::v_flex;

// The cache bounds, list measurement and visible controls share the same metrics.
#[derive(Clone, Copy, PartialEq)]
pub(super) struct Layout {
    pub small: bool,
    pub header: f32,
    pub scope: f32,
    pub filters: f32,
    pub footer: f32,
}

impl Layout {
    pub fn for_size(size: Size<Pixels>, preview: bool) -> Self {
        let (width, height) = clip_platform::geometry::logical_size((520, 360), preview);
        let small = size.width < px(width as f32) || size.height < px(height as f32);
        Self {
            small,
            header: if small { 48. } else { design::HEADER },
            scope: if small { 32. } else { 40. },
            filters: if small { 28. } else { 36. },
            footer: if small { 28. } else { design::FOOTER },
        }
    }

    pub fn row_height(self, density: Density) -> f32 {
        match (self.small, density) {
            (true, _) => 36.,
            (false, Density::Compact) => 40.,
            (false, Density::Standard) => design::ROW,
        }
    }

    pub fn placeholder(self) -> &'static str {
        if self.small {
            t::short_search()
        } else {
            t::search()
        }
    }
}

// Each region owns its GPUI frame cache. Selection, focus and command dispatch
// stay on the popup, so no child needs a synchronized copy of a history page.
pub(super) struct Regions {
    header: Entity<Region>,
    scope: Entity<Region>,
    list: Entity<Region>,
    preview: Entity<Region>,
    footer: Entity<Region>,
    secondary: Entity<Region>,
}

enum Section {
    Header,
    Scope,
    List,
    Preview,
    Footer,
    Secondary,
}

struct Region {
    owner: WeakEntity<QuickPasteWindow>,
    section: Section,
}

impl Render for Region {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.owner
            .update(cx, |v, cx| match self.section {
                Section::Header => v.header(window, cx).into_any_element(),
                Section::Scope => v_flex()
                    .size_full()
                    .children(v.filters(cx))
                    .child(v.breadcrumbs(cx))
                    .into_any_element(),
                Section::List => {
                    v.advance_wheel(window, cx);
                    v.list(window, cx)
                }
                Section::Preview => v.sidebar(window, cx),
                Section::Footer => v.footer(window, cx).w_full().into_any_element(),
                Section::Secondary => {
                    if v.settings.focus.is_none()
                        && let Some(edit) = &v.text_edit
                    {
                        v.text_edit_panel(edit, window, cx).into_any_element()
                    } else if v.private.open {
                        v.private_panel(cx).into_any_element()
                    } else {
                        v.settings_panel(cx).into_any_element()
                    }
                }
            })
            .unwrap_or_else(|_| div().into_any_element())
    }
}

impl Regions {
    pub fn new(cx: &mut Cx) -> Self {
        let owner = cx.weak_entity();
        let mut make = |section| {
            cx.new(|_| Region {
                owner: owner.clone(),
                section,
            })
        };
        Self {
            header: make(Section::Header),
            scope: make(Section::Scope),
            list: make(Section::List),
            preview: make(Section::Preview),
            footer: make(Section::Footer),
            secondary: make(Section::Secondary),
        }
    }

    pub fn secondary(&self, cx: &mut App) {
        cx.notify(self.secondary.entity_id());
    }

    pub fn list(&self, cx: &mut App) {
        cx.notify(self.list.entity_id());
    }
    pub fn preview(&self, cx: &mut App) {
        cx.notify(self.preview.entity_id());
    }
    pub fn scope(&self, cx: &mut App) {
        cx.notify(self.scope.entity_id());
    }
    pub fn footer(&self, cx: &mut App) {
        cx.notify(self.footer.entity_id());
    }

    pub fn chrome(&self, cx: &mut App) {
        cx.notify(self.header.entity_id());
        self.scope(cx);
        self.footer(cx);
    }

    pub fn selection(&self, cx: &mut App) {
        self.list(cx);
        self.preview(cx);
        self.footer(cx);
    }

    pub fn all(&self, cx: &mut App) {
        self.chrome(cx);
        self.list(cx);
        self.preview(cx);
    }

    pub fn compose(&self, v: &QuickPasteWindow, root: Div, cx: &Cx) -> Div {
        let shell = if v.text_edit.is_some() || v.private.open || v.settings.focus.is_some() {
            root.child(self.secondary.clone())
        } else {
            self.history(v, root, cx)
        };
        if v.panel.is_none() && !v.queue_panel {
            v.resize_edges(shell, cx)
        } else {
            shell
        }
    }

    fn history(&self, v: &QuickPasteWindow, root: Div, cx: &Cx) -> Div {
        let band = |height| {
            StyleRefinement::default()
                .w_full()
                .h(px(height))
                .flex_none()
        };
        let scope = v.layout.scope
            + if v.has_filters() {
                v.layout.filters
            } else {
                0.
            };
        // GPUI reuses cached paint but clears native caption hitboxes each frame.
        // Register the drag band outside the cache. Inputs and buttons occlude it.
        root.child(
            div()
                .w_full()
                .h(px(v.layout.header))
                .flex_none()
                .window_control_area(WindowControlArea::Drag)
                .child(self.header.clone().cached(band(v.layout.header))),
        )
        .child(self.scope.clone().cached(band(scope)))
        .children(v.guidance(cx))
        .children(v.import_progress(cx))
        .child(
            div()
                .flex()
                .flex_1()
                .min_h_0()
                .w_full()
                .child(v_flex().flex_1().min_w_0().h_full().child(
                    if v.wheel.is_some() || v.total == 0 {
                        self.list.clone().into_any_element()
                    } else {
                        self.list
                            .clone()
                            .cached(StyleRefinement::default().size_full())
                            .into_any_element()
                    },
                ))
                .when(v.preview_open && (v.total > 0 || v.replacing()), |d| {
                    d.child(
                        div()
                            .w(px(360.))
                            .max_w(relative(0.44))
                            .h_full()
                            .flex_none()
                            .child(
                                self.preview
                                    .clone()
                                    .cached(StyleRefinement::default().size_full()),
                            )
                            .with_animation("open-preview", design::transition(), |el, k| {
                                el.opacity(0.75 + k * 0.25)
                            }),
                    )
                }),
        )
        .child(self.footer.clone().cached(band(v.layout.footer)))
        .when(v.queue_panel, |el| el.child(v.queue_view(cx)))
        .when_some(v.panel.as_ref(), |el, panel| el.child(v.overlay(panel, cx)))
    }
}

#[cfg(test)]
mod tests {
    use super::{Density, Layout, px, t};
    use clip_platform::{Config, geometry::logical_size};

    #[test]
    fn compact_window_keeps_four_rows_and_preview_preserves_density() {
        for preview in [false, true] {
            let layout = |base| {
                let (w, h) = logical_size(base, preview);
                Layout::for_size(gpui_kit::size(px(w as f32), px(h as f32)), preview)
            };
            let mini = layout(Config::MIN_SIZE);
            let full = layout((520, 360));
            assert!(mini.small && !full.small);
            assert!(layout((519, 480)).small);
            assert!(layout((640, 359)).small);
            assert_eq!(mini.placeholder(), t::short_search());
            assert_eq!(full.placeholder(), t::search());
            let room = Config::MIN_SIZE.1 as f32 - mini.header - mini.scope - mini.footer - 2.;
            for density in [Density::Compact, Density::Standard] {
                let row = mini.row_height(density);
                assert!(room >= row * 4.);
                assert!(room - mini.filters >= row * 3.);
                assert!(row < full.row_height(density));
            }
        }
    }
}
