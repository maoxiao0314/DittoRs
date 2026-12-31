use std::{
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

use windows::{
    Win32::{
        Foundation::{ERROR_ACCESS_DENIED, HANDLE, HWND, POINT, RECT},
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
                KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, MAPVK_VK_TO_VSC, MapVirtualKeyW, SendInput,
                VIRTUAL_KEY, VK_CONTROL, VK_INSERT, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT, VK_V,
            },
            WindowsAndMessaging::{
                GUITHREADINFO, GetClassNameW, GetCursorPos, GetForegroundWindow, GetGUIThreadInfo,
                GetWindowRect, GetWindowThreadProcessId, SetForegroundWindow,
            },
        },
    },
    core::{Owned, PWSTR},
};

use crate::{Error, PasteKeys, PasteOutcome, PasteRule, Placement, Result, i18n};
use clip_platform::Foreground as _;
use clip_platform::geometry::{Point, Rect, clamp};

#[derive(Clone, Debug)]
pub struct Target {
    pub(crate) captured_at: Instant,
    window: isize,
    focus: Option<isize>,
    tid: u32,
    pub(crate) anchor: POINT,
    pub(crate) app: String,
    pub(crate) pid: u32,
}

pub fn enable_dpi() -> Result<()> {
    let desired = DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2;
    // SAFETY: The context is a documented constant. Set it before creating any windows.
    unsafe {
        if !AreDpiAwarenessContextsEqual(GetThreadDpiAwarenessContext(), desired).as_bool() {
            SetProcessDpiAwarenessContext(desired).map_err(crate::native)?;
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

fn process(pid: u32) -> windows::core::Result<OwnedHandle> {
    // SAFETY: On success we own a real process handle and transfer it once to OwnedHandle.
    Ok(unsafe {
        OwnedHandle::from_raw_handle(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid)?.0)
    })
}

fn app_name(pid: u32) -> Result<String> {
    process_name(&process(pid).map_err(crate::native)?)
}

fn process_name(process: &OwnedHandle) -> Result<String> {
    let query = |buf: &mut [u16]| {
        let mut len = buf.len() as u32;
        // SAFETY: The handle stays open and len is the writable UTF-16 capacity
        // for both the stack buffer and the optional long-path heap allocation.
        unsafe {
            QueryFullProcessImageNameW(
                HANDLE(process.as_raw_handle()),
                PROCESS_NAME_WIN32,
                PWSTR(buf.as_mut_ptr()),
                &mut len,
            )
        }
        .map(|()| len as usize)
    };
    // Stack fast path avoids a 64 KiB heap allocation on every clipboard event / hotkey snapshot.
    let mut stack = [0u16; 512];
    let mut heap;
    let slice = match query(&mut stack) {
        Ok(len) => &stack[..len],
        Err(err)
            if err.code() == windows::Win32::Foundation::ERROR_INSUFFICIENT_BUFFER.to_hresult() =>
        {
            heap = vec![0u16; 32768];
            let len = query(&mut heap).map_err(crate::native)?;
            &heap[..len]
        }
        Err(err) => return Err(crate::native(err)),
    };
    let name = slice
        .rsplit(|&c| c == b'\\' as u16)
        .next()
        .unwrap_or_default();
    Ok(String::from_utf16_lossy(name))
}

fn owner_pid() -> Option<u32> {
    // SAFETY: The window is borrowed only for a checked identity lookup.
    let hwnd = unsafe { GetClipboardOwner() }.ok()?;
    Some(identity(hwnd)?.1)
}

struct ClipboardOwner {
    generation: u32,
    sequence: u32,
    pid: u32,
    process: OwnedHandle,
}

// Commands can lag behind the actual clipboard. Keep only the latest evidence
// per listener and look it up by the sequence observed under OpenClipboard.
#[derive(Default)]
pub(crate) struct CaptureWindow {
    pub hwnd: isize,
    latest: Mutex<Option<Arc<ClipboardOwner>>>,
}

impl CaptureWindow {
    pub(crate) fn new(hwnd: isize) -> Self {
        Self {
            hwnd,
            ..Self::default()
        }
    }

    pub(crate) fn remember(&self, generation: u32, sequence: u32) {
        if sequence != 0 {
            self.record(
                generation,
                sequence,
                owner_pid(),
                crate::clipboard::sequence,
            );
        }
    }

    pub(crate) fn record(
        &self,
        generation: u32,
        sequence: u32,
        pid: Option<u32>,
        current: impl FnOnce() -> u32,
    ) {
        // Pin the process before a transient screenshot HWND disappears. Do not
        // hold the mutex during native calls, including closing a replaced handle.
        let next = pid.and_then(|pid| {
            Some(Arc::new(ClipboardOwner {
                generation,
                sequence,
                pid,
                process: process(pid).ok()?,
            }))
        });
        if current() != sequence {
            return;
        }
        let previous = {
            let mut latest = self.latest.lock().unwrap_or_else(|p| p.into_inner());
            if next.is_none()
                && latest.as_ref().is_some_and(|o| {
                    (o.generation, o.sequence) == (generation, sequence)
                        && pid.is_none_or(|pid| pid == o.pid)
                })
            {
                return;
            }
            std::mem::replace(&mut *latest, next)
        };
        drop(previous);
    }

    pub(crate) fn owner_app(&self, generation: u32, current: u32) -> Option<String> {
        self.resolve_owner(generation, current, owner_pid())
    }

    pub(crate) fn resolve_owner(
        &self,
        generation: u32,
        current: u32,
        live: Option<u32>,
    ) -> Option<String> {
        let hint = self
            .latest
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        if let Some(hint) = hint
            && current != 0
            && current == hint.sequence
            && generation == hint.generation
            && live.is_none_or(|pid| pid == hint.pid)
        {
            return process_name(&hint.process).ok();
        }
        app_name(live?).ok()
    }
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
        GetWindowRect(hwnd, &mut rect).map_err(crate::native)?;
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

pub(crate) fn screen_point(POINT { x, y }: POINT) -> Point {
    Point { x, y }
}

pub(crate) fn screen_rect(rect: RECT) -> Rect {
    Rect {
        left: rect.left,
        top: rect.top,
        right: rect.right,
        bottom: rect.bottom,
    }
}

pub(crate) fn monitor_at(point: POINT) -> Result<(HMONITOR, Rect)> {
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: MonitorFromPoint borrows no memory. The output structure is writable and sized.
    unsafe {
        let monitor = MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST);
        GetMonitorInfoW(monitor, &mut info)
            .ok()
            .map_err(crate::native)?;
        Ok((monitor, screen_rect(info.rcWork)))
    }
}

impl clip_platform::Foreground for Target {
    fn snapshot() -> Result<Self> {
        snapshot()
    }
    fn app(&self) -> &str {
        &self.app
    }
    fn window_identity(&self) -> [u64; 3] {
        [
            self.window as u64,
            self.focus.unwrap_or_default() as u64,
            (u64::from(self.pid) << 32) | u64::from(self.tid),
        ]
    }
    fn pid(&self) -> u32 {
        self.pid
    }
    fn captured_at(&self) -> Instant {
        self.captured_at
    }

    /// Explorer may briefly have no foreground window. A detached target can
    /// position history but can never pass the identity checks for SendInput.
    fn detached() -> Self {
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
    fn placement(&self, width: i32, height: i32) -> Result<Placement> {
        let (_, work) = monitor_at(self.anchor)?;
        clamp(screen_point(self.anchor), work, width, height)
    }

    fn is_foreground(&self) -> bool {
        let hwnd = HWND(self.window as _);
        identity(hwnd) == Some((self.tid, self.pid))
            // SAFETY: Compare a borrowed foreground handle without retaining it.
            && unsafe { GetForegroundWindow() } == hwnd
            && self.focus.is_none_or(|focus| same_focus(focus, gui_info(self.tid).as_ref()))
    }

    fn restore(&self) -> bool {
        let hwnd = HWND(self.window as _);
        if identity(hwnd) != Some((self.tid, self.pid)) {
            return false;
        }
        // SAFETY: We rechecked the captured process and thread. Windows decides activation rights.
        unsafe { GetForegroundWindow() == hwnd || SetForegroundWindow(hwnd).as_bool() }
    }
}

impl Target {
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
        active: impl Fn() -> bool,
        direct: bool,
    ) -> Result<PasteOutcome> {
        if !active() {
            return Err(Error::Stopped);
        }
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
        let Ok(own) = integrity(current) else {
            return Ok(PasteOutcome::InputBlocked);
        };
        let target_proc = match process(self.pid) {
            Ok(p) => p,
            Err(err) if err.code() == ERROR_ACCESS_DENIED.to_hresult() => {
                return Ok(PasteOutcome::Elevated);
            }
            Err(_) => return Ok(PasteOutcome::InputBlocked),
        };
        // From a Medium-IL process targeting a High-IL (Administrator) process,
        // OpenProcessToken(TOKEN_QUERY) fails with ERROR_ACCESS_DENIED.
        match integrity_checked(HANDLE(target_proc.as_raw_handle())) {
            Ok(other) if other > own => return Ok(PasteOutcome::Elevated),
            Ok(_) => {}
            Err(IntegrityError::AccessDenied) => return Ok(PasteOutcome::Elevated),
            Err(IntegrityError::Other) => return Ok(PasteOutcome::InputBlocked),
        }
        // A failed GUI query still permits clipboard-only fallback, never automatic input.
        if self.focus.is_none() {
            return Ok(PasteOutcome::InputBlocked);
        }
        if !direct && !wait_for(Duration::from_millis(80), || self.is_foreground()) {
            return Ok(PasteOutcome::FocusLost);
        }
        let check = || {
            if !active() {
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
        if let Some(outcome) =
            clip_platform::await_paste(rule.delay_ms, check, || Ok(modifiers_released()))?
        {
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
        OpenProcessToken(current, TOKEN_QUERY, &mut *token).map_err(crate::native)?;
        GetTokenInformation(
            *token,
            TokenElevation,
            Some((&raw mut elevation).cast()),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut len,
        )
        .map_err(crate::native)?;
        Ok((
            elevation.TokenIsElevated != 0,
            integrity_from_token(*token)?,
        ))
    }
}

enum IntegrityError {
    AccessDenied,
    Other,
}

fn integrity_checked(process: HANDLE) -> std::result::Result<u32, IntegrityError> {
    let mut token = Owned::<HANDLE>::default();
    // SAFETY: process handle is valid for TOKEN_QUERY; Owned closes token on drop.
    let opened = unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut *token) };
    if let Err(err) = opened {
        return Err(if err.code() == ERROR_ACCESS_DENIED.to_hresult() {
            IntegrityError::AccessDenied
        } else {
            IntegrityError::Other
        });
    }
    integrity_from_token(*token).map_err(|_| IntegrityError::Other)
}

fn integrity(process: HANDLE) -> Result<u32> {
    let mut token = Owned::<HANDLE>::default();
    // SAFETY: process handle is valid for TOKEN_QUERY; Owned closes token on drop.
    unsafe {
        OpenProcessToken(process, TOKEN_QUERY, &mut *token).map_err(crate::native)?;
    }
    integrity_from_token(*token)
}

fn integrity_from_token(token: HANDLE) -> Result<u32> {
    #[repr(C)]
    struct Level {
        label: TOKEN_MANDATORY_LABEL,
        sid: [u8; SECURITY_MAX_SID_SIZE as usize],
    }
    let mut level = Level {
        label: TOKEN_MANDATORY_LABEL::default(),
        sid: [0; SECURITY_MAX_SID_SIZE as usize],
    };
    let mut len = 0;
    // SAFETY: token handle and the aligned label + maximum SID buffer live through the RID read.
    unsafe {
        GetTokenInformation(
            token,
            TokenIntegrityLevel,
            Some((&raw mut level).cast()),
            size_of::<Level>() as u32,
            &mut len,
        )
        .map_err(crate::native)?;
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
            // Populate hardware scan code so RDP, VMware and DirectInput targets accept the chord.
            // SAFETY: MapVirtualKeyW is a pure layout lookup on documented virtual-key codes.
            let scan = unsafe { MapVirtualKeyW(u32::from(key.0), MAPVK_VK_TO_VSC) as u16 };
            INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: key,
                        wScan: scan,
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
    fn screenshot_owner_requires_same_nonzero_sequence_and_no_conflicting_owner() {
        let pid = std::process::id();
        let window = CaptureWindow::default();
        let expected = app_name(pid).unwrap();
        window.record(1, 41, Some(pid), || 42);
        assert!(window.resolve_owner(1, 41, None).is_none());
        window.record(1, 41, Some(pid), || 41);
        window.record(1, 41, None, || 41);
        for live in [None, Some(pid)] {
            assert_eq!(window.resolve_owner(1, 41, live).as_ref(), Some(&expected));
        }
        assert!(window.resolve_owner(1, 42, None).is_none());
        assert!(window.resolve_owner(1, 0, None).is_none());
        assert!(window.resolve_owner(2, 41, None).is_none());
        assert!(window.resolve_owner(1, 41, Some(u32::MAX)).is_none());
        assert_eq!(window.resolve_owner(1, 42, Some(pid)), Some(expected));
    }

    #[test]
    fn screenshot_owner_burst_retains_only_one_process_handle() {
        let window = CaptureWindow::default();
        let mut previous = std::sync::Weak::new();
        for sequence in 1..=128 {
            window.record(0, sequence, Some(std::process::id()), || sequence);
            assert!(previous.upgrade().is_none());
            previous = Arc::downgrade(window.latest.lock().unwrap().as_ref().unwrap());
        }
        window.record(0, 129, None, || 129);
        assert!(previous.upgrade().is_none());
    }

    #[test]
    fn token_integrity_can_be_queried_for_our_own_process() -> Result<()> {
        // SAFETY: The current process pseudo-handle is borrowed only for the token query.
        let current = unsafe { GetCurrentProcess() };
        let reopened = process(std::process::id()).map_err(crate::native)?;
        assert_eq!(
            integrity(current)?,
            integrity(HANDLE(reopened.as_raw_handle()))?
        );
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
            stale.send(&rule, 1, || true, true)?,
            PasteOutcome::FocusLost
        ));
        assert!(matches!(
            stale.send(&rule, 1, || false, true),
            Err(Error::Stopped)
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
                clip_platform::await_paste(100, || Ok(checks.next().flatten()), || Ok(true))?,
                Some(outcome)
            );
            assert_eq!(checks.len(), 1);
            assert_eq!(
                clip_platform::await_paste(0, || Ok(Some(outcome)), || Ok(false))?,
                Some(outcome)
            );
        }
        assert_eq!(
            clip_platform::await_paste(0, || Ok(None), || Ok(true))?,
            None
        );
        assert!(matches!(
            clip_platform::await_paste(0, || Err(Error::Stopped), || Ok(true)),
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
