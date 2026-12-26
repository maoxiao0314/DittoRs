use std::collections::{BTreeMap, BTreeSet};

use clip_platform::{Key, Modifier, engine::HotkeyTransaction};
use windows::Win32::{Foundation::HWND, UI::Input::KeyboardAndMouse::*};

use crate::{Config, Error, Hotkey, Keymap, Result, Shortcut, i18n, pump::conflict};

pub(crate) fn native_chord(key: Hotkey) -> (u32, u32) {
    let modifiers = [
        (Modifier::Ctrl, MOD_CONTROL),
        (Modifier::Alt, MOD_ALT),
        (Modifier::Shift, MOD_SHIFT),
        (Modifier::Meta, MOD_WIN),
    ]
    .into_iter()
    .filter(|(m, _)| key.has(*m))
    .fold(0, |mask, (_, native)| mask | native.0);
    let vk = match key.key() {
        Key::Unbound => VIRTUAL_KEY(0),
        Key::Alphanumeric(c) => VIRTUAL_KEY(u16::from(c)),
        Key::Function(n) => VIRTUAL_KEY(VK_F1.0 + u16::from(n) - 1),
        Key::Enter => VK_RETURN,
        Key::Space => VK_SPACE,
        Key::Delete => VK_DELETE,
        Key::Up => VK_UP,
        Key::Down => VK_DOWN,
        Key::Left => VK_LEFT,
        Key::Right => VK_RIGHT,
        Key::PageUp => VK_PRIOR,
        Key::PageDown => VK_NEXT,
        Key::Home => VK_HOME,
        Key::End => VK_END,
        Key::Insert => VK_INSERT,
        Key::Backquote => VK_OEM_3,
        Key::Comma => VK_OEM_COMMA,
        Key::Period => VK_OEM_PERIOD,
        Key::Minus => VK_OEM_MINUS,
        Key::Equal => VK_OEM_PLUS,
        Key::Slash => VK_OEM_2,
        Key::Semicolon => VK_OEM_1,
        Key::BracketLeft => VK_OEM_4,
        Key::BracketRight => VK_OEM_6,
        Key::Quote => VK_OEM_7,
        Key::Backslash => VK_OEM_5,
    };
    (modifiers, u32::from(vk.0))
}

pub(crate) use clip_platform::engine::HotkeyAction as Binding;

#[derive(Default)]
pub(crate) struct Bindings {
    next: i32,
    pub keymap: Option<Keymap>,
    entries: BTreeMap<i32, (Binding, Hotkey)>,
    // An unsuccessful rollback can leave an OS registration without a valid action.
    cleanup_only: BTreeSet<i32>,
}

impl Bindings {
    pub fn lookup(&self, id: usize, chord: isize) -> Option<Binding> {
        let &(binding, key) = self.entries.get(&i32::try_from(id).ok()?)?;
        let chord = chord as u32;
        (native_chord(key) == (chord & 0xffff & !MOD_NOREPEAT.0, chord >> 16)).then_some(binding)
    }

    fn allocate(&mut self, staged: &[i32]) -> Result<i32> {
        // Windows reserves IDs from 0xc000 up. Avoid immediate reuse in case of queued WM_HOTKEYs.
        for _ in 1..=0xbfff {
            self.next = self.next % 0xbfff + 1;
            if !self.entries.contains_key(&self.next)
                && !self.cleanup_only.contains(&self.next)
                && !staged.contains(&self.next)
            {
                return Ok(self.next);
            }
        }
        Err(Error::Invalid(i18n::shortcut_limit()))
    }

    pub fn replace(&mut self, hwnd: HWND, binding: Binding, key: Option<Hotkey>) -> Result<()> {
        if let Binding::Item(_) = binding
            && let Some(key) = key
            && let Some(keymap) = &self.keymap
        {
            keymap.check(key)?;
        }
        self.replace_many(hwnd, &[(binding, key)])
    }

    pub fn globals(config: &Config) -> [(Binding, Option<Hotkey>); 4] {
        config
            .global_shortcuts()
            .map(|(action, key)| (Binding::Global(action), key))
    }

    pub fn reload(&mut self, hwnd: HWND, config: &Config) -> Result<()> {
        for &(binding, key) in self.entries.values() {
            if let Binding::Item(id) = binding
                && config.keymap.check(key).is_err()
            {
                return Err(Error::bound(key, &i18n::item(id)));
            }
        }
        let changes = Self::globals(config);
        self.replace_many(hwnd, &changes)?;
        self.keymap = Some(config.keymap.clone());
        Ok(())
    }

    fn replace_many(&mut self, hwnd: HWND, changes: &[(Binding, Option<Hotkey>)]) -> Result<()> {
        let mut old = BTreeMap::new();
        for (&id, &(binding, registered)) in &self.entries {
            if changes.iter().any(|&(owner, _)| owner == binding) {
                old.insert(registered, (id, binding));
            } else if changes.iter().any(|&(_, key)| key == Some(registered)) {
                let name = match binding {
                    Binding::Global(Shortcut::History) => i18n::popup().into(),
                    Binding::Global(Shortcut::Queue) => i18n::queue().into(),
                    Binding::Global(action) => action.label().into(),
                    Binding::Item(id) => i18n::item(id),
                };
                return Err(Error::bound(registered, &name));
            }
        }

        // Keep IDs for unchanged chords. Dispatch is updated only after all native calls succeed.
        let mut ids = old
            .iter()
            .map(|(&key, &(id, _))| (key, id))
            .collect::<BTreeMap<_, _>>();
        let mut staged = Vec::new();
        let mut requested = Vec::new();
        for &(binding, key) in changes {
            let Some(key) = key else { continue };
            let id = if let Some(&id) = ids.get(&key) {
                id
            } else {
                let id = self.allocate(&staged)?;
                ids.insert(key, id);
                staged.push(id);
                id
            };
            requested.push((key, (id, binding)));
        }
        let transaction = HotkeyTransaction::plan(&old, requested)
            .map_err(|_| Error::Invalid(i18n::same_hotkey()))?;
        let next = transaction
            .apply(|key, add| {
                let &id = ids
                    .get(&key)
                    .ok_or(Error::Invalid(i18n::shortcut_limit()))?;
                if add {
                    register(hwnd, id, key)
                } else {
                    // SAFETY: Only release a previously registered chord owned by this window and thread.
                    unsafe { UnregisterHotKey(Some(hwnd), id).map_err(crate::native) }
                }
            })
            .map_err(|rollback| {
                for key in rollback.failed {
                    if let Some(&(id, _)) = old.get(&key) {
                        self.entries.remove(&id);
                    } else if let Some(&id) = ids.get(&key) {
                        // A newly registered hotkey that failed rollback unregister must
                        // stay tracked so clear() still releases it on shutdown.
                        self.cleanup_only.insert(id);
                    }
                }
                rollback.error
            })?;
        for (id, _) in old.into_values() {
            self.entries.remove(&id);
        }
        self.entries.extend(
            next.into_iter()
                .map(|(key, (id, owner))| (id, (owner, key))),
        );
        Ok(())
    }

    pub fn clear(&mut self, hwnd: HWND) {
        for &id in self.entries.keys().chain(&self.cleanup_only) {
            // SAFETY: Called by the window owner before destroying the listener.
            unsafe {
                let _ = UnregisterHotKey(Some(hwnd), id);
            }
        }
        self.entries.clear();
        self.cleanup_only.clear();
    }
}

fn register(hwnd: HWND, id: i32, key: Hotkey) -> Result<()> {
    let (modifiers, vk) = native_chord(key);
    // SAFETY: The window's owner thread registers an unused application ID.
    unsafe {
        RegisterHotKey(
            Some(hwnd),
            id,
            HOT_KEY_MODIFIERS(modifiers) | MOD_NOREPEAT,
            vk,
        )
    }
    .map_err(|error| Error::Config(format!("{} ({:?})", conflict(key), error.code())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_chords_match_windows_messages_and_legacy_defaults() -> Result<()> {
        for (name, modifiers, code) in [
            ("Ctrl+`", MOD_CONTROL, VK_OEM_3),
            ("Ctrl+Shift+G", MOD_CONTROL | MOD_SHIFT, VK_G),
            ("Win+V", MOD_WIN, VK_V),
            ("Ctrl+Alt+Space", MOD_CONTROL | MOD_ALT, VK_SPACE),
            ("Alt+0", MOD_ALT, VK_0),
            ("Shift+F24", MOD_SHIFT, VK_F24),
            ("Ctrl+=", MOD_CONTROL, VK_OEM_PLUS),
            ("Ctrl+PageUp", MOD_CONTROL, VK_PRIOR),
        ] {
            let key: Hotkey = name.parse()?;
            assert_eq!(native_chord(key), (modifiers.0, u32::from(code.0)));
            let mut bindings = Bindings::default();
            bindings
                .entries
                .insert(1, (Binding::Global(Shortcut::History), key));
            let chord = (u32::from(code.0) << 16) | modifiers.0 | MOD_NOREPEAT.0;
            assert_eq!(
                bindings.lookup(1, chord as isize),
                Some(Binding::Global(Shortcut::History))
            );
        }
        Ok(())
    }

    #[test]
    fn failed_rollback_ids_are_reserved_without_dispatching_an_item() -> Result<()> {
        let mut bindings = Bindings::default();
        bindings.cleanup_only.insert(1);
        let (modifiers, vk) = native_chord("Ctrl+Alt+F23".parse()?);
        assert_eq!(bindings.lookup(1, ((vk << 16) | modifiers) as isize), None);
        assert_eq!(bindings.allocate(&[])?, 2);
        Ok(())
    }

    #[test]
    fn dispatch_checks_both_registration_and_chord() {
        let key = "Ctrl+Alt+F23".parse::<Hotkey>().unwrap();
        let mut bindings = Bindings::default();
        let (modifiers, vk) = native_chord(key);
        let chord = ((vk << 16) | modifiers) as isize;
        bindings
            .entries
            .insert(5, (Binding::Item(3_000_000_000), key));
        assert_eq!(
            bindings.lookup(5, chord),
            Some(Binding::Item(3_000_000_000))
        );
        assert_eq!(bindings.lookup(6, chord), None);
        assert_eq!(bindings.lookup(5, chord ^ 1), None);
        assert_eq!(bindings.lookup(5, chord ^ (1 << 16)), None);
    }
}
