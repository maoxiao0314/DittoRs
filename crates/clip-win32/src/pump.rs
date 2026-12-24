use clip_platform::Foreground as _;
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
    Config, Error, Event, Hotkey, Instance, Result, Status, clipboard,
    hotkeys::{Binding, Bindings, native_chord},
    i18n, snapshot, taskbar_foreground,
    worker::{CaptureGate, Work},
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
    App(CaptureGate, Box<Config>, Arc<Instance>),
}

impl Mode {
    fn wait_for_wake(&self, timeout: u32) -> Result<bool> {
        let wake = match self {
            Mode::App(_, _, instance) => Some(instance.wake_handle()),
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

type Requests = Mutex<VecDeque<(Operation, Sender<Result<()>>)>>;

#[derive(Clone)]
pub struct Controls {
    owner: isize,
    requests: Weak<Requests>,
}

impl Controls {
    fn submit(&self, op: Operation) -> Result<mpsc::Receiver<Result<()>>> {
        let requests = self.requests.upgrade().ok_or(Error::Stopped)?;
        let (tx, rx) = mpsc::channel();
        let mut queue = requests.lock().map_err(|_| Error::Stopped)?;
        // SAFETY: Only a wakeup is posted. The synchronized queue owns all request data.
        unsafe {
            PostMessageW(Some(HWND(self.owner as _)), CONTROL, WPARAM(0), LPARAM(0))
                .map_err(crate::native)?
        };
        queue.push_back((op, tx));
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
    pub owner: isize,
    join: Option<JoinHandle<()>>,
    console: bool,
}

impl Thread {
    pub fn start(
        hotkey: Hotkey,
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
                if ready.send(Ok((id, controls, status))).is_err() {
                    return;
                }
                if let Err(error) = windows.run(mode, commands, &events) {
                    let _ = events.send(Event::Warning(error));
                }
                let _ = events.send(Event::Stopped);
            })?;
        let (id, controls, status) = started.recv().map_err(|_| Error::Stopped)??;
        Ok((
            Self {
                id,
                owner: controls.owner,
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
                // SAFETY: Cancel any modal tray menu before joining its owner thread.
                unsafe {
                    let _ = PostMessageW(
                        Some(HWND(self.owner as _)),
                        WM_CANCELMODE,
                        WPARAM(0),
                        LPARAM(0),
                    );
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
        // SAFETY: Messages dispatched inside TrackPopupMenu must return to the outer pump.
        unsafe {
            if EndMenu().is_ok() {
                let _ = PostMessageW(Some(hwnd), msg, wp, lp);
            }
        }
        return LRESULT(0);
    }
    // Re-post session/power/taskbar/close notifications to this window (never via
    // PostThreadMessageW, which TrackPopupMenu silently discards) and end any open menu.
    let forwarded = match msg {
        WM_WTSSESSION_CHANGE => Some(SESSION_POSTED),
        WM_POWERBROADCAST => Some(POWER_POSTED),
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

fn show_icon(hwnd: HWND, interactive: bool) -> bool {
    let mut data = icon(hwnd);
    data.uFlags = NIF_ICON | NIF_TIP;
    if interactive {
        data.uFlags |= NIF_MESSAGE;
        data.uCallbackMessage = TRAY;
    }
    set_text(&mut data.szTip, "DittoRs");
    // SAFETY: Resource 1 belongs to the running EXE. LoadIconW returns shared handles.
    unsafe {
        let icon = GetModuleHandleW(None)
            .and_then(|module| {
                LoadIconW(Some(module.into()), PCWSTR(std::ptr::without_provenance(1)))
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

fn tray_items(paused: bool) -> [(i32, &'static str); 5] {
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
    fn create(hotkey: Hotkey, mode: &Mode) -> Result<Self> {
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
        // SAFETY: Both windows are live and owned by the current thread.
        unsafe { AddClipboardFormatListener(this.listener).map_err(crate::native)? };
        this.listening = true;
        let registration = this
            .bindings
            .replace(this.listener, Binding::Main, Some(hotkey));
        this.repair(false)?;
        if let Err(error) = registration {
            let message = error.to_string();
            if matches!(mode, Mode::Watch) {
                notify(this.shell, &message);
            }
            this.conflict = Some(message);
        }
        if let Mode::App(_, config, _) = mode {
            this.bindings.keymap = Some(config.keymap.clone());
            for (binding, key) in Bindings::globals(config).into_iter().skip(1) {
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

    fn repair(&mut self, reattach: bool) -> Result<()> {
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
            self.tray = show_icon(self.shell, self.interactive);
            if self.listening && self.session && self.tray {
                let _ = KillTimer(Some(self.shell), RETRY);
            } else if SetTimer(Some(self.shell), RETRY, 2000, None) == 0 {
                return Err(crate::native(windows::core::Error::from_thread()));
            }
        }
        Ok(())
    }

    fn tray_event(
        &mut self,
        click: u32,
        gate: &CaptureGate,
        commands: &Sender<Work>,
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
        let choice = tray_menu(self.shell, gate.generation().is_none());
        // The nested menu loop can consume clipboard updates. Recheck just the latest.
        if let Some(generation) = gate.generation() {
            let sequence = clipboard::sequence();
            if sequence != before {
                let _ = commands.send(Work::Changed {
                    sequence,
                    generation,
                });
            }
        }
        let event = match choice {
            Ok(OPEN) => return Some(Event::Wake(target)),
            Ok(SETTINGS) => return Some(Event::Settings(target)),
            Ok(LOGS) => Some(Event::OpenLogs),
            Ok(QUIT) => return Some(Event::Stopped),
            Ok(IMPORT) => Some(Event::ImportDitto),
            Ok(TOGGLE) => Some(Event::Paused(gate.toggle())),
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

    fn run(&mut self, mode: Mode, commands: Sender<Work>, events: &Sender<Event>) -> Result<()> {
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
                        WTS_SESSION_LOCK => {
                            gate.set_locked(true);
                            let _ = events.send(Event::SessionLocked);
                        }
                        WTS_SESSION_UNLOCK | WTS_SESSION_LOGON => gate.set_locked(false),
                        _ => {}
                    }
                }
                if let Some(reason) = recovery(message, msg.wParam.0 as u32, self.taskbar) {
                    self.repair(true)?;
                    if self.listening && self.tray && self.session {
                        let _ = events.send(Event::Recovered(reason));
                    }
                    continue;
                }
                match message {
                    WM_CLIPBOARDUPDATE if msg.hwnd == self.listener => {
                        if let Some(generation) = mode.generation() {
                            let _ = commands.send(Work::Changed {
                                sequence: clipboard::sequence(),
                                generation,
                            });
                        }
                    }
                    TRAY | TRAY_POSTED if msg.hwnd == self.shell && msg.wParam.0 == 1 => {
                        let Mode::App(gate, ..) = &mode else { continue };
                        if let Some(event) = self.tray_event(msg.lParam.0 as u32, gate, &commands) {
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
                                .pop_front();
                            let Some((op, reply)) = request else { break };
                            let result = match op {
                                Operation::Bind(id, key) => {
                                    self.bindings.replace(self.listener, Binding::Item(id), key)
                                }
                                Operation::Reload(config) => (if self.interactive {
                                    self.bindings.reload(self.listener, &config)
                                } else {
                                    self.bindings.replace(
                                        self.listener,
                                        Binding::Main,
                                        Some(config.hotkey),
                                    )
                                })
                                .and_then(|()| {
                                    if let Mode::App(gate, ..) = &mode {
                                        gate.configure(&config);
                                    }
                                    commands
                                        .send(Work::Reload(config))
                                        .map_err(|_| Error::Stopped)
                                }),
                                Operation::TogglePause => {
                                    if let Mode::App(gate, ..) = &mode {
                                        let _ = events.send(Event::Paused(gate.toggle()));
                                    }
                                    Ok(())
                                }
                                Operation::Notify(text) => {
                                    notify(self.shell, &text);
                                    Ok(())
                                }
                            };
                            let _ = reply.send(result);
                        }
                    }
                    WM_HOTKEY if !matches!(mode, Mode::Probe) && msg.hwnd == self.listener => {
                        if let Some(binding) = self.bindings.lookup(msg.wParam.0, msg.lParam.0) {
                            let sequence = clipboard::sequence();
                            let event = match binding {
                                Binding::Pause => Event::PauseHotkey,
                                Binding::Main => {
                                    snapshot().map_or_else(Event::Warning, Event::Hotkey)
                                }
                                Binding::Queue => {
                                    snapshot().map_or_else(Event::Warning, |target| {
                                        Event::QueueHotkey { target, sequence }
                                    })
                                }
                                Binding::Plain => {
                                    snapshot().map_or_else(Event::Warning, |target| {
                                        Event::PlainHotkey { target, sequence }
                                    })
                                }
                                Binding::Item(id) => {
                                    snapshot().map_or_else(Event::Warning, |target| {
                                        Event::ItemHotkey {
                                            id,
                                            target,
                                            sequence,
                                        }
                                    })
                                }
                            };
                            let _ = events.send(event);
                        }
                    }
                    WM_TIMER if msg.hwnd == self.shell && msg.wParam.0 == RETRY => {
                        let degraded = !(self.listening && self.tray && self.session);
                        self.repair(false)?;
                        if degraded && self.listening && self.tray && self.session {
                            let _ = events.send(Event::Recovered("retry"));
                        }
                    }
                    WM_CLOSE => {
                        let _ = events.send(Event::Stopped);
                    }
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
mod tests {
    use super::*;
    use clip_platform::Controls as _;

    #[test]
    fn tray_settings_and_logs_are_available_even_when_paused() {
        for paused in [true, false] {
            let items = tray_items(paused);
            assert!(items.contains(&(SETTINGS, clip_platform::i18n::tray::settings_label())));
            assert!(items.contains(&(LOGS, clip_platform::i18n::tray::open_logs_label())));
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
        let (pump, status) = Thread::start(main, Mode::Probe, commands.clone(), events.clone())?;
        assert!(status.hotkey_error.is_none());
        let controls = pump.controls.clone();
        controls.bind(42, Some(item))?;
        controls.bind(42, Some(item))?;
        assert!(controls.bind(42, Some(main)).is_err());

        let (blocker, status) = Thread::start(other, Mode::Probe, commands, events)?;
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
        let mut windows = Windows::create(main, &Mode::Probe)?;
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
        let (blocker, status) = Thread::start(occupied, Mode::Probe, commands, events)?;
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
        keys.replace(hwnd, Binding::Queue, None)?;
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
        let mode = Mode::App(gate, Box::default(), Arc::new(owner));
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
        let mode = Mode::App(gate.clone(), Box::default(), Arc::new(owner));
        assert_eq!(mode.generation(), Some(0));
        gate.toggle();
        assert_eq!(mode.generation(), None);
        assert_eq!(Mode::Watch.generation(), Some(0));
        assert_eq!(Mode::Probe.generation(), None);
        gate.toggle();
        assert_eq!(mode.generation(), Some(2));
    }

    #[test]
    fn hidden_window_handles_sent_broadcasts_without_opening_clipboard() -> Result<()> {
        use std::time::Duration;
        let (commands, _) = mpsc::channel();
        let (tx, rx) = mpsc::channel();
        let (pump, _) = Thread::start("Ctrl+Alt+F24".parse()?, Mode::Probe, commands, tx)?;
        // SAFETY: Registration uses the same static Shell notification name as the pump.
        let taskbar = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };
        for (msg, reason, expected) in [
            (taskbar, 0, "explorer"),
            (WM_POWERBROADCAST, PBT_APMRESUMEAUTOMATIC, "resume"),
            (WM_WTSSESSION_CHANGE, WTS_SESSION_UNLOCK, "session"),
            (taskbar, 0, "explorer"),
        ] {
            // SAFETY: Send scalar notifications exclusively to our own still-live hidden window.
            let result = unsafe {
                SendMessageTimeoutW(
                    HWND(pump.owner as _),
                    msg,
                    WPARAM(reason as usize),
                    LPARAM(0),
                    SMTO_ABORTIFHUNG,
                    2000,
                    None,
                )
            };
            assert_ne!(result.0, 0);
            assert!(
                matches!(rx.recv_timeout(Duration::from_secs(3)), Ok(Event::Recovered(actual)) if actual == expected)
            );
        }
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
}
