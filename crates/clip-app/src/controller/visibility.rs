//! Native visibility changes happen outside GPUI updates. A Wayland remount
//! replaces only the surface and keeps the same popup entity.
use super::*;

impl Controller {
    pub(super) fn dismiss_capsule(&mut self, cx: &mut AsyncApp) {
        if let Some(handle) = self.capsule.take() {
            let _ = handle.update(cx, |_, window, _| window.remove_window());
        }
    }

    pub(super) fn window(
        &self,
        cx: &mut AsyncApp,
        f: impl FnOnce(&mut QuickPasteWindow, &mut Window, &mut Context<QuickPasteWindow>),
    ) -> Result<()> {
        self.handle.update(cx, |_, window, cx| {
            self.view.update(cx, |view, cx| f(view, window, cx))
        })
    }

    pub(super) fn arm_idle(&mut self, cx: &AsyncApp) {
        self.idle = Some(trim_after_idle(self.popup, &self.jobs, cx));
    }

    pub(super) fn configure(
        &mut self,
        revision: Option<u64>,
        next: Config,
        cx: &mut AsyncApp,
    ) -> Result<()> {
        let old = &self.config;
        let privacy_changed = old.policy.privacy != next.policy.privacy;
        let pins_changed = old.hide_pinned != next.hide_pinned;
        let model_changed = old.ocr_model != next.ocr_model;
        let policy_changed = old.policy != next.policy
            || model_changed
            || old.sensitive_policy != next.sensitive_policy
            || old.plain_text != next.plain_text
            || old.separator != next.separator
            || old.ocr_enabled != next.ocr_enabled
            || old.ocr_language != next.ocr_language;
        if policy_changed {
            self.invalidate(None, cx);
        }
        let old = &self.config;
        if next.preview != old.preview {
            self.post(Message::Preview(next.preview));
        }
        if (next.ephemeral_ttl, next.vault_timeout) != (old.ephemeral_ttl, old.vault_timeout) {
            self.secret(secrets::Command::Configure(
                next.ephemeral_ttl,
                next.vault_timeout,
            ));
        }
        if (next.max_items, next.max_days) != (old.max_items, old.max_days) {
            self.post(Message::Prune);
        }
        let palette_changed = (old.theme, old.colors) != (next.theme, next.colors);
        let next_language = Host::resolve_language(next.language);
        let language_changed = next_language != language();
        if language_changed {
            self.hud.dismiss(cx);
        }
        if old.popup_size() != next.popup_size() && self.base_size != next.popup_size() {
            self.base_size = next.popup_size();
            if self.popup.is_visible() {
                self.report(
                    self.popup
                        .resize(logical_size(self.base_size, self.preview)),
                );
            }
        }
        if !self.daemon.is_worker() && old.check_for_updates != next.check_for_updates {
            self.schedule = updates::schedule(next.check_for_updates, self.ui.clone(), cx);
        }
        if !next.floating_capsule || !next.hide_on_blur {
            self.dismiss_capsule(cx);
        }
        self.config = next;
        let apply = |v: &mut QuickPasteWindow, cx: &mut Context<QuickPasteWindow>| {
            if !self.config.remember_history_position || privacy_changed || pins_changed {
                v.forget_position();
            }
            v.config = self.config.clone();
            if model_changed {
                v.refresh_ocr(cx);
            }
            if pins_changed {
                v.reload(cx);
            }
            v.preferences_changed(cx);
        };
        #[cfg(target_os = "linux")]
        if self.unmounted {
            set_language(next_language);
            cx.update(|cx| design::apply(&self.config, cx.window_appearance(), cx));
            self.view.update(cx, |v, cx| {
                apply(v, cx);
                if palette_changed {
                    v.theme_changed(cx);
                }
            });
            return Ok(());
        }
        self.handle.update(cx, |_, window, cx| {
            if palette_changed {
                design::apply(&self.config, window.appearance(), cx);
            }
            self.view.update(cx, |v, cx| {
                if privacy_changed {
                    v.clear_images(window, cx);
                    cx.notify();
                }
                apply(v, cx);
                if language_changed {
                    v.apply_language(next_language, window, cx);
                    #[cfg(target_os = "macos")]
                    self.daemon.refresh_menu();
                }
                if palette_changed {
                    v.theme_changed(cx);
                }
                match revision {
                    Some(id) => v.preference_saved(id, window, cx),
                    None => v.external_change(window, cx),
                }
            });
        })?;
        if palette_changed {
            self.popup
                .set_frame_theme(cx.update(|cx| cx.theme().is_dark()));
        }
        Ok(())
    }

    pub(super) fn preview(&mut self, enabled: bool, cx: &mut AsyncApp) {
        if enabled == self.preview {
            return;
        }
        let apply =
            |value, cx: &mut AsyncApp| self.view.update(cx, |v, cx| v.set_preview(value, cx));
        apply(enabled, cx);
        if self.popup.is_visible()
            && !self.report(self.popup.resize(logical_size(self.base_size, enabled)))
        {
            apply(self.preview, cx);
        } else {
            self.preview = enabled;
        }
    }

    pub(super) async fn show(&mut self, event: Event, cx: &mut AsyncApp) -> Result<()> {
        let settings = matches!(event, Event::Settings(_));
        if self.busy() {
            if let Event::Settings(target) | Event::Wake(target) = event {
                let preferences = settings || matches!(self.pending_open, Some((true, _)));
                self.pending_open = Some((preferences, target));
            }
            return Ok(());
        }
        let active = self.popup.is_foreground() && self.popup.is_visible();
        let snapshot = match event {
            Event::Hotkey(_) if active => {
                self.post(Message::Escape);
                return Ok(());
            }
            Event::Hotkey(snapshot) | Event::Settings(Ok(snapshot)) | Event::Wake(Ok(snapshot)) => {
                snapshot
            }
            Event::Settings(Err(_)) | Event::Wake(Err(_)) => {
                Target::snapshot().unwrap_or_else(|_| Target::detached())
            }
            _ => return Ok(()),
        };
        self.hidden_since = None;
        self.idle.take();
        let size = logical_size(self.config.popup_size(), self.preview);
        // Wayland has no portable unminimize request. Recreate only the surface,
        // keeping the history, active search and in-memory editor in the same entity.
        #[cfg(target_os = "linux")]
        if self.unmounted {
            let options = overlay::history_options(self.config.popup_size(), self.preview);
            let current = self.view.clone();
            self.handle = cx
                .update(|cx| {
                    gpui_kit::open_window(options, cx, move |window, cx| {
                        window.set_window_title(t::popup_title());
                        current.update(cx, |v, cx| v.remount(window, cx));
                        current
                    })
                })
                .await?
                .0;
            self.unmounted = false;
        }
        if !active {
            self.trace.open(self.session + 1, snapshot.captured_at());
        }
        self.handle.update(cx, |_, window, cx| {
            gpui_kit::base::apply_system_reduce_motion(cx);
            self.view.update(cx, |v, cx| {
                if settings {
                    v.open_settings(window, cx)
                } else {
                    v.focus(window, cx)
                }
            });
            window.refresh();
        })?;
        if active {
            return Ok(());
        }
        self.base_size = self.config.popup_size();
        if !self.report(self.popup.show(&snapshot, self.config.anchor, size)) {
            return self.window(cx, QuickPasteWindow::reset);
        }
        #[cfg(target_os = "linux")]
        if Host::wayland() {
            self.handle.update(cx, |_, window, _| {
                window.activate_window();
                Host::surface_focus(window.is_window_active());
            })?;
        }
        self.session += 1;
        self.trace.mark("visible");
        if self.trace.enabled() {
            self.trace
                .selection(self.view.read_with(cx, |v, _| v.has_selection()));
            let frame = self.trace.clone();
            self.handle.update(cx, |_, window, _| {
                window.on_next_frame(move |_, _| frame.mark("frame"))
            })?;
        }
        self.last_blur = None;
        self.target = Some(snapshot);
        self.dismiss_capsule(cx);
        Ok(())
    }

    fn reset(&mut self, cx: &mut AsyncApp) -> Result<()> {
        self.handle.update(cx, |_, window, cx| {
            self.view.update(cx, |v, cx| {
                v.reset(window, cx);
                #[cfg(target_os = "linux")]
                if Host::wayland() {
                    v.unmount_wayland();
                }
            });
            #[cfg(target_os = "linux")]
            if Host::wayland() {
                window.remove_window();
                self.unmounted = true;
            }
        })
    }

    pub(super) fn hide(&mut self, blur: bool, cx: &mut AsyncApp) -> Result<()> {
        self.copy_valid.store(false, Ordering::Release);
        if self.target.is_none() {
            return Ok(());
        }
        let restore = !blur && self.popup.is_foreground();
        let shell = blur && Host::taskbar_foreground();
        if !self.report(self.popup.hide()) {
            return Ok(());
        }
        self.last_blur = blur.then(|| (Instant::now(), shell.then(|| watch_taskbar(cx))));
        self.arm_idle(cx);
        if let Some(previous) = self.target.take()
            && restore
        {
            previous.restore();
        }
        self.session += 1;
        self.cancel(None, cx);
        self.reset(cx)
    }

    pub(super) fn hide_after_write(
        &mut self,
        finished: u64,
        done: mpsc::Sender<clip_platform::Result<()>>,
        cx: &mut AsyncApp,
    ) -> Result<()> {
        if finished != self.number || !matches!(self.operation, Operation::Writing { .. }) {
            let _ = done.send(Err(Error::Stopped));
            return Ok(());
        }
        self.trace.mark("written");
        let outcome = if !self.popup.is_foreground() {
            Err(Error::Invalid(t::focus_changed()))
        } else if self.view.read_with(cx, |v, _| v.keep_open) {
            Ok(())
        } else {
            match self.popup.hide() {
                Ok(()) => {
                    self.target = None;
                    self.arm_idle(cx);
                    let _ = done.send(Ok(()));
                    return self.reset(cx);
                }
                err => err,
            }
        };
        let _ = done.send(outcome);
        Ok(())
    }
}
