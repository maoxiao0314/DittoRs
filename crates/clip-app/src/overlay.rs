use crate::i18n as t;
use clip_platform::PopupWindow as _;
use gpui_kit::base::h_flex;
use std::{sync::Arc, time::Duration};

use crate::ui::{ActiveTheme, Icon, IconName, tooltip::Tooltip};
use async_channel::Sender;
use clip_store::ReplayKey;
use gpui_kit::*;

use crate::{Message, native_popup};

pub(super) fn history_options(base: (u32, u32), preview: bool) -> WindowOptions {
    let (width, height) = clip_platform::geometry::logical_size(base, preview);
    let options = popup_options(width as f32, height as f32);
    #[cfg(target_os = "linux")]
    if crate::Host::wayland() {
        let (w, h) =
            clip_platform::geometry::logical_size(clip_platform::Config::MIN_SIZE, preview);
        return WindowOptions {
            is_resizable: true,
            window_min_size: Some(size(px(w as f32), px(h as f32))),
            ..options
        };
    }
    options
}

pub(super) fn popup_options(width: f32, height: f32) -> WindowOptions {
    WindowOptions {
        #[cfg(target_os = "linux")]
        app_id: Some("dittors".into()),
        titlebar: None,
        show: false,
        focus: false,
        kind: WindowKind::PopUp,
        is_resizable: false,
        is_minimizable: false,
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
            point(px(0.), px(0.)),
            size(px(width), px(height)),
        ))),
        ..Default::default()
    }
}

fn show(
    handle: AnyWindowHandle,
    cx: &mut AsyncApp,
    display: impl FnOnce(crate::Popup) -> clip_platform::Result<()>,
) -> Result<()> {
    // Native visibility and DPI changes can synchronously re-enter GPUI.
    let result = handle
        .update(cx, |_, window, _| native_popup(window))?
        .and_then(|popup| display(popup).map_err(Into::into));
    if result.is_err() {
        let _ = handle.update(cx, |_, window, _| window.remove_window());
    }
    result
}

use std::sync::atomic::{AtomicUsize, Ordering};
static PINS: AtomicUsize = AtomicUsize::new(0);
pub fn has_pin() -> bool {
    PINS.load(Ordering::Acquire) != 0
}

impl Drop for PinOverlayWindow {
    fn drop(&mut self) {
        PINS.fetch_sub(1, Ordering::AcqRel);
    }
}

pub async fn pin(
    key: ReplayKey,
    image: Arc<RenderImage>,
    ui: Sender<Message>,
    cx: &mut AsyncApp,
) -> Result<()> {
    let size = image.size(0);
    let (width, height) = (u32::from(size.width), u32::from(size.height));
    let (handle, _) = cx
        .update(|cx| {
            gpui_kit::open_window(popup_options(320., 240.), cx, move |window, cx| {
                window.set_window_title(t::pin_title());
                cx.new(|cx: &mut Context<PinOverlayWindow>| {
                    let focus = cx.focus_handle();
                    window.focus(&focus, cx);
                    let bitmap = Arc::downgrade(&image);
                    window.on_window_should_close(cx, move |window, cx| {
                        if let Some(image) = bitmap.upgrade() {
                            cx.drop_image(image, Some(window));
                        }
                        true
                    });
                    PINS.fetch_add(1, Ordering::AcqRel);
                    PinOverlayWindow {
                        key,
                        image,
                        ui,
                        focus,
                        alpha: 255,
                        zoom_level: 0,
                        title: t::pin_title(),
                    }
                })
            })
        })
        .await?;
    show(handle, cx, |popup| popup.show_pin(width, height))
}

struct PinOverlayWindow {
    key: ReplayKey,
    image: Arc<RenderImage>,
    ui: Sender<Message>,
    focus: FocusHandle,
    alpha: u8,
    zoom_level: i32,
    title: &'static str,
}

// Level zero is the same fit as show_pin, including images larger than the work area.
fn zoom(source: (u32, u32), limit: f64, level: &mut i32, grow: bool) -> (u32, u32) {
    let width = f64::from(source.0);
    let height = f64::from(source.1);
    let base = limit.min(1.);
    let edge = width.max(height);
    let min = (16. / edge).min(base);
    let scale = |step| (base * 1.1_f64.powi(step)).clamp(min, limit);
    // Moving a zoomed pin to a smaller monitor can invalidate several upper steps.
    *level = (*level).min((limit / base).log(1.1).ceil() as i32);
    let current = (scale(*level) * edge).round();
    if (grow && current < (limit * edge).round()) || (!grow && current > (min * edge).round()) {
        *level += if grow { 1 } else { -1 };
    }
    let factor = scale(*level);
    let pixels = |n: f64| (n * factor).round().max(1.) as u32;
    (pixels(width), pixels(height))
}

impl PinOverlayWindow {
    fn close(&self, window: &mut Window, cx: &mut Context<Self>) {
        // Release against the current atlas before GPUI detaches this window.
        cx.drop_image(self.image.clone(), Some(window));
        window.remove_window();
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = &event.keystroke;
        let m = key.modifiers;
        let primary = crate::design::primary_modifier(m);
        if m.alt
            || (m.platform && !cfg!(target_os = "macos"))
            || (m.control && cfg!(target_os = "macos"))
        {
            return;
        }
        match (key.key.as_str(), primary, m.shift) {
            ("escape", false, false) => self.close(window, cx),
            ("c", true, false) => {
                let _ = self.ui.try_send(Message::CopySelected(self.key));
            }
            ("o", false, false) | ("c", true, true) if crate::capabilities().offline_ocr => {
                let _ = self.ui.try_send(Message::CopyOcr(self.key));
            }
            _ => return,
        }
        cx.stop_propagation();
        window.prevent_default();
    }

    fn scroll(&mut self, event: &ScrollEvent, window: &mut Window, cx: &mut Context<Self>) {
        let delta = f32::from(event.delta.pixel_delta(px(16.)).y);
        if delta == 0. {
            return;
        }
        let alpha = crate::design::primary_modifier(event.modifiers).then(|| {
            self.alpha = if delta > 0. {
                self.alpha.saturating_add(16)
            } else {
                self.alpha.saturating_sub(16).max(40)
            };
            self.alpha
        });
        let popup = native_popup(window).and_then(|popup| {
            let size = if alpha.is_none() {
                let source = self.image.size(0);
                let source = (source.width.into(), source.height.into());
                let limit = popup.pin_scale_limit(source.0, source.1)?;
                Some(zoom(source, limit, &mut self.zoom_level, delta > 0.))
            } else {
                None
            };
            Ok((popup, size))
        });
        let ui = self.ui.clone();
        cx.spawn(async move |pin, _| {
            let Some(_pin) = pin.upgrade() else {
                return;
            };
            let result = popup.and_then(|(popup, size)| {
                if let Some(alpha) = alpha {
                    popup.set_opacity(alpha)?;
                } else if let Some((width, height)) = size {
                    popup.resize_pin(width, height)?;
                }
                Ok(())
            });
            if let Err(error) = result {
                let _ = ui.try_send(Message::Error(error.to_string()));
            }
        })
        .detach();
        cx.stop_propagation();
    }
}

impl Render for PinOverlayWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.title != t::pin_title() {
            self.title = t::pin_title();
            window.set_window_title(self.title);
        }
        div()
            .id("pin")
            .tooltip(Tooltip::lazy(|| {
                if crate::capabilities().offline_ocr {
                    t::pin_hint()
                } else {
                    t::pin_hint_no_ocr()
                }
            }))
            .size_full()
            .bg(cx.theme().background)
            .track_focus(&self.focus)
            .window_control_area(WindowControlArea::Drag)
            .on_key_down(cx.listener(Self::key_down))
            .on_scroll(cx.listener(Self::scroll))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    // Leave a single press to the native caption drag loop.
                    if event.click_count == 2 {
                        cx.stop_propagation();
                        this.close(window, cx);
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    let _ = this.ui.try_send(Message::CopySelected(this.key));
                }),
            )
            .child(crate::ui::picture(
                self.image.clone(),
                ObjectFit::Contain,
                px(0.),
            ))
    }
}

#[derive(Default)]
pub struct Hud {
    active: Option<(AnyWindowHandle, WeakEntity<Progress>)>,
    timeout: Option<Task<()>>,
}

impl Hud {
    pub fn dismiss(&mut self, cx: &mut AsyncApp) {
        self.timeout = None;
        if let Some((handle, _)) = self.active.take() {
            let _ = handle.update(cx, |_, window, _| window.remove_window());
        }
    }

    pub async fn show(&mut self, text: String, warning: bool, cx: &mut AsyncApp) -> Result<()> {
        let units: u32 = text.chars().map(|c| if c.is_ascii() { 1 } else { 2 }).sum();
        let width = (units.saturating_mul(8).saturating_add(56)).clamp(160, 392);
        let lines = units
            .div_ceil(40)
            .max(text.lines().count() as u32)
            .clamp(1, 4);
        let height = 22 + 18 * lines;
        self.timeout.take();
        let handle = if let Some((handle, weak)) = &self.active
            && let Some(view) = weak.upgrade()
        {
            view.update(cx, |progress, cx| {
                *progress = Progress(text, warning);
                cx.notify();
            });
            *handle
        } else {
            let options = popup_options(width as f32, height as f32);
            let (handle, view) = cx
                .update(|cx| {
                    gpui_kit::open_window(options, cx, move |_, cx| {
                        cx.new(|_| Progress(text, warning))
                    })
                })
                .await?;
            self.active = Some((handle, view.downgrade()));
            handle
        };
        let dark = cx.update(|cx| cx.theme().is_dark());
        show(handle, cx, |popup| popup.show_hud(width, height, dark))?;
        let delay = cx.background_executor().timer(duration(warning));
        self.timeout = Some(cx.spawn(async move |cx| {
            delay.await;
            let _ = handle.update(cx, |_, window, _| window.remove_window());
        }));
        Ok(())
    }
}

pub fn duration(warning: bool) -> Duration {
    Duration::from_millis(if warning { 5500 } else { 1900 })
}

struct Progress(String, bool);

pub fn toast(text: &str, warning: bool, cx: &App) -> Div {
    let theme = cx.theme();
    let (icon, color) = if warning {
        (IconName::TriangleAlert, theme.warning)
    } else {
        (IconName::CircleCheck, theme.success)
    };
    h_flex()
        .gap(px(8.))
        .px(px(12.))
        .py(px(8.))
        .border_1()
        .border_color(theme.border)
        .rounded(px(crate::design::CORNER))
        .bg(theme.popover)
        .font(crate::design::ui())
        .text_color(theme.foreground)
        .text_size(px(13.))
        .line_height(px(18.))
        .child(Icon::new(icon).with_size(px(16.)).text_color(color))
        .child(div().min_w_0().line_clamp(4).child(text.to_owned()))
}

impl Render for Progress {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        toast(&self.0, self.1, cx).size_full().justify_center()
    }
}

#[cfg(test)]
mod tests {
    use super::zoom;

    #[test]
    fn five_wheel_round_trips_restore_original_or_fitted_outer_size() {
        for (width, height, limit, expected) in [
            (1601, 901, 2.0, (1601, 901)),
            (4000, 3000, 1040.0 / 3000.0, (1387, 1040)),
            (12, 8, 10.0, (12, 8)),
        ] {
            let source = (width, height);
            let mut level = 0;
            for _ in 0..5 {
                let grow = limit > 1.;
                let larger = zoom(source, limit, &mut level, grow);
                assert_ne!(larger, expected);
                assert_eq!(zoom(source, limit, &mut level, !grow), expected);
                assert_eq!(level, 0);
            }
        }
    }

    #[test]
    fn zoom_limits_do_not_absorb_reverse_wheel_steps() {
        let source = (1600, 900);
        let mut level = 0;
        assert_eq!(zoom(source, 1.05, &mut level, true), (1680, 945));
        assert_eq!(zoom(source, 1.05, &mut level, true), (1680, 945));
        assert_eq!(zoom(source, 1.05, &mut level, false), (1600, 900));
        for _ in 0..100 {
            zoom(source, 1.05, &mut level, false);
        }
        assert_eq!(zoom(source, 1.05, &mut level, false), (16, 9));
        assert!(zoom(source, 1.05, &mut level, true).0 > 16);
        level = 5;
        assert!(zoom(source, 0.5, &mut level, false).0 < 800);
    }
}
