use super::*;
use clip_platform::Controls as _;

#[test]
fn first_history_hotkey_without_foreground_opens_without_a_paste_target() {
    let missing = || Err(Error::Stopped);
    let event = hotkey_event(Binding::Global(Shortcut::History), 0, missing);
    assert!(matches!(event, Event::Hotkey(target) if !target.is_foreground() && !target.restore()));
    for binding in [
        Binding::Item(7),
        Binding::Global(Shortcut::Queue),
        Binding::Global(Shortcut::PlainLatest),
    ] {
        assert!(matches!(
            hotkey_event(binding, 1, missing),
            Event::Warning(_)
        ));
    }
}

#[test]
fn tray_settings_and_logs_are_available_even_when_paused() {
    for paused in [true, false] {
        let items = tray_items(paused);
        assert!(items.contains(&(SETTINGS, clip_platform::i18n::tray::settings_label())));
        assert!(items.contains(&(LOGS, clip_platform::i18n::tray::open_logs_label())));
        assert!(items.contains(&(UPDATES, clip_platform::i18n::tray::check_updates_label())));
    }
}

#[test]
fn tray_left_release_toggles_once_and_right_click_is_a_menu() {
    let mut press = None;
    let mut click = |message, now| tray_click(message, &mut press, || now);
    let down = Some(Instant::now());
    assert_eq!(click(WM_LBUTTONDOWN, down), None);
    assert_eq!(click(WM_LBUTTONUP, None), Some(TrayClick::Toggle(down)));
    assert_eq!(click(WM_LBUTTONUP, None), Some(TrayClick::Toggle(None)));
    assert_eq!(click(WM_LBUTTONDBLCLK, None), None);
    assert_eq!(click(WM_RBUTTONUP, None), Some(TrayClick::Menu));
}

#[test]
fn tray_messages_end_on_complete_utf16_characters() {
    let mut buf = [0u16; 4];
    set_text(&mut buf, "中📝a");
    assert_eq!(String::from_utf16(&buf[..3]).unwrap(), "中📝");
    assert_eq!(buf[3], 0);
    set_text(&mut buf, "中文📝");
    assert_eq!(String::from_utf16(&buf[..2]).unwrap(), "中文");
    assert_eq!(buf[2], 0);
}

#[test]
fn hotkey_conflicts_preserve_old_bindings_and_rules() -> Result<()> {
    let (commands, rx) = mpsc::channel();
    let (events, _events) = mpsc::channel();
    let main = "Ctrl+Alt+Shift+F19".parse()?;
    let item = "Ctrl+Alt+Shift+F20".parse()?;
    let other = "Ctrl+Alt+Shift+F21".parse()?;
    let (pump, status) = Thread::start(Some(main), Mode::Probe, commands.clone(), events.clone())?;
    assert!(status.hotkey_error.is_none());
    let controls = pump.controls.clone();
    controls.bind(42, Some(item))?;
    controls.bind(42, Some(item))?;
    assert!(controls.bind(42, Some(main)).is_err());

    let (blocker, status) = Thread::start(Some(other), Mode::Probe, commands, events)?;
    assert!(status.hotkey_error.is_none());
    assert!(controls.bind(42, Some(other)).is_err());
    assert!(blocker.controls.bind(1, Some(item)).is_err());
    assert!(controls.bind(43, Some(item)).is_err());
    let mut next = Config::parse("[app_rules.'pwsh.exe']\nkeys='Ctrl+V'")?;
    next.hotkey = item;
    assert!(controls.reload(next.clone()).is_err());
    next.hotkey = other;
    assert!(controls.reload(next.clone()).is_err());
    assert!(rx.try_recv().is_err());
    assert!(blocker.controls.bind(1, Some(main)).is_err());

    drop(blocker);
    controls.reload(next)?;
    let Work::Reload(reloaded) = rx.try_recv().map_err(|_| Error::Stopped)? else {
        panic!("unexpected command")
    };
    assert_eq!(reloaded.rule("pwsh.exe").keys, crate::PasteKeys::CtrlV);
    controls.bind(42, Some(main))?;
    controls.bind(43, Some(item))?;
    controls.bind(42, None)?;
    controls.bind(43, Some(main))?;
    drop(pump);
    assert!(matches!(controls.bind(42, None), Err(Error::Stopped)));
    Ok(())
}

#[test]
fn queue_and_main_swap_or_roll_back_as_one_registration() -> Result<()> {
    let main: Hotkey = "Ctrl+Alt+Shift+F15".parse()?;
    let queue: Hotkey = "Ctrl+Alt+Shift+F16".parse()?;
    let spare = "Ctrl+Alt+Shift+F17".parse()?;
    let occupied = "Ctrl+Alt+Shift+F18".parse()?;
    let mut windows = Windows::create(Some(main), &Mode::Probe)?;
    let hwnd = windows.listener;
    let keys = &mut windows.bindings;
    let mut config = Config::default();
    config.hotkey = main;
    config.queue_hotkey = queue;
    keys.reload(hwnd, &config)?;
    config.hotkey = queue;
    assert!(keys.reload(hwnd, &config).is_err());
    assert!(keys.replace(hwnd, Binding::Item(4), Some(queue)).is_err());
    let (commands, _) = mpsc::channel();
    let (events, _) = mpsc::channel();
    let (blocker, status) = Thread::start(Some(occupied), Mode::Probe, commands, events)?;
    assert!(status.hotkey_error.is_none());
    config.hotkey = main;
    config.plain_hotkey = Some(spare);
    config.pause_hotkey = Some(occupied);
    assert!(keys.reload(hwnd, &config).is_err());
    blocker.controls.bind(2, Some(spare))?;
    assert!(blocker.controls.bind(3, Some(main)).is_err());
    assert!(blocker.controls.bind(3, Some(queue)).is_err());
    config.hotkey = queue;
    config.queue_hotkey = main;
    config.plain_hotkey = None;
    config.pause_hotkey = None;
    keys.reload(hwnd, &config)?;
    assert!(
        keys.replace(hwnd, Binding::Item(9), Some("Ctrl+T".parse()?))
            .is_err()
    );
    blocker.controls.bind(2, None)?;
    keys.replace(hwnd, Binding::Item(9), Some(spare))?;
    config.keymap = Config::parse("[keymap]\nedit='Ctrl+Alt+Shift+F17'")?.keymap;
    assert!(keys.reload(hwnd, &config).is_err());
    assert!(blocker.controls.bind(5, Some(spare)).is_err());
    keys.replace(hwnd, Binding::Global(Shortcut::Queue), None)?;
    blocker.controls.bind(3, Some(main))?;
    assert!(blocker.controls.bind(4, Some(queue)).is_err());
    Ok(())
}

#[test]
fn duplicate_wake_preserves_paused_capture() -> Result<()> {
    let root = tempfile::tempdir()?;
    let owner = Instance::acquire(root.path())?.unwrap();
    let gate = CaptureGate::default();
    gate.toggle();
    let mode = Mode::App(gate, Arc::new(owner));
    assert!(Instance::acquire(root.path())?.is_none());
    assert!(mode.wait_for_wake(0)?);
    assert!(!mode.wait_for_wake(0)?);
    assert_eq!(mode.generation(), None);
    Ok(())
}

#[test]
fn only_app_capture_is_controlled_by_the_tray() {
    let gate = CaptureGate::default();
    let root = tempfile::tempdir().unwrap();
    let owner = Instance::acquire(root.path()).unwrap().unwrap();
    let mode = Mode::App(gate.clone(), Arc::new(owner));
    assert_eq!(mode.generation(), Some(0));
    gate.toggle();
    assert_eq!(mode.generation(), None);
    assert_eq!(Mode::Watch.generation(), Some(0));
    assert_eq!(Mode::Probe.generation(), None);
    gate.toggle();
    assert_eq!(mode.generation(), Some(2));
}

fn send_notice(pump: &Thread, msg: u32, reason: u32) {
    // SAFETY: Send scalar notifications exclusively to our own still-live hidden window.
    let result = unsafe {
        SendMessageTimeoutW(
            HWND(pump.owner.hwnd as _),
            msg,
            WPARAM(reason as usize),
            LPARAM(0),
            SMTO_ABORTIFHUNG,
            2000,
            None,
        )
    };
    assert_ne!(result.0, 0);
}

fn test_app(root: &std::path::Path) -> Result<(Thread, mpsc::Receiver<Event>, CaptureGate)> {
    let owner = Instance::acquire(root)?.ok_or(Error::Stopped)?;
    let gate = CaptureGate::new(Config::parse("queue_hotkey='Ctrl+Alt+Shift+F14'")?);
    let mode = Mode::App(gate.clone(), Arc::new(owner));
    let (commands, _) = mpsc::channel();
    let (tx, rx) = mpsc::channel();
    let (pump, _) = Thread::start(None, mode, commands, tx)?;
    Ok((pump, rx, gate))
}

#[test]
fn lock_is_delivered_once_and_unlock_restores_instance_wake() -> Result<()> {
    use std::time::Duration;
    let root = tempfile::tempdir()?;
    let (pump, rx, gate) = test_app(root.path())?;
    let next = || rx.recv_timeout(Duration::from_secs(3));
    for paused in [false, true] {
        if paused {
            pump.controls.toggle_pause();
            assert!(matches!(next(), Ok(Event::Paused(true))));
        }
        send_notice(&pump, WM_WTSSESSION_CHANGE, WTS_SESSION_LOCK);
        assert!(matches!(next(), Ok(Event::SessionLocked)));
        assert!(gate.locked());
        assert_eq!(gate.generation(), None);
        assert!(matches!(
            rx.recv_timeout(Duration::from_millis(50)),
            Err(mpsc::RecvTimeoutError::Timeout)
        ));
        send_notice(&pump, WM_WTSSESSION_CHANGE, WTS_SESSION_LOCK);
        send_notice(&pump, WM_WTSSESSION_CHANGE, WTS_SESSION_UNLOCK);
        assert!(matches!(next(), Ok(Event::Recovered("session"))));
        assert!(!gate.locked());
        assert_eq!(gate.generation().is_none(), paused);
        assert!(Instance::acquire(root.path())?.is_none());
        assert!(matches!(next(), Ok(Event::Wake(_))));
        assert_eq!(gate.paused(), paused);
    }
    Ok(())
}

#[test]
fn suspend_and_disconnect_do_not_starve_instance_wake() -> Result<()> {
    let root = tempfile::tempdir()?;
    let (pump, rx, _) = test_app(root.path())?;
    let next = || rx.recv_timeout(std::time::Duration::from_secs(3));
    send_notice(&pump, WM_POWERBROADCAST, PBT_APMSUSPEND);
    send_notice(&pump, WM_POWERBROADCAST, PBT_APMPOWERSTATUSCHANGE);
    send_notice(&pump, WM_WTSSESSION_CHANGE, WTS_CONSOLE_DISCONNECT);
    send_notice(&pump, WM_POWERBROADCAST, PBT_APMRESUMEAUTOMATIC);
    assert!(matches!(next(), Ok(Event::Recovered("resume"))));
    assert!(Instance::acquire(root.path())?.is_none());
    assert!(matches!(next(), Ok(Event::Wake(_))));
    Ok(())
}

#[test]
fn hotkey_sent_to_shell_cannot_starve_instance_wake() -> Result<()> {
    let root = tempfile::tempdir()?;
    let (pump, rx, _) = test_app(root.path())?;
    // Only the listener window owns hotkeys. The shell must consume stray messages.
    send_notice(&pump, WM_HOTKEY, 0);
    send_notice(&pump, WM_WTSSESSION_CHANGE, WTS_SESSION_LOGON);
    let next = || rx.recv_timeout(std::time::Duration::from_secs(3));
    assert!(matches!(next(), Ok(Event::Recovered("session"))));
    assert!(Instance::acquire(root.path())?.is_none());
    assert!(matches!(next(), Ok(Event::Wake(_))));
    Ok(())
}

#[test]
fn screenshot_source_survives_destruction_of_the_publishers_window() -> Result<()> {
    let (commands, _) = mpsc::channel();
    let (tx, _rx) = mpsc::channel();
    let (publisher, _) = Thread::start(None, Mode::Probe, commands, tx)?;
    let hwnd = HWND(publisher.owner.hwnd as _);
    let (_, pid) = crate::target::identity(hwnd).unwrap();
    assert_eq!(pid, std::process::id());
    let listener = CaptureWindow::default();
    listener.record(1, 17, Some(pid), || 17);
    drop(publisher);
    let name = listener.resolve_owner(1, 17, None).unwrap();
    assert_eq!(std::env::current_exe()?.file_name().unwrap(), name.as_str());
    Ok(())
}

#[test]
fn hidden_window_handles_sent_broadcasts_without_opening_clipboard() -> Result<()> {
    use std::time::Duration;
    let (commands, _) = mpsc::channel();
    let (tx, rx) = mpsc::channel();
    let (pump, _) = Thread::start(Some("Ctrl+Alt+F24".parse()?), Mode::Probe, commands, tx)?;
    // SAFETY: Registration uses the same static Shell notification name as the pump.
    let taskbar = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };
    for (msg, reason, expected) in [
        (taskbar, 0, "explorer"),
        (WM_POWERBROADCAST, PBT_APMRESUMEAUTOMATIC, "resume"),
        (WM_WTSSESSION_CHANGE, WTS_SESSION_UNLOCK, "session"),
        (taskbar, 0, "explorer"),
    ] {
        send_notice(&pump, msg, reason);
        assert!(
            matches!(rx.recv_timeout(Duration::from_secs(3)), Ok(Event::Recovered(actual)) if actual == expected)
        );
    }
    Ok(())
}

#[test]
fn only_confirmed_session_end_requests_graceful_exit() -> Result<()> {
    use std::time::Duration;
    let (commands, _) = mpsc::channel();
    let (tx, rx) = mpsc::channel();
    let (pump, _) = Thread::start(Some("Ctrl+Shift+F23".parse()?), Mode::Probe, commands, tx)?;
    let send = |msg, flag| {
        let mut response = 0;
        // SAFETY: Only our own hidden probe receives the scalar message. The
        // result slot remains valid until the bounded synchronous call returns.
        let result = unsafe {
            SendMessageTimeoutW(
                HWND(pump.owner.hwnd as _),
                msg,
                WPARAM(flag),
                LPARAM(0),
                SMTO_ABORTIFHUNG,
                2000,
                Some(&mut response),
            )
        };
        assert_ne!(result.0, 0);
        response
    };
    assert_eq!(send(WM_QUERYENDSESSION, 0), 1);
    send(WM_ENDSESSION, 0);
    assert!(rx.recv_timeout(Duration::from_millis(50)).is_err());
    send(WM_ENDSESSION, 1);
    assert!(matches!(
        rx.recv_timeout(Duration::from_secs(3)),
        Ok(Event::Stopped)
    ));
    Ok(())
}

#[test]
fn only_restart_resume_and_reconnect_trigger_recovery() {
    let shell = 0xc123;
    assert_eq!(recovery(shell, 0, shell), Some("explorer"));
    assert_eq!(
        recovery(WM_POWERBROADCAST, PBT_APMRESUMEAUTOMATIC, shell),
        Some("resume")
    );
    assert_eq!(
        recovery(WM_WTSSESSION_CHANGE, WTS_SESSION_UNLOCK, shell),
        Some("session")
    );
    assert_eq!(
        recovery(WM_WTSSESSION_CHANGE, WTS_SESSION_LOCK, shell),
        None
    );
    assert_eq!(recovery(WM_POWERBROADCAST, PBT_APMSUSPEND, shell), None);
}

#[test]
fn reserved_hotkey_reports_the_owner_and_an_alternative() {
    let message = conflict("Win+V".parse().unwrap());
    assert!(message.contains("24H2") && message.contains("Ctrl+`"));
    assert!(!conflict("Alt+F8".parse().unwrap()).contains("24H2"));
}
