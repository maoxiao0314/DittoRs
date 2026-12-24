use super::*;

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
                Section::Scope => div()
                    .size_full()
                    .flex()
                    .flex_col()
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
    pub fn new(cx: &mut Context<QuickPasteWindow>) -> Self {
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

    pub fn compose(&self, v: &QuickPasteWindow, root: Div, cx: &Context<QuickPasteWindow>) -> Div {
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

    fn history(&self, v: &QuickPasteWindow, root: Div, cx: &Context<QuickPasteWindow>) -> Div {
        let band = |height| {
            StyleRefinement::default()
                .w_full()
                .h(px(height))
                .flex_none()
        };
        let scope = if v.has_filters() { 76. } else { 40. };
        // GPUI reuses cached paint but clears native caption hitboxes each frame.
        // Register the drag band outside the cache. Inputs and buttons occlude it.
        root.child(
            div()
                .w_full()
                .h(px(design::HEADER))
                .flex_none()
                .window_control_area(WindowControlArea::Drag)
                .child(self.header.clone().cached(band(design::HEADER))),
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
                .child(div().flex().flex_col().flex_1().min_w_0().h_full().child(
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
        .child(self.footer.clone().cached(band(design::FOOTER)))
        .when(v.queue_panel, |el| el.child(v.queue_view(cx)))
        .when_some(v.panel.as_ref(), |el, panel| el.child(v.overlay(panel, cx)))
    }
}
