use std::{
    collections::BTreeMap,
    os::unix::net::UnixStream,
    sync::mpsc::{self, Sender},
    thread,
    time::{Duration, Instant},
};

use super::{Ready, wait};
use clip_platform::{
    Config, Desktop, Error, Event, Foreground, Hotkey, Key, Modifier, PasteKeys, PasteOutcome,
    PasteRule, Result, Shortcut,
    engine::{HotkeyAction as Action, HotkeyTransaction, dispatch},
};
use x11rb::{
    CURRENT_TIME,
    connection::Connection,
    protocol::{self, xproto::*, xtest::ConnectionExt as _},
    rust_connection::RustConnection,
};
use xkeysym::key;

use super::{Target, display};
use crate::{Linux, daemon::RequestQueue, native};

clip_core::messages! {
    conflict(key: Hotkey) => "X11 cannot grab {key}. Another application may be using it.", "X11 无法注册 {key}，该快捷键可能已被其他应用占用。";
    missing_key => "Key unavailable in this X11 layout", "当前 X11 键盘布局没有该按键";
}

fn symbol(key: Key) -> Result<Keysym> {
    Ok(match key {
        Key::Unbound => return Err(Error::Invalid(missing_key())),
        Key::Alphanumeric(c) => c.to_ascii_lowercase().into(),
        Key::Function(n) => key::F1 + u32::from(n) - 1,
        Key::Enter => key::Return,
        Key::Space => key::space,
        Key::Delete => key::Delete,
        Key::Up => key::Up,
        Key::Down => key::Down,
        Key::Left => key::Left,
        Key::Right => key::Right,
        Key::PageUp => key::Page_Up,
        Key::PageDown => key::Page_Down,
        Key::Home => key::Home,
        Key::End => key::End,
        Key::Insert => key::Insert,
        Key::Backquote => key::grave,
        Key::Comma => key::comma,
        Key::Period => key::period,
        Key::Minus => key::minus,
        Key::Equal => key::equal,
        Key::Slash => key::slash,
        Key::Semicolon => key::semicolon,
        Key::BracketLeft => key::bracketleft,
        Key::BracketRight => key::bracketright,
        Key::Quote => key::apostrophe,
        Key::Backslash => key::backslash,
    })
}

type Chord = (Keycode, u16);
type Registration = (Chord, (Action, Hotkey));
struct Layout {
    first: Keycode,
    map: GetKeyboardMappingReply,
}

impl Layout {
    fn read(conn: &RustConnection) -> Result<Self> {
        let first = conn.setup().min_keycode;
        let count = conn.setup().max_keycode - first + 1;
        let map = conn
            .get_keyboard_mapping(first, count)
            .map_err(native)?
            .reply()
            .map_err(native)?;
        Ok(Self { first, map })
    }

    fn code(&self, symbol: Keysym) -> Result<Keycode> {
        let width = usize::from(self.map.keysyms_per_keycode).max(1);
        // Prefer Group 0 Level 0, then fall back to other layout groups (e.g. Russian/Greek/AZERTY).
        let index = self
            .map
            .keysyms
            .chunks(width)
            .position(|syms| syms.first() == Some(&symbol))
            .or_else(|| {
                self.map
                    .keysyms
                    .chunks(width)
                    .position(|syms| syms.iter().skip(1).any(|&s| s == symbol))
            });
        index
            .and_then(|i| self.first.checked_add(u8::try_from(i).ok()?))
            .ok_or(Error::Invalid(missing_key()))
    }

    fn remap(&self, active: &BTreeMap<Chord, (Action, Hotkey)>) -> Result<Vec<Registration>> {
        active
            .values()
            .map(|&(action, key)| Ok((self.chord(key)?, (action, key))))
            .collect()
    }

    fn chord(&self, key: Hotkey) -> Result<Chord> {
        let mut mask = 0;
        for (modifier, bit) in [
            (Modifier::Ctrl, ModMask::CONTROL),
            (Modifier::Shift, ModMask::SHIFT),
            (Modifier::Alt, ModMask::M1),
            (Modifier::Meta, ModMask::M4),
        ] {
            if key.has(modifier) {
                mask |= u16::from(bit);
            }
        }
        Ok((self.code(symbol(key.key())?)?, mask))
    }
}

fn globals(config: &Config) -> impl Iterator<Item = (Shortcut, Hotkey)> {
    config
        .global_shortcuts()
        .into_iter()
        .filter_map(|(action, key)| key.map(|k| (action, k)))
}

enum Change {
    Reload(Box<Config>),
    Bind(i64, Option<Hotkey>),
}
struct Registry {
    conn: RustConnection,
    root: Window,
    layout: Layout,
    active: BTreeMap<Chord, (Action, Hotkey)>,
}

fn variants(mask: u16) -> [ModMask; 4] {
    let base = ModMask::from(mask);
    [
        base,
        base | ModMask::LOCK,
        base | ModMask::M2,
        base | ModMask::LOCK | ModMask::M2,
    ]
}

impl Registry {
    fn connect() -> Result<Self> {
        let (conn, screen) = x11rb::connect(None).map_err(native)?;
        let root = conn.setup().roots[screen].root;
        let layout = Layout::read(&conn)?;
        Ok(Self {
            conn,
            root,
            layout,
            active: BTreeMap::new(),
        })
    }

    fn release(&self, (code, mask): Chord) -> Result<()> {
        for modifiers in variants(mask) {
            self.conn
                .ungrab_key(code, self.root, modifiers)
                .map_err(native)?
                .check()
                .map_err(native)?;
        }
        Ok(())
    }

    fn grab(&self, chord: Chord, key: Hotkey) -> Result<()> {
        for modifiers in variants(chord.1) {
            if self
                .conn
                .grab_key(
                    false,
                    self.root,
                    modifiers,
                    chord.0,
                    GrabMode::ASYNC,
                    GrabMode::ASYNC,
                )
                .map_err(native)?
                .check()
                .is_err()
            {
                self.release(chord)?;
                return Err(Error::Native(conflict(key)));
            }
        }
        Ok(())
    }

    fn initial(&mut self, config: &Config) -> BTreeMap<Shortcut, String> {
        let mut errors = BTreeMap::new();
        for (action, key) in globals(config) {
            match self
                .layout
                .chord(key)
                .and_then(|c| self.grab(c, key).map(|()| c))
            {
                Ok(chord) => {
                    self.active.insert(chord, (Action::Global(action), key));
                }
                Err(e) => {
                    errors.insert(action, e.to_string());
                }
            }
        }
        errors
    }

    fn update(&mut self, change: Change) -> Result<()> {
        let mut next = self
            .active
            .iter()
            .filter_map(|(&chord, &(action, key))| {
                let keep = match &change {
                    Change::Bind(id, _) => action != Action::Item(*id),
                    Change::Reload(_) => matches!(action, Action::Item(_)),
                };
                keep.then_some((chord, (action, key)))
            })
            .collect::<Vec<_>>();
        match change {
            Change::Bind(id, Some(key)) => {
                next.push((self.layout.chord(key)?, (Action::Item(id), key)))
            }
            Change::Bind(_, None) => {}
            Change::Reload(config) => {
                for (action, key) in globals(&config) {
                    next.push((self.layout.chord(key)?, (Action::Global(action), key)));
                }
            }
        }
        self.apply(next)
    }

    fn refresh_layout(&mut self) -> Result<()> {
        let layout = Layout::read(&self.conn)?;
        let next = layout.remap(&self.active)?;
        self.apply(next)?;
        self.layout = layout;
        Ok(())
    }

    fn apply(&mut self, next: Vec<Registration>) -> Result<()> {
        // Native layout aliases must collide even when the logical shortcuts differ.
        let key_for = |chord| {
            next.iter()
                .rev()
                .find(|(c, _)| *c == chord)
                .map(|(_, value)| value)
                .or_else(|| self.active.get(&chord))
                .map(|&(_, key)| key)
                .ok_or(Error::Invalid(missing_key()))
        };
        let transaction =
            HotkeyTransaction::plan(&self.active, next.iter().copied()).map_err(|chord| {
                match key_for(chord) {
                    Ok(key) => Error::Native(conflict(key)),
                    Err(e) => e,
                }
            })?;
        match transaction.apply(|chord, add| {
            if add {
                self.grab(chord, key_for(chord)?)
            } else {
                self.release(chord)
            }
        }) {
            Ok(active) => self.active = active,
            Err(rollback) => {
                for chord in rollback.failed {
                    self.active.remove(&chord);
                }
                return Err(rollback.error);
            }
        }
        Ok(())
    }

    fn run(
        &mut self,
        wake: UnixStream,
        jobs: mpsc::Receiver<Job>,
        tx: &Sender<Event<Linux>>,
    ) -> Result<()> {
        loop {
            while let Some(ev) = self.conn.poll_for_event().map_err(native)? {
                match ev {
                    protocol::Event::KeyPress(event) => {
                        let mods =
                            u16::from(event.state) & 0xff & !u16::from(ModMask::LOCK | ModMask::M2);
                        if let Some((action, _)) = self.active.get(&(event.detail, mods)) {
                            let sequence = Linux::clipboard_sequence();
                            let target = Target::snapshot().unwrap_or_else(|_| Target::detached());
                            dispatch(tx, action.event(target, sequence))?;
                        }
                    }
                    protocol::Event::MappingNotify(event) if event.request == Mapping::KEYBOARD => {
                        if let Err(error) = self.refresh_layout() {
                            dispatch(tx, Event::Warning(error))?;
                        }
                    }
                    _ => {}
                }
            }
            match wait(&self.conn, &wake, false)? {
                Ready::Events => continue,
                Ready::Closed => return Ok(()),
                Ready::Request => {
                    let (change, answer) = jobs.recv().map_err(|_| Error::Stopped)?;
                    let _ = answer.send(self.update(change));
                }
            }
        }
    }
}

type Job = (Change, Sender<Result<()>>);
pub(crate) struct Hotkeys(RequestQueue<Job>);
impl Hotkeys {
    pub(crate) fn start(
        config: &Config,
        tx: Sender<Event<Linux>>,
    ) -> Result<(Self, Option<String>)> {
        let mut registry = Registry::connect()?;
        let errors = registry.initial(config);
        let warning =
            (!errors.is_empty()).then(|| errors.into_values().collect::<Vec<_>>().join("\n"));
        let queue = RequestQueue::start("x11-hotkeys", move |reader, rx| {
            if let Err(error) = registry.run(reader, rx, &tx) {
                let _ = tx.send(Event::Warning(error));
            }
        })?;
        Ok((Self(queue), warning))
    }

    pub(crate) fn probe(config: &Config) -> Result<BTreeMap<Shortcut, String>> {
        Ok(Registry::connect()?.initial(config))
    }

    fn request(&self, change: Change) -> Result<()> {
        self.0.request(|reply| (change, reply))
    }
    pub(crate) fn bind(&self, id: i64, key: Option<Hotkey>) -> Result<()> {
        self.request(Change::Bind(id, key))
    }
    pub(crate) fn reload(&self, config: &Config) -> Result<()> {
        self.request(Change::Reload(Box::new(config.clone())))
    }
}

pub(crate) fn send(
    target: &Target,
    rule: PasteRule,
    sequence: u32,
    active: impl Fn() -> bool,
) -> Result<PasteOutcome> {
    if !active() {
        return Err(Error::Stopped);
    }
    if !target.is_foreground() && !target.restore() {
        return Ok(PasteOutcome::FocusLost);
    }
    let start = Instant::now();
    while !target.is_foreground() {
        if !active() {
            return Err(Error::Stopped);
        }
        if start.elapsed() >= Duration::from_millis(80) {
            return Ok(PasteOutcome::FocusLost);
        }
        thread::sleep(Duration::from_millis(5));
    }
    let d = display()?;
    let conn = &d.conn;
    let keys = Layout::read(conn)?;
    let symbols: &[u32] = match rule.keys {
        PasteKeys::CtrlV => &[key::Control_L, key::v],
        PasteKeys::CtrlShiftV => &[key::Control_L, key::Shift_L, key::v],
        PasteKeys::ShiftInsert => &[key::Shift_L, key::Insert],
    };
    let codes = symbols
        .iter()
        .map(|&sym| keys.code(sym))
        .collect::<Result<Vec<_>>>()?;
    let check = || {
        if !active() {
            return Err(Error::Stopped);
        }
        Ok(if !target.is_foreground() {
            Some(PasteOutcome::FocusLost)
        } else if sequence == 0 || Linux::clipboard_sequence() != sequence {
            Some(PasteOutcome::ClipboardChanged)
        } else {
            None
        })
    };
    let released = || {
        let state = conn
            .query_pointer(d.root)
            .map_err(native)?
            .reply()
            .map_err(native)?
            .mask;
        let held = KeyButMask::SHIFT
            | KeyButMask::CONTROL
            | KeyButMask::MOD1
            | KeyButMask::MOD4
            | KeyButMask::MOD5;
        Ok((state & held) == KeyButMask::default())
    };
    if let Some(outcome) = clip_platform::await_paste(rule.delay_ms, check, released)?.or(check()?)
    {
        return Ok(outcome);
    }
    let mut pressed = Vec::with_capacity(codes.len());
    let mut pending = Vec::with_capacity(codes.len() * 2);
    for &code in &codes {
        match conn.xtest_fake_input(KEY_PRESS_EVENT, code, CURRENT_TIME, d.root, 0, 0, 0) {
            Ok(cookie) => {
                pressed.push(code);
                pending.push(cookie);
            }
            Err(err) => {
                for &held in pressed.iter().rev() {
                    let _ = conn.xtest_fake_input(
                        KEY_RELEASE_EVENT,
                        held,
                        CURRENT_TIME,
                        d.root,
                        0,
                        0,
                        0,
                    );
                }
                let _ = conn.flush();
                return Err(native(err));
            }
        }
    }
    for &code in codes.iter().rev() {
        pending.push(
            conn.xtest_fake_input(KEY_RELEASE_EVENT, code, CURRENT_TIME, d.root, 0, 0, 0)
                .map_err(native)?,
        );
    }
    for request in pending {
        request.check().map_err(native)?;
    }
    Ok(PasteOutcome::Sent)
}

#[cfg(test)]
mod tests {
    use super::*;
    use clip_platform::{Anchor, PopupWindow};
    use raw_window_handle::{RawWindowHandle, XcbWindowHandle};
    use x11rb::{COPY_DEPTH_FROM_PARENT, wrapper::ConnectionExt as _};

    #[test]
    fn mapping_change_preserves_owners_when_native_codes_swap() -> Result<()> {
        let layout = Layout {
            first: 10,
            map: GetKeyboardMappingReply {
                keysyms_per_keycode: 2,
                sequence: 1,
                keysyms: vec![key::b, key::B, key::a, key::A],
            },
        };
        let history = (Action::Global(Shortcut::History), "Ctrl+A".parse()?);
        let item = (Action::Item(42), "Ctrl+B".parse()?);
        let ctrl = u16::from(ModMask::CONTROL);
        let active = BTreeMap::from([((10, ctrl), history), ((11, ctrl), item)]);
        assert_eq!(
            layout.remap(&active)?,
            [((11, ctrl), history), ((10, ctrl), item)]
        );
        Ok(())
    }

    #[test]
    #[ignore = "requires an isolated X11 session"]
    fn xgrabkey_conflict_on_both_locks_rolls_back_entire_reload() -> Result<()> {
        assert_eq!(std::env::var("DITTORS_TEST_X11").as_deref(), Ok("1"));
        let (tx, _rx) = mpsc::channel();
        let original = Config::parse("[hotkeys]\nhistory='Ctrl+Alt+F8'\nqueue='Ctrl+Alt+F9'")?;
        let (keys, warning) = Hotkeys::start(&original, tx)?;
        assert_eq!(warning, None);
        let change = Config::parse("[hotkeys]\nhistory='Ctrl+Alt+F10'\nqueue='Ctrl+Alt+F11'")?;
        let blocker = Registry::connect()?;
        let (code, mask) = blocker.layout.chord(change.queue_hotkey)?;
        blocker
            .conn
            .grab_key(
                false,
                blocker.root,
                variants(mask)[3],
                code,
                GrabMode::ASYNC,
                GrabMode::ASYNC,
            )
            .map_err(native)?
            .check()
            .map_err(native)?;
        assert!(keys.reload(&change).is_err());
        assert_eq!(Hotkeys::probe(&original)?.len(), 2);
        assert_eq!(
            Hotkeys::probe(&change)?.keys().copied().collect::<Vec<_>>(),
            [Shortcut::Queue]
        );
        assert!(keys.bind(1, Some(change.queue_hotkey)).is_err());
        assert!(keys.bind(1, Some(original.hotkey)).is_err());
        drop(blocker);
        keys.reload(&change)?;
        assert!(Hotkeys::probe(&original)?.is_empty());
        keys.bind(1, Some(original.hotkey))?;
        assert!(keys.bind(2, Some(original.hotkey)).is_err());
        keys.bind(1, None)?;
        drop(keys);
        assert!(Hotkeys::probe(&change)?.is_empty());
        Ok(())
    }

    #[test]
    #[ignore = "requires an isolated X11 session"]
    fn xtest_restores_focus_after_popup_and_sends_ctrl_shift_v()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        assert_eq!(std::env::var("DITTORS_TEST_X11").as_deref(), Ok("1"));
        let (conn, screen) = x11rb::connect(None)?;
        let root = conn.setup().roots[screen].root;
        let target = conn.generate_id()?;
        let popup = conn.generate_id()?;
        for id in [target, popup] {
            conn.create_window(
                COPY_DEPTH_FROM_PARENT,
                id,
                root,
                0,
                0,
                400,
                300,
                0,
                WindowClass::INPUT_OUTPUT,
                0,
                &CreateWindowAux::new().event_mask(EventMask::KEY_PRESS | EventMask::KEY_RELEASE),
            )?
            .check()?;
        }
        conn.map_window(target)?.check()?;
        conn.set_input_focus(InputFocus::PARENT, target, CURRENT_TIME)?
            .check()?;
        conn.change_property8(
            PropMode::REPLACE,
            target,
            AtomEnum::WM_CLASS,
            AtomEnum::STRING,
            b"app\0TestTerminal\0",
        )?
        .check()?;
        assert_eq!(Target::snapshot()?.app(), "TestTerminal");
        assert_eq!(super::super::owner_app(target), "TestTerminal");
        assert!(super::super::owner_app(popup).is_empty());
        let pid = std::process::id();
        conn.change_property32(
            PropMode::REPLACE,
            target,
            display()?.atoms._NET_WM_PID,
            AtomEnum::CARDINAL,
            &[pid],
        )?
        .check()?;
        let saved = Target::snapshot()?;
        assert_eq!(saved.pid(), pid);
        assert_eq!(
            saved.app(),
            std::fs::read_to_string("/proc/self/comm")?.trim_end()
        );
        assert!(saved.is_foreground());
        let popup = super::super::Popup::from_handle(RawWindowHandle::Xcb(XcbWindowHandle::new(
            popup.try_into()?,
        )))?
        .with_scale(1.25);
        popup.prepare((600, 420))?;
        assert!(!popup.is_visible());
        popup.show(&saved, Anchor::Center, (600, 420))?;
        assert!(popup.is_visible() && popup.is_foreground());
        assert!(!saved.is_foreground());
        assert_eq!(super::super::owner_app(target), saved.app());
        popup.hide()?;
        let rule = PasteRule {
            keys: PasteKeys::CtrlShiftV,
            delay_ms: 0,
        };
        assert_eq!(
            send(&saved, rule, 0, || true)?,
            PasteOutcome::ClipboardChanged
        );
        assert!(saved.is_foreground());
        assert_eq!(
            send(&saved, rule, Linux::clipboard_sequence(), || true)?,
            PasteOutcome::Sent
        );
        let layout = Layout::read(&conn)?;
        let mut events = Vec::new();
        while let Some(event) = conn.poll_for_event()? {
            match event {
                protocol::Event::KeyPress(k) => events.push((true, k.detail)),
                protocol::Event::KeyRelease(k) => events.push((false, k.detail)),
                _ => (),
            }
        }
        let [ctrl, shift, v] = [
            layout.code(key::Control_L)?,
            layout.code(key::Shift_L)?,
            layout.code(key::v)?,
        ];
        assert_eq!(
            events,
            [
                (true, ctrl),
                (true, shift),
                (true, v),
                (false, v),
                (false, shift),
                (false, ctrl)
            ]
        );
        let config = Config::parse("[hotkeys]\nhistory='Ctrl+Shift+F8'\nqueue='Ctrl+Shift+F9'")?;
        let (tx, rx) = mpsc::channel();
        let (_keys, errors) = Hotkeys::start(&config, tx)?;
        assert_eq!(errors, None);
        let f8 = layout.code(key::F8)?;
        for (event, codes) in [
            (KEY_PRESS_EVENT, [ctrl, shift, f8]),
            (KEY_RELEASE_EVENT, [f8, shift, ctrl]),
        ] {
            for code in codes {
                conn.xtest_fake_input(event, code, CURRENT_TIME, root, 0, 0, 0)?
                    .check()?;
            }
        }
        assert!(
            matches!(rx.recv_timeout(Duration::from_secs(2))?,Event::Hotkey(t) if t.pid()==pid)
        );
        Ok(())
    }
}
