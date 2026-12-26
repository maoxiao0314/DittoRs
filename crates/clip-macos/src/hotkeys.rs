use std::{
    collections::BTreeMap,
    ffi::{CString, c_char},
    sync::{Mutex, mpsc::Sender},
};

use clip_platform::{
    Config, Diagnostics, Error, Foreground, Hotkey, Key, Modifier, Result, Shortcut, Status,
    engine::{HotkeyAction, HotkeyTransaction},
    i18n::tray,
};

use crate::{Event, MacOS, Target, pasteboard};

clip_core::messages! {
    unsupported => "This key has no macOS virtual key code.", "macOS 不支持此按键。";
    conflict(key: Hotkey, code: i32) => "Could not register {key} (Carbon {code}). Choose a different shortcut.", "无法注册 {key}（Carbon {code}），请更换快捷键。";
}

#[derive(Clone, Copy)]
#[repr(C)]
struct Binding {
    code: u32,
    modifiers: u32,
    action: i64,
}

unsafe extern "C" {
    fn dt_start(emit: extern "C" fn(i64), tray: bool) -> i32;
    fn dt_probe(key: Binding) -> i32;
    fn dt_replace(keys: *const Binding, count: usize, failed: *mut usize) -> i32;
    fn dt_titles(labels: *const *const c_char, count: usize, paused: bool);
    fn dt_pump();
    fn dt_stop();
}

const GLOBALS: [(Shortcut, i64); 4] = [
    (Shortcut::History, -1),
    (Shortcut::Queue, -2),
    (Shortcut::PlainLatest, -3),
    (Shortcut::Pause, -4),
];

// Carbon Events.h uses physical ANSI virtual keys and cmdKey, shiftKey, optionKey, controlKey.
fn binding(key: Hotkey, action: i64) -> Result<Binding> {
    let code = match key.key() {
        Key::Alphanumeric(b @ b'A'..=b'Z') => [
            0, 11, 8, 2, 14, 3, 5, 4, 34, 38, 40, 37, 46, 45, 31, 35, 12, 15, 1, 17, 32, 9, 13, 7,
            16, 6,
        ][usize::from(b - b'A')],
        Key::Alphanumeric(b @ b'0'..=b'9') => {
            [29, 18, 19, 20, 21, 23, 22, 26, 28, 25][usize::from(b - b'0')]
        }
        Key::Function(n @ 1..=20) => [
            122, 120, 99, 118, 96, 97, 98, 100, 101, 109, 103, 111, 105, 107, 113, 106, 64, 79, 80,
            90,
        ][usize::from(n - 1)],
        Key::Backquote => 50,
        Key::Enter => 36,
        Key::Space => 49,
        Key::Delete => 117,
        Key::Up => 126,
        Key::Down => 125,
        Key::Left => 123,
        Key::Right => 124,
        Key::PageUp => 116,
        Key::PageDown => 121,
        Key::Home => 115,
        Key::End => 119,
        Key::Insert => 114,
        Key::Comma => 43,
        Key::Period => 47,
        Key::Minus => 27,
        Key::Equal => 24,
        Key::Slash => 44,
        Key::Semicolon => 41,
        Key::BracketLeft => 33,
        Key::BracketRight => 30,
        Key::Quote => 39,
        Key::Backslash => 42,
        _ => return Err(Error::Invalid(unsupported())),
    };
    let modifiers = u32::from(key.has(Modifier::Meta)) << 8
        | u32::from(key.has(Modifier::Shift)) << 9
        | u32::from(key.has(Modifier::Alt)) << 11
        | u32::from(key.has(Modifier::Ctrl)) << 12;
    Ok(Binding {
        code,
        modifiers,
        action,
    })
}

pub(crate) fn probe(config: &Config) -> Result<Diagnostics> {
    let mut conflicts = BTreeMap::new();
    let mut seen = std::collections::BTreeSet::new();
    for (shortcut, id) in GLOBALS {
        if let Some(key) = config.shortcut(shortcut) {
            if !seen.insert(key) {
                conflicts.insert(shortcut, conflict(key, -9878));
                continue;
            }
            let entry = binding(key, id)?;
            // SAFETY: The probe runs on the main queue and releases its temporary registration.
            let code = unsafe { dt_probe(entry) };
            if code != 0 {
                conflicts.insert(shortcut, conflict(key, code));
            }
        }
    }
    Ok(Diagnostics {
        status: Status {
            hotkey_error: conflicts.remove(&Shortcut::History),
            tray: false,
            session: true,
        },
        conflicts,
    })
}

type LockHandler = Box<dyn Fn(bool) + Send + Sync>;
static EVENTS: Mutex<Option<(Sender<Event>, LockHandler)>> = Mutex::new(None);

extern "C" fn dispatch(action: i64) {
    let tx = {
        let Ok(slot) = EVENTS.lock() else { return };
        let Some((tx, handler)) = slot.as_ref() else {
            return;
        };
        if action == -17 {
            handler(true);
        } else if action == -18 {
            handler(false);
            return;
        }
        tx.clone()
    };
    let event = match action {
        -10 => Event::TrayToggle {
            target: Target::snapshot(),
            shell_press: None,
        },
        -11 => Event::Wake(Target::snapshot()),
        -4 | -12 => Event::PauseHotkey,
        -13 => Event::Settings(Target::snapshot()),
        -14 => Event::OpenLogs,
        -15 => Event::ImportDitto,
        -16 => Event::CheckUpdates,
        -19 => Event::Stopped,
        -17 => Event::SessionLocked,
        id => {
            let action = if id > 0 {
                HotkeyAction::Item(id)
            } else {
                let Some(&(key, _)) = GLOBALS.iter().find(|(_, value)| *value == id) else {
                    return;
                };
                HotkeyAction::Global(key)
            };
            Target::snapshot().map_or_else(Event::Warning, |target| {
                let sequence = if id == -1 { 0 } else { pasteboard::sequence() };
                action.event(target, sequence)
            })
        }
    };
    let _ = tx.send(event);
}

#[derive(Default)]
pub(crate) struct Registry(Mutex<BTreeMap<Hotkey, i64>>);

impl Registry {
    fn replace(&self, scope: i64, keys: &[(Hotkey, i64)]) -> Result<()> {
        // A background caller can be waiting on dispatch_sync(main). Never block
        // Cocoa's main thread on that caller's in-flight transaction.
        let mut active = self.0.try_lock().map_err(|_| Error::Busy)?;
        let retained = active.iter().filter_map(|(&key, &owner)| {
            let keep = if scope == 0 {
                owner > 0
            } else {
                owner != scope
            };
            keep.then_some((key, owner))
        });
        let transaction = HotkeyTransaction::plan(&active, retained.chain(keys.iter().copied()))
            .map_err(|key| Error::Config(conflict(key, -9878)))?;
        *active = transaction.commit_batch(publish)?;
        Ok(())
    }

    pub fn bind(&self, id: i64, key: Option<Hotkey>) -> Result<()> {
        if id <= 0 {
            return Err(Error::Invalid(unsupported()));
        }
        self.replace(id, key.map(|key| (key, id)).as_slice())
    }

    pub fn reload(&self, config: &Config) -> Result<()> {
        self.replace(0, &globals(config))
    }
}

fn publish(keys: &BTreeMap<Hotkey, i64>) -> Result<()> {
    let entries = keys
        .iter()
        .map(|(&key, &action)| binding(key, action))
        .collect::<Result<Vec<_>>>()?;
    let mut failed = 0;
    // SAFETY: All entries and the failure index live until the synchronous main-queue operation completes.
    let status = unsafe { dt_replace(entries.as_ptr(), entries.len(), &mut failed) };
    if status == 0 {
        Ok(())
    } else if status == -9874 {
        // eventNotHandledErr indicates the hotkey subsystem was already stopped.
        Err(Error::Stopped)
    } else if let Some(&key) = keys.keys().nth(failed) {
        Err(Error::Config(conflict(key, status)))
    } else {
        Err(Error::Stopped)
    }
}

fn globals(config: &Config) -> Vec<(Hotkey, i64)> {
    GLOBALS
        .into_iter()
        .filter_map(|(shortcut, id)| config.shortcut(shortcut).map(|key| (key, id)))
        .collect()
}

pub(crate) fn refresh(paused: bool) {
    let labels = [
        tray::open_label(),
        if paused {
            tray::resume_label()
        } else {
            tray::pause_label()
        },
        tray::settings_label(),
        tray::open_logs_label(),
        tray::import_label(),
        tray::check_updates_label(),
        tray::quit_label(),
    ]
    .map(|s| CString::new(s).unwrap_or_default());
    let titles = labels.each_ref().map(|s| s.as_ptr());
    // SAFETY: The synchronous menu rebuild copies all seven NUL-terminated UTF-8 strings.
    unsafe { dt_titles(titles.as_ptr(), titles.len(), paused) };
}

pub(crate) struct Registration;

impl Registration {
    pub fn start(
        registry: &Registry,
        config: &Config,
        tx: Sender<Event>,
        tray: bool,
        on_lock: impl Fn(bool) + Send + Sync + 'static,
    ) -> Result<(Self, Status)> {
        {
            let mut events = EVENTS.lock().map_err(|_| Error::Stopped)?;
            if events.is_some() {
                return Err(Error::Busy);
            }
            *events = Some((tx, Box::new(on_lock)));
        }
        let owner = Self;
        // SAFETY: dispatch is a process-lifetime function. Drop removes all event sources.
        let code = unsafe { dt_start(dispatch, tray) };
        if code != 0 {
            return Err(crate::native(format!("Carbon Event Manager: {code}")));
        }
        if tray {
            refresh(false);
        }
        let mut hotkey_error = None;
        let mut active = Vec::new();
        for pair in globals(config) {
            active.push(pair);
            if let Err(err) = registry.replace(0, &active) {
                active.pop();
                hotkey_error.get_or_insert_with(|| err.to_string());
            }
        }
        Ok((
            owner,
            Status {
                hotkey_error,
                tray,
                session: true,
            },
        ))
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        // SAFETY: The unique owner serializes handler removal on the Cocoa main queue.
        unsafe { dt_stop() };
        if let Ok(mut events) = EVENTS.lock() {
            *events = None;
        }
    }
}

impl MacOS {
    pub fn dispatch_cli_events() {
        // SAFETY: The CLI and headless owner call this on the main thread outside a GPUI run loop.
        unsafe { dt_pump() };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn carbon_modifiers_and_keycodes_preserve_command_and_option() -> Result<()> {
        let key = binding("Cmd+Option+V".parse()?, 42)?;
        assert_eq!((key.code, key.modifiers, key.action), (9, 0x900, 42));
        let key = binding(Config::default().hotkey, -1)?;
        assert_eq!((key.code, key.modifiers), (50, 4096));
        assert!(binding("Ctrl+F24".parse()?, -1).is_err());
        Ok(())
    }
}
