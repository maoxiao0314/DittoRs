use super::*;

pub(super) fn exercise(
    handle: AnyWindowHandle,
    view: &Entity<QuickPasteWindow>,
    events: &async_channel::Receiver<Message>,
    popup: crate::Popup,
    press: impl Fn(&'static str, &mut AsyncApp) -> Result<()>,
    check_grip: impl Fn(bool, &mut AsyncApp) -> Result<()>,
    cx: &mut AsyncApp,
) -> Result<()> {
    press("ctrl-,", cx)?;
    assert!(matches!(events.try_recv()?, Message::Startup(None)));
    view.update(cx, |v, cx| v.startup_status(Ok(false), cx));
    press("right", cx)?;
    {
        use crate::preferences::Change;
        use clip_platform::Shortcut;
        let start = |action, cx: &mut AsyncApp| -> Result<()> {
            handle.update(cx, |_, w, cx| {
                view.update(cx, |v, cx| v.start_recording(action, w, cx));
                w.draw(cx).clear(cx);
            })?;
            Ok(())
        };
        start(Shortcut::Edit, cx)?;
        press("f3", cx)?;
        assert!(events.is_empty());
        assert!(view.read_with(cx, |v, _| v.recording() && v.error.is_some()));
        press("escape", cx)?;
        assert!(view.read_with(cx, |v, _| !v.recording() && v.settings.focus.is_some()));
        handle.update(cx, |_, w, cx| {
            view.update(cx, |v, cx| v.type_shortcut(Shortcut::Edit, w, cx));
            w.draw(cx).clear(cx);
        })?;
        press("enter", cx)?;
        let Message::Change(id, Change::Binding(Shortcut::Edit, Some(key))) = events.try_recv()?
        else {
            return Err(io::Error::other("expected manual shortcut validation").into());
        };
        assert_eq!(key.to_string(), "F2");
        handle.update(cx, |_, w, cx| {
            view.update(cx, |v, cx| v.preference_saved(id, w, cx))
        })?;
        start(Shortcut::Pause, cx)?;
        view.update(cx, |v, cx| {
            v.record_registered(&crate::Event::PauseHotkey, cx)
        });
        assert!(view.read_with(cx, |v, _| !v.recording()));
        start(Shortcut::PlainLatest, cx)?;
        press("backspace", cx)?;
        let Message::Change(id, Change::Binding(Shortcut::PlainLatest, None)) =
            events.try_recv()?
        else {
            return Err(io::Error::other("optional binding was not cleared").into());
        };
        handle.update(cx, |_, w, cx| {
            view.update(cx, |v, cx| v.preference_saved(id, w, cx))
        })?;
        start(Shortcut::Edit, cx)?;
        press("ctrl-alt-f8", cx)?;
        let Message::Change(id, Change::Binding(Shortcut::Edit, Some(key))) = events.try_recv()?
        else {
            return Err(io::Error::other("expected a new binding").into());
        };
        assert_eq!(key.to_string(), "Ctrl+Alt+F8");
        view.update(cx, |v, cx| v.preference_failed(id, cx));
        assert!(view.read_with(cx, |v, _| v.recording()
            && v.key_label(Shortcut::Edit) == "F2"));
        press("escape", cx)?;
    }
    press("left", cx)?;
    assert!(events.is_empty());
    for dpi in [96, 120, 144] {
        // Native resizes can re-enter GPUI, so issue them outside the update.
        let (width, height) = crate::Host::simulate_dpi(popup, dpi, false)?;
        for mode in ["light", "dark"] {
            let config = clip_platform::Config::parse(&format!("theme = '{mode}'"))?;
            for (language, placeholder, fallback) in [
                (Language::ZhCn, "搜索剪贴板历史", "图片 · 640 × 480"),
                (
                    Language::En,
                    "Search clipboard history",
                    "Image · 640 × 480",
                ),
            ] {
                handle.update(cx, |_, window, cx| {
                    crate::design::apply(&config, window.appearance(), cx);
                    view.update(cx, |v, cx| {
                        let before = (v.group, v.selected, v.version);
                        v.apply_language(language, window, cx);
                        assert_eq!(v.input.read(cx).placeholder_text(), placeholder);
                        assert_eq!(crate::i18n::label(&ClipLabel::Image(640, 480)), fallback);
                        assert_eq!(crate::i18n::label(&ClipLabel::Text("图片".into())), "图片");
                        let files = ClipLabel::Files {
                            first: "test note.txt".into(),
                            count: 2,
                        };
                        assert_eq!(
                            crate::i18n::label(&files),
                            if language == Language::ZhCn {
                                "test note.txt 等 2 个文件"
                            } else {
                                "test note.txt (+1 file)"
                            }
                        );
                        assert_eq!((v.group, v.selected, v.version), before);
                        assert!(v.settings.focus.is_some());
                        assert!(!v.should_hide_on_blur(false));
                    });
                    window.draw(cx).clear(cx);
                    assert_eq!(window.scale_factor(), f32::from(dpi) / 96.);
                    let client = window.viewport_size();
                    assert!(
                        (f32::from(client.width) * window.scale_factor() - width as f32).abs() < 1.
                    );
                    assert!(
                        (f32::from(client.height) * window.scale_factor() - height as f32).abs()
                            < 1.
                    );
                    crate::design::check_contrast(cx);
                })?;
                for tab in 0..6 {
                    press("right", cx)?;
                    check_grip(true, cx)?;
                    if tab == 2 {
                        handle.update(cx, |_, w, cx| {
                            view.update(cx, |v, cx| {
                                v.config.ocr_language = "zh-Hans".into();
                                let name = match dpi {
                                    96 => "custom.traineddata",
                                    120 => "custom.rten",
                                    _ => "中英模型.onnx",
                                };
                                v.config.ocr_model = format!(r"C:\models\{name}");
                                v.ocr_probe = super::super::OcrProbe::Failed(
                                    crate::i18n::settings::ocr_model_invalid,
                                );
                                assert!(v.active_ocr_model().is_err());
                                v.use_validated_model(v.config.ocr_model.clone(), cx);
                                assert_eq!(v.active_ocr_model(), Ok(name));
                                assert!(!v.should_hide_on_blur(false));
                                v.regions.secondary(cx);
                            });
                            w.draw(cx).clear(cx);
                            view.update(cx, |v, cx| {
                                // A completed probe submits the normal preference transaction.
                                // A failed save must leave the active choice intact.
                                let previous = v.config.ocr_model.clone();
                                let choice = r"C:\models\alternate.onnx";
                                v.use_validated_model(choice.into(), cx);
                                let Message::Change(
                                    id,
                                    crate::preferences::Change::Text(key, path),
                                ) = events.try_recv().unwrap()
                                else {
                                    panic!("expected an OCR model preference")
                                };
                                assert_eq!(key, "ocr_model");
                                assert_eq!(path, choice);
                                v.preference_failed(id, cx);
                                assert_eq!(v.config.ocr_model, previous);
                                v.config.ocr_model.clear();
                                v.refresh_ocr(cx);
                                assert_eq!(v.config.ocr_language, "zh-Hans");
                                assert_eq!(v.active_ocr_model(), Err(crate::i18n::loading()));
                                v.use_validated_model(String::new(), cx);
                                assert_eq!(
                                    v.active_ocr_model(),
                                    Ok(clip_platform::ocr::BUILTIN_NAME)
                                );
                                v.config.ocr_language = "auto".into();
                            });
                        })?;
                    }
                    if tab == 3 {
                        assert!(matches!(events.try_recv()?, Message::MeasureHistory));
                        view.update(cx, |v, cx| {
                            assert_eq!(
                                v.settings.history_size_label(),
                                crate::i18n::settings::measuring()
                            );
                            v.history_measured(Some(2 << 30), cx);
                            assert_eq!(v.settings.history_size_label(), "2.00 GiB");
                        });
                    }
                    if tab == 4 {
                        handle.update(cx, |_, w, cx| {
                            view.update(cx, |v, cx| {
                                let body =
                                    "### English\n- Improved OCR\n### 简体中文\n- 改进文字识别";
                                v.offer_update(crate::updates::Release::new("9.8.7", body), cx);
                                let offer = v.update_available.as_ref().unwrap();
                                assert_eq!(offer.version, "9.8.7");
                                assert_eq!(
                                    crate::updates::notes(&offer.body, language),
                                    if language == Language::ZhCn {
                                        "• 改进文字识别"
                                    } else {
                                        "• Improved OCR"
                                    }
                                );
                                assert!(
                                    !v.can_update,
                                    "the test binary is not a registered installation"
                                );
                                v.can_update = true;
                            });
                            w.draw(cx).clear(cx);
                            view.update(cx, |v, cx| {
                                v.updating = true;
                                v.update_changed(cx);
                            });
                            w.draw(cx).clear(cx);
                            view.update(cx, |v, cx| {
                                v.update_available = None;
                                v.updating = false;
                                v.can_update = false;
                                v.update_changed(cx);
                            });
                        })?;
                        for (tag, manager) in [(1, "Scoop"), (2, "WinGet")] {
                            handle.update(cx, |_, w, cx| {
                                view.update(cx, |v, cx| {
                                    v.status(QuickPasteWindow::copy_notice(tag), cx);
                                    let expected = crate::i18n::about::command_copied(manager);
                                    assert_eq!(v.about_notice(), Some(expected.as_str()));
                                });
                                w.draw(cx).clear(cx);
                            })?;
                        }
                        view.update(cx, |v, _| v.clear_toast());
                    }
                    if tab == 0 {
                        handle.update(cx, |_, w, cx| {
                            view.update(cx, |v, cx| {
                                v.start_recording(clip_platform::Shortcut::Edit, w, cx)
                            });
                            w.draw(cx).clear(cx);
                            assert!(view.read(cx).recording());
                        })?;
                        press("escape", cx)?;
                    }
                    handle.update(cx, |_, window, cx| {
                        for lines in [-3., 3.] {
                            window.dispatch_event(
                                PlatformInput::Scroll(ScrollEvent {
                                    position: point(px(200.), px(240.)),
                                    delta: ScrollDelta::Lines(point(0., lines)),
                                    ..Default::default()
                                }),
                                cx,
                            );
                            window.draw(cx).clear(cx);
                        }
                        assert!(
                            view.read(cx).settings.focus.is_some() && view.read(cx).wheel.is_none()
                        );
                    })?;
                }
            }
        }
    }
    assert!(!popup.is_visible());
    handle.update(cx, |_, w, cx| {
        view.update(cx, |v, cx| v.exercise_inline_limits(w, cx))
    })?;
    assert!(matches!(events.try_recv()?, Message::MeasureHistory));
    view.update(cx, |v, cx| v.history_measured(Some(21), cx));
    assert!(matches!(
        events.try_recv(),
        Ok(Message::Change(
            _,
            crate::preferences::Change::Limits {
                items: 250,
                days: 30,
                total: 26214400,
                format: 5242880
            }
        ))
    ));
    press("r", cx)?;
    assert!(matches!(events.try_recv()?, Message::MeasureHistory));
    assert!(events.is_empty());
    press("escape", cx)?;
    press("b", cx)?;
    assert!(matches!(
        events.try_recv()?,
        Message::Archive(crate::Archive::Export)
    ));
    press("r", cx)?;
    press("enter", cx)?;
    assert!(matches!(
        events.try_recv()?,
        Message::Archive(crate::Archive::Restore)
    ));
    view.update(cx, |v, cx| v.archiving(None, cx));
    handle.update(cx, |_, w, cx| {
        view.update(cx, |v, cx| v.toggle_compression(cx));
        assert!(matches!(events.try_recv(), Ok(Message::StartRecompression)));
        let mut p = clip_store::RecompressProgress {
            scanned: 300,
            total: 750,
            improved: 6,
            saved_bytes: 2400,
            reclaimed_bytes: 4000,
            ..Default::default()
        };
        view.update(cx, |v, cx| v.compression(Some(p), true, cx));
        w.draw(cx).clear(cx);
        view.update(cx, |v, cx| v.toggle_compression(cx));
        assert!(matches!(events.try_recv(), Ok(Message::StopRecompression)));
        p.cancelled = true;
        view.update(cx, |v, cx| v.compression(Some(p), false, cx));
        assert!(events.is_empty());
        view.update(cx, |v, cx| {
            v.history_measured(Some(1), cx);
            assert_eq!(
                v.settings.history_size_label(),
                crate::i18n::settings::measuring()
            );
        });
        assert!(matches!(events.try_recv(), Ok(Message::MeasureHistory)));
        view.update(cx, |v, cx| {
            v.history_measured(Some(512 << 20), cx);
            assert_eq!(v.settings.history_size_label(), "512.0 MiB");
            p.cancelled = false;
            v.compression(Some(p), false, cx);
        });
        assert!(matches!(events.try_recv(), Ok(Message::MeasureHistory)));
        view.update(cx, |v, cx| {
            v.history_measured(None, cx);
            assert_eq!(
                v.settings.history_size_label(),
                crate::i18n::settings::size_unavailable()
            );
        });
        w.draw(cx).clear(cx);
        assert!(view.read(cx).settings.focus.is_some());
    })?;
    press("escape", cx)?;
    handle.update(cx, |_, window, cx| {
        let v = view.read(cx);
        assert!(v.settings.focus.is_none());
        assert!(v.input.read(cx).focus_handle(cx).is_focused(window));
    })?;
    Ok(())
}
