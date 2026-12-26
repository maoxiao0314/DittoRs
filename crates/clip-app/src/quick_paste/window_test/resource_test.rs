use super::*;

/// Run in its own test process. PowerShell reads counters for this process only.
#[test]
#[ignore = "requires a closed synthetic 10k DITTORS_HIDDEN_DB, run with --ignored --nocapture"]
fn hidden_resource_probe() -> Result<()> {
    use std::time::{Duration, Instant};

    fn sample(stage: &str) -> Result<()> {
        let pid = std::process::id();
        eprintln!(
            "stage={stage} pid={pid} {}",
            crate::Host::process_sample()?.trim()
        );
        Ok(())
    }
    let dir = tempfile::tempdir()?;
    std::fs::copy(
        std::env::var("DITTORS_HIDDEN_DB")?,
        dir.path().join("history.db"),
    )?;
    sample("before")?;
    let (ui, events) = async_channel::unbounded();
    let (jobs, work) = async_channel::bounded(4);
    let (done, outcome) = mpsc::channel();
    let start = Instant::now();
    let state = history::open(
        dir.path(),
        ui.clone(),
        work,
        Default::default(),
        true,
        Box::new(|_, _| Ok(())),
    )?;
    let (search, groups) = (state.search, state.groups);
    let history_us = start.elapsed().as_micros();
    let idle_jobs = jobs.clone();
    let (app, private_text) = crate::application_with_private_text();
    app
        .with_assets(crate::design::AppAssets)
        .run(move |cx| {
        let callback_us = start.elapsed().as_micros();
        cx.set_global(private_text);
        crate::design::init(cx);
        let config = clip_platform::Config::default();
        crate::design::apply(&config, cx.window_appearance(), cx);
        let (w, h) = clip_platform::geometry::logical_size(config.popup_size(), config.preview);
        let options = crate::overlay::popup_options(w as f32, h as f32);
        assert!(!options.show && !options.focus);
        let opening = gpui_kit::open_window(options, cx, move |window, cx| {
            cx.new(|cx| QuickPasteWindow::new(search, groups, ui, config, window, cx))
        });
        cx.spawn(async move |cx| {
            let measured: Result<()> = async {
                let (handle, view) = opening.await?;
                let popup = handle.update(cx, |_, window, _| crate::native_popup(window))??;
                assert!(!popup.is_visible() && !popup.is_foreground());
                popup.prepare((w,h))?;
                handle.update(cx, |_, window, cx| window.draw(cx).clear(cx))?;
                let frame_us = start.elapsed().as_micros();
                let Message::Page(version, result) = events.recv().await? else { panic!() };
                view.update(cx, |v, cx| v.receive(version, result, cx));
                assert!(view.read_with(cx, |v,_| v.get(0).is_some()));
                let selectable_us = start.elapsed().as_micros();
                let Message::Total(v, total) = events.recv().await? else {panic!()};
                view.update(cx, |view, cx| view.receive_total(v,total,cx));
                assert_eq!(view.read_with(cx, |v,_| v.total), 10_000);
                handle.update(cx, |_, window, cx| window.draw(cx).clear(cx))?;
                assert!(!popup.is_visible() && !popup.is_foreground());
                let ready_us = start.elapsed().as_micros();
                eprintln!("times_us history={history_us} callback={callback_us} frame={frame_us} selectable={selectable_us} ready={ready_us}");
                sample("ready")?;
                let trim = crate::trim_after_idle(popup, &idle_jobs, cx);
                cx.background_executor().timer(Duration::from_secs(6)).await;
                assert!(!popup.is_visible() && !popup.is_foreground());
                sample("pre_trim")?;
                trim.await;
                assert!(!popup.is_visible() && !popup.is_foreground());
                sample("post_trim")?;
                Ok(())
            }.await;
            let _ = done.send(measured);
            cx.update(|cx| cx.quit());
        }).detach();
    });
    drop(jobs);
    assert!(state.writer.join().is_ok());
    outcome.recv()?
}
