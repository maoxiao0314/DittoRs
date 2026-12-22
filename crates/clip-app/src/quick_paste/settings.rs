use super::QuickPasteWindow;
use crate::{Message, design, preferences::Change, settings::Archive};
use clip_core::privacy::SensitivePolicy;
use clip_win32::{Anchor, Hotkey, PasteKeys, ThemeMode};
use gpui_kit::{
    component::{
        ActiveTheme, Disableable,
        input::{Input, InputState},
        switch::Switch,
    },
    prelude::FluentBuilder as _,
    *,
};

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Tab {
    #[default]
    General,
    Paste,
    Privacy,
    Data,
}

const TABS: [(Tab, &str); 4] = [
    (Tab::General, "常规"),
    (Tab::Paste, "粘贴"),
    (Tab::Privacy, "隐私"),
    (Tab::Data, "数据"),
];
const KEYS: [(PasteKeys, &str); 3] = [
    (PasteKeys::CtrlV, "Ctrl+V"),
    (PasteKeys::CtrlShiftV, "Ctrl+Shift+V"),
    (PasteKeys::ShiftInsert, "Shift+Insert"),
];

enum Edit {
    Hotkey(&'static str),
    Rule {
        process: Option<String>,
        keys: PasteKeys,
        delay: Entity<InputState>,
    },
}

#[derive(Default)]
pub(super) struct Preferences {
    pub(super) focus: Option<FocusHandle>,
    tab: Tab,
    edit: Option<Edit>,
    revision: u64,
    saving: Option<u64>,
    startup: Option<bool>,
    confirming: bool,
    busy: Option<Archive>,
}

impl Preferences {
    pub(super) fn close(&mut self) {
        self.focus = None;
        self.confirming = false;
        self.edit = None;
        self.saving = None;
    }
}

fn row() -> Div {
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(12.))
        .min_h(px(32.))
        .flex_none()
}

fn sections() -> Div {
    div().flex().flex_col().flex_none().gap(px(12.))
}

fn group(title: &'static str, cx: &App) -> Div {
    let t = cx.theme();
    div()
        .flex()
        .flex_col()
        .flex_none()
        .gap(px(design::GRID))
        .bg(t.popover)
        .border_1()
        .border_color(t.border)
        .rounded(px(design::CORNER))
        .px(px(16.))
        .py(px(8.))
        .child(
            div()
                .text_size(px(12.))
                .text_color(t.muted_foreground)
                .font_weight(FontWeight::SEMIBOLD)
                .pb(px(4.))
                .child(title),
        )
}

fn hint(text: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .text_size(px(12.))
        .text_color(cx.theme().muted_foreground)
        .child(text.into())
}

fn control(id: &'static str, selected: bool, cx: &App) -> Stateful<Div> {
    let t = cx.theme();
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .h(px(28.))
        .px(px(8.))
        .rounded(px(design::SMALL))
        .text_size(px(12.))
        .when(selected, |el| {
            el.bg(t.list_active)
                .text_color(t.primary)
                .font_weight(FontWeight::SEMIBOLD)
        })
        .when(!selected, |el| {
            el.bg(t.muted)
                .text_color(t.foreground)
                .hover(|s| s.bg(t.list_active).text_color(t.primary))
        })
}

fn button(text: &'static str, cx: &App) -> Stateful<Div> {
    control(text, false, cx).child(text)
}

fn choices() -> Div {
    div().flex().items_center().gap(px(design::GRID))
}

impl QuickPasteWindow {
    pub(super) fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.panel = None;
        self.error = None;
        self.notice = None;
        self.pending_choice = None;
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        self.settings.focus = Some(focus);
        self.startup(None, cx);
    }

    fn close_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings.close();
        self.focus(window, cx);
    }

    fn startup(&mut self, enabled: Option<bool>, cx: &mut Context<Self>) {
        self.settings.startup = None;
        let _ = self.ui.try_send(Message::Startup(enabled));
        cx.notify();
    }

    pub fn startup_status(&mut self, result: clip_win32::Result<bool>, cx: &mut Context<Self>) {
        match result {
            Ok(value) => self.settings.startup = Some(value),
            Err(e) => self.warn(format!("无法访问启动项，{e}"), cx),
        }
        cx.notify();
    }

    pub fn archiving(&mut self, action: Option<Archive>, cx: &mut Context<Self>) {
        self.settings.busy = action;
        self.settings.confirming = false;
        self.error = None;
        self.notice = None;
        cx.notify();
    }

    fn archive(&mut self, action: Archive, cx: &mut Context<Self>) {
        if self.settings.busy.is_some() {
            return;
        }
        self.settings.tab = Tab::Data;
        if matches!(action, Archive::Restore) && !self.settings.confirming {
            self.settings.confirming = true;
        } else {
            self.settings.confirming = false;
            let _ = self.ui.try_send(Message::Archive(action));
        }
        cx.notify();
    }

    fn show_tab(&mut self, tab: Tab, window: &mut Window, cx: &mut Context<Self>) {
        self.settings.tab = tab;
        self.settings.confirming = false;
        self.settings.edit = None;
        self.settings.saving = None;
        if let Some(focus) = &self.settings.focus {
            window.focus(focus, cx);
        }
        cx.notify();
    }

    fn edit_preference(
        &mut self,
        edit: Edit,
        initial: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let input = match &edit {
            Edit::Rule {
                process: Some(_),
                delay,
                ..
            } => delay,
            _ => &self.editor,
        };
        input.update(cx, |input, cx| {
            input.set_value(initial, window, cx);
            input.focus(window, cx);
            input.select_all(window, cx);
        });
        self.settings.edit = Some(edit);
        cx.notify();
    }

    fn edit_rule(&mut self, process: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let rule = self.config.rule(process.as_deref().unwrap_or_default());
        let initial = if process.is_some() {
            rule.delay_ms.to_string()
        } else {
            String::new()
        };
        let delay = cx.new(|cx| InputState::new(window, cx).default_value("0"));
        self.edit_preference(
            Edit::Rule {
                process,
                keys: rule.keys,
                delay,
            },
            initial,
            window,
            cx,
        );
    }

    fn change_preference(&mut self, change: Change) -> u64 {
        self.settings.revision += 1;
        let id = self.settings.revision;
        let _ = self.ui.try_send(Message::Change(id, change));
        id
    }

    pub fn preference_saved(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings.saving == Some(id) {
            self.show_tab(self.settings.tab, window, cx);
        } else {
            cx.notify();
        }
    }

    pub fn preference_failed(&mut self, id: u64, cx: &mut Context<Self>) {
        if self.settings.saving == Some(id) {
            self.settings.saving = None;
            cx.notify();
        }
    }

    fn submit_preference(&mut self, cx: &mut Context<Self>) {
        if self.settings.saving.is_some() {
            return;
        }
        let value = self.editor.read(cx).value();
        let value = value.trim();
        let change = match &self.settings.edit {
            Some(Edit::Hotkey(name)) => {
                let Ok(shortcut) = value.parse::<Hotkey>() else {
                    return self.warn(
                        "组合键无效。请使用 Ctrl+Alt+Space 或 Alt+F8 等。".into(),
                        cx,
                    );
                };
                Change::Text(name, shortcut.to_string())
            }
            Some(Edit::Rule {
                process,
                keys,
                delay,
            }) => {
                let app = process.as_deref().unwrap_or(value);
                if app.is_empty() || app.contains(['/', '\\', ':', '\0']) {
                    return self.warn("请输入进程文件名，例如 Code.exe。".into(), cx);
                }
                if process.is_none()
                    && self
                        .config
                        .app_rules()
                        .any(|(name, _)| name.eq_ignore_ascii_case(app))
                {
                    return self.warn("已有该进程的规则，请在列表中点击按键组合编辑。".into(), cx);
                }
                let Ok(ms) = delay.read(cx).value().trim().parse::<u32>() else {
                    return self.warn("延迟须为非负整数，单位为毫秒。".into(), cx);
                };
                Change::Rule(app.to_owned(), *keys, ms)
            }
            None => return,
        };
        self.settings.saving = Some(self.change_preference(change));
        cx.notify();
    }

    pub(super) fn settings_key(
        &mut self,
        key: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let k = key.key.as_str();
        if let Some(edit) = &self.settings.edit {
            let delay = match edit {
                Edit::Rule { delay, .. } => Some(delay),
                _ => None,
            };
            if self.editor.read(cx).is_composing()
                || delay.is_some_and(|d| d.read(cx).is_composing())
            {
                return;
            }
            match k {
                "escape" => self.show_tab(self.settings.tab, window, cx),
                "enter" => self.submit_preference(cx),
                "tab"
                    if let Edit::Rule {
                        process: None,
                        delay,
                        ..
                    } = edit =>
                {
                    let input = if delay.read(cx).focus_handle(cx).is_focused(window) {
                        &self.editor
                    } else {
                        delay
                    };
                    input.update(cx, |input, cx| {
                        input.focus(window, cx);
                        input.select_all(window, cx)
                    });
                }
                _ => return,
            }
        } else {
            match k {
                "escape" if self.settings.confirming => self.show_tab(Tab::Data, window, cx),
                "escape" => self.close_settings(window, cx),
                "," if key.modifiers.control => self.close_settings(window, cx),
                _ if key.modifiers.modified() => return,
                "b" => self.archive(Archive::Export, cx),
                "r" if !self.settings.confirming => self.archive(Archive::Restore, cx),
                "enter" if self.settings.confirming => self.archive(Archive::Restore, cx),
                "left" | "right" => {
                    let index = self.settings.tab as usize;
                    let next = if k == "left" {
                        index + TABS.len() - 1
                    } else {
                        index + 1
                    };
                    self.show_tab(TABS[next % TABS.len()].0, window, cx);
                }
                _ => return,
            }
        }
        cx.stop_propagation();
        window.prevent_default();
    }

    fn options<T: Copy + PartialEq>(
        &self,
        key: &'static str,
        current: T,
        options: &[(T, &'static str, &'static str)],
        cx: &Context<Self>,
    ) -> Div {
        choices().children(options.iter().map(|&(value, id, label)| {
            control(id, value == current, cx)
                .child(label)
                .on_click(cx.listener(move |this, _, _, _| {
                    this.change_preference(Change::Text(key, id.into()));
                }))
        }))
    }

    fn toggle(
        &self,
        name: &'static str,
        key: &'static str,
        enabled: bool,
        cx: &Context<Self>,
    ) -> Div {
        row().child(name).child(
            Switch::new(key)
                .accessibility_label(name)
                .checked(enabled)
                .on_change(cx.listener(move |this, v: &bool, _, _| {
                    this.change_preference(Change::Toggle(key, *v));
                })),
        )
    }

    fn general(&self, cx: &Context<Self>) -> Div {
        let c = &self.config;
        let shortcut = |label: &'static str, name: &'static str, value: Hotkey| {
            row().child(label).child(
                control(name, false, cx)
                    .font(design::mono())
                    .child(value.to_string())
                    .on_click(cx.listener(move |this, _, w, cx| {
                        this.edit_preference(Edit::Hotkey(name), value.to_string(), w, cx)
                    })),
            )
        };
        sections()
            .child(
                group("窗口与外观", cx)
                    .child(row().child("主题").child(self.options(
                        "theme",
                        c.theme,
                        &[
                            (ThemeMode::System, "system", "跟随系统"),
                            (ThemeMode::Light, "light", "浅色"),
                            (ThemeMode::Dark, "dark", "深色"),
                        ],
                        cx,
                    )))
                    .child(row().child("弹出位置").child(self.options(
                        "anchor",
                        c.anchor,
                        &[
                            (Anchor::Caret, "caret", "光标"),
                            (Anchor::Mouse, "mouse", "鼠标"),
                            (Anchor::Center, "center", "居中"),
                            (Anchor::Last, "last", "上次位置"),
                        ],
                        cx,
                    )))
                    .child(self.toggle("失去焦点时隐藏", "hide_on_blur", c.hide_on_blur, cx))
                    .child(self.toggle("默认展开预览", "preview", c.preview, cx))
                    .child(
                        row().child("登录 Windows 时启动").child(
                            Switch::new("startup")
                                .accessibility_label("登录 Windows 时启动")
                                .checked(self.settings.startup == Some(true))
                                .disabled(self.settings.startup.is_none())
                                .on_change(
                                    cx.listener(|this, v: &bool, _, cx| this.startup(Some(*v), cx)),
                                ),
                        ),
                    ),
            )
            .child(
                group("全局快捷键", cx)
                    .child(shortcut("打开历史", "hotkey", c.hotkey))
                    .child(shortcut("粘贴队列下一条", "queue_hotkey", c.queue_hotkey)),
            )
    }

    fn paste_preferences(&self, cx: &Context<Self>) -> Div {
        let c = &self.config;
        let default = clip_win32::Config::default();
        sections()
            .child(
                group("默认粘贴", cx)
                    .child(self.toggle("默认使用纯文本", "plain_text", c.plain_text, cx))
                    .child(hint(
                        "图片和文件仍使用原始格式。按 Alt+Enter 可临时粘贴全部格式。",
                        cx,
                    )),
            )
            .child(
                group("按目标进程粘贴", cx)
                    .child(
                        row().child(hint("选择右侧按键组合调整规则。", cx)).child(
                            button("添加规则", cx).on_click(
                                cx.listener(|this, _, w, cx| this.edit_rule(None, w, cx)),
                            ),
                        ),
                    )
                    .children(c.app_rules().map(|(app, rule)| {
                        let name = app.to_owned();
                        let edit = name.clone();
                        let builtin = default
                            .app_rules()
                            .any(|(key, _)| key.eq_ignore_ascii_case(app));
                        let label = match rule.keys {
                            PasteKeys::CtrlV => "Ctrl+V",
                            PasteKeys::CtrlShiftV => "Ctrl+Shift+V",
                            PasteKeys::ShiftInsert => "Shift+Insert",
                        };
                        row()
                            .id(SharedString::from(name.clone()))
                            .border_t_1()
                            .border_color(cx.theme().border)
                            .child(
                                div()
                                    .font(design::mono())
                                    .text_size(px(12.))
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .child(name.clone()),
                            )
                            .child(
                                control("edit-rule", false, cx)
                                    .font(design::mono())
                                    .child(format!("{label}  ·  {} ms", rule.delay_ms))
                                    .on_click(cx.listener(move |this, _, w, cx| {
                                        this.edit_rule(Some(edit.clone()), w, cx)
                                    })),
                            )
                            .child(button(if builtin { "还原" } else { "移除" }, cx).on_click(
                                cx.listener(move |this, _, _, _| {
                                    this.change_preference(Change::ResetRule(name.clone()));
                                }),
                            ))
                    })),
            )
    }

    fn privacy_preferences(&self, cx: &Context<Self>) -> Div {
        let c = &self.config;
        let help = match c.sensitive_policy {
            SensitivePolicy::Skip => "检测到凭据时跳过捕获，不写入历史。".to_owned(),
            SensitivePolicy::Ephemeral => {
                format!("仅在内存保留 {} 秒，到期清除。", c.ephemeral_ttl.as_secs())
            }
            SensitivePolicy::Vault => format!(
                "请先按 Ctrl+Shift+L 创建保险库。空闲 {} 秒后自动上锁。",
                c.vault_timeout.as_secs()
            ),
        };
        sections()
            .child(
                group("敏感内容", cx)
                    .child(row().child("检测到凭据时").child(self.options(
                        "sensitive_policy",
                        c.sensitive_policy,
                        &[
                            (SensitivePolicy::Skip, "skip", "跳过"),
                            (SensitivePolicy::Ephemeral, "ephemeral", "内存暂存"),
                            (SensitivePolicy::Vault, "vault", "加密保险库"),
                        ],
                        cx,
                    )))
                    .child(hint(help, cx))
                    .child(hint(
                        "仅检查新复制的文本，无法保证识别所有凭据。导入的历史与图片不会自动加密。",
                        cx,
                    )),
            )
            .child(
                group("图片识别", cx)
                    .child(self.toggle("自动识别新图片中的文字", "ocr_enabled", c.ocr_enabled, cx))
                    .child(hint(
                        "使用本机 Windows OCR。关闭后仍可按 Ctrl+R 识别单张图片。",
                        cx,
                    )),
            )
    }

    fn data_preferences(&self, cx: &Context<Self>) -> Div {
        let p = &self.settings;
        sections()
            .child(
                group("迁移 Ditto 历史", cx)
                    .child(row().child("选择已关闭的 Ditto.db 或离线备份").map(|el| {
                        if self.migration.running {
                            el.child(hint("正在导入…", cx))
                        } else {
                            el.child(button("只读导入", cx).on_click(cx.listener(
                                |this, _, _, _| {
                                    let _ = this.ui.try_send(Message::Import);
                                },
                            )))
                        }
                    }))
                    .child(hint(
                        self.migration
                            .summary()
                            .unwrap_or_else(|| "保留分组和原始格式，导入不会修改源文件。".into()),
                        cx,
                    )),
            )
            .child(
                group("备份与恢复", cx)
                    .child(hint(
                        "包含配置、历史、原始载荷和加密保险库。普通历史未加密，请妥善保管。",
                        cx,
                    ))
                    .map(|el| match p.busy {
                        Some(Archive::Export) => el.child("正在导出并校验…"),
                        Some(Archive::Restore) => el.child("正在校验备份并准备重启…"),
                        None if p.confirming => el
                            .child(
                                div()
                                    .text_color(cx.theme().warning)
                                    .child("仅选择可信的 .tar。恢复后重启并切换目录，原数据保留。"),
                            )
                            .child(
                                choices()
                                    .child(button("取消  Esc", cx).on_click(cx.listener(
                                        |this, _, w, cx| this.show_tab(Tab::Data, w, cx),
                                    )))
                                    .child(button("选择备份并重启  ↵", cx).on_click(cx.listener(
                                        |this, _, _, cx| this.archive(Archive::Restore, cx),
                                    ))),
                            ),
                        None => el.child(
                            choices()
                                .child(button("导出备份  B", cx).on_click(
                                    cx.listener(|this, _, _, cx| this.archive(Archive::Export, cx)),
                                ))
                                .child(button("恢复备份  R", cx).on_click(cx.listener(
                                    |this, _, _, cx| this.archive(Archive::Restore, cx),
                                ))),
                        ),
                    }),
            )
    }

    fn preference_editor(&self, edit: &Edit, cx: &Context<Self>) -> Div {
        let input = |field: &Entity<InputState>| {
            div().flex_1().min_w_0().font(design::mono()).child(
                Input::new(field)
                    .cleanable(true)
                    .disabled(self.settings.saving.is_some()),
            )
        };
        let body = match edit {
            Edit::Hotkey(name) => group(
                if *name == "hotkey" {
                    "打开历史"
                } else {
                    "粘贴队列下一条"
                },
                cx,
            )
            .child(row().child("快捷键").child(input(&self.editor)))
            .child(hint(
                "输入组合键，例如 Ctrl+Alt+Space 或 Alt+F8。若按键已被占用，将保留原设置。",
                cx,
            )),
            Edit::Rule {
                process,
                keys,
                delay,
            } => group("粘贴规则", cx)
                .child(row().child("进程名").map(|row| {
                    match process {
                        Some(name) => row.child(
                            div()
                                .font(design::mono())
                                .min_w_0()
                                .truncate()
                                .child(name.clone()),
                        ),
                        None => row.child(input(&self.editor)),
                    }
                }))
                .child(row().child("粘贴按键").child(choices().children(KEYS.map(
                    |(value, label)| {
                        control(label, value == *keys, cx)
                            .font(design::mono())
                            .child(label)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if this.settings.saving.is_none()
                                    && let Some(Edit::Rule { keys, .. }) = &mut this.settings.edit
                                {
                                    *keys = value;
                                    cx.notify();
                                }
                            }))
                    },
                ))))
                .child(row().child("粘贴前延迟").child(input(delay)).child("ms"))
                .child(hint(
                    "仅填进程文件名，如 Code.exe。保留该进程已有的捕获防抖设置。",
                    cx,
                )),
        };
        body.child(
            choices()
                .mt(px(8.))
                .justify_end()
                .child(button("取消  Esc", cx).on_click(
                    cx.listener(|this, _, w, cx| this.show_tab(this.settings.tab, w, cx)),
                ))
                .child(
                    control("save-preference", true, cx)
                        .child(if self.settings.saving.is_some() {
                            "正在保存…"
                        } else {
                            "保存  ↵"
                        })
                        .on_click(cx.listener(|this, _, _, cx| this.submit_preference(cx))),
                ),
        )
    }

    pub(super) fn settings_panel(&self, cx: &Context<Self>) -> AnyElement {
        let t = cx.theme();
        let p = &self.settings;
        let body = if let Some(edit) = &p.edit {
            self.preference_editor(edit, cx)
        } else {
            match p.tab {
                Tab::General => self.general(cx),
                Tab::Paste => self.paste_preferences(cx),
                Tab::Privacy => self.privacy_preferences(cx),
                Tab::Data => self.data_preferences(cx),
            }
        };
        div()
            .id("preferences")
            .absolute()
            .inset_0()
            .occlude()
            .overflow_hidden()
            .when_some(p.focus.as_ref(), |el, f| el.track_focus(f))
            .font(design::ui())
            .flex()
            .flex_col()
            .bg(t.background)
            .text_color(t.foreground)
            .text_size(px(13.))
            .child(
                row()
                    .h(px(52.))
                    .px(px(16.))
                    .border_b_1()
                    .border_color(t.border)
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(16.))
                            .child("设置"),
                    )
                    .when(p.edit.is_none(), |el| {
                        el.child(choices().children(TABS.map(|(tab, label)| {
                            control(label, p.tab == tab, cx).child(label).on_click(
                                cx.listener(move |this, _, w, cx| this.show_tab(tab, w, cx)),
                            )
                        })))
                    })
                    .child(
                        button("返回  Esc", cx).on_click(cx.listener(|this, _, w, cx| {
                            if this.settings.edit.is_some() || this.settings.confirming {
                                this.show_tab(this.settings.tab, w, cx)
                            } else {
                                this.close_settings(w, cx)
                            }
                        })),
                    ),
            )
            .child(
                div()
                    .id((
                        "settings-content",
                        if p.edit.is_some() {
                            TABS.len()
                        } else {
                            p.tab as usize
                        },
                    ))
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(div().p(px(16.)).child(body)),
            )
            .when(p.edit.is_none(), |el| {
                el.child(
                    row()
                        .border_t_1()
                        .border_color(t.border)
                        .px(px(16.))
                        .h(px(design::FOOTER))
                        .min_h(px(design::FOOTER))
                        .child(hint("← →  切换分区", cx))
                        .child(
                            button("定位 config.toml", cx)
                                .h(px(20.))
                                .text_size(px(11.))
                                .font(design::mono())
                                .on_click(cx.listener(|this, _, _, _| {
                                    let _ = this.ui.try_send(Message::RevealConfig);
                                })),
                        ),
                )
            })
            .into_any_element()
    }
}
