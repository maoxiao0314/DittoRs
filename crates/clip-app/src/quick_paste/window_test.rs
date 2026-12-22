use super::{Edit, Message, QuickPasteWindow};
use crate::history::{self, History};
use clip_core::model::{ClipItem, GroupNode, PasteTransform};
use clip_store::Store;
use gpui_kit::{
    AnyWindowHandle, AppContext, AsyncApp, Entity, Focusable, Keystroke, Result, Task,
    assets::Assets,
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
    drop(store);
    let (ui, events) = async_channel::unbounded();
    let (jobs, work) = async_channel::bounded(4);
    let History {
        search,
        groups,
        writer,
        ..
    } = history::open(dir.path(), ui.clone(), work, Box::new(|_, _| Ok(())))?;
    let (done, outcome) = mpsc::channel();
    gpui_kit::application().with_assets(Assets).run(move |cx| {
        gpui_kit::init(cx);
        let options = crate::overlay::popup_options(640., 480.);
        let opening = gpui_kit::open_window(options, cx, move |window, cx| {
            cx.new(|cx| {
                QuickPasteWindow::new(
                    search,
                    groups,
                    ui,
                    clip_win32::Config::default(),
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
    handle.update(cx, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.focus(window, cx);
            v.migration.candidate = Some("sample.db".into());
            v.pending.remove(&0);
            assert!(v.empty_history());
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
    for page in 0..2 {
        let Message::Page(version, result) = events.recv().await? else {
            return Err(io::Error::other("expected a history page").into());
        };
        view.update(cx, |v, cx| v.receive(version, result, cx));
        if page == 0 {
            press("ctrl-g", cx)?;
            press("down", cx)?;
            press("enter", cx)?;
            if !view.read_with(cx, |v, _| v.group == Some(group)) {
                return Err(io::Error::other("group switch failed").into());
            }
        }
    }
    for (key, index) in [
        ("ctrl-end", 2),
        ("ctrl-home", 0),
        ("pagedown", 2),
        ("pageup", 0),
    ] {
        press(key, cx)?;
        assert_eq!(view.read_with(cx, |v, _| v.selected), index);
    }
    press("shift-down", cx)?;
    view.update(cx, |v, cx| {
        let version = v.version;
        v.refresh(cx);
        assert!(v.selection.waiting && v.refresh_pending);
        assert_eq!(version, v.version);
    });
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
                .map(|id| (id, id.to_string()))
                .collect(),
            cx,
        )
    });
    press("ctrl-shift-q", cx)?;
    press("ctrl-down", cx)?;
    view.update(cx, |v, cx| {
        assert_eq!(v.queue.reserve(), Some(ids[1]));
        assert_eq!(v.queue_finished(false, cx), None);
        assert_eq!(v.queue.reserve(), Some(ids[1]));
        assert_eq!(v.queue_finished(true, cx), Some((1, 2)));
    });
    press("delete", cx)?;
    assert!(view.read_with(cx, |v, _| !v.queue_panel && v.queue.entries().is_empty()));
    press("ctrl-shift-enter", cx)?;
    if !matches!(events.try_recv()?, Message::Choose(ref selected, paste) if *selected == [ids[2], ids[1]] && paste.reverse)
    {
        return Err(io::Error::other("reverse paste lost the selection order").into());
    }
    press("shift-f10", cx)?;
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
            v.inspected(ticket, Err(io::Error::other("decode").into()), cx);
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
    press("ctrl-l", cx)?;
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
    })?;
    press("ctrl-,", cx)?;
    assert!(matches!(events.try_recv()?, Message::Startup(None)));
    view.update(cx, |v, cx| v.startup_status(Ok(false), cx));
    press("right", cx)?;
    press("left", cx)?;
    assert!(events.is_empty());
    for mode in ["light", "dark", "system"] {
        let config = clip_win32::Config::parse(&format!("theme = '{mode}'"))?;
        handle.update(cx, |_, window, cx| {
            crate::design::apply(&config, window.appearance(), cx);
            window.draw(cx).clear(cx);
        })?;
    }
    press("r", cx)?;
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
    press("escape", cx)?;
    handle.update(cx, |_, window, cx| {
        let v = view.read(cx);
        assert!(v.settings.focus.is_none());
        assert!(v.input.read(cx).focus_handle(cx).is_focused(window));
    })?;
    for expected in ["pin:true", ""] {
        press("ctrl-shift-p", cx)?;
        assert!(view.read_with(cx, |v, _| !v.refresh_pending && v.pending.contains(&0)));
        assert_eq!(
            view.read_with(cx, |v, cx| v.input.read(cx).value().to_string()),
            expected
        );
    }
    press("alt-q", cx)?;
    press("ctrl-shift-p", cx)?;
    if !view.read_with(cx, |v, _| v.filter.scope.alias.as_deref() == Some("")) {
        return Err(io::Error::other("alias search was not activated").into());
    }
    Ok(())
}
