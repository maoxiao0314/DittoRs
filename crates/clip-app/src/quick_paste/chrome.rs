use super::{ButtonStyle, Command, Message, Panel, QuickPasteWindow, action_button};
use crate::design::{self, CORNER, FOOTER, GRID, SMALL};
use clip_core::{
    model::FormatKind,
    query::{Query, Term},
};
use gpui_kit::{
    component::{ActiveTheme, Icon, IconName, Sizable, input::Input, tooltip::Tooltip},
    prelude::FluentBuilder as _,
    *,
};

fn filter_label(term: &Term) -> Option<String> {
    Some(match term {
        Term::Kind(kind) => format!("type:{}", kind.as_str()),
        Term::Group(name) => format!("group:{name}"),
        Term::Note(note) => format!("note:{note}"),
        Term::Alias(alias) => format!("alias:{alias}"),
        Term::Keep(keep) => format!("keep:{keep}"),
        Term::Pin(pin) => format!("pin:{pin}"),
        Term::App(app) => format!("app:{app}"),
        Term::File(file) => format!("file:{file}"),
        Term::Ocr(text) => format!("ocr:{text}"),
        Term::Text(_) => return None,
    })
}

impl QuickPasteWindow {
    pub(super) fn header(&self, window: &Window, cx: &Context<Self>) -> Div {
        let t = cx.theme();
        let focused = self.input.read(cx).focus_handle(cx).is_focused(window);
        let tool = |label: &'static str, icon: Icon, command: Command, selected: bool| {
            div()
                .id(label)
                .size(px(32.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(CORNER))
                .cursor_pointer()
                .text_color(t.muted_foreground)
                .when(selected, |el| el.bg(t.list_active).text_color(t.primary))
                .hover(|s| s.bg(t.muted).text_color(t.primary))
                .tooltip(move |window, cx| Tooltip::new(label).build(window, cx))
                .on_click(cx.listener(move |this, _, window, cx| this.execute(command, window, cx)))
                .child(icon.with_size(px(17.)))
        };
        let queued = self.queue.entries().len();
        div()
            .flex()
            .flex_none()
            .h(px(56.))
            .items_center()
            .gap(px(GRID))
            .px(px(12.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .flex_1()
                    .min_w_0()
                    .h(px(36.))
                    .rounded(px(CORNER))
                    .border_1()
                    .border_color(if focused { t.ring } else { t.border })
                    .bg(if focused { t.popover } else { t.muted })
                    .px(px(8.))
                    .gap(px(GRID))
                    .child(
                        Icon::new(IconName::Search)
                            .with_size(px(16.))
                            .text_color(if focused {
                                t.primary
                            } else {
                                t.muted_foreground
                            }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&self.input).appearance(false).cleanable(true)),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .w(px(GRID))
                    .h_full()
                    .window_control_area(WindowControlArea::Drag),
            )
            .when(
                self.filter.scope.alias.is_none() && self.search_error.is_none(),
                |header| {
                    header.child(tool(
                        "只看置顶   Ctrl+Shift+P",
                        Icon::empty().data(include_bytes!("../../../../assets/icons/pin.svg")),
                        Command::PinnedOnly,
                        self.filter.query.terms.contains(&Term::Pin(true)),
                    ))
                },
            )
            .child(tool(
                "分组   Ctrl+G",
                Icon::new(IconName::Folder),
                Command::Groups,
                self.group.is_some(),
            ))
            .child(
                tool(
                    "粘贴队列   Ctrl+Shift+Q",
                    Icon::empty().data(include_bytes!("../../../../assets/icons/queue.svg")),
                    Command::QueuePanel,
                    self.queue_panel,
                )
                .relative()
                .when(queued > 0, |d| {
                    d.child(
                        div()
                            .absolute()
                            .right(px(3.))
                            .top(px(3.))
                            .size(px(6.))
                            .rounded_full()
                            .bg(t.primary),
                    )
                }),
            )
            .child(tool(
                "保险库   Ctrl+Shift+L",
                Icon::empty().data(include_bytes!("../../../../assets/icons/vault.svg")),
                Command::Vault,
                self.private.open,
            ))
            .child(tool(
                "设置   Ctrl+,",
                Icon::new(IconName::Settings),
                Command::Settings,
                self.settings.focus.is_some(),
            ))
    }

    pub(super) fn filters(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let mut terms = self
            .filter
            .query
            .terms
            .iter()
            .enumerate()
            .filter_map(|(index, term)| filter_label(term).map(|label| (index, label)))
            .peekable();
        terms.peek()?;
        let t = cx.theme();
        let version = self.version;
        Some(
            div()
                .id("active-filters")
                .flex_none()
                .flex()
                .items_center()
                .gap(px(GRID))
                .px(px(12.))
                .h(px(28.))
                .overflow_x_scroll()
                .children(terms.map(|(index, label)| {
                    div()
                        .id(("filter", index))
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(px(GRID))
                        .h(px(22.))
                        .px(px(8.))
                        .rounded_full()
                        .bg(t.list_active)
                        .text_color(t.primary)
                        .hover(|s| s.bg(t.primary.opacity(0.22)))
                        .cursor_pointer()
                        .child(
                            div()
                                .max_w(px(172.))
                                .truncate()
                                .font(design::mono())
                                .text_size(px(12.))
                                .child(label),
                        )
                        .child(Icon::new(IconName::Close).with_size(px(12.)))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if this.version != version || this.input.read(cx).is_composing() {
                                return;
                            }
                            let value = this.input.read(cx).value();
                            if let Ok(query) = Query::remove_term(&value, index) {
                                this.set_query(query, window, cx);
                            }
                        }))
                }))
                .into_any_element(),
        )
    }

    fn hints(&self) -> &'static [(&'static str, &'static str)] {
        if self.queue_panel {
            &[
                ("↑↓", "选择"),
                ("Ctrl ↑↓", "调序"),
                ("Del", "清空"),
                ("Esc", "返回"),
            ]
        } else if let Some(panel) = &self.panel {
            match panel {
                Panel::Menu(_) => &[("↑↓", "选择操作"), ("Enter", "执行"), ("Esc", "返回")],
                Panel::Form(_, _) => &[("Enter", "确认"), ("Esc", "取消")],
            }
        } else if self.total == 0
            && (self.search_error.is_some()
                || !self.filter.query.terms.is_empty()
                || self.filter.scope.alias.is_some())
        {
            &[("Ctrl A", "全选搜索词"), ("Esc", "关闭")]
        } else if self.total == 0 {
            &[("Ctrl O", "导入"), ("Ctrl ,", "设置"), ("Esc", "关闭")]
        } else if !self.selection.ids.is_empty() {
            &[
                ("Enter", "合并"),
                ("Ctrl Shift Enter", "逆序"),
                ("Ctrl Q", "入队"),
                ("Esc", "关闭"),
            ]
        } else if self
            .get(self.selected)
            .is_some_and(|r| r.kind == FormatKind::Image)
        {
            &[
                ("Enter", "粘贴"),
                ("Ctrl I", "贴图"),
                ("Ctrl R", "识别"),
                ("F3", "预览"),
                ("Esc", "关闭"),
            ]
        } else if self.get(self.selected).is_some_and(|r| !r.kind.is_text()) {
            &[
                ("↑↓", "选择"),
                ("Enter", "粘贴"),
                ("Ctrl Enter", "仅复制"),
                ("Esc", "关闭"),
            ]
        } else if self.config.plain_text {
            &[
                ("Enter", "纯文本"),
                ("Alt Enter", "原样"),
                ("Ctrl Enter", "仅复制"),
                ("Esc", "关闭"),
            ]
        } else {
            &[
                ("↑↓", "选择"),
                ("Enter", "粘贴"),
                ("Shift Enter", "纯文本"),
                ("Ctrl Enter", "仅复制"),
                ("Esc", "关闭"),
            ]
        }
    }

    pub(super) fn footer(&self, width: Pixels, cx: &Context<Self>) -> Div {
        let t = cx.theme();
        let status = if self.paused {
            "已暂停".into()
        } else if self.pending.contains(&0) {
            "正在搜索…".into()
        } else if self.selection.waiting {
            "选择中…".into()
        } else if !self.selection.ids.is_empty() {
            format!("已选 {} 条", self.selection.ids.len())
        } else if !self.queue.entries().is_empty() {
            format!("队列 {} 条", self.queue.entries().len())
        } else if self.total == 0 {
            "0 条".into()
        } else {
            format!("{} / {} 条", self.selected + 1, self.total)
        };
        let hints = self.hints();
        let compact = width < px(540.);
        div()
            .flex()
            .items_center()
            .flex_none()
            .h(px(FOOTER))
            .px(px(12.))
            .gap(px(12.))
            .border_t_1()
            .border_color(t.border)
            .bg(t.muted.opacity(0.65))
            .text_color(t.muted_foreground)
            .text_size(px(11.))
            .line_height(px(16.))
            .window_control_area(WindowControlArea::Drag)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .size(px(6.))
                            .flex_none()
                            .rounded_full()
                            .bg(if self.paused { t.warning } else { t.success }),
                    )
                    .child(div().truncate().font(design::mono()).child(status)),
            )
            .children(
                hints
                    .iter()
                    .filter(|(k, _)| !compact || matches!(*k, "Enter" | "Esc" | "Ctrl O" | "↑↓"))
                    .map(|&(key, label)| {
                        div()
                            .flex()
                            .items_center()
                            .flex_none()
                            .gap(px(GRID))
                            .child(
                                div()
                                    .border_1()
                                    .border_color(t.border)
                                    .bg(t.background)
                                    .px(px(GRID))
                                    .rounded(px(SMALL))
                                    .text_color(t.foreground)
                                    .font(design::mono())
                                    .child(key),
                            )
                            .child(label)
                    }),
            )
    }

    pub(super) fn import_progress(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let summary = self.migration.summary()?;
        let t = cx.theme();
        Some(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(8.))
                .mx(px(12.))
                .my(px(GRID))
                .py(px(8.))
                .px(px(12.))
                .rounded(px(CORNER))
                .bg(t.list_active)
                .text_color(t.foreground)
                .text_size(px(12.))
                .child(
                    Icon::new(if self.migration.running {
                        IconName::HardDrive
                    } else {
                        IconName::CircleCheck
                    })
                    .with_size(px(16.))
                    .text_color(t.primary),
                )
                .child(div().flex_1().min_w_0().line_height(px(18.)).child(summary))
                .when(!self.migration.running, |d| {
                    d.child(
                        div()
                            .id("dismiss-import")
                            .cursor_pointer()
                            .p(px(GRID))
                            .rounded(px(SMALL))
                            .hover(|s| s.bg(t.muted))
                            .child(Icon::new(IconName::Close).with_size(px(14.)))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.migration.progress = None;
                                cx.notify();
                            })),
                    )
                })
                .into_any_element(),
        )
    }

    pub(super) fn empty(&self, cx: &Context<Self>) -> AnyElement {
        let t = cx.theme();
        let shell = div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .p(px(20.))
            .gap(px(12.))
            .text_size(px(13.))
            .text_color(t.muted_foreground);
        if self.pending.contains(&0) {
            return shell.into_any_element();
        }
        let fresh = self.empty_history();
        let candidate = self
            .migration
            .candidate
            .as_ref()
            .filter(|_| fresh && self.migration.progress.is_none());
        let (icon, title, detail) = if let Some(error) = &self.search_error {
            (IconName::CircleAlert, "请检查搜索条件", error.as_str())
        } else if self.migration.running && fresh {
            (
                IconName::HardDrive,
                "正在导入历史",
                "可以关闭窗口，导入将继续在后台运行",
            )
        } else if candidate.is_some() {
            (
                IconName::HardDrive,
                "发现本机 Ditto 历史",
                "请先退出 Ditto。导入只读访问源库，保留分组和原始格式。",
            )
        } else if self.paused && fresh {
            (
                IconName::Pause,
                "剪贴板监听已暂停",
                "从托盘菜单恢复监听后，新复制的内容会出现在这里",
            )
        } else if fresh {
            (
                IconName::Inbox,
                "从第一次复制开始",
                "复制文本、图片或文件，或从 Ditto 导入以往的记录",
            )
        } else if self.filter.scope.alias.is_some() {
            (
                IconName::Search,
                "没有匹配的别名",
                "用 F4 为常用条目设置快捷别名",
            )
        } else if self.filter.query.terms.is_empty() {
            (
                IconName::FolderOpen,
                "分组还是空的",
                "在全部历史中选择条目，按 Ctrl+M 移入分组",
            )
        } else {
            (
                IconName::Search,
                "没有匹配的记录",
                "试试更短的关键词，或按字段搜索，如 note:备注、alias:签名、keep:true",
            )
        };
        let button = |label| action_button(label, ButtonStyle::Normal, cx);
        shell
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .w_full()
                    .max_w(px(448.))
                    .gap(px(12.))
                    .when(candidate.is_some(), |d| {
                        d.p(px(20.))
                            .border_1()
                            .border_color(t.border)
                            .rounded(px(12.))
                            .bg(t.popover)
                    })
                    .child(Icon::new(icon).with_size(px(28.)).text_color(t.primary))
                    .child(
                        div()
                            .text_size(px(16.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.foreground)
                            .child(title),
                    )
                    .child(div().text_center().child(detail.to_owned()))
                    .when_some(candidate, |d, path| {
                        let path = path.clone();
                        let label = path.display().to_string();
                        d.child(
                            div()
                                .id("database-location")
                                .max_w_full()
                                .truncate()
                                .text_size(px(12.))
                                .font(design::mono())
                                .tooltip(move |window, cx| {
                                    Tooltip::new(label.clone()).build(window, cx)
                                })
                                .child(path.display().to_string()),
                        )
                    })
                    .when(!self.migration.running || !fresh, |d| {
                        d.child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .when_some(candidate, |d, path| {
                                    let path = path.clone();
                                    d.child(
                                        action_button("只读导入", ButtonStyle::Primary, cx)
                                            .on_click(cx.listener(move |this, _, _, _| {
                                                let _ = this.ui.try_send(Message::ImportDetected(
                                                    path.clone(),
                                                ));
                                            })),
                                    )
                                })
                                .child(if fresh {
                                    button(if candidate.is_some() {
                                        "选择其他数据库"
                                    } else {
                                        "选择 Ditto.db…"
                                    })
                                    .on_click(cx.listener(
                                        |this, _, window, cx| {
                                            this.execute(Command::Import, window, cx)
                                        },
                                    ))
                                } else {
                                    button("清除筛选").on_click(cx.listener(
                                        |this, _, window, cx| this.switch(None, window, cx),
                                    ))
                                }),
                        )
                    }),
            )
            .into_any_element()
    }
}
