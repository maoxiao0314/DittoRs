use super::{
    Command, Edit, Message, Paste, PasteMode, QuickPasteWindow, Sticky,
    actions::{TRANSFORMS, special},
};
use gpui_kit::{
    component::{ActiveTheme, input::Input, scroll::ScrollableElement},
    prelude::FluentBuilder as _,
    *,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum MenuKind {
    Browse,
    MoveItems,
    MoveGroup,
    Actions,
    Special,
}

pub(super) enum Panel {
    Menu(Menu),
    Form(Field, String),
}

pub(super) struct Menu {
    kind: MenuKind,
    choices: Vec<Choice>,
    cursor: usize,
    scroll: UniformListScrollHandle,
}

struct Choice {
    label: String,
    key: String,
    command: Command,
    depth: usize,
}

impl Choice {
    fn new(label: &str, key: &str, command: Command) -> Self {
        Self {
            label: label.into(),
            key: key.into(),
            command,
            depth: 0,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum Field {
    New(Option<i64>),
    Rename(i64),
    Delete(i64),
    Alias(i64),
    Hotkey(i64),
}

impl Field {
    fn title(self) -> &'static str {
        match self {
            Self::New(_) => "新建下级分组",
            Self::Rename(_) => "重命名当前分组",
            Self::Delete(_) => "删除当前分组？",
            Self::Alias(_) => "快捷别名 · QuickPasteText",
            Self::Hotkey(_) => "单条全局热键",
        }
    }

    fn edit(self, value: &str) -> Edit {
        let value = value.trim();
        let optional = || (!value.is_empty()).then(|| value.to_owned());
        match self {
            Self::New(parent) => Edit::Create(parent, value.into()),
            Self::Rename(id) => Edit::Rename(id, value.into()),
            Self::Delete(id) => Edit::Delete(id),
            Self::Alias(id) => Edit::Alias(id, optional()),
            Self::Hotkey(id) => Edit::Bind(id, optional()),
        }
    }
}

impl QuickPasteWindow {
    fn choices(&self, kind: MenuKind) -> Vec<Choice> {
        use Command::*;
        use MenuKind as M;
        use PasteMode::*;
        let entry = Choice::new;
        let mut rows = vec![];
        match kind {
            M::Browse | M::MoveItems | M::MoveGroup => {
                let root = if kind == M::Browse {
                    "全部历史"
                } else {
                    "根目录（移出分组）"
                };
                rows.push(entry(root, "", Open(None)));
                for (index, (group, depth)) in self.tree.rows.iter().enumerate() {
                    let key = if kind == M::Browse && index < 9 {
                        format!("Ctrl+Alt+{}", index + 1)
                    } else {
                        String::new()
                    };
                    rows.push(Choice {
                        label: format!("{}  #{}", group.name, group.id),
                        key,
                        command: Open(Some(group.id)),
                        depth: *depth + 1,
                    });
                }
            }
            M::Special => {
                for (index, (label, step)) in TRANSFORMS.iter().enumerate() {
                    rows.push(entry(label, &(index + 1).to_string(), special(*step)));
                }
            }
            M::Actions => {
                if let Some(row) = self.get(self.selected) {
                    if self.selection.ids.len() > 1 {
                        rows.push(entry(
                            "按选中顺序合并粘贴",
                            "Enter",
                            Choose(None, Paste::new(Original)),
                        ));
                        rows.push(entry(
                            "逆序合并粘贴",
                            "Ctrl+Shift+Enter",
                            Choose(
                                None,
                                Paste {
                                    reverse: true,
                                    ..Paste::new(Original)
                                },
                            ),
                        ));
                    } else {
                        rows.push(entry(
                            "原样粘贴全部格式",
                            "Alt+Enter",
                            Choose(None, Paste::new(AllFormats)),
                        ));
                    }
                    rows.push(entry("特殊粘贴  ›", "Ctrl+Shift+V", Special));
                    rows.push(entry("加入粘贴队列", "Ctrl+Q", QueueAdd));
                    if row.kind == super::FormatKind::Image {
                        rows.push(entry("钉到桌面", "Ctrl+I", PinImage));
                        rows.push(entry("原图 / 适应窗口", "Ctrl+0", Zoom));
                        rows.push(entry("重新识别文字", "Ctrl+R", Ocr));
                        rows.push(entry("复制 OCR 文字", "Ctrl+Shift+C", CopyOcr));
                    }
                    rows.push(entry(
                        "仅复制到系统剪贴板",
                        "Ctrl+Enter",
                        Choose(None, Paste::new(CopyOnly)),
                    ));
                    rows.push(entry("移动到分组  ›", "Ctrl+M", MoveItems));
                    rows.push(entry(
                        if row.sticky { "取消置顶" } else { "置顶" },
                        "Ctrl+T",
                        Pin,
                    ));
                    if row.sticky {
                        rows.push(entry("置顶顺序上移", "Ctrl+Shift+↑", ShiftPin(Sticky::Up)));
                        rows.push(entry(
                            "置顶顺序下移",
                            "Ctrl+Shift+↓",
                            ShiftPin(Sticky::Down),
                        ));
                    }
                    rows.push(entry(
                        if row.dont_auto_delete {
                            "允许自动清理"
                        } else {
                            "永不自动清理"
                        },
                        "Ctrl+D",
                        Keep,
                    ));
                    rows.push(entry("设置快捷别名", "F4", Alias));
                    rows.push(entry("设置单条热键", "F6", Hotkey));
                }
                rows.push(entry("侧栏预览", "F3", Preview));
                rows.push(entry("粘贴队列", "Ctrl+Shift+Q", QueuePanel));
                rows.push(entry("保险库与临时内容", "Ctrl+Shift+L", Vault));
                rows.push(entry("设置与备份", "Ctrl+,", Settings));
                rows.push(entry("切换分组  ›", "Ctrl+G", Groups));
                rows.push(entry("新建下级分组", "Ctrl+F7", New));
                if self.group.is_some() {
                    rows.push(entry("重命名当前组", "F2", Rename));
                    rows.push(entry("移动当前组  ›", "Ctrl+Shift+M", MoveGroup));
                    rows.push(entry("删除当前组", "Ctrl+Delete", Delete));
                }
                rows.push(entry("导入 Ditto.db…", "Ctrl+O", Import));
            }
        }
        rows
    }

    pub(super) fn menu(&mut self, kind: MenuKind, window: &mut Window, cx: &mut Context<Self>) {
        let choices = self.choices(kind);
        let cursor = if kind == MenuKind::Browse {
            choices
                .iter()
                .position(|e| e.command == Command::Open(self.group))
                .unwrap_or(0)
        } else {
            0
        };
        let scroll = UniformListScrollHandle::new();
        scroll.scroll_to_item(cursor, ScrollStrategy::Nearest);
        self.pending_choice = None;
        self.panel = Some(Panel::Menu(Menu {
            kind,
            choices,
            cursor,
            scroll,
        }));
        window.focus(&self.modal, cx);
        cx.notify();
    }

    pub(super) fn prompt(
        &mut self,
        field: Field,
        initial: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(field, Field::Delete(_)) {
            window.focus(&self.modal, cx);
        } else {
            self.editor.update(cx, |input, cx| {
                input.set_value(initial.clone(), window, cx);
                input.focus(window, cx);
                input.select_all(window, cx);
            });
        }
        self.panel = Some(Panel::Form(field, initial));
        cx.notify();
    }

    fn close_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.panel = None;
        self.focus(window, cx);
    }

    fn submit(&mut self, index: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(panel) = self.panel.take() else {
            return;
        };
        self.focus(window, cx);
        let edit = match panel {
            Panel::Form(field, _) => field.edit(&self.editor.read(cx).value()),
            Panel::Menu(menu) => {
                let Some(choice) = menu.choices.get(index.unwrap_or(menu.cursor)) else {
                    return;
                };
                match (menu.kind, choice.command) {
                    (MenuKind::MoveGroup, Command::Open(parent)) => {
                        let Some(id) = self.group else { return };
                        Edit::MoveGroup(id, parent)
                    }
                    (MenuKind::MoveItems, Command::Open(parent)) => {
                        let ids = self.ids();
                        self.selection.clear(self.selected);
                        Edit::MoveClips(ids, parent)
                    }
                    (_, command) => return self.execute(command, window, cx),
                }
            }
        };
        let _ = self.ui.try_send(Message::Edit(edit));
    }

    pub(super) fn panel_key(
        &mut self,
        key: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = key.key.as_str();
        if let Some(Panel::Form(field, _)) = &self.panel
            && !matches!(field, Field::Delete(_))
            && (self.editor.read(cx).is_composing() || !matches!(key, "enter" | "escape"))
        {
            return;
        }
        cx.stop_propagation();
        window.prevent_default();
        match key {
            "escape" => self.close_panel(window, cx),
            "enter" => self.submit(None, window, cx),
            _ => {
                let Some(Panel::Menu(menu)) = &mut self.panel else {
                    return;
                };
                match key {
                    "up" | "down" => {
                        let step = if key == "up" { -1 } else { 1 };
                        menu.cursor = menu
                            .cursor
                            .saturating_add_signed(step)
                            .min(menu.choices.len().saturating_sub(1));
                        menu.scroll
                            .scroll_to_item(menu.cursor, ScrollStrategy::Nearest);
                        cx.notify();
                    }
                    "left" if menu.kind == MenuKind::Special => {
                        self.menu(MenuKind::Actions, window, cx)
                    }
                    "right"
                        if menu
                            .choices
                            .get(menu.cursor)
                            .is_some_and(|c| c.command == Command::Special) =>
                    {
                        self.menu(MenuKind::Special, window, cx);
                    }
                    _ if menu.kind == MenuKind::Special => {
                        if let [digit @ b'1'..=b'9'] = key.as_bytes() {
                            self.submit(Some(usize::from(digit - b'1')), window, cx);
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    fn button(
        &self,
        label: &'static str,
        command: Command,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        div()
            .id(label)
            .cursor_pointer()
            .flex_none()
            .px(px(8.))
            .py(px(4.))
            .rounded(px(4.))
            .when(command == Command::Preview && self.preview_open, |d| {
                d.bg(cx.theme().list_active).text_color(cx.theme().blue)
            })
            .hover(|s| {
                s.bg(cx.theme().list_hover)
                    .text_color(cx.theme().foreground)
            })
            .on_click(cx.listener(move |this, _, window, cx| this.execute(command, window, cx)))
            .child(label)
    }

    pub(super) fn breadcrumbs(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let trail = self.tree.trail(self.group);
        let theme = cx.theme();
        let start = trail.len().saturating_sub(2);
        div()
            .flex()
            .items_center()
            .h(px(36.))
            .mb(px(4.))
            .border_b_1()
            .border_color(theme.border)
            .flex_none()
            .px(px(8.))
            .gap(px(4.))
            .text_size(px(12.))
            .text_color(theme.muted_foreground)
            .child(self.button("全部历史", Command::Open(None), cx))
            .when(start > 0, |el| {
                el.child(self.button("…", Command::Groups, cx))
            })
            .children(trail[start..].iter().map(|g| {
                let id = g.id;
                div()
                    .id(("crumb", id as u64))
                    .min_w_0()
                    .max_w(px(116.))
                    .truncate()
                    .px(px(4.))
                    .cursor_pointer()
                    .text_color(if Some(id) == self.group {
                        theme.blue
                    } else {
                        theme.muted_foreground
                    })
                    .on_click(
                        cx.listener(move |this, _, window, cx| this.switch(Some(id), window, cx)),
                    )
                    .child(format!("›  {}", g.name))
            }))
            .child(
                div()
                    .flex_1()
                    .h_full()
                    .window_control_area(WindowControlArea::Drag),
            )
            .when(self.total > 0, |el| {
                el.child(self.button("特殊粘贴", Command::Special, cx))
            })
            .when(self.total == 0, |el| {
                el.child(self.button("新建分组", Command::New, cx))
            })
            .child(self.button(
                if self.preview_open {
                    "收起预览"
                } else {
                    "预览"
                },
                Command::Preview,
                cx,
            ))
            .child(self.button("操作 ⋯", Command::Menu, cx))
    }

    fn menu_content(&self, menu: &Menu, cx: &Context<Self>) -> AnyElement {
        let title = match menu.kind {
            MenuKind::Browse => "切换分组",
            MenuKind::MoveItems => "将所选条目移动到",
            MenuKind::MoveGroup => "选择新的上级分组",
            MenuKind::Actions => "操作",
            MenuKind::Special => "特殊粘贴",
        };
        let theme = cx.theme();
        let list = uniform_list(
            "choices",
            menu.choices.len(),
            cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                let Some(Panel::Menu(menu)) = &this.panel else {
                    return Vec::new();
                };
                let theme = cx.theme();
                range
                    .filter_map(|i| {
                        let choice = menu.choices.get(i)?;
                        let prefix = if choice.depth == 0 {
                            String::new()
                        } else if choice.depth <= 8 {
                            "└  ".into()
                        } else {
                            format!("{} ›  ", choice.depth)
                        };
                        Some(
                            div()
                                .id(("choice", i))
                                .flex()
                                .items_center()
                                .h(px(32.))
                                .px(px(12.))
                                .gap(px(8.))
                                .rounded(px(crate::design::CORNER))
                                .cursor_pointer()
                                .when(i == menu.cursor, |el| {
                                    el.bg(theme.list_active).text_color(theme.blue)
                                })
                                .when(i != menu.cursor, |el| el.hover(|s| s.bg(theme.list_hover)))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.submit(Some(i), window, cx)
                                }))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .pl(px(12. * choice.depth.min(8) as f32))
                                        .child(format!("{prefix}{}", choice.label)),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.))
                                        .text_color(theme.muted_foreground)
                                        .font(crate::design::mono())
                                        .child(choice.key.clone()),
                                ),
                        )
                    })
                    .collect()
            }),
        )
        .track_scroll(&menu.scroll)
        .h(px((menu.choices.len().min(9) * 32) as f32));
        div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px(px(12.))
                    .py(px(4.))
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(theme.muted_foreground)
                            .child(format!(
                                "{} / {}    ↑ ↓  选择    ↵  确认    Esc  关闭",
                                menu.cursor + 1,
                                menu.choices.len()
                            )),
                    ),
            )
            .child(
                div()
                    .relative()
                    .child(list)
                    .vertical_scrollbar(&menu.scroll),
            )
            .into_any_element()
    }

    fn form_content(&self, field: Field, initial: &str, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let deleting = matches!(field, Field::Delete(_));
        let hint = match field {
            Field::Delete(_) => format!("删除「{initial}」后，子组和条目将保留在上一级。"),
            Field::New(_) | Field::Rename(_) => "同名分组按独立的路径和编号区分。".into(),
            Field::Alias(_) => "在搜索框输入 /q 和完整别名，按 Enter 粘贴。留空解绑。".into(),
            Field::Hotkey(_) => "例如 Ctrl+Alt+F10。按 Enter 保存，留空解绑。".into(),
        };
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .p(px(8.))
            .child(div().font_weight(FontWeight::SEMIBOLD).child(field.title()))
            .when(!deleting, |el| {
                el.child(Input::new(&self.editor).cleanable(true))
            })
            .child(
                div()
                    .text_color(theme.muted_foreground)
                    .text_size(px(12.))
                    .child(hint),
            )
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        div()
                            .id("cancel")
                            .px(px(12.))
                            .py(px(4.))
                            .rounded(px(crate::design::CORNER))
                            .cursor_pointer()
                            .hover(|s| s.bg(theme.muted))
                            .on_click(cx.listener(|this, _, w, cx| this.close_panel(w, cx)))
                            .child("取消"),
                    )
                    .child(
                        div()
                            .id("submit")
                            .px(px(12.))
                            .py(px(4.))
                            .rounded(px(crate::design::CORNER))
                            .cursor_pointer()
                            .bg(if deleting {
                                theme.danger
                            } else {
                                theme.primary
                            })
                            .text_color(if deleting {
                                theme.danger_foreground
                            } else {
                                theme.primary_foreground
                            })
                            .on_click(cx.listener(|this, _, w, cx| this.submit(None, w, cx)))
                            .child(if deleting { "确认删除" } else { "保存" }),
                    ),
            )
            .into_any_element()
    }

    pub(super) fn overlay(&self, panel: &Panel, cx: &Context<Self>) -> impl IntoElement + use<> {
        let content = match panel {
            Panel::Menu(menu) => self.menu_content(menu, cx),
            Panel::Form(field, initial) => self.form_content(*field, initial, cx),
        };
        let theme = cx.theme();
        div()
            .absolute()
            .inset_0()
            .occlude()
            .track_focus(&self.modal)
            .flex()
            .items_center()
            .justify_center()
            .bg(black().opacity(0.19))
            .child(
                div()
                    .w(px(368.))
                    .max_w_full()
                    .p(px(8.))
                    .rounded(px(12.))
                    .shadow_lg()
                    .bg(theme.popover)
                    .border_1()
                    .border_color(theme.border)
                    .text_size(px(13.))
                    .on_mouse_down_out(
                        cx.listener(|this, _, window, cx| this.close_panel(window, cx)),
                    )
                    .child(content),
            )
    }
}
