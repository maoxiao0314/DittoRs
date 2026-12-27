#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use clip_macos::MacOS;
    use clip_platform::{Clipboard, Config, Controls, Event, Platform};

    // Reserve real system shortcuts only on an isolated test desktop.
    if std::env::var("DITTORS_TEST_CARBON").as_deref() != Ok("1") {
        return Ok(());
    }
    let original =
        Config::parse("[hotkeys]\nhistory='Ctrl+Option+Shift+F6'\nqueue='Ctrl+Option+Shift+F7'")?;
    let mut monitor = MacOS::watch(original.clone())?;
    if let Some(error) = &monitor.status().hotkey_error {
        return Err(error.clone().into());
    }
    let controls = monitor.controls();
    let events = monitor.take_events()?;
    controls.toggle_pause();
    assert!(matches!(events.try_recv(), Ok(Event::Paused(true))));
    let item = "Ctrl+Option+Shift+F8".parse()?;
    controls.bind(1, Some(item))?;
    let mut next = original.clone();
    next.hotkey = "Ctrl+Option+Shift+F9".parse()?;
    next.queue_hotkey = item;
    assert!(controls.reload(next.clone()).is_err());
    assert!(controls.bind(2, Some(original.hotkey)).is_err());
    assert!(controls.bind(2, Some(original.queue_hotkey)).is_err());
    controls.bind(2, Some(next.hotkey))?;
    controls.bind(2, None)?;
    controls.bind(1, None)?;
    controls.reload(next)?;
    controls.bind(1, Some(original.hotkey))?;
    controls.toggle_pause();
    assert!(matches!(events.try_recv(), Ok(Event::Paused(false))));
    drop(monitor);
    let diagnostics = MacOS::probe(Some(&original))?;
    assert!(diagnostics.status.hotkey_error.is_none() && diagnostics.conflicts.is_empty());
    println!("Carbon hotkey registration, failed reload rollback and teardown passed");
    Ok(())
}
