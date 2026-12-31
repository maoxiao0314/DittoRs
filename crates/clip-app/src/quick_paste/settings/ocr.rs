use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use super::super::OcrProbe;
use super::panel::{button, choices, group, hint, row, toggle};
use super::*;
use crate::{
    design,
    model_pack::{self, InstallError},
    ui::{ActiveTheme, IconName},
};
use clip_platform::config_fields as fields;
use gpui_kit::base::v_flex;
use gpui_kit::prelude::FluentBuilder as _;

pub(super) struct ModelTask {
    _task: Task<()>,
    downloading: bool,
    cancelled: Arc<AtomicBool>,
}

impl Drop for ModelTask {
    fn drop(&mut self) {
        // Cancelling the UI future alone cannot stop a blocking download.
        self.cancelled.store(true, Ordering::Release);
    }
}

fn installed(result: Result<PathBuf, InstallError>) -> Result<Option<PathBuf>, &'static str> {
    match result {
        Ok(path) => Ok(Some(path)),
        Err(InstallError::Cancelled) => Ok(None),
        Err(InstallError::Download) => Err(t::ocr_download_error()),
        Err(InstallError::Integrity) => Err(t::ocr_integrity_error()),
        Err(InstallError::Storage) => Err(t::ocr_storage_error()),
        Err(InstallError::MissingHelper) => Err(t::ocr_helper_missing()),
        Err(InstallError::InvalidModel) => Err(t::ocr_model_invalid()),
    }
}

impl QuickPasteWindow {
    fn choose_ocr_model(&mut self, download: bool, cx: &mut Cx) {
        if self.settings.model_task.is_some() {
            return;
        }
        let picker = (!download).then(|| {
            cx.prompt_for_paths(PathPromptOptions {
                files: true,
                directories: false,
                multiple: false,
                prompt: Some(t::ocr_model_pick().into()),
            })
        });
        let directory = self.models_dir.clone();
        let cancelled = Arc::new(AtomicBool::new(false));
        let signal = cancelled.clone();
        let task = cx.spawn(async move |view, cx| {
            let selection = if let Some(picker) = picker {
                match picker.await {
                    Ok(Ok(Some(mut paths))) if !paths.is_empty() => {
                        let path = paths.remove(0);
                        cx.background_executor()
                            .spawn(async move {
                                OcrProbe::check_model(&path).map_err(|reason| reason())?;
                                Ok(Some(path))
                            })
                            .await
                    }
                    Ok(Ok(_)) => Ok(None),
                    _ => Err(t::ocr_model_invalid()),
                }
            } else {
                let abort = signal.clone();
                let result = cx
                    .background_executor()
                    .spawn(async move { model_pack::install(&directory, &abort) })
                    .await;
                installed(result)
            };
            if signal.load(Ordering::Acquire) {
                return;
            }
            let _ = view.update(cx, |view, cx| {
                view.settings.cancel_model();
                match selection {
                    Ok(Some(path)) => match path.into_os_string().into_string() {
                        Ok(path) => view.use_validated_model(path, cx),
                        Err(_) => view.warn(t::ocr_model_invalid().into(), cx),
                    },
                    Ok(None) => {}
                    Err(reason) => view.warn(reason.into(), cx),
                }
                view.regions.secondary(cx);
                cx.notify();
            });
        });
        self.settings.model_task = Some(ModelTask {
            _task: task,
            downloading: download,
            cancelled,
        });
        self.regions.secondary(cx);
        cx.notify();
    }

    pub(in crate::quick_paste) fn use_validated_model(&mut self, path: String, cx: &mut Cx) {
        // Replacing a damaged file in place does not trigger a config change.
        if self.config.ocr_model == path {
            self.ocr_probe_task = None;
            self.ocr_probe = OcrProbe::Ready;
            self.regions.preview(cx);
        } else {
            self.change_preference(Change::Text(fields::ocr_model(), path));
        }
    }

    fn model_offer(&self, active: bool, cx: &Cx) -> Div {
        let title = row().child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .child(model_pack::NAME),
        );
        let title = if self.settings.model_task.is_some() {
            title.child(
                button(crate::i18n::popup::cancel(), cx).on_click(cx.listener(|this, _, _, cx| {
                    this.settings.cancel_model();
                    this.regions.secondary(cx);
                    cx.notify();
                })),
            )
        } else if active {
            title.child(hint(t::ocr_model_ready(), cx).text_color(cx.theme().primary))
        } else {
            title.child(
                button(t::ocr_install(), cx)
                    .bg(cx.theme().list_active)
                    .text_color(cx.theme().primary)
                    .on_click(cx.listener(|this, _, _, cx| this.choose_ocr_model(true, cx))),
            )
        };
        v_flex()
            .gap(px(4.))
            .child(title)
            .child(hint(t::ocr_recommended(model_pack::SIZE_MIB), cx))
            .child(hint(t::ocr_local_only(), cx))
    }

    pub(super) fn ocr_preferences(&self, cx: &Cx) -> Div {
        let c = &self.config;
        let custom = !c.ocr_model.is_empty();
        let active = self.using_recommendation() && self.active_ocr_model().is_ok();
        let controls = if let Some(job) = &self.settings.model_task {
            let status = if job.downloading {
                t::ocr_installing()
            } else {
                t::ocr_model_check()
            };
            row().child(status)
        } else {
            choices()
                .child(
                    button(t::ocr_model_pick(), cx)
                        .on_click(cx.listener(|this, _, _, cx| this.choose_ocr_model(false, cx))),
                )
                .when(custom, |d| {
                    d.child(self.change_button(
                        t::ocr_model_reset(),
                        Change::Text(fields::ocr_model(), String::new()),
                        cx,
                    ))
                })
        };
        group(IconName::Frame, t::ocr(), cx)
            .child(toggle(
                cx,
                t::ocr_auto(),
                fields::ocr_enabled(),
                c.ocr_enabled,
            ))
            .when(!active, |d| {
                let current = if custom {
                    div()
                        .w_full()
                        .truncate()
                        .font(design::mono())
                        .child(t::ocr_selected(OcrProbe::model_name(&c.ocr_model)))
                } else {
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(t::ocr_builtin(clip_platform::ocr::BUILTIN_NAME))
                };
                d.child(current)
                    .when_some(self.active_ocr_model().err(), |d, reason| {
                        d.child(hint(reason, cx))
                    })
            })
            .child(self.model_offer(active, cx))
            .child(controls)
            .child(hint(t::ocr_model_help(), cx))
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Arc, AtomicBool, InstallError, ModelTask, Ordering, PathBuf, Preferences, Task, installed,
    };

    #[test]
    fn closing_settings_cancels_an_inflight_model_install() {
        let cancelled = Arc::new(AtomicBool::new(false));
        let mut settings = Preferences {
            model_task: Some(ModelTask {
                _task: Task::ready(()),
                downloading: true,
                cancelled: cancelled.clone(),
            }),
            ..Default::default()
        };
        settings.close();
        assert!(cancelled.load(Ordering::Acquire));
        assert!(settings.model_task.is_none());
    }

    #[test]
    fn only_a_verified_install_can_select_a_model() {
        assert_eq!(installed(Err(InstallError::Cancelled)), Ok(None));
        for error in [
            InstallError::Download,
            InstallError::Integrity,
            InstallError::Storage,
            InstallError::MissingHelper,
            InstallError::InvalidModel,
        ] {
            assert!(installed(Err(error)).is_err());
        }
        let model = PathBuf::from("recommended.onnx");
        assert_eq!(installed(Ok(model.clone())), Ok(Some(model)));
    }
}
