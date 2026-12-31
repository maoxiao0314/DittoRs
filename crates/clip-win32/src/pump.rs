use clip_platform::{Foreground as _, Shortcut, engine::dispatch};
use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex, OnceLock, Weak,
        atomic::{AtomicU32, Ordering},
        mpsc::{self, Sender},
    },
    thread::{self, JoinHandle},
    time::Instant,
};

use windows::{
    Win32::{
        Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, WAIT_FAILED, WAIT_OBJECT_0, WPARAM},
        System::{
            Console::{CTRL_BREAK_EVENT, CTRL_C_EVENT, SetConsoleCtrlHandler},
            DataExchange::{AddClipboardFormatListener, RemoveClipboardFormatListener},
            LibraryLoader::GetModuleHandleW,
            RemoteDesktop::{
                NOTIFY_FOR_THIS_SESSION, WTSRegisterSessionNotification,
                WTSUnRegisterSessionNotification,
            },
            Threading::{GetCurrentThreadId, INFINITE},
        },
        UI::{
            Input::KeyboardAndMouse::{MOD_WIN, VK_V},
            Shell::{
                NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_INFO, NIM_ADD, NIM_DELETE,
                NIM_MODIFY, NOTIFYICONDATAW, Shell_NotifyIconW,
            },
            WindowsAndMessaging::*,
        },
    },
    core::{BOOL, HSTRING, Owned, PCWSTR, w},
};

use crate::{
    CaptureGate, Config, Error, Event, Hotkey, Instance, Result, Status, clipboard,
    hotkeys::{Binding, Bindings, native_chord},
    i18n, snapshot,
    target::CaptureWindow,
    taskbar_foreground,
    worker::Work,
};

const CONTROL: u32 = WM_APP + 3;
const SESSION_POSTED: u32 = WM_APP + 4;
const POWER_POSTED: u32 = WM_APP + 5;
const TASKBAR_POSTED: u32 = WM_APP + 6;
const CLOSE_POSTED: u32 = WM_APP + 7;
const RETRY: usize = 1;
const TRAY: u32 = WM_APP + 1;
const TRAY_POSTED: u32 = WM_APP + 2;

pub(crate) enum Mode {
    Probe,
    Watch,
    App(CaptureGate, Arc<Instance>),
}

impl Mode {
    fn wait_for_wake(&self, timeout: u32) -> Result<bool> {
        let wake = match self {
            Mode::App(_, instance) => Some(instance.wake_handle()),
            _ => None,
        };
        // SAFETY: The mode owns the optional event throughout this wait.
        match unsafe {
            MsgWaitForMultipleObjectsEx(
                Some(wake.as_slice()),
                timeout,
                QS_ALLINPUT,
                MWMO_INPUTAVAILABLE,
            )
        } {
            WAIT_FAILED => Err(crate::native(windows::core::Error::from_thread())),
            result => Ok(result == WAIT_OBJECT_0 && wake.is_some()),
        }
    }

    fn generation(&self) -> Option<u32> {
        match self {
            Self::Probe => None,
            Self::Watch => Some(0),
            Self::App(gate, ..) => gate.generation(),
        }
    }
}

static CONSOLE_THREAD: AtomicU32 = AtomicU32::new(0);

fn taskbar_created() -> u32 {
    static MESSAGE: OnceLock<u32> = OnceLock::new();
    *MESSAGE.get_or_init(|| {
        // SAFETY: This static name is registered before any callbacks run.
        unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) }
    })
}

fn post(id: u32, msg: u32, arg: WPARAM) -> bool {
    // SAFETY: Only scalar values are posted. A thread that has exited rejects the message.
    unsafe { PostThreadMessageW(id, msg, arg, LPARAM(0)).is_ok() }
}

unsafe extern "system" fn console(signal: u32) -> BOOL {
    let id = CONSOLE_THREAD.load(Ordering::Acquire);
    (id != 0 && matches!(signal, CTRL_C_EVENT | CTRL_BREAK_EVENT) && post(id, WM_CLOSE, WPARAM(0)))
        .into()
}

enum Operation {
    Bind(i64, Option<Hotkey>),
    Reload(Box<Config>),
    Notify(String),
    TogglePause,
}

#[derive(Default)]
struct RequestState {
    owner: Option<isize>,
    queue: VecDeque<(Operation, Sender<Result<()>>)>,
}

type Requests = Mutex<RequestState>;

#[derive(Clone)]
pub struct Controls {
    owner: isize,
    requests: Weak<Requests>,
}

impl Controls {
    fn submit(&self, op: Operation) -> Result<mpsc::Receiver<Result<()>>> {
        let requests = self.requests.upgrade().ok_or(Error::Stopped)?;
        let (tx, rx) = mpsc::channel();
        let mut state = requests.lock().map_err(|_| Error::Stopped)?;
        let owner = state.owner.ok_or(Error::Stopped)?;
        // SAFETY: owner is cleared under this lock before DestroyWindow runs, so
        // HWND cannot be destroyed or recycled while PostMessageW executes.
        unsafe {
            PostMessageW(Some(HWND(owner as _)), CONTROL, WPARAM(0), LPARAM(0))
                .map_err(crate::native)?
        };
        state.queue.push_back((op, tx));
        Ok(rx)
    }
}

impl clip_platform::Controls for Controls {
    /// Wait for the message thread to commit or reject the hotkey. Call off the UI thread.
    fn bind(&self, id: i64, hotkey: Option<Hotkey>) -> Result<()> {
        self.submit(Operation::Bind(id, hotkey))?
            .recv()
            .map_err(|_| Error::Stopped)?
    }

    fn reload(&self, config: Config) -> Result<()> {
        self.submit(Operation::Reload(Box::new(config)))?
            .recv()
            .map_err(|_| Error::Stopped)?
    }

    fn toggle_pause(&self) {
        let _ = self.submit(Operation::TogglePause);
    }

    fn notify(&self, text: &str) {
        let _ = self.submit(Operation::Notify(text.into()));
    }
}

pub(crate) struct Thread {
    pub controls: Controls,
    id: u32,
    pub owner: Arc<CaptureWindow>,
    join: Option<JoinHandle<()>>,
    console: bool,
}

impl Thread {
    pub fn start(
        hotkey: Option<Hotkey>,
        mode: Mode,
        commands: Sender<Work>,
        events: Sender<Event>,
    ) -> Result<(Self, Status)> {
        let (ready, started) = mpsc::sync_channel(1);
        let join = thread::Builder::new()
            .name("clipboard-messages".into())
            .spawn(move || {
                let mut windows = match Windows::create(hotkey, &mode) {
                    Ok(windows) => windows,
                    Err(error) => {
                        let _ = ready.send(Err(error));
                        return;
                    }
                };
                // SAFETY: The window handles and their queue have been created by this thread.
                let id = unsafe { GetCurrentThreadId() };
                let status = Status {
                    hotkey_error: windows.conflict.take(),
                    tray: windows.tray,
                    session: windows.session,
                };
                let controls = Controls {
                    owner: windows.shell.0 as isize,
                    requests: Arc::downgrade(&windows.requests),
                };
                let owner = Arc::new(CaptureWindow::new(controls.owner));
                if ready
                    .send(Ok((id, controls, owner.clone(), status)))
                    .is_err()
                {
                    return;
                }
                if let Err(error) = windows.run(mode, commands, &events, &owner) {
                    let _ = events.send(Event::Warning(error));
                }
                let _ = events.send(Event::Stopped);
            })?;
        let (id, controls, owner, status) = started.recv().map_err(|_| Error::Stopped)??;
        Ok((
            Self {
                id,
                owner,
                controls,
                join: Some(join),
                console: false,
            },
            status,
        ))
    }

    pub fn stop_on_ctrl_c(&mut self) -> Result<()> {
        CONSOLE_THREAD
            .compare_exchange(0, self.id, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| Error::Invalid(i18n::console()))?;
        // SAFETY: The static callback holds no borrowed state and is removed in Drop.
        if let Err(err) = unsafe { SetConsoleCtrlHandler(Some(console), true) } {
            CONSOLE_THREAD.store(0, Ordering::Release);
            return Err(crate::native(err));
        }
        self.console = true;
        Ok(())
    }
}

impl Drop for Thread {
    fn drop(&mut self) {
        if self.console {
            CONSOLE_THREAD.store(0, Ordering::Release);
            // SAFETY: Unregister exactly the callback installed by this owner.
            unsafe {
                let _ = SetConsoleCtrlHandler(Some(console), false);
            }
        }
        if let Some(join) = self.join.take() {
            if !join.is_finished() {
                if let Some(requests) = self.controls.requests.upgrade()
                    && let Ok(state) = requests.lock()
                    && let Some(owner) = state.owner
                {
                    // SAFETY: owner is live while locked; cancel any modal menu and post close.
                    unsafe {
                        let _ = PostMessageW(
                            Some(HWND(owner as _)),
                            WM_CANCELMODE,
                            WPARAM(0),
                            LPARAM(0),
                        );
                    }
                }
                post(self.id, WM_QUIT, WPARAM(0));
            }
            let _ = join.join();
        }
    }
}

// Sent broadcasts enter the window procedure directly, bypassing the GetMessage return path.
unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == TRAY {
        // SAFETY: A synchronous Shell callback carries only a numeric icon ID and mouse message.
        unsafe {
            let _ = PostMessageW(Some(hwnd), TRAY_POSTED, wp, lp);
        }
        return LRESULT(0);
    }
    if matches!(
        msg,
        WM_HOTKEY | CONTROL | SESSION_POSTED | POWER_POSTED | TASKBAR_POSTED | CLOSE_POSTED
    ) {
        // SAFETY: Messages dispatched inside TrackPopupMenu must always return to the outer
        // pump even if EndMenu() returns FALSE because the menu is already tearing down.
        unsafe {
            let _ = EndMenu();
            let _ = PostMessageW(Some(hwnd), msg, wp, lp);
        }
        return LRESULT(0);
    }
    // Re-post session/power/taskbar/close notifications to this window (never via
    // PostThreadMessageW, which TrackPopupMenu silently discards) and end any open menu.
    let forwarded = match msg {
        WM_WTSSESSION_CHANGE => Some(SESSION_POSTED),
        WM_POWERBROADCAST => Some(POWER_POSTED),
        WM_QUERYENDSESSION => return LRESULT(1),
        WM_ENDSESSION if wp.0 != 0 => Some(CLOSE_POSTED),
        WM_CLOSE => Some(CLOSE_POSTED),
        _ if msg == taskbar_created() => Some(TASKBAR_POSTED),
        _ => None,
    };
    if let Some(posted) = forwarded {
        // SAFETY: hwnd belongs to this thread; EndMenu closes any modal tray menu cleanly.
        unsafe {
            let _ = EndMenu();
            let _ = PostMessageW(Some(hwnd), posted, wp, lp);
        }
        return LRESULT(0);
    }
    // SAFETY: Unhandled messages retain the original arguments from Windows.
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

fn recovery(msg: u32, reason: u32, taskbar: u32) -> Option<&'static str> {
    match msg {
        m if m == taskbar => Some("explorer"),
        WM_POWERBROADCAST
            if matches!(
                reason,
                PBT_APMRESUMEAUTOMATIC | PBT_APMRESUMESUSPEND | PBT_APMRESUMECRITICAL
            ) =>
        {
            Some("resume")
        }
        WM_WTSSESSION_CHANGE
            if matches!(
                reason,
                WTS_SESSION_UNLOCK | WTS_SESSION_LOGON | WTS_CONSOLE_CONNECT | WTS_REMOTE_CONNECT
            ) =>
        {
            Some("session")
        }
        _ => None,
    }
}

fn icon(hwnd: HWND) -> NOTIFYICONDATAW {
    NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        ..Default::default()
    }
}

fn set_text(buf: &mut [u16], text: &str) {
    let mut len = 0;
    for ch in text.chars() {
        if len + ch.len_utf16() >= buf.len() {
            break;
        }
        len += ch.encode_utf16(&mut buf[len..]).len();
    }
    if let Some(end) = buf.get_mut(len) {
        *end = 0;
    }
}

fn show_icon(hwnd: HWND, interactive: bool, paused: bool) -> bool {
    let mut data = icon(hwnd);
    data.uFlags = NIF_ICON | NIF_TIP;
    if interactive {
        data.uFlags |= NIF_MESSAGE;
        data.uCallbackMessage = TRAY;
    }
    let resource = if paused { 2 } else { 1 };
    set_text(
        &mut data.szTip,
        if paused {
            i18n::paused_tip()
        } else {
            "DittoRs"
        },
    );
    // SAFETY: Both icons are shared resources of the running EXE, owned by the module.
    unsafe {
        let icon = GetModuleHandleW(None)
            .and_then(|module| {
                LoadIconW(
                    Some(module.into()),
                    PCWSTR(std::ptr::without_provenance(resource)),
                )
            })
            .or_else(|_| LoadIconW(None, IDI_APPLICATION));
        let Ok(handle) = icon else {
            return false;
        };
        data.hIcon = handle;
        Shell_NotifyIconW(NIM_MODIFY, &data).as_bool()
            || Shell_NotifyIconW(NIM_ADD, &data).as_bool()
    }
}

pub(crate) fn notify(hwnd: HWND, text: &str) {
    let mut data = icon(hwnd);
    data.uFlags = NIF_INFO;
    data.dwInfoFlags = NIIF_INFO;
    set_text(&mut data.szInfoTitle, "DittoRs");
    set_text(&mut data.szInfo, text);
    // SAFETY: The data contains the live owner's icon ID and bounded NUL-terminated buffers.
    unsafe {
        let _ = Shell_NotifyIconW(NIM_MODIFY, &data);
    }
}

const OPEN: i32 = 1;
const TOGGLE: i32 = 2;
const QUIT: i32 = 3;
const IMPORT: i32 = 4;
const SETTINGS: i32 = 5;
const LOGS: i32 = 6;
const UPDATES: i32 = 7;

fn tray_items(paused: bool) -> [(i32, &'static str); 6] {
    use clip_platform::i18n::tray;
    [
        (OPEN, tray::open_label()),
        (
            TOGGLE,
            if paused {
                tray::resume_label()
            } else {
                tray::pause_label()
            },
        ),
        (SETTINGS, tray::settings_label()),
        (IMPORT, tray::import_label()),
        (LOGS, tray::open_logs_label()),
        (UPDATES, tray::check_updates_label()),
    ]
}

fn tray_menu(hwnd: HWND, paused: bool) -> Result<i32> {
    let mut point = POINT::default();
    // SAFETY: The pump owns hwnd and the unattached popup menu. AppendMenuW copies each UTF-16 label during the call.
    unsafe {
        GetCursorPos(&mut point).map_err(crate::native)?;
        let menu = Owned::new(CreatePopupMenu().map_err(crate::native)?);
        let append = |id: i32, label: &str| {
            AppendMenuW(*menu, MF_STRING, id as usize, &HSTRING::from(label))
        };
        for (id, label) in tray_items(paused) {
            append(id, label).map_err(crate::native)?;
        }
        AppendMenuW(*menu, MF_SEPARATOR, 0, PCWSTR::null()).map_err(crate::native)?;
        append(QUIT, clip_platform::i18n::tray::quit_label()).map_err(crate::native)?;
        let _ = SetForegroundWindow(hwnd);
        let choice = TrackPopupMenu(
            *menu,
            TPM_RIGHTBUTTON | TPM_NONOTIFY | TPM_RETURNCMD,
            point.x,
            point.y,
            None,
            hwnd,
            None,
        );
        let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
        Ok(choice.0)
    }
}

fn hotkey_event(
    binding: Binding,
    sequence: u32,
    foreground: impl FnOnce() -> Result<crate::Target>,
) -> Event {
    if binding == Binding::Global(Shortcut::Pause) {
        return Event::PauseHotkey;
    }
    match foreground() {
        Ok(target) => binding.event(target, sequence),
        // During logon and focus transitions Windows may have no foreground window.
        Err(_) if binding == Binding::Global(Shortcut::History) => {
            Event::Hotkey(crate::Target::detached())
        }
        Err(error) => Event::Warning(error),
    }
}

fn windows_history(hotkey: Hotkey) -> bool {
    native_chord(hotkey) == (MOD_WIN.0, u32::from(VK_V.0))
}

pub(crate) fn conflict(hotkey: Hotkey) -> String {
    if windows_history(hotkey) {
        i18n::win_v().into()
    } else {
        i18n::registration(hotkey)
    }
}

#[derive(Debug, PartialEq, Eq)]
enum TrayClick {
    Toggle(Option<Instant>),
    Menu,
}

fn tray_click(
    message: u32,
    press: &mut Option<Instant>,
    shell_now: impl FnOnce() -> Option<Instant>,
) -> Option<TrayClick> {
    match message {
        // Explorer may close the overflow panel before it delivers button up.
        WM_LBUTTONDOWN => {
            *press = shell_now();
            None
        }
        WM_LBUTTONUP => Some(TrayClick::Toggle(press.take().or_else(shell_now))),
        WM_RBUTTONUP => {
            *press = None;
            Some(TrayClick::Menu)
        }
        _ => None,
    }
}

struct Windows {
    instance: HINSTANCE,
    class: HSTRING,
    listener: HWND,
    shell: HWND,
    taskbar: u32,
    listening: bool,
    session: bool,
    tray: bool,
    shell_press: Option<Instant>,
    bindings: Bindings,
    requests: Arc<Requests>,
    interactive: bool,
    conflict: Option<String>,
}

impl Windows {
    fn create(hotkey: Option<Hotkey>, mode: &Mode) -> Result<Self> {
        // SAFETY: The module is borrowed for this process's lifetime. Class name lives until Drop.
        let (instance, class, taskbar) = unsafe {
            let module = GetModuleHandleW(None).map_err(crate::native)?;
            let class = HSTRING::from(format!("DittoRs.{}", GetCurrentThreadId()));
            let taskbar = taskbar_created();
            if taskbar == 0 {
                return Err(crate::native(windows::core::Error::from_thread()));
            }
            (HINSTANCE(module.0), class, taskbar)
        };
        let wc = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: instance,
            lpszClassName: PCWSTR(class.as_ptr()),
            ..Default::default()
        };
        // SAFETY: All pointers refer to the owned class name or a static callback.
        if unsafe { RegisterClassW(&wc) } == 0 {
            return Err(crate::native(windows::core::Error::from_thread()));
        }
        let mut this = Self {
            instance,
            class,
            taskbar,
            listener: HWND::default(),
            shell: HWND::default(),
            listening: false,
            session: false,
            tray: false,
            shell_press: None,
            bindings: Bindings::default(),
            requests: Arc::default(),
            interactive: matches!(mode, Mode::App(..)),
            conflict: None,
        };
        let create_window = |parent| {
            // SAFETY: Class registration is live, no creation pointer is passed and both windows are hidden.
            unsafe {
                CreateWindowExW(
                    WS_EX_TOOLWINDOW,
                    wc.lpszClassName,
                    w!("DittoRs"),
                    WS_POPUP,
                    0,
                    0,
                    0,
                    0,
                    parent,
                    None,
                    Some(instance),
                    None,
                )
            }
        };
        this.listener = create_window(Some(HWND_MESSAGE)).map_err(crate::native)?;
        // A message-only window cannot receive broadcasts such as TaskbarCreated.
        this.shell = create_window(None).map_err(crate::native)?;
        if let Ok(mut state) = this.requests.lock() {
            state.owner = Some(this.shell.0 as isize);
        }
        // SAFETY: Both windows are live and owned by the current thread.
        unsafe { AddClipboardFormatListener(this.listener).map_err(crate::native)? };
        this.listening = true;
        let registration =
            this.bindings
                .replace(this.listener, Binding::Global(Shortcut::History), hotkey);
        this.repair(false, mode)?;
        if let Err(error) = registration {
            let message = error.to_string();
            if matches!(mode, Mode::Watch) {
                notify(this.shell, &message);
            }
            this.conflict = Some(message);
        }
        if let Mode::App(gate, _) = mode {
            let config = gate.config();
            this.bindings.keymap = Some(config.keymap.clone());
            for (binding, key) in Bindings::globals(&config).into_iter().skip(1) {
                if let Some(key) = key
                    && let Err(error) = this.bindings.replace(this.listener, binding, Some(key))
                {
                    let message = error.to_string();
                    this.conflict = Some(match this.conflict.take() {
                        Some(main) => format!("{main}\n{message}"),
                        None => message,
                    });
                }
            }
        }
        Ok(this)
    }

    fn repair(&mut self, reattach: bool, mode: &Mode) -> Result<()> {
        // SAFETY: All registrations and the bounded retry timer belong to the pump's live windows.
        unsafe {
            if reattach && self.listening {
                let _ = RemoveClipboardFormatListener(self.listener);
                self.listening = false;
            }
            if !self.listening {
                self.listening = AddClipboardFormatListener(self.listener).is_ok();
            }
            if !self.session {
                self.session =
                    WTSRegisterSessionNotification(self.shell, NOTIFY_FOR_THIS_SESSION).is_ok();
            }
            self.tray = show_icon(
                self.shell,
                self.interactive,
                matches!(mode, Mode::App(gate, ..) if gate.paused()),
            );
            if self.listening && self.session && self.tray {
                let _ = KillTimer(Some(self.shell), RETRY);
            } else if SetTimer(Some(self.shell), RETRY, 2000, None) == 0 {
                return Err(crate::native(windows::core::Error::from_thread()));
            }
        }
        Ok(())
    }

    fn toggle_pause(&mut self, gate: &CaptureGate) -> Event {
        let paused = gate.toggle();
        self.tray = show_icon(self.shell, self.interactive, paused);
        Event::Paused(paused)
    }

    fn tray_event(
        &mut self,
        click: u32,
        gate: &CaptureGate,
        commands: &Sender<Work>,
        owner: &CaptureWindow,
    ) -> Option<Event> {
        let shell_now = || taskbar_foreground().then(Instant::now);
        if let TrayClick::Toggle(shell_press) = tray_click(click, &mut self.shell_press, shell_now)?
        {
            return Some(Event::TrayToggle {
                target: snapshot(),
                shell_press,
            });
        }
        let target = snapshot();
        let before = clipboard::sequence();
        let choice = tray_menu(self.shell, gate.paused());
        // The nested menu loop can consume clipboard updates. Recheck just the latest.
        if let Some(generation) = gate.generation() {
            let sequence = clipboard::sequence();
            if sequence != before {
                let _ = commands.send(Work::changed(owner, sequence, generation));
            }
        }
        let event = match choice {
            Ok(OPEN) => return Some(Event::Wake(target)),
            Ok(SETTINGS) => return Some(Event::Settings(target)),
            Ok(LOGS) => Some(Event::OpenLogs),
            Ok(UPDATES) => Some(Event::CheckUpdates),
            Ok(QUIT) => return Some(Event::Stopped),
            Ok(IMPORT) => Some(Event::ImportDitto),
            Ok(TOGGLE) => Some(self.toggle_pause(gate)),
            Err(err) => Some(Event::Warning(err)),
            _ => None,
        };
        // SAFETY: Compare borrowed window identities. A click elsewhere keeps focus.
        if unsafe { GetForegroundWindow() } == self.shell
            && let Ok(target) = target
        {
            target.restore();
        }
        event
    }

    fn control(
        &mut self,
        op: Operation,
        mode: &Mode,
        commands: &Sender<Work>,
        events: &Sender<Event>,
    ) -> Result<()> {
        match op {
            Operation::Bind(id, key) => {
                return self.bindings.replace(self.listener, Binding::Item(id), key);
            }
            Operation::Reload(config) => {
                if let Mode::App(gate, ..) = mode {
                    self.bindings.reload(self.listener, &config)?;
                    gate.configure(&config);
                } else {
                    self.bindings.replace(
                        self.listener,
                        Binding::Global(Shortcut::History),
                        Some(config.hotkey),
                    )?;
                }
                return dispatch(commands, Work::Reload(config));
            }
            Operation::TogglePause => {
                if let Mode::App(gate, ..) = mode {
                    let _ = events.send(self.toggle_pause(gate));
                }
            }
            Operation::Notify(text) => notify(self.shell, &text),
        }
        Ok(())
    }

    fn run(
        &mut self,
        mode: Mode,
        commands: Sender<Work>,
        events: &Sender<Event>,
        owner: &CaptureWindow,
    ) -> Result<()> {
        let mut msg = MSG::default();
        loop {
            if mode.wait_for_wake(INFINITE)? {
                let _ = events.send(Event::Wake(snapshot()));
            }
            // Drain all queued messages before returning to MsgWaitForMultipleObjectsEx.
            // SAFETY: PeekMessageW reads from this thread's message queue.
            while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
                let message = match msg.message {
                    SESSION_POSTED => WM_WTSSESSION_CHANGE,
                    POWER_POSTED => WM_POWERBROADCAST,
                    TASKBAR_POSTED => self.taskbar,
                    CLOSE_POSTED => WM_CLOSE,
                    other => other,
                };
                if message == WM_QUIT {
                    return Ok(());
                }
                if message == WM_WTSSESSION_CHANGE
                    && let Mode::App(gate, ..) = &mode
                {
                    match msg.wParam.0 as u32 {
                        WTS_SESSION_LOCK if !gate.locked() => {
                            gate.set_locked(true);
                            let _ = events.send(Event::SessionLocked);
                        }
                        WTS_SESSION_UNLOCK | WTS_SESSION_LOGON => gate.set_locked(false),
                        _ => {}
                    }
                }
                if let Some(reason) = recovery(message, msg.wParam.0 as u32, self.taskbar) {
                    self.repair(true, &mode)?;
                    if self.listening && self.tray && self.session {
                        let _ = events.send(Event::Recovered(reason));
                    }
                    continue;
                }
                match message {
                    WM_CLIPBOARDUPDATE if msg.hwnd == self.listener => {
                        if let Some(generation) = mode.generation() {
                            let _ = commands.send(Work::changed(
                                owner,
                                clipboard::sequence(),
                                generation,
                            ));
                        }
                    }
                    TRAY | TRAY_POSTED if msg.hwnd == self.shell && msg.wParam.0 == 1 => {
                        let Mode::App(gate, ..) = &mode else { continue };
                        if let Some(event) =
                            self.tray_event(msg.lParam.0 as u32, gate, &commands, owner)
                        {
                            let _ = events.send(event);
                        }
                    }
                    CONTROL if msg.hwnd == self.shell => {
                        // Drain every queued request so back-to-back commands arriving during
                        // TrackPopupMenu teardown cannot strand a waiting Controls caller.
                        loop {
                            let request = self
                                .requests
                                .lock()
                                .map_err(|_| Error::Stopped)?
                                .queue
                                .pop_front();
                            let Some((op, reply)) = request else { break };
                            let result = self.control(op, &mode, &commands, events);
                            let _ = reply.send(result);
                        }
                    }
                    WM_HOTKEY if !matches!(mode, Mode::Probe) && msg.hwnd == self.listener => {
                        if let Some(binding) = self.bindings.lookup(msg.wParam.0, msg.lParam.0) {
                            let sequence = clipboard::sequence();
                            let event = hotkey_event(binding, sequence, snapshot);
                            let _ = events.send(event);
                        }
                    }
                    WM_TIMER if msg.hwnd == self.shell && msg.wParam.0 == RETRY => {
                        let degraded = !(self.listening && self.tray && self.session);
                        self.repair(false, &mode)?;
                        if degraded && self.listening && self.tray && self.session {
                            let _ = events.send(Event::Recovered("retry"));
                        }
                    }
                    WM_CLOSE => {
                        let _ = events.send(Event::Stopped);
                    }
                    // The outer pump is the final consumer. Dispatching the original
                    // MSG here would make window_proc post it again indefinitely.
                    WM_WTSSESSION_CHANGE | WM_POWERBROADCAST => {}
                    WM_HOTKEY | CONTROL if msg.hwnd == self.listener || msg.hwnd == self.shell => {}
                    _ if !msg.hwnd.is_invalid() => {
                        // SAFETY: The message came directly from PeekMessageW on this thread.
                        unsafe {
                            DispatchMessageW(&msg);
                        }
                    }
                    _ => {}
                }
            }
        }
    }
}

impl Drop for Windows {
    fn drop(&mut self) {
        // Disarm Controls::submit before destroying windows so no thread can post
        // to a destroyed or recycled HWND.
        if let Ok(mut state) = self.requests.lock() {
            state.owner = None;
            state.queue.clear();
        }
        // SAFETY: This destructor runs on the creating thread and releases only completed registrations.
        unsafe {
            if self.listening {
                let _ = RemoveClipboardFormatListener(self.listener);
            }
            self.bindings.clear(self.listener);
            if self.session {
                let _ = WTSUnRegisterSessionNotification(self.shell);
            }
            if self.tray {
                let _ = Shell_NotifyIconW(NIM_DELETE, &icon(self.shell));
            }
            for hwnd in [self.listener, self.shell] {
                if !hwnd.is_invalid() {
                    let _ = DestroyWindow(hwnd);
                }
            }
            let _ = UnregisterClassW(PCWSTR(self.class.as_ptr()), Some(self.instance));
        }
    }
}

#[cfg(test)]
#[path = "pump_tests.rs"]
mod tests;
