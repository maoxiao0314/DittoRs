mod preferences_test;
mod resource_test;
use super::{Choice, Edit, Message, QuickPasteWindow};
use crate::history::{self, History};
use clip_core::{
    i18n::Language,
    model::{ClipItem, ClipLabel, GroupNode, PasteTransform},
};
use clip_platform::{DesktopTest as _, PopupWindow as _};
use clip_store::Store;
use gpui_kit::{
    AnyWindowHandle, AppContext, AsyncApp, Entity, EntityInputHandler as _, Focusable, Keystroke,
    MouseMoveEvent, PlatformInput, Result, ScrollDelta, ScrollEvent, Task, point, px,
};
use std::{io, sync::mpsc};

#[test]
fn hidden_popup_dispatches_group_selection_forms_and_special_paste() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut store = Store::open(dir.path())?;
    let group = store.add_group(&GroupNode {
        name: "工作".into(),
        ..Default::default()
    })?;
    let items = ["甲", "乙", "丙"].map(|s| {
        let mut item = ClipItem::text(s);
        item.group_id = Some(group);
        item
    });
    let ids = store.insert_batch(&items)?;
    let history: Vec<_> = (0..history::PAGE + 6)
        .map(|i| ClipItem::text(&format!("Item {i}")))
        .collect();
    store.insert_batch(&history)?;
    drop(store);
    let (ui, events) = async_channel::unbounded();
    let (jobs, work) = async_channel::bounded(4);
    let History {
        search,
        groups,
        writer,
        ..
    } = history::open(
        dir.path(),
        ui.clone(),
        work,
        Default::default(),
        true,
        Box::new(|_, _| Ok(())),
    )?;
    let (done, outcome) = mpsc::channel();
    let (app, private_text) = crate::application_with_private_text();
    app.with_assets(crate::design::AppAssets).run(move |cx| {
        cx.set_global(private_text);
        crate::design::init(cx);
        let mut config = clip_platform::Config::default();
        for (mode, dark) in [
            (clip_platform::ThemeMode::Dark, true),
            (clip_platform::ThemeMode::Light, false),
        ] {
            config.theme = mode;
            crate::design::apply(&config, cx.window_appearance(), cx);
            let theme = crate::ui::AppTheme::global(cx);
            assert_eq!(theme.is_dark(), dark);
            assert_eq!(theme.highlight_theme.dark, dark);
            assert_eq!(theme.mono_font_family, crate::design::mono().family);
        }
        let options = crate::overlay::popup_options(640., 480.);
        let opening = gpui_kit::open_window(options, cx, move |window, cx| {
            cx.new(|cx| {
                QuickPasteWindow::new(
                    search,
                    groups,
                    ui,
                    clip_platform::Config::default(),
                    window,
                    cx,
                )
            })
        });
        cx.spawn(async move |cx| {
            let _ = done.send(exercise(opening, events, group, ids, cx).await);
            cx.update(|cx| cx.quit());
        })
        .detach();
    });
    drop(jobs);
    assert!(writer.join().is_ok());
    outcome.recv()?
}

async fn exercise(
    opening: Task<Result<(AnyWindowHandle, Entity<QuickPasteWindow>)>>,
    events: async_channel::Receiver<Message>,
    group: i64,
    ids: Vec<i64>,
    cx: &mut AsyncApp,
) -> Result<()> {
    let (handle, view) = opening.await?;
    let popup = handle.update(cx, |_, window, _| crate::native_popup(window))??;
    popup.prepare((640, 480))?;
    handle.update(cx, |_, window, _| {
        crate::preview::scroll_test::floating_layout(window)
    })??;
    crate::preview::scroll_test::nested_ocr_wheel(cx).await?;
    // A late item load after button-up cannot enter a modal drag or block the next one.
    for _ in 0..2 {
        assert!(!popup.drag_out(Box::new(ClipItem::text("synthetic")))?);
    }
    let check_grip = |enabled: bool, cx: &mut AsyncApp| -> Result<()> {
        use gpui_kit::{MouseButton, MouseDownEvent, MouseUpEvent};
        handle.update(cx, |_, window, cx| {
            window.draw(cx).clear(cx);
            let bounds = window.viewport_size();
            for edge in clip_platform::geometry::Edge::ALL {
                let (x, y) = edge.axes();
                let axis = |direction, extent: gpui_kit::Pixels| match direction {
                    -1 => px(3.),
                    1 => extent - px(3.),
                    _ => extent / 2.,
                };
                let position = point(axis(x, bounds.width), axis(y, bounds.height));
                window.dispatch_event(
                    PlatformInput::MouseDown(MouseDownEvent {
                        button: MouseButton::Left,
                        position,
                        ..Default::default()
                    }),
                    cx,
                );
                view.update(cx, |v, _| {
                    assert_eq!(
                        v.resizing.take().map(|drag| drag.edge),
                        enabled.then_some(edge)
                    );
                    if !enabled {
                        assert!(v.queue_panel || v.panel.is_some());
                    }
                });
                window.dispatch_event(
                    PlatformInput::MouseUp(MouseUpEvent {
                        button: MouseButton::Left,
                        position,
                        ..Default::default()
                    }),
                    cx,
                );
            }
        })?;
        Ok(())
    };
    handle.update(cx, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.focus(window, cx);
            v.migration.candidate = Some("sample.db".into());
            v.pending.remove(&0);
            assert!(v.empty_history());
            assert!(v.should_hide_on_blur(false));
            assert!(!v.should_hide_on_blur(true));
            v.config.hide_on_blur = false;
            assert!(!v.should_hide_on_blur(false));
            v.config.hide_on_blur = true;
        });
        window.draw(cx).clear(cx);
        view.update(cx, |v, _| {
            v.migration.candidate = None;
            v.pending.insert(0);
        });
    })?;
    let press = |key: &'static str, cx: &mut AsyncApp| -> Result<()> {
        let stroke = Keystroke::parse(key)?;
        let handled = handle.update(cx, |_, window, cx| {
            let handled = window.dispatch_keystroke(stroke, cx);
            window.draw(cx).clear(cx);
            handled
        })?;
        if !handled {
            return Err(io::Error::other(format!("unhandled key {key}")).into());
        }
        Ok(())
    };
    for expected in [true, false] {
        press("ctrl-shift-k", cx)?;
        assert_eq!(view.read_with(cx, |v, _| v.keep_open), expected);
        assert_eq!(
            view.read_with(cx, |v, _| v.should_hide_on_blur(false)),
            !expected
        );
    }
    for page in 0..2 {
        let Message::Page(version, result) = events.recv().await? else {
            return Err(io::Error::other("expected a history page").into());
        };
        view.update(cx, |v, cx| v.receive(version, result, cx));
        if page == 0 {
            let Message::Total(generation, result) = events.recv().await? else {
                return Err(io::Error::other("expected a deferred total").into());
            };
            assert_eq!(generation, version);
            let total = result?;
            assert!(total > history::PAGE + 1);
            view.update(cx, |v, cx| {
                assert!(!v.exact && v.total == history::PAGE + 1);
                assert!(v.get(history::PAGE).is_none());
                v.receive_total(version.wrapping_sub(1), Ok(1), cx);
                assert!(!v.exact);
            });
            let fixed = view.read_with(cx, |v, _| v.preview_open);
            view.update(cx, |v, cx| {
                v.set_preview(false, cx);
                assert!(
                    !v.floating_requested(),
                    "initial selection must not open an inspector"
                );
                let first = v.get(0).unwrap().id;
                let second = v.get(1).unwrap().id;
                v.hovered = Some(first);
                v.hover_row(0, first, cx);
                assert!(
                    v.hover_task.take().is_some(),
                    "first row must preview on hover"
                );
                v.finish_hover(0, first, cx);
                assert_eq!(v.preview_id(), Some(first));
                v.hovered = Some(second);
                v.finish_hover(1, second, cx);
                assert_eq!(v.preview_id(), Some(second));
                assert_eq!(v.selected, 0, "hover must not redirect Enter");
                assert!(v.selection.ids.is_empty());
                v.finish_hover(0, first, cx);
                assert_eq!(v.preview_id(), Some(second), "stale hover replaced card");
                v.leave_floating(cx);
                assert!(
                    !v.floating_requested(),
                    "late result must not open a card after leaving"
                );
                v.hovered = None;
            });
            let space = Keystroke::parse("space")?;
            handle.update(cx, |_, window, cx| {
                assert!(window.dispatch_keystroke(space, cx));
                view.update(cx, |v, cx| {
                    assert!(v.input.read(cx).value().is_empty());
                    assert_eq!(v.preview_id(), v.get(0).map(|row| row.id));
                });
            })?;
            view.update(cx, |v, cx| {
                let first = v.get(0).unwrap().id;
                v.click(0, first, Default::default(), 1, cx);
                assert!(v.floating_requested());
                v.queue_panel = true;
                assert!(!v.floating_requested());
                v.queue_panel = false;
                v.floating.dismiss(cx);
                v.config.floating_preview = false;
                v.hover_row(0, first, cx);
                assert!(v.hover_task.is_none());
                v.request_floating();
                assert!(!v.floating_requested());
                v.config.floating_preview = true;
                v.set_preview(fixed, cx);
            });
            // Until the destination is known the old row cannot be queued or edited.
            press("ctrl-end", cx)?;
            press("ctrl-q", cx)?;
            assert!(events.is_empty(), "queued the old row before counting");
            press("ctrl-t", cx)?;
            assert!(events.is_empty(), "pinned the old row before counting");
            assert!(view.read_with(cx, |v, _| v.pending_choice.is_none() && !v.has_selection()));
            press("ctrl-home", cx)?;
            // A failed count revokes the pending range but leaves known IDs usable.
            press("ctrl-shift-end", cx)?;
            press("enter", cx)?;
            view.update(cx, |v, cx| {
                assert!(!v.has_selection());
                v.receive_total(version, Err(clip_store::StoreError::InvalidBlob), cx);
                assert!(v.has_selection() && v.count_failed && v.pending_choice.is_none());
                assert_eq!(v.selected, 0);
                v.clear_toast();
            });
            assert!(events.is_empty());
            view.update(cx, |v, cx| v.reload(cx));
            let Message::Page(version, result) = events.recv().await? else {
                return Err(io::Error::other("expected a refreshed page").into());
            };
            // Navigation and queueing can both arrive before the first page.
            press("ctrl-shift-end", cx)?;
            press("ctrl-q", cx)?;
            view.update(cx, |v, cx| v.receive(version, result, cx));
            assert!(
                view.read_with(cx, |v, _| matches!(v.pending_choice, Some(Choice::Enqueue))
                    && !v.has_selection())
            );
            let Message::Total(generation, fresh) = events.recv().await? else {
                return Err(io::Error::other("expected a refreshed total").into());
            };
            assert_eq!(generation, version);
            assert_eq!(fresh?, total);
            // Do not act on the lookahead row, or on an unbound offset after counting.
            press("ctrl-end", cx)?;
            press("enter", cx)?;
            assert!(events.is_empty());
            view.update(cx, |v, cx| {
                v.receive_total(version, Ok(total), cx);
                assert_eq!(v.selected, total - 1);
                assert!(v.pending_choice.is_some());
            });
            let Message::Page(v, tail) = events.recv().await? else {
                return Err(io::Error::other("expected the last page before paste").into());
            };
            let tail = tail?;
            let last = tail.rows.last().unwrap().replay;
            assert_eq!(tail.offset, history::PAGE);
            view.update(cx, |view, cx| view.receive(v, Ok(tail), cx));
            assert!(
                matches!(events.try_recv(), Ok(Message::Choose(ref rows, _)) if rows == &[last])
            );
            press("ctrl-home", cx)?;
            assert!(matches!(events.try_recv()?, Message::CancelSelection));
            // Withhold the total again. A range must supply all identities before
            // enqueue or paste, even if the destination page is already cached.
            for enqueue in [true, false] {
                view.update(cx, |v, _| {
                    v.exact = false;
                    v.total = history::PAGE + 1;
                });
                press("ctrl-shift-end", cx)?;
                press("ctrl-q", cx)?;
                if !enqueue {
                    press("enter", cx)?;
                }
                assert!(events.is_empty());
                view.update(cx, |v, cx| v.receive_total(version, Ok(total), cx));
                let Message::Range(v, ticket, keys) = events.recv().await? else {
                    return Err(io::Error::other("expected the full range").into());
                };
                let keys = keys?;
                assert_eq!(keys.len(), total);
                assert_eq!(keys.last(), Some(&last));
                assert!(events.is_empty());
                view.update(cx, |view, cx| view.range(v, ticket, Ok(keys.clone()), cx));
                match events.try_recv()? {
                    Message::Enqueue(rows) if enqueue => assert_eq!(rows, keys),
                    Message::Choose(rows, _) if !enqueue => assert_eq!(rows, keys),
                    _ => return Err(io::Error::other("wrong pending action").into()),
                }
                press("ctrl-home", cx)?;
                if !enqueue {
                    assert!(matches!(events.try_recv()?, Message::CancelSelection));
                }
            }
            // A known offset without its page is not yet a queueable identity.
            view.update(cx, |v, _| v.pages.retain(|page| page.offset == 0));
            press("ctrl-end", cx)?;
            press("ctrl-q", cx)?;
            let Message::Page(v, tail) = events.recv().await? else {
                return Err(io::Error::other("expected a page before enqueue").into());
            };
            assert!(events.is_empty());
            view.update(cx, |view, cx| {
                let preview = view.preview_open;
                view.preview_open = true;
                let first = view.get(0).unwrap().id;
                view.hover_row(0, first, cx);
                assert!(
                    view.hover_task.is_none(),
                    "hover could redirect the queued row"
                );
                view.receive(v, tail, cx);
                view.hover_row(0, first, cx);
                assert!(view.hover_task.take().is_some());
                view.preview_open = preview;
            });
            assert!(matches!(events.try_recv()?, Message::Enqueue(rows) if rows == [last]));
            press("ctrl-home", cx)?;
            handle.update(cx, |_, window, cx| {
                let reduced = cx.reduce_motion();
                cx.set_reduce_motion(false);
                window.draw(cx).clear(cx);
                use gpui_kit::{MouseButton, MouseDownEvent, MouseUpEvent};
                let bounds = window.viewport_size();
                let grip = point(bounds.width - px(3.), bounds.height - px(3.));
                window.dispatch_event(
                    PlatformInput::MouseDown(MouseDownEvent {
                        button: MouseButton::Left,
                        position: grip,
                        ..Default::default()
                    }),
                    cx,
                );
                assert!(view.read(cx).resizing.is_some());
                let outside = grip + point(px(42.), px(22.));
                for dx in 1..=42 {
                    window.dispatch_event(
                        PlatformInput::MouseMove(MouseMoveEvent {
                            pressed_button: Some(MouseButton::Left),
                            position: grip + point(px(dx as f32), px(22.)),
                            ..Default::default()
                        }),
                        cx,
                    );
                }
                assert!(
                    events.is_empty(),
                    "mouse packets must coalesce before the frame"
                );
                view.update(cx, |v, _| v.flush_resize());
                let Ok(Message::Resize(size, false)) = events.try_recv() else {
                    panic!("a drag outside the old viewport must still resize");
                };
                // Release wins even if another motion is waiting for the next frame.
                window.dispatch_event(
                    PlatformInput::MouseMove(MouseMoveEvent {
                        pressed_button: Some(MouseButton::Left),
                        position: grip + point(px(1.), px(2.)),
                        ..Default::default()
                    }),
                    cx,
                );
                window.dispatch_event(
                    PlatformInput::MouseUp(MouseUpEvent {
                        button: MouseButton::Left,
                        position: outside,
                        ..Default::default()
                    }),
                    cx,
                );
                assert!(
                    matches!(events.try_recv(), Ok(Message::Resize(saved, true)) if saved == size)
                );
                view.update(cx, |v, _| v.flush_resize());
                assert!(view.read(cx).resizing.is_none());
                assert!(events.is_empty());
                let list = view.read(cx).scroll.0.borrow().base_handle.clone();
                let position = list.bounds().center();
                let key = clip_store::ReplayKey::default().with_id(ids[0]);
                for (release, end) in [(true, position), (true, outside), (false, outside)] {
                    view.update(cx, |v, _| {
                        v.drag_source = Some((key, position - point(px(12.), px(0.))));
                    });
                    window.dispatch_event(
                        PlatformInput::MouseMove(MouseMoveEvent {
                            position: end,
                            pressed_button: Some(MouseButton::Left),
                            ..Default::default()
                        }),
                        cx,
                    );
                    assert!(matches!(events.try_recv(), Ok(Message::Drag(k, None)) if k == key));
                    if release {
                        window.dispatch_event(
                            PlatformInput::MouseUp(MouseUpEvent {
                                button: MouseButton::Left,
                                position: end,
                                ..Default::default()
                            }),
                            cx,
                        );
                    } else {
                        view.update(cx, |v, _| v.cancel_selection());
                    }
                    assert!(matches!(events.try_recv(), Ok(Message::CancelDrag)));
                }
                view.update(cx, |v, _| {
                    v.drag_source =
                        Some((clip_store::ReplayKey::default().with_id(ids[0]), position))
                });
                window.dispatch_event(
                    PlatformInput::MouseMove(MouseMoveEvent {
                        position,
                        ..Default::default()
                    }),
                    cx,
                );
                assert!(view.read(cx).drag_source.is_none());
                let scroll = |delta| {
                    PlatformInput::Scroll(ScrollEvent {
                        position,
                        delta,
                        ..Default::default()
                    })
                };
                let notch = ScrollDelta::Lines(point(0., -3.));
                window.dispatch_event(scroll(notch), cx);
                assert!(view.read(cx).wheel.is_some());
                assert_eq!(
                    list.offset().y,
                    px(0.),
                    "one notch must not also jump the native list"
                );
                window.dispatch_event(scroll(ScrollDelta::Pixels(point(px(0.), px(-8.)))), cx);
                assert!(view.read(cx).wheel.is_none());
                assert_eq!(list.offset().y, px(-8.));
                cx.set_reduce_motion(true);
                window.dispatch_event(scroll(notch), cx);
                assert!(view.read(cx).wheel.is_none());
                assert!(list.offset().y < px(-8.));
                cx.set_reduce_motion(false);
                view.update(cx, |v, _| v.burst = None);
                list.set_offset(point(px(0.), px(0.)));
                let step = notch.pixel_delta(window.line_height()).y;
                window.dispatch_event(scroll(notch), cx);
                assert!(view.read(cx).wheel.is_some());
                window.dispatch_event(scroll(notch), cx);
                window.dispatch_event(scroll(notch), cx);
                assert!(view.read(cx).burst.is_some());
                assert_eq!(
                    list.offset().y,
                    step * 3.,
                    "a burst must keep up before the next draw"
                );
                window.dispatch_event(scroll(ScrollDelta::Lines(point(0., 3.))), cx);
                assert_eq!(list.offset().y, step * 2., "reverse without coasting");
                assert!(view.read(cx).wheel.is_none());
                window.dispatch_event(scroll(ScrollDelta::Lines(point(0., -999.))), cx);
                assert_eq!(list.offset().y, -list.max_offset().y);
                window.dispatch_event(scroll(ScrollDelta::Pixels(point(px(0.), px(13.)))), cx);
                assert_eq!(list.offset().y, -list.max_offset().y + px(13.));
                cx.set_reduce_motion(reduced);
            })?;
            for _ in 0..20 {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(20))
                    .await;
                if view.read_with(cx, |v, _| v.burst.is_none()) {
                    break;
                }
            }
            assert!(view.read_with(cx, |v, _| v.burst.is_none()));
            press("ctrl-g", cx)?;
            press("ctrl-f7", cx)?;
            assert!(view.read_with(cx, |v, _| matches!(
                v.panel,
                Some(super::panel::Panel::Form(super::panel::Field::New(_), _))
            )));
            press("escape", cx)?;
            press("ctrl-g", cx)?;
            press("down", cx)?;
            press("enter", cx)?;
            if !view.read_with(cx, |v, _| v.group == Some(group)) {
                return Err(io::Error::other("group switch failed").into());
            }
        }
    }
    // The old page stays visible during typing. Only a current query can paste.
    let type_query = |value: &str, cx: &mut AsyncApp| -> Result<()> {
        handle.update(cx, |_, window, cx| {
            let input = view.read(cx).input.clone();
            input.update(cx, |field, cx| field.replace_all(value, window, cx));
        })?;
        Ok(())
    };
    let previous = view.read_with(cx, |v, _| v.version);
    for input in ["a", "ab", "abc", "pin:false"] {
        type_query(input, cx)?;
    }
    view.update(cx, |v, cx| {
        assert!(v.debounce.task.is_some() && v.get(0).is_none());
        v.receive(previous, Err(clip_store::StoreError::InvalidBlob), cx);
        assert_eq!(v.display_row(0).map(|r| r.id), Some(ids[2]));
        assert!(v.search_error.is_none());
    });
    cx.background_executor()
        .timer(std::time::Duration::from_millis(100))
        .await;
    let Message::Page(version, result) = events.recv().await? else {
        return Err(io::Error::other("expected a single debounced query").into());
    };
    view.update(cx, |v, cx| {
        assert_eq!(v.version, version);
        assert!(
            v.debounce.task.is_none()
                && v.filter.query.terms == [clip_core::query::Term::Pin(false)]
        );
        v.receive(version, result, cx);
        assert_eq!(v.total, 3);
    });
    assert!(events.is_empty());
    type_query("uncommitted", cx)?;
    type_query("", cx)?;
    assert!(view.read_with(cx, |v, _| v.debounce.task.is_none()
        && v.pending.contains(&0)));
    let Message::Page(version, result) = events.recv().await? else {
        return Err(io::Error::other("expected an immediate empty query").into());
    };
    view.update(cx, |v, cx| v.receive(version, result, cx));

    type_query("type:text", cx)?;
    press("down", cx)?;
    press("enter", cx)?;
    let Message::Page(version, result) = events.recv().await? else {
        return Err(io::Error::other("expected a search before paste").into());
    };
    view.update(cx, |v, cx| v.receive(version, result, cx));
    assert!(matches!(events.try_recv(), Ok(Message::Choose(ref rows, _)) if rows == &[ids[1]]));
    assert_eq!(view.read_with(cx, |v, _| v.selected), 1);
    view.update(cx, |v, cx| v.refresh(cx));
    press("enter", cx)?;
    // A capture refreshed the page just before Enter. Bind to the visible ID.
    let (rows, version, result) = match (events.try_recv()?, events.recv().await?) {
        (Message::Choose(rows, _), Message::Page(version, result))
        | (Message::Page(version, result), Message::Choose(rows, _)) => (rows, version, result),
        _ => return Err(io::Error::other("unexpected action while refreshing").into()),
    };
    assert_eq!(rows, [ids[1]]);
    let mut reordered = result?;
    reordered.rows.swap(1, 2);
    view.update(cx, |v, cx| v.receive(version, Ok(reordered), cx));
    assert_eq!(view.read_with(cx, |v, _| v.selected), 2);
    type_query("", cx)?;
    assert!(matches!(events.try_recv()?, Message::CancelSelection));
    let Message::Page(version, result) = events.recv().await? else {
        return Err(io::Error::other("expected an unfiltered page").into());
    };
    view.update(cx, |v, cx| v.receive(version, result, cx));
    handle.update(cx, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.pending_choice = Some(Choice::Paste(
                Some(1),
                history::Paste::new(clip_platform::PasteMode::Original),
            ));
            v.prompt(super::Field::Remove(ids[1]), String::new(), window, cx);
            assert!(v.pending_choice.is_none());
            assert!(!v.should_hide_on_blur(false));
        });
        window.draw(cx).clear(cx);
    })?;
    press("escape", cx)?;
    assert!(events.is_empty());
    for (key, index) in [
        ("ctrl-end", 2),
        ("ctrl-home", 0),
        ("pagedown", 2),
        ("pageup", 0),
    ] {
        press(key, cx)?;
        assert_eq!(view.read_with(cx, |v, _| v.selected), index);
    }
    view.update(cx, |v, cx| v.warn("stale preview warning".into(), cx));
    press("f2", cx)?;
    assert!(!view.read_with(cx, |v, _| v.should_hide_on_blur(false)));
    assert!(view.read_with(cx, |v, _| v.error.is_none() && v.toast_timeout.is_none()));
    let Message::Edit(Edit::ReadText(id, cancelled)) = events.try_recv()? else {
        return Err(io::Error::other("expected a text request").into());
    };
    assert_eq!(id, ids[2]);
    press("escape", cx)?;
    assert!(view.read_with(cx, |v, _| v.text_edit.is_none()));
    cancelled.closed().await;

    for (key, as_new) in [("ctrl-s", false), ("ctrl-shift-s", true)] {
        press("f2", cx)?;
        let Message::Edit(Edit::ReadText(id, reply)) = events.try_recv()? else {
            return Err(io::Error::other("expected a text request").into());
        };
        let text = "中文\r\n\t{\"id\": 42}";
        reply.try_send(Ok(text.into()))?;
        reply.closed().await;
        let mode = if as_new { "light" } else { "dark" };
        let theme = clip_platform::Config::parse(&format!("theme = '{mode}'"))?;
        for dpi in [96, 120, 144] {
            crate::Host::simulate_dpi(popup, dpi, false)?;
            for language in [Language::ZhCn, Language::En] {
                handle.update(cx, |_, window, cx| {
                    crate::design::apply(&theme, window.appearance(), cx);
                    view.update(cx, |v, cx| v.apply_language(language, window, cx));
                    window.draw(cx).clear(cx);
                    assert!(view.read(cx).text_edit.is_some());
                    assert_eq!(window.scale_factor(), f32::from(dpi) / 96.);
                })?;
            }
        }
        check_grip(true, cx)?;
        press(key, cx)?;
        let Message::Edit(Edit::SaveText(target, body, new, saved)) = events.try_recv()? else {
            return Err(io::Error::other("expected a text save").into());
        };
        assert_eq!((target, body.as_str(), new), (id, text, as_new));
        saved.try_send(Ok(id))?;
        saved.closed().await;
        assert!(view.read_with(cx, |v, _| v.text_edit.is_none()));
    }
    press("f2", cx)?;
    let Message::Edit(Edit::ReadText(_, reply)) = events.try_recv()? else {
        return Err(io::Error::other("expected draft request").into());
    };
    reply.try_send(Ok("original".into()))?;
    reply.closed().await;
    handle.update(cx, |_, window, cx| {
        use gpui_kit::{Bounds, EntityInputHandler as _};
        let input = view
            .read(cx)
            .text_edit
            .as_ref()
            .unwrap()
            .input
            .clone()
            .unwrap();
        input.update(cx, |field, cx| {
            field.set_value(format!("A\n{}", "B".repeat(1000)), window, cx);
        });
        window.draw(cx).clear(cx);
        input.update(cx, |field, cx| {
            let mut x = |i| {
                field
                    .bounds_for_range(i..i, Bounds::default(), window, cx)
                    .unwrap()
                    .origin
                    .x
            };
            let first = x(0);
            assert!(first < px(0.));
            assert_eq!(first, x(2), "all rows must scroll on the same frame");
        });
    })?;
    handle.update(cx, |_, window, cx| {
        view.update(cx, |v, cx| {
            let input = v.text_edit.as_ref().unwrap().input.clone().unwrap();
            input.update(cx, |state, cx| {
                use gpui_kit::EntityInputHandler as _;

                // Drive the native IME callbacks on the mounted editor. The
                // emoji occupies two UTF-16 units before the replacement.
                state.set_value("A😀甲", window, cx);
                state.replace_and_mark_text_in_range(Some(3..4), "zhong", Some(5..5), window, cx);
                assert!(state.is_composing());
                assert_eq!(state.marked_text_range(window, cx), Some(3..8));
                assert_eq!(
                    state
                        .selected_text_range(false, window, cx)
                        .map(|s| s.range),
                    Some(8..8)
                );
                state.replace_text_in_range(None, "中", window, cx);
                assert_eq!(state.text(), "A😀中");
                assert!(!state.is_composing());
                assert_eq!(state.marked_text_range(window, cx), None);
                state.replace_all("unsaved", window, cx);
            });
            let distant = || history::Page {
                offset: history::PAGE,
                first: false,
                restored: None,
                extent: history::Extent::Exact(history::PAGE),
                rows: vec![],
                highlights: vec![],
                meta: vec![],
            };
            v.pages.push_back(distant());
            v.reset(window, cx);
            assert!(!v.active);
            assert!(v.pages.iter().all(|page| page.offset == 0));
            v.pending.insert(history::PAGE);
            v.receive(v.version, Ok(distant()), cx);
            assert!(!v.pending.contains(&history::PAGE));
            assert!(v.page(history::PAGE).is_none());
            v.focus(window, cx);
            assert!(v.retains_session());
            assert_eq!(v.text_edit.as_ref().unwrap().input.as_ref(), Some(&input));
            assert_eq!(input.read(cx).value(), "unsaved");
            assert!(input.read(cx).focus_handle(cx).is_focused(window));
        });
        window.draw(cx).clear(cx);
    })?;
    press("escape", cx)?;
    assert!(view.read_with(cx, |v, _| v.text_edit.as_ref().unwrap().confirm.is_some()));
    handle.update(cx, |_, window, cx| {
        let input = view
            .read(cx)
            .text_edit
            .as_ref()
            .unwrap()
            .input
            .clone()
            .unwrap();
        input.update(cx, |state, cx| state.replace_all("continued", window, cx));
    })?;
    assert!(view.read_with(cx, |v, _| v.text_edit.as_ref().unwrap().confirm.is_none()));
    press("escape", cx)?;
    press("escape", cx)?;
    assert!(view.read_with(cx, |v, _| v.text_edit.is_none()));
    view.update(cx, |v, cx| {
        v.click(0, ids[2], Default::default(), 1, cx);
        assert!(events.is_empty());
        v.click(0, ids[2], Default::default(), 2, cx);
        assert!(matches!(events.try_recv(), Ok(Message::Choose(ref selected, _)) if selected == &[ids[2]]));
        v.config.single_click = true;
        v.click(0, ids[2], Default::default(), 1, cx);
        assert!(matches!(events.try_recv(), Ok(Message::CancelSelection)));
        assert!(matches!(events.try_recv(), Ok(Message::Choose(_, _))));
        v.config.single_click = false;
        v.middle_click(0, ids[2]);
        assert!(events.is_empty());
        v.config.middle_click = clip_platform::MiddleClick::PlainText;
        v.middle_click(0, ids[2]);
        assert!(matches!(events.try_recv(), Ok(Message::Choose(_, p)) if p.mode == clip_platform::PasteMode::PlainText));
        v.config.middle_click = clip_platform::MiddleClick::Pin;
        v.middle_click(0, ids[2]);
        assert!(matches!(events.try_recv(), Ok(Message::Edit(Edit::Pin(id, _))) if id == ids[2]));
    });
    press("shift-down", cx)?;
    assert!(matches!(events.try_recv()?, Message::CancelSelection));
    press("enter", cx)?;
    view.update(cx, |v, cx| {
        assert!(v.selection.waiting && v.pending_choice.is_some());
        v.refresh(cx);
        assert!(!v.selection.waiting && v.pending_choice.is_none());
    });
    let Message::Range(version, ticket, stale) = events.recv().await? else {
        return Err(io::Error::other("expected superseded range").into());
    };
    view.update(cx, |v, cx| v.range(version, ticket, stale, cx));
    let Message::Page(version, result) = events.recv().await? else {
        return Err(io::Error::other("expected a background replacement").into());
    };
    view.update(cx, |v, cx| v.receive(version, result, cx));
    assert!(events.is_empty());
    press("ctrl-home", cx)?;
    press("shift-down", cx)?;
    let Message::Range(version, ticket, result) = events.recv().await? else {
        return Err(io::Error::other("expected range").into());
    };
    view.update(cx, |v, cx| v.range(version, ticket, result, cx));
    press("ctrl-q", cx)?;
    let Message::Enqueue(selected) = events.try_recv()? else {
        return Err(io::Error::other("expected an enqueue request").into());
    };
    assert_eq!(selected, [ids[2], ids[1]]);
    view.update(cx, |v, cx| {
        v.enqueued(
            selected
                .into_iter()
                .map(|key| (key, ClipLabel::Text(key.id.to_string())))
                .collect(),
            cx,
        )
    });
    press("ctrl-shift-q", cx)?;
    view.update(cx, |v, _| {
        v.config = clip_platform::Config::parse("[keymap]\nqueue_panel='Ctrl+F8'").unwrap();
    });
    press("ctrl-shift-q", cx)?;
    assert!(view.read_with(cx, |v, _| v.queue_panel));
    check_grip(false, cx)?;
    press("ctrl-f8", cx)?;
    assert!(view.read_with(cx, |v, _| !v.queue_panel));
    press("ctrl-f8", cx)?;
    view.update(cx, |v, _| v.config = clip_platform::Config::default());
    press("ctrl-down", cx)?;
    view.update(cx, |v, cx| {
        assert_eq!(v.queue.reserve().map(|key| key.id), Some(ids[1]));
        assert_eq!(v.queue_finished(false, cx), None);
        assert_eq!(v.queue.reserve().map(|key| key.id), Some(ids[1]));
        assert_eq!(v.queue_finished(true, cx), Some((1, 2)));
        let last = v.queue.reserve().unwrap();
        v.queue_load_failed(&io::Error::other("busy"), cx);
        assert_eq!(v.queue.reserve(), Some(last));
        let next = last.with_id(ids[0]);
        v.queue.extend(vec![(next, ClipLabel::Text("next".into()))]);
        v.queue_load_failed(&clip_store::StoreError::HistoryChanged, cx);
        assert_eq!(v.queue.reserve(), Some(next));
        v.queue_finished(false, cx);
    });
    press("delete", cx)?;
    assert!(view.read_with(cx, |v, _| !v.queue_panel && v.queue.entries().is_empty()));
    press("ctrl-shift-enter", cx)?;
    if !matches!(events.try_recv()?, Message::Choose(ref selected, paste) if *selected == [ids[2], ids[1]] && paste.reverse)
    {
        return Err(io::Error::other("reverse paste lost the selection order").into());
    }
    press("shift-f10", cx)?;
    check_grip(false, cx)?;
    handle.update(cx, |_, window, cx| {
        view.update(cx, |v, cx| {
            assert!(v.modal.is_focused(window));
            let groups = v.tree.rows.iter().map(|(group, _)| group.clone()).collect();
            v.groups(groups, None, cx);
            let version = v.version;
            v.pending.insert(history::PAGE);
            v.receive(version, Err(clip_store::StoreError::HistoryChanged), cx);
            v.request(history::PAGE);
            assert_eq!(v.version, version);
            assert!(v.pending.is_empty());
            assert!(v.panel.is_some() && v.refresh_pending);
            assert_eq!(v.selection.ids, [ids[2], ids[1]]);
            assert_eq!(v.get(v.selected).map(|row| row.id), Some(ids[1]));
        });
        window.draw(cx).clear(cx);
        assert!(view.read(cx).modal.is_focused(window));
    })?;
    press("down", cx)?;
    press("down", cx)?;
    press("right", cx)?;
    press("4", cx)?;
    let Message::Choose(selected, paste) = events.try_recv()? else {
        return Err(io::Error::other("expected a paste request").into());
    };
    if selected != [ids[2], ids[1]] || paste.transform != Some(PasteTransform::Uppercase) {
        return Err(io::Error::other("incorrect selection or transform").into());
    }
    press("ctrl-shift-v", cx)?;
    press("escape", cx)?;
    press("f4", cx)?;
    handle.update(cx, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.focus(window, cx);
            assert!(v.editor.read(cx).focus_handle(cx).is_focused(window));
        });
    })?;
    press("enter", cx)?;
    if !matches!(events.try_recv()?, Message::Edit(Edit::Alias(id, None)) if id == ids[1]) {
        return Err(io::Error::other("alias form targeted the wrong row").into());
    }
    press("f6", cx)?;
    press("enter", cx)?;
    if !matches!(events.try_recv()?, Message::Edit(Edit::Bind(id, None)) if id == ids[1]) {
        return Err(io::Error::other("hotkey form targeted the wrong row").into());
    }
    press("ctrl-f7", cx)?;
    press("enter", cx)?;
    if !matches!(events.try_recv()?, Message::Edit(Edit::Create(Some(id), _)) if id == group) {
        return Err(io::Error::other("new subgroup lost its parent").into());
    }
    press("f3", cx)?;
    assert!(matches!(events.try_recv()?, Message::Preview(true)));
    handle.update(cx, |_, w, cx| {
        view.update(cx, |v, cx| v.set_preview(true, cx));
        w.draw(cx).clear(cx);
    })?;
    assert!(
        matches!(events.try_recv()?,Message::Inspect(crate::media::Request::Inspect{id,original:false,..}) if id == ids[1])
    );
    handle.update(cx, |_, window, cx| {
        view.update(cx, |v, cx| {
            let ticket = v.preview_ticket;
            let selected = v.selected;
            v.selected = 0;
            v.inspected(ticket, Err(io::Error::other("stale decode").into()), cx);
            assert!(!v.preview_failed && v.error.is_none());
            v.selected = selected;
            v.sync_preview(window, cx);
            assert!(matches!(events.try_recv(), Ok(Message::Inspect(_))));
            assert_ne!(ticket, v.preview_ticket);
            v.inspected(v.preview_ticket, Err(io::Error::other("decode").into()), cx);
            v.error = None;
            assert!(v.preview_failed);
            v.set_preview(false, cx);
        });
        window.draw(cx).clear(cx);
    })?;
    assert!(view.read_with(cx, |v, _| !v.preview_failed));
    press("ctrl-shift-l", cx)?;
    assert!(matches!(
        events.try_recv()?,
        Message::SecretCommand(crate::secrets::Command::List)
    ));
    handle.update(cx, |_, window, cx| {
        view.update(cx, |v, cx| {
            assert!(!v.should_hide_on_blur(false));
            let password = v.private.password.clone().unwrap();
            password.update(cx, |field, cx| {
                assert!(!field.accepts_text_input(window, cx));
                field.replace_and_mark_text_in_range(None, "候选", None, window, cx);
                assert!(field.text().is_empty() && !field.is_composing());
                field.replace_text_in_range(None, "sample", window, cx);
            });
            for (language, hint) in [
                (Language::ZhCn, "主口令"),
                (Language::En, "Master password"),
            ] {
                v.apply_language(language, window, cx);
                let field = password.read(cx);
                assert_eq!(field.placeholder_text(), hint);
                assert_eq!(field.value(), "sample");
                assert!(field.focus_handle(cx).is_focused(window));
            }
        });
    })?;
    check_grip(true, cx)?;
    handle.update(cx, |_, window, cx| {
        let password = view.read(cx).private.password.clone().unwrap();
        view.update(cx, |v, cx| {
            v.secrets(
                crate::secrets::State {
                    initialized: true,
                    unlocked: true,
                    ids: vec![1],
                    revealed: Some((1, zeroize::Zeroizing::new("合成样本🔒\nsecond".into()))),
                    ..Default::default()
                },
                window,
                cx,
            );
        });
        window.draw(cx).clear(cx);
        assert!(password.read(cx).text().is_empty());
        assert!(view.read(cx).private.password.is_none());
    })?;
    press("ctrl-l", cx)?;
    handle.update(cx, |_, window, cx| {
        let password = view.read(cx).private.password.clone().unwrap();
        password.update(cx, |field, cx| {
            assert!(!field.accepts_text_input(window, cx));
            field.replace_and_mark_text_in_range(None, "候选", None, window, cx);
            assert!(field.text().is_empty() && !field.is_composing());
        });
    })?;
    press("escape", cx)?;
    for _ in 0..2 {
        assert!(matches!(
            events.try_recv()?,
            Message::SecretCommand(crate::secrets::Command::Lock)
        ));
    }
    handle.update(cx, |_, window, cx| {
        let v = view.read(cx);
        assert!(!v.private.open);
        assert!(v.input.read(cx).focus_handle(cx).is_focused(window));
        let search = v.input.clone();
        search.update(cx, |field, cx| {
            assert!(field.accepts_text_input(window, cx))
        });
    })?;
    preferences_test::exercise(handle, &view, &events, popup, press, check_grip, cx)?;
    view.update(cx, |v, cx| {
        let version = v.version;
        assert!(v.get(v.selected).is_some());
        assert!(!v.selection.ids.is_empty());
        v.click(0, ids[0], Default::default(), 2, cx);
        assert!(
            events.is_empty(),
            "a recycled row must not paste its replacement"
        );
        assert_eq!(v.selection.ids, [ids[2], ids[1]]);
        v.receive(version, Err(clip_store::StoreError::InvalidBlob), cx);
        assert_ne!(v.version, version);
        assert!(v.ids().is_empty() && v.get(v.selected).is_none());
        v.choose(Choice::Paste(
            Some(0),
            history::Paste::new(clip_platform::PasteMode::Original),
        ));
        assert!(events.is_empty(), "an invisible row must never be pasted");
    });
    handle.update(cx, |_, window, cx| {
        view.update(cx, |v, cx| v.menu(super::MenuKind::Pins, window, cx));
        window.draw(cx).clear(cx);
    })?;
    press("down", cx)?;
    press("enter", cx)?;
    assert!(matches!(
        events.try_recv()?,
        Message::Change(_, crate::preferences::Change::Toggle("hide_pinned", true))
    ));
    view.update(cx, |v, cx| {
        v.config.hide_pinned = true;
        v.reload(cx);
        assert!(v.filter.implicit_pin);
        assert_eq!(v.has_filters(), v.group.is_some());
        assert!(v.input.read(cx).value().is_empty());
    });
    for expected in ["pin:true", ""] {
        press("ctrl-shift-p", cx)?;
        assert!(view.read_with(cx, |v, _| !v.refresh_pending && v.pending.contains(&0)));
        assert_eq!(
            view.read_with(cx, |v, _| v.filter.pin_filter()),
            Some(!expected.is_empty())
        );
        assert_eq!(
            view.read_with(cx, |v, cx| v.input.read(cx).value().to_string()),
            expected
        );
    }
    view.update(cx, |v, _| v.config.hide_pinned = false);
    press("alt-q", cx)?;
    press("ctrl-shift-p", cx)?;
    if !view.read_with(cx, |v, _| v.filter.scope.alias.as_deref() == Some("")) {
        return Err(io::Error::other("alias search was not activated").into());
    }
    for dpi in [96, 120, 144] {
        crate::Host::simulate_dpi(popup, dpi, false)?;
        for query in [
            "type:text group:LongGroupNameForLayoutChecks pin:true",
            "pin:bad",
        ] {
            handle.update(cx, |_, window, cx| {
                view.update(cx, |v, cx| v.set_query(query.into(), window, cx));
                for (language, error) in [
                    (Language::ZhCn, "请检查 pin: 后的筛选值"),
                    (Language::En, "Check the value after pin:"),
                ] {
                    view.update(cx, |v, cx| {
                        v.config.density = if language == Language::En {
                            super::Density::Compact
                        } else {
                            super::Density::Standard
                        };
                        let version = v.version;
                        v.apply_language(language, window, cx);
                        assert_eq!(v.version, version);
                        assert_eq!(v.input.read(cx).value(), query);
                        if query == "pin:bad" {
                            assert_eq!(v.search_error.as_ref().unwrap().message(), error);
                        } else {
                            assert_eq!(v.filter.query.terms.len(), 3);
                        }
                    });
                    window.draw(cx).clear(cx);
                }
            })?;
        }
    }
    handle.update(cx, |_, window, cx| {
        use gpui_kit::{
            Bounds, EntityInputHandler as _, MouseButton, MouseDownEvent, MouseUpEvent,
        };
        let input = view.read(cx).input.clone();
        input.update(cx, |field, cx| {
            field.set_value("测试", window, cx);
            field.focus(window, cx);
        });
        window.draw(cx).clear(cx);
        let end = input.update(cx, |field, cx| {
            field
                .bounds_for_range(2..2, Bounds::default(), window, cx)
                .unwrap()
                .center()
        });
        window.dispatch_event(
            PlatformInput::MouseDown(MouseDownEvent {
                position: end,
                button: MouseButton::Left,
                click_count: 1,
                ..Default::default()
            }),
            cx,
        );
        window.draw(cx).clear(cx);
        let outside = point(px(-12.), end.y);
        window.dispatch_event(
            PlatformInput::MouseMove(MouseMoveEvent {
                position: outside,
                pressed_button: Some(MouseButton::Left),
                ..Default::default()
            }),
            cx,
        );
        window.dispatch_event(
            PlatformInput::MouseUp(MouseUpEvent {
                position: outside,
                button: MouseButton::Left,
                ..Default::default()
            }),
            cx,
        );
        input.update(cx, |field, cx| {
            let selected = field.selected_text_range(false, window, cx).unwrap();
            assert_eq!(selected.range, 0..2);
            assert!(selected.reversed);
            field.replace_text_in_range(None, "", window, cx);
            assert!(field.value().is_empty());
        });
    })?;
    handle.update(cx, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.reset(window, cx);
            v.focus(window, cx);
        });
        window.draw(cx).clear(cx);
    })?;
    press("ctrl-z", cx)?;
    assert!(view.read_with(cx, |v, cx| v.input.read(cx).value().is_empty()));
    // Hide and reopen with an off-screen selection and a partly visible top row.
    handle.update(cx, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.config.remember_history_position = true;
            v.group = None;
            v.set_query("Item".into(), window, cx);
        });
    })?;
    for reopening in [false, true] {
        let version = view.read_with(cx, |v, _| v.version);
        loop {
            if let Message::Page(generation, result) = events.recv().await?
                && generation == version
            {
                view.update(cx, |v, cx| v.receive(version, result, cx));
                break;
            }
        }
        handle.update(cx, |_, window, cx| {
            window.draw(cx).clear(cx);
            view.update(cx, |v, cx| {
                assert_eq!(v.input.read(cx).value(), "Item");
                assert!(v.get(40).is_some());
                if reopening {
                    assert_eq!(v.selected, 40);
                    let y = f32::from(v.scroll.0.borrow().base_handle.offset().y);
                    assert!((y + 8.25 * v.row_height()).abs() < 1.);
                    v.session_locked();
                    v.reset(window, cx);
                    assert!(v.bookmark.is_none() && v.last_query.is_none());
                } else {
                    v.selected = 40;
                    v.align_viewport(8, 0.25);
                    v.reset(window, cx);
                    assert!(v.retains_session() && v.input.read(cx).value().is_empty());
                    v.focus(window, cx);
                    assert!(v.restoring.is_some());
                }
            });
        })?;
    }
    crate::Host::check_frame_and_close(popup)?;
    assert!(
        std::iter::from_fn(|| events.try_recv().ok())
            .any(|message| matches!(message, Message::System(crate::Event::Stopped)))
    );
    Ok(())
}
