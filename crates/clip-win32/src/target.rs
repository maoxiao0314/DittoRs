use std::{
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

use windows::{
    Win32::{
        Foundation::{HANDLE, HWND, POINT, RECT},
        Graphics::Gdi::{
            ClientToScreen, GetMonitorInfoW, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITORINFO,
            MonitorFromPoint,
        },
        Security::{
            GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, IsValidSid,
            SECURITY_MAX_SID_SIZE, TOKEN_ELEVATION, TOKEN_MANDATORY_LABEL, TOKEN_QUERY,
            TokenElevation, TokenIntegrityLevel,
        },
        System::{
            DataExchange::GetClipboardOwner,
            Threading::{
                GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_NAME_WIN32,
                PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
            },
        },
        UI::{
            HiDpi::{
                AreDpiAwarenessContextsEqual, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
                GetThreadDpiAwarenessContext, SetProcessDpiAwarenessContext,
            },
            Input::KeyboardAndMouse::{
                GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT,
                KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, SendInput, VIRTUAL_KEY, VK_CONTROL,
                VK_INSERT, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT, VK_V,
            },
            WindowsAndMessaging::{
                GUITHREADINFO, GetClassNameW, GetCursorPos, GetForegroundWindow, GetGUIThreadInfo,
                GetWindowRect, GetWindowThreadProcessId, SetForegroundWindow,
            },
        },
    },
    core::{Owned, PWSTR},
};

use crate::{Error, PasteKeys, PasteOutcome, PasteRule, Result, i18n};

#[derive(Clone, Debug)]
pub struct Target {
    pub captured_at: Instant,
    window: isize,
    focus: Option<isize>,
    tid: u32,
    pub(crate) anchor: POINT,
    pub app: String,
    pub pid: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Placement {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

pub fn enable_dpi() -> Result<()> {
    let desired = DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2;
    // SAFETY: The context is a documented constant. Set it before creating any windows.
    unsafe {
        if !AreDpiAwarenessContextsEqual(GetThreadDpiAwarenessContext(), desired).as_bool() {
            SetProcessDpiAwarenessContext(desired)?;
        }
    }
    Ok(())
}

pub(crate) fn identity(hwnd: HWND) -> Option<(u32, u32)> {
    let mut pid = 0;
    // SAFETY: pid is writable and an expired HWND returns a zero thread ID.
    let tid = unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    (tid != 0 && pid != 0).then_some((tid, pid))
}

fn process(pid: u32) -> Result<Owned<HANDLE>> {
    // SAFETY: On success we own a real process handle and transfer it once to Owned.
    Ok(unsafe { Owned::new(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid)?) })
}

fn app_name(pid: u32) -> Result<String> {
    let process = process(pid)?;
    let mut path = vec![0u16; 32768];
    let mut len = path.len() as u32;
    // SAFETY: The handle remains open and len is the writable UTF-16 buffer capacity.
    unsafe {
        QueryFullProcessImageNameW(
            *process,
            PROCESS_NAME_WIN32,
            PWSTR(path.as_mut_ptr()),
            &mut len,
        )?
    };
    let name = path[..len as usize]
        .rsplit(|&c| c == b'\\' as u16)
        .next()
        .unwrap_or_default();
    Ok(String::from_utf16_lossy(name))
}

pub(crate) fn owner_app() -> Option<String> {
    // SAFETY: The window is borrowed only for a checked identity lookup.
    let hwnd = unsafe { GetClipboardOwner() }.ok()?;
    app_name(identity(hwnd)?.1).ok()
}

fn gui_info(tid: u32) -> Option<GUITHREADINFO> {
    let mut info = GUITHREADINFO {
        cbSize: size_of::<GUITHREADINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: info is writable and cbSize describes the entire structure.
    unsafe { GetGUIThreadInfo(tid, &mut info) }.ok()?;
    Some(info)
}

fn same_focus(expected: isize, current: Option<&GUITHREADINFO>) -> bool {
    current.is_some_and(|info| info.hwndFocus.0 as isize == expected)
}

fn anchor(hwnd: HWND, info: Option<&GUITHREADINFO>) -> Result<POINT> {
    if let Some(info) = info
        && !info.hwndCaret.is_invalid()
        && info.rcCaret.bottom > info.rcCaret.top
    {
        let mut point = POINT {
            x: info.rcCaret.left,
            y: info.rcCaret.bottom,
        };
        // SAFETY: rcCaret is in this caret window's client coordinates. Conversion is checked.
        if unsafe { ClientToScreen(info.hwndCaret, &mut point) }.as_bool() {
            return Ok(point);
        }
    }
    let mut point = POINT::default();
    // SAFETY: Both output structures are writable and outlive their respective calls.
    unsafe {
        if GetCursorPos(&mut point).is_ok() {
            return Ok(point);
        }
        let mut rect = RECT::default();
        GetWindowRect(hwnd, &mut rect)?;
        Ok(POINT {
            x: rect.left.midpoint(rect.right),
            y: rect.top.midpoint(rect.bottom),
        })
    }
}

fn taskbar_class(class: &str) -> bool {
    matches!(
        class,
        "Shell_TrayWnd"
            | "Shell_SecondaryTrayWnd"
            | "NotifyIconOverflowWindow"
            | "TopLevelWindowForOverflowXamlIsland"
    )
}

pub fn taskbar_foreground() -> bool {
    let mut class = [0u16; 64];
    // SAFETY: The foreground handle is borrowed only during this call. A missing or
    // destroyed window returns zero. GetClassNameW respects the buffer capacity.
    let len = unsafe { GetClassNameW(GetForegroundWindow(), &mut class) };
    taskbar_class(&String::from_utf16_lossy(&class[..len as usize]))
}

pub fn snapshot() -> Result<Target> {
    let captured_at = Instant::now();
    // SAFETY: This is a borrowed window identifier, validated before use.
    let hwnd = unsafe { GetForegroundWindow() };
    let (tid, pid) = identity(hwnd).ok_or(Error::Invalid(i18n::no_foreground()))?;
    let info = gui_info(tid);
    Ok(Target {
        captured_at,
        window: hwnd.0 as isize,
        focus: info.as_ref().map(|g| g.hwndFocus.0 as isize),
        tid,
        pid,
        app: app_name(pid).unwrap_or_default(),
        anchor: anchor(hwnd, info.as_ref())?,
    })
}

pub(crate) fn monitor_at(point: POINT) -> Result<(HMONITOR, RECT)> {
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: MonitorFromPoint borrows no memory. The output structure is writable and sized.
    unsafe {
        let monitor = MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST);
        GetMonitorInfoW(monitor, &mut info).ok()?;
        Ok((monitor, info.rcWork))
    }
}

pub(crate) fn clamp(point: POINT, work: RECT, width: i32, height: i32) -> Result<Placement> {
    let width = width.min(work.right.saturating_sub(work.left));
    let height = height.min(work.bottom.saturating_sub(work.top));
    if width <= 0 || height <= 0 {
        return Err(Error::Invalid(i18n::work_area()));
    }
    Ok(Placement {
        x: point.x.clamp(work.left, work.right - width),
        y: point.y.clamp(work.top, work.bottom - height),
        width,
        height,
    })
}

impl Target {
    /// Explorer may briefly have no foreground window. A detached target can
    /// position history but can never pass the identity checks for SendInput.
    pub fn detached() -> Self {
        let mut anchor = POINT::default();
        // SAFETY: The pointer is valid for this synchronous call.
        let _ = unsafe { GetCursorPos(&mut anchor) };
        Self {
            captured_at: Instant::now(),
            window: 0,
            focus: None,
            tid: 0,
            pid: 0,
            app: String::new(),
            anchor,
        }
    }

    /// All dimensions and returned screen coordinates are physical pixels.
    pub fn placement(&self, width: i32, height: i32) -> Result<Placement> {
        let (_, work) = monitor_at(self.anchor)?;
        clamp(self.anchor, work, width, height)
    }

    pub(crate) fn is_foreground(&self) -> bool {
        let hwnd = HWND(self.window as _);
        identity(hwnd) == Some((self.tid, self.pid))
            // SAFETY: Compare a borrowed foreground handle without retaining it.
            && unsafe { GetForegroundWindow() } == hwnd
            && self.focus.is_none_or(|focus| same_focus(focus, gui_info(self.tid).as_ref()))
    }

    pub fn restore(&self) -> bool {
        let hwnd = HWND(self.window as _);
        if identity(hwnd) != Some((self.tid, self.pid)) {
            return false;
        }
        // SAFETY: We rechecked the captured process and thread. Windows decides activation rights.
        unsafe { GetForegroundWindow() == hwnd || SetForegroundWindow(hwnd).as_bool() }
    }

    pub(crate) fn center(&self) -> POINT {
        let hwnd = HWND(self.window as _);
        let mut rect = RECT::default();
        if identity(hwnd) == Some((self.tid, self.pid))
            // SAFETY: rect is writable, and a vanished foreground window falls back to the snapshot.
            && unsafe { GetWindowRect(hwnd, &mut rect) }.is_ok()
        {
            POINT {
                x: rect.left.midpoint(rect.right),
                y: rect.top.midpoint(rect.bottom),
            }
        } else {
            self.anchor
        }
    }

    pub(crate) fn send(
        &self,
        rule: &PasteRule,
        sequence: u32,
        stopping: &AtomicBool,
        direct: bool,
    ) -> Result<PasteOutcome> {
        let hwnd = HWND(self.window as _);
        if identity(hwnd) != Some((self.tid, self.pid)) {
            return Ok(PasteOutcome::FocusLost);
        }
        // SAFETY: The pseudo-handle is borrowed, never closed. The target still has its original identity.
        let current = unsafe { GetCurrentProcess() };
        if direct {
            if !self.is_foreground() {
                return Ok(PasteOutcome::FocusLost);
            }
        } else {
            self.restore();
        }
        let (Ok(own), Ok(other)) = (
            integrity(current),
            process(self.pid).and_then(|p| integrity(*p)),
        ) else {
            return Ok(PasteOutcome::InputBlocked);
        };
        if other > own {
            return Ok(PasteOutcome::Elevated);
        }
        // A failed GUI query still permits clipboard-only fallback, never automatic input.
        if self.focus.is_none() {
            return Ok(PasteOutcome::InputBlocked);
        }
        if !direct && !wait_for(Duration::from_millis(80), || self.is_foreground()) {
            return Ok(PasteOutcome::FocusLost);
        }
        let check = || {
            if stopping.load(Ordering::Acquire) {
                return Err(Error::Stopped);
            }
            Ok(if !self.is_foreground() {
                Some(PasteOutcome::FocusLost)
            } else if sequence == 0 || crate::clipboard::sequence() != sequence {
                Some(PasteOutcome::ClipboardChanged)
            } else {
                None
            })
        };
        if let Some(outcome) = await_paste(rule.delay_ms, check, modifiers_released)? {
            return Ok(outcome);
        }
        let keys: &[VIRTUAL_KEY] = match rule.keys {
            PasteKeys::CtrlV => &[VK_CONTROL, VK_V],
            PasteKeys::CtrlShiftV => &[VK_CONTROL, VK_SHIFT, VK_V],
            PasteKeys::ShiftInsert => &[VK_SHIFT, VK_INSERT],
        };
        let ok = send_chord(keys, |events| {
            // SAFETY: All elements are initialized keyboard inputs, and cbSize describes one INPUT.
            unsafe { SendInput(events, size_of::<INPUT>() as i32) as usize }
        });
        Ok(if ok {
            PasteOutcome::Sent
        } else {
            PasteOutcome::InputBlocked
        })
    }
}

/// Return the current process's elevation flag and mandatory integrity RID.
pub fn process_permissions() -> Result<(bool, u32)> {
    let mut token = Owned::<HANDLE>::default();
    let mut elevation = TOKEN_ELEVATION::default();
    let mut len = 0;
    // SAFETY: The current process is borrowed, and the token and typed output live through the query.
    unsafe {
        let current = GetCurrentProcess();
        OpenProcessToken(current, TOKEN_QUERY, &mut *token)?;
        GetTokenInformation(
            *token,
            TokenElevation,
            Some((&raw mut elevation).cast()),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut len,
        )?;
        Ok((elevation.TokenIsElevated != 0, integrity(current)?))
    }
}

fn integrity(process: HANDLE) -> Result<u32> {
    #[repr(C)]
    struct Level {
        label: TOKEN_MANDATORY_LABEL,
        sid: [u8; SECURITY_MAX_SID_SIZE as usize],
    }
    let mut level = Level {
        label: TOKEN_MANDATORY_LABEL::default(),
        sid: [0; SECURITY_MAX_SID_SIZE as usize],
    };
    let mut token = Owned::<HANDLE>::default();
    let mut len = 0;
    // SAFETY: Both handles and the aligned label + maximum SID buffer live through the RID read.
    unsafe {
        OpenProcessToken(process, TOKEN_QUERY, &mut *token)?;
        GetTokenInformation(
            *token,
            TokenIntegrityLevel,
            Some((&raw mut level).cast()),
            size_of::<Level>() as u32,
            &mut len,
        )?;
        let sid = level.label.Label.Sid;
        if sid.0.is_null() || !IsValidSid(sid).as_bool() {
            return Err(Error::Invalid(i18n::integrity_sid()));
        }
        let count = *GetSidSubAuthorityCount(sid);
        let index = count
            .checked_sub(1)
            .ok_or(Error::Invalid(i18n::integrity_rid()))?;
        Ok(*GetSidSubAuthority(sid, index.into()))
    }
}

fn wait_for(timeout: Duration, ready: impl Fn() -> bool) -> bool {
    let start = Instant::now();
    while !ready() {
        let remaining = timeout.saturating_sub(start.elapsed());
        if remaining.is_zero() {
            return false;
        }
        thread::sleep(remaining.min(Duration::from_millis(5)));
    }
    true
}

fn await_paste(
    delay_ms: u64,
    mut check: impl FnMut() -> Result<Option<PasteOutcome>>,
    released: impl Fn() -> bool,
) -> Result<Option<PasteOutcome>> {
    let mut deadline = Instant::now() + Duration::from_millis(400);
    let mut delaying = false;
    loop {
        if let Some(outcome) = check()? {
            return Ok(Some(outcome));
        }
        if released() {
            if !delaying {
                delaying = true;
                deadline = Instant::now() + Duration::from_millis(delay_ms);
            }
        } else if delaying {
            return Ok(Some(PasteOutcome::ModifiersHeld));
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Ok((!delaying).then_some(PasteOutcome::ModifiersHeld));
        }
        thread::sleep(remaining.min(Duration::from_millis(5)));
    }
}

fn modifiers_released() -> bool {
    [VK_CONTROL, VK_MENU, VK_SHIFT, VK_LWIN, VK_RWIN]
        .iter()
        .all(|key| {
            // SAFETY: Only documented virtual-key codes are queried. The high bit indicates down.
            unsafe { GetAsyncKeyState(i32::from(key.0)) >= 0 }
        })
}

fn send_chord(keys: &[VIRTUAL_KEY], mut send: impl FnMut(&[INPUT]) -> usize) -> bool {
    let events: Vec<_> = keys
        .iter()
        .chain(keys.iter().rev())
        .enumerate()
        .map(|(i, &key)| {
            let mut flags = if i >= keys.len() {
                KEYEVENTF_KEYUP
            } else {
                Default::default()
            };
            if key == VK_INSERT {
                flags |= KEYEVENTF_EXTENDEDKEY;
            }
            INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: key,
                        dwFlags: flags,
                        ..Default::default()
                    },
                },
            }
        })
        .collect();
    let sent = send(&events);
    if sent == events.len() {
        return true;
    }
    // A partial prefix can leave only the outermost keys down.
    let mut held = sent.min(events.len() - sent);
    while held > 0 {
        let released = send(&events[events.len() - held..]);
        if released == 0 {
            break;
        }
        held -= released;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn taskbar_includes_secondary_and_overflow_but_not_explorer_windows() {
        for class in [
            "Shell_TrayWnd",
            "Shell_SecondaryTrayWnd",
            "NotifyIconOverflowWindow",
            "TopLevelWindowForOverflowXamlIsland",
        ] {
            assert!(taskbar_class(class));
        }
        for class in ["CabinetWClass", "Notepad", ""] {
            assert!(!taskbar_class(class));
        }
    }

    #[test]
    fn physical_bounds_handle_portrait_left_display_and_taskbar() -> Result<()> {
        let work = RECT {
            left: -1032,
            top: -760,
            right: 0,
            bottom: 1120,
        };
        assert_eq!(
            clamp(POINT { x: -5, y: 1090 }, work, 720, 900)?,
            Placement {
                x: -720,
                y: 220,
                width: 720,
                height: 900
            }
        );
        assert_eq!(
            clamp(POINT { x: -1080, y: -800 }, work, 1440, 2200)?,
            Placement {
                x: -1032,
                y: -760,
                width: 1032,
                height: 1880
            }
        );
        assert!(clamp(POINT::default(), work, 0, 5).is_err());
        assert!(clamp(POINT::default(), RECT::default(), 80, 90).is_err());
        Ok(())
    }

    #[test]
    fn token_integrity_can_be_queried_for_our_own_process() -> Result<()> {
        // SAFETY: The current process pseudo-handle is borrowed only for the token query.
        let current = unsafe { GetCurrentProcess() };
        let reopened = process(std::process::id())?;
        assert_eq!(integrity(current)?, integrity(*reopened)?);
        assert_eq!(process_permissions()?.1, integrity(current)?);
        Ok(())
    }

    #[test]
    fn stale_window_and_held_keys_do_not_trigger_input() -> Result<()> {
        let stale = Target {
            captured_at: Instant::now(),
            window: 0,
            focus: None,
            tid: 0,
            pid: 0,
            anchor: POINT::default(),
            app: String::new(),
        };
        assert!(!stale.is_foreground());
        assert!(crate::PasteGuard::direct(123, stale.clone()).is_direct());
        assert!(!stale.restore());
        let rule = PasteRule {
            keys: PasteKeys::CtrlV,
            delay_ms: 0,
        };
        assert!(matches!(
            stale.send(&rule, 1, &AtomicBool::new(false), true)?,
            PasteOutcome::FocusLost
        ));
        assert!(!wait_for(Duration::ZERO, || false));
        assert!(wait_for(Duration::ZERO, || true));
        Ok(())
    }

    #[test]
    fn null_focus_does_not_match_a_new_input_field() {
        let mut info = GUITHREADINFO::default();
        assert!(same_focus(0, Some(&info)));
        info.hwndFocus = HWND(std::ptr::dangling_mut());
        assert!(!same_focus(0, Some(&info)));
        assert!(same_focus(info.hwndFocus.0 as isize, Some(&info)));
        assert!(!same_focus(1, None));
        assert!(!same_focus(0, None));
    }

    #[test]
    fn paste_delay_stops_at_the_first_observed_interruption() -> Result<()> {
        for outcome in [PasteOutcome::FocusLost, PasteOutcome::ClipboardChanged] {
            let mut checks = [None, Some(outcome), None].into_iter();
            assert_eq!(
                await_paste(100, || Ok(checks.next().flatten()), || true)?,
                Some(outcome)
            );
            assert_eq!(checks.len(), 1);
            assert_eq!(
                await_paste(0, || Ok(Some(outcome)), || false)?,
                Some(outcome)
            );
        }
        assert_eq!(await_paste(0, || Ok(None), || true)?, None);
        assert!(matches!(
            await_paste(0, || Err(Error::Stopped), || true),
            Err(Error::Stopped)
        ));
        Ok(())
    }

    #[test]
    fn partial_key_releases_continue_until_done_or_blocked() {
        for (accepted, expected) in [
            (vec![3, 1, 1, 1], vec![6, 3, 2, 1]),
            (vec![3, 1, 0], vec![6, 3, 2]),
        ] {
            let mut accepted = accepted.into_iter();
            let mut calls = Vec::new();
            assert!(!send_chord(&[VK_CONTROL, VK_SHIFT, VK_V], |events| {
                calls.push(events.len());
                accepted.next().unwrap()
            }));
            assert_eq!(calls, expected);
        }
    }

    #[test]
    fn simulated_partial_input_releases_only_keys_still_down() {
        let chord = [VK_CONTROL, VK_SHIFT, VK_V];
        for accepted in 0..=6 {
            let mut held = Vec::new();
            let mut first = true;
            let ok = send_chord(&chord, |events| {
                let count = if first { accepted } else { events.len() };
                first = false;
                for event in &events[..count] {
                    assert_eq!(event.r#type, INPUT_KEYBOARD);
                    // SAFETY: send_chord initializes the keyboard variant of every input.
                    let key = unsafe { event.Anonymous.ki };
                    if key.dwFlags.contains(KEYEVENTF_KEYUP) {
                        assert_eq!(held.pop(), Some(key.wVk));
                    } else {
                        held.push(key.wVk);
                    }
                }
                count
            });
            assert_eq!(ok, accepted == 6);
            assert!(held.is_empty());
        }
    }
    #[test]
    fn detached_wake_target_never_receives_input() {
        let target = Target::detached();
        assert!(!target.is_foreground());
        assert!(!target.restore());
    }
}
