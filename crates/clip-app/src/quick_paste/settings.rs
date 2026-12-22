use super::QuickPasteWindow;
use crate::{Message, settings::Archive};
use gpui_kit::{
    component::{ActiveTheme, Disableable, switch::Switch},
    prelude::FluentBuilder as _,
    *,
};

#[derive(Default)]
pub(super) struct Preferences {
    pub(super) focus: Option<FocusHandle>,
    startup: Option<bool>,
    confirming: bool,
    busy: Option<Archive>,
}

impl Preferences {
    pub(super) fn close(&mut self) {
        self.focus = None;
        self.confirming = false;
    }
}

impl QuickPasteWindow {
    pub(super) fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.panel = None;
        self.error = None;
        self.notice = None;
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
        if matches!(action, Archive::Restore) && !self.settings.confirming {
            self.settings.confirming = true;
            cx.notify();
        } else {
            let _ = self.ui.try_send(Message::Archive(action));
        }
    }

    pub(super) fn settings_key(
        &mut self,
        key: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match key.key.as_str() {
            "escape" if self.settings.confirming => {
                self.settings.confirming = false;
                cx.notify();
            }
            "escape" | "," => self.close_settings(window, cx),
            "b" => self.archive(Archive::Export, cx),
            "r" if !self.settings.confirming => self.archive(Archive::Restore, cx),
            "enter" if self.settings.confirming => self.archive(Archive::Restore, cx),
            _ => return,
        }
        cx.stop_propagation();
        window.prevent_default();
    }

    pub(super) fn settings_panel(&self, cx: &Context<Self>) -> AnyElement {
        let t = cx.theme();
        let p = &self.settings;
        let row = || div().flex().items_center().justify_between().gap(px(12.));
        let hint = |text| {
            div()
                .text_color(t.muted_foreground)
                .text_size(px(12.))
                .child(text)
        };
        let button = |label: &'static str| {
            div()
                .id(label)
                .cursor_pointer()
                .px(px(12.))
                .py(px(7.))
                .rounded(px(6.))
                .bg(t.muted)
                .hover(|s| s.bg(t.list_active))
                .child(label)
        };
        let restore = if p.confirming {
            "选择备份并重启  ↵"
        } else {
            "恢复备份  R"
        };
        div()
            .absolute()
            .inset_0()
            .occlude()
            .when_some(p.focus.as_ref(), |el, focus| el.track_focus(focus))
            .flex()
            .flex_col()
            .p(px(20.))
            .gap(px(14.))
            .bg(t.background)
            .text_color(t.foreground)
            .text_size(px(13.))
            .child(
                row()
                    .child(
                        div()
                            .text_size(px(18.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("设置与备份"),
                    )
                    .child(button("返回  Esc").on_click(
                        cx.listener(|this, _, window, cx| this.close_settings(window, cx)),
                    )),
            )
            .child(
                row().child("登录 Windows 时启动 DittoRS").child(
                    Switch::new("startup")
                        .checked(p.startup == Some(true))
                        .disabled(p.startup.is_none())
                        .on_change(
                            cx.listener(|this, value: &bool, _, cx| this.startup(Some(*value), cx)),
                        ),
                ),
            )
            .child(
                row()
                    .child("主题、热键与隐私策略")
                    .child(
                        button("定位 config.toml").on_click(cx.listener(|this, _, _, _| {
                            let _ = this.ui.try_send(Message::RevealConfig);
                        })),
                    ),
            )
            .child(
                div()
                    .pt(px(14.))
                    .border_t_1()
                    .border_color(t.border)
                    .child("完整备份"),
            )
            .child(hint(
                "包含配置、历史快照、原始载荷和加密保险库。普通历史未加密，请妥善保管。",
            ))
            .map(|el| match p.busy {
                Some(Archive::Export) => el.child("正在导出并校验…"),
                Some(Archive::Restore) => el.child("正在校验备份并准备重启…"),
                None => el.child(
                    div()
                        .flex()
                        .gap(px(10.))
                        .child(button("导出备份  B").on_click(
                            cx.listener(|this, _, _, cx| this.archive(Archive::Export, cx)),
                        ))
                        .child(button(restore).on_click(
                            cx.listener(|this, _, _, cx| this.archive(Archive::Restore, cx)),
                        )),
                ),
            })
            .when(p.confirming, |el| {
                el.child(hint(
                    "仅选择可信的 .tar。校验成功后将重启并切换目录，原数据保留。Esc 取消。",
                ))
            })
            .when_some(self.error.as_ref(), |el, error| {
                el.child(div().text_color(t.red).child(error.clone()))
            })
            .when_some(self.notice.as_ref(), |el, text| {
                el.child(div().text_color(t.primary).child(text.clone()))
            })
            .into_any_element()
    }
}
